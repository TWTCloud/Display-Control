// SPDX-License-Identifier: AGPL-3.0-only

//! The Debian browser with a private profile and a local DevTools pipe.

use std::cell::{Cell, RefCell};
use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Value, json};
use tempfile::TempDir;
use url::{Origin, Url};

mod pipe;

use pipe::{Pipe, Response};

pub(super) type Bounds = (i32, i32, i32, i32);

const BROWSER_ERROR: &str = "Impossible de piloter le navigateur Chromium.";
const PROFILE_ERROR: &str = "Impossible de préparer le profil temporaire de Chromium.";
const CERT_ERROR: &str = "Impossible d’ajouter le certificat du tunnel au profil Chromium.";
const WINDOW_TIMEOUT: Duration = Duration::from_secs(2);
const EXIT_TIMEOUT: Duration = Duration::from_millis(300);
const POLL_DELAY: Duration = Duration::from_millis(20);

pub(super) struct Options<'a> {
    pub bounds: Bounds,
    pub interactive: bool,
    pub proxy: Option<SocketAddr>,
    pub certificate_pem: Option<&'a str>,
    pub allowed_origin: Option<&'a str>,
    pub local: bool,
}

enum Navigation {
    Local,
    Ordinary,
    Pinned(Origin),
}

impl Navigation {
    fn new(options: &Options<'_>) -> Result<Self, String> {
        match (
            options.local,
            options.proxy,
            options.certificate_pem,
            options.allowed_origin,
        ) {
            (true, None, None, None) => Ok(Self::Local),
            (false, None, None, None) => Ok(Self::Ordinary),
            (false, Some(proxy), Some(_), Some(origin)) if proxy.ip().is_loopback() => {
                let url = Url::parse(origin).map_err(|_| BROWSER_ERROR.to_owned())?;
                if url.scheme() != "https" || url.host().is_none() {
                    return Err(BROWSER_ERROR.to_owned());
                }
                Ok(Self::Pinned(url.origin()))
            }
            _ => Err(BROWSER_ERROR.to_owned()),
        }
    }

    fn permits_document(&self, value: &str) -> bool {
        match self {
            Self::Local => value == "about:blank",
            Self::Ordinary => {
                Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            }
            Self::Pinned(origin) => Url::parse(value).is_ok_and(|url| {
                url.origin() == *origin && url.username().is_empty() && url.password().is_none()
            }),
        }
    }

    fn permits_request(&self, url: &str) -> bool {
        self.permits_document(url)
            || (matches!(self, Self::Local) && url.starts_with("data:image/"))
    }
}

#[derive(Default)]
struct PageState {
    target: String,
    session: String,
    frame: String,
    document_request: Option<String>,
    navigation: u64,
    loading: bool,
    failed: bool,
}

impl PageState {
    fn begin_navigation(&mut self) -> u64 {
        self.navigation = self.navigation.wrapping_add(1);
        self.loading = true;
        self.failed = false;
        self.navigation
    }

    fn fail(&mut self) {
        self.loading = false;
        self.failed = true;
    }

    fn handle(&mut self, policy: &Navigation, pipe: &Pipe, message: &Value) {
        let params = &message["params"];
        match message["method"].as_str() {
            Some("Target.targetCreated") => {
                self.close_popup(pipe, &params["targetInfo"]);
                return;
            }
            Some("Target.attachedToTarget") => {
                let target = &params["targetInfo"];
                if target["targetId"].as_str() == Some(self.target.as_str()) {
                    if params["waitingForDebugger"] == true
                        && let Some(session) = params["sessionId"].as_str()
                    {
                        pipe.require(Some(session), "Runtime.runIfWaitingForDebugger", json!({}));
                    }
                } else {
                    self.close_popup(pipe, target);
                }
                return;
            }
            Some("Target.targetDestroyed" | "Target.targetCrashed")
                if params["targetId"].as_str() == Some(self.target.as_str()) =>
            {
                pipe.close();
                return;
            }
            _ => {}
        }
        if message["sessionId"].as_str() != Some(self.session.as_str()) {
            return;
        }
        let frame_matches = params["frameId"].as_str() == Some(self.frame.as_str());
        match message["method"].as_str() {
            Some("Page.frameStartedLoading") if frame_matches => self.loading = true,
            Some("Page.frameStoppedLoading") if frame_matches => self.loading = false,
            Some("Page.frameRequestedNavigation")
                if frame_matches && !matches!(policy, Navigation::Ordinary) =>
            {
                if params["url"]
                    .as_str()
                    .is_some_and(|url| !policy.permits_document(url))
                {
                    pipe.require(Some(&self.session), "Page.stopLoading", json!({}));
                }
            }
            Some("Page.frameNavigated") if params["frame"]["parentId"].is_null() => {
                let frame = &params["frame"];
                if let Some(id) = frame["id"].as_str() {
                    self.frame = id.to_owned();
                }
                if frame["unreachableUrl"].is_string() {
                    self.fail();
                } else if !matches!(policy, Navigation::Ordinary)
                    && let Some(url) = frame["url"].as_str()
                    && url != "about:blank"
                    && !policy.permits_document(url)
                {
                    pipe.close();
                }
            }
            Some("Network.requestWillBeSent") if frame_matches && params["type"] == "Document" => {
                self.document_request = params["requestId"].as_str().map(str::to_owned);
            }
            Some("Network.loadingFailed")
                if self
                    .document_request
                    .as_deref()
                    .is_some_and(|id| params["requestId"] == id)
                    && params["canceled"] != true =>
            {
                self.fail();
            }
            Some("Fetch.requestPaused") => {
                if let Some(request) = params["requestId"].as_str() {
                    let allowed = params["request"]["url"]
                        .as_str()
                        .is_some_and(|url| policy.permits_request(url));
                    if allowed {
                        pipe.require(
                            Some(&self.session),
                            "Fetch.continueRequest",
                            json!({"requestId": request}),
                        );
                    } else {
                        pipe.require(
                            Some(&self.session),
                            "Fetch.failRequest",
                            json!({"requestId": request, "errorReason": "BlockedByClient"}),
                        );
                    }
                }
            }
            Some("Page.javascriptDialogOpening") => {
                pipe.require(
                    Some(&self.session),
                    "Page.handleJavaScriptDialog",
                    json!({"accept": false}),
                );
            }
            _ => {}
        }
    }

    fn close_popup(&self, pipe: &Pipe, info: &Value) {
        if info["type"] == "page"
            && let Some(target) = info["targetId"].as_str()
            && target != self.target
            && pipe
                .send(
                    None,
                    "Target.closeTarget",
                    json!({"targetId": target}),
                    None,
                )
                .is_err()
        {
            // Discovery and attachment can both report a popup. The second close
            // can arrive after it is gone, so only a failed send closes the pipe.
            pipe.close();
        }
    }
}

pub(super) struct Chromium {
    // Drop the browser before removing its private user-data and NSS directories.
    process: RefCell<Process>,
    _profile: TempDir,
    pipe: Pipe,
    state: Arc<Mutex<PageState>>,
    window_id: i64,
    target: String,
    session: String,
    local: bool,
    interactive: bool,
    policy: Arc<Navigation>,
    shown: Cell<Option<Bounds>>,
}

impl Chromium {
    pub fn launch(options: Options<'_>) -> Result<Self, String> {
        let policy = Arc::new(Navigation::new(&options)?);
        let profile = tempfile::Builder::new()
            .prefix("display-control-chromium-")
            .tempdir()
            .map_err(|_| PROFILE_ERROR.to_owned())?;
        let (mut process, input, output) = launch_process(profile.path(), &options)?;
        let state = Arc::new(Mutex::new(PageState::default()));
        let events = Arc::clone(&state);
        let event_policy = Arc::clone(&policy);
        let pipe = Pipe::open(input, output, move |pipe, message| {
            if let Ok(mut page) = events.lock() {
                page.handle(&event_policy, pipe, &message);
            }
        })?;
        process.pipe = Some(pipe.clone());
        let target = initial_page(&pipe)?;
        state.lock().map_err(|_| BROWSER_ERROR.to_owned())?.target = target.clone();
        let session = pipe.call(
            None,
            "Target.attachToTarget",
            json!({"targetId": target, "flatten": true}),
        )?["sessionId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| BROWSER_ERROR.to_owned())?;
        state.lock().map_err(|_| BROWSER_ERROR.to_owned())?.session = session.clone();
        pipe.call(
            None,
            "Target.setAutoAttach",
            json!({
                "autoAttach": true,
                "waitForDebuggerOnStart": true,
                "flatten": true,
                "filter": [{"type": "page"}, {"exclude": true}],
            }),
        )?;
        pipe.call(None, "Target.setDiscoverTargets", json!({"discover": true}))?;
        pipe.call(
            None,
            "Browser.setDownloadBehavior",
            json!({"behavior": "deny"}),
        )?;
        pipe.call(Some(&session), "Page.enable", json!({}))?;
        pipe.call(Some(&session), "Network.enable", json!({}))?;
        if !matches!(&*policy, Navigation::Ordinary) {
            let patterns = if options.local {
                json!([{"urlPattern": "*"}])
            } else {
                json!([{"urlPattern": "*", "resourceType": "Document"}])
            };
            pipe.call(
                Some(&session),
                "Fetch.enable",
                json!({"patterns": patterns}),
            )?;
        }
        let frame = pipe.call(Some(&session), "Page.getFrameTree", json!({}))?;
        state.lock().map_err(|_| BROWSER_ERROR.to_owned())?.frame =
            frame["frameTree"]["frame"]["id"]
                .as_str()
                .ok_or_else(|| BROWSER_ERROR.to_owned())?
                .to_owned();
        let window_id = pipe.call(
            None,
            "Browser.getWindowForTarget",
            json!({"targetId": target}),
        )?["windowId"]
            .as_i64()
            .ok_or_else(|| BROWSER_ERROR.to_owned())?;
        let browser = Self {
            process: RefCell::new(process),
            _profile: profile,
            pipe,
            state,
            window_id,
            target,
            session,
            local: options.local,
            interactive: options.interactive,
            policy,
            shown: Cell::new(None),
        };
        browser.show(options.bounds)?;
        Ok(browser)
    }

    pub fn navigate(&self, url: &str) -> Result<(), String> {
        if !self.policy.permits_document(url) {
            return Err("Cette adresse est hors du profil de navigation du kiosque.".to_owned());
        }
        self.load("Page.navigate", json!({"url": url}))
    }

    pub fn load_html(&self, html: &str) -> Result<(), String> {
        if !self.local {
            return Err(BROWSER_ERROR.to_owned());
        }
        let frame = self
            .state
            .lock()
            .map_err(|_| BROWSER_ERROR.to_owned())?
            .frame
            .clone();
        self.load(
            "Page.setDocumentContent",
            json!({"frameId": frame, "html": html}),
        )
    }

    pub fn evaluate(&self, expression: &str) -> Result<(), String> {
        if !self.local {
            return Err(BROWSER_ERROR.to_owned());
        }
        let result = self.pipe.call(
            Some(&self.session),
            "Runtime.evaluate",
            json!({"expression": expression, "silent": true, "returnByValue": true}),
        )?;
        if result.get("exceptionDetails").is_some() {
            return Err(BROWSER_ERROR.to_owned());
        }
        Ok(())
    }

    pub fn reload(&self) -> Result<(), String> {
        self.load("Page.reload", json!({}))
    }

    fn load(&self, method: &'static str, params: Value) -> Result<(), String> {
        let sequence = self
            .state
            .lock()
            .map_err(|_| BROWSER_ERROR.to_owned())?
            .begin_navigation();
        let state = Arc::clone(&self.state);
        let complete = move |result: Response| {
            if let Ok(mut page) = state.lock()
                && page.navigation == sequence
            {
                match result {
                    Err(_) => page.fail(),
                    Ok(result)
                        if result["errorText"].is_string() || result["isDownload"] == true =>
                    {
                        page.fail()
                    }
                    Ok(result)
                        if method == "Page.setDocumentContent"
                            || (method == "Page.navigate" && result["loaderId"].is_null()) =>
                    {
                        page.loading = false;
                    }
                    Ok(_) => {}
                }
            }
        };
        if let Err(error) = self.pipe.send(
            Some(&self.session),
            method,
            params,
            Some(Box::new(complete)),
        ) {
            if let Ok(mut page) = self.state.lock() {
                page.fail();
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn is_loading(&self) -> bool {
        self.state.lock().is_ok_and(|state| state.loading)
    }

    pub fn is_exited(&self) -> bool {
        self.pipe.is_closed() || !self.process.borrow_mut().is_running()
    }

    pub fn take_load_failure(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|mut state| std::mem::take(&mut state.failed))
    }

    pub fn show(&self, bounds: Bounds) -> Result<(), String> {
        if self.shown.get() == Some(bounds) {
            return Ok(());
        }
        let (left, top, width, height) = bounds;
        self.restore()?;
        self.set_bounds(json!({"left": left, "top": top, "width": width, "height": height}))?;
        self.set_bounds(json!({"windowState": "fullscreen"}))?;
        self.focus()?;
        self.shown.set(Some(bounds));
        Ok(())
    }

    pub fn focus(&self) -> Result<(), String> {
        if self.interactive {
            self.pipe.call(
                None,
                "Target.activateTarget",
                json!({"targetId": self.target}),
            )?;
        }
        Ok(())
    }

    pub fn hide(&self) -> Result<(), String> {
        self.restore()?;
        self.set_bounds(json!({"windowState": "minimized"}))?;
        self.shown.set(None);
        Ok(())
    }

    fn restore(&self) -> Result<(), String> {
        if self.window_state()? == "normal" {
            return Ok(());
        }
        self.set_bounds(json!({"windowState": "normal"}))?;
        let deadline = Instant::now() + WINDOW_TIMEOUT;
        while self.window_state()? != "normal" {
            if Instant::now() >= deadline {
                return Err(BROWSER_ERROR.to_owned());
            }
            thread::sleep(POLL_DELAY);
        }
        Ok(())
    }

    fn window_state(&self) -> Result<String, String> {
        self.pipe.call(
            None,
            "Browser.getWindowBounds",
            json!({"windowId": self.window_id}),
        )?["bounds"]["windowState"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| BROWSER_ERROR.to_owned())
    }

    fn set_bounds(&self, bounds: Value) -> Result<(), String> {
        self.pipe.call(
            None,
            "Browser.setWindowBounds",
            json!({"windowId": self.window_id, "bounds": bounds}),
        )?;
        Ok(())
    }
}

fn initial_page(pipe: &Pipe) -> Result<String, String> {
    let deadline = Instant::now() + WINDOW_TIMEOUT;
    loop {
        let targets = pipe.call(None, "Target.getTargets", json!({}))?;
        if let Some(target) = targets["targetInfos"]
            .as_array()
            .and_then(|targets| {
                targets
                    .iter()
                    .find(|info| info["type"] == "page" && info["url"] == "about:blank")
            })
            .and_then(|target| target["targetId"].as_str())
        {
            return Ok(target.to_owned());
        }
        if Instant::now() >= deadline {
            return Err(BROWSER_ERROR.to_owned());
        }
        thread::sleep(POLL_DELAY);
    }
}

struct Process {
    child: Child,
    pipe: Option<Pipe>,
}

impl Process {
    fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(pipe) = &self.pipe
            && !pipe.is_closed()
            && pipe.send(None, "Browser.close", json!({}), None).is_ok()
        {
            let deadline = Instant::now() + EXIT_TIMEOUT;
            while Instant::now() < deadline && self.is_running() {
                thread::sleep(POLL_DELAY);
            }
        }
        if self.is_running() {
            // Command::process_group assigned this child its own group.
            let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if let Some(pipe) = &self.pipe {
            pipe.close();
        }
    }
}

fn launch_process(
    home: &Path,
    options: &Options<'_>,
) -> Result<(Process, std::process::ChildStdin, std::process::ChildStdout), String> {
    let user_data = home.join("profile");
    let default = user_data.join("Default");
    fs::create_dir_all(&default).map_err(|_| PROFILE_ERROR.to_owned())?;
    // Keep browser prompts out of the source's rendered interface.
    fs::write(
        default.join("Preferences"),
        br#"{"translate":{"enabled":false},"credentials_enable_service":false}"#,
    )
    .map_err(|_| PROFILE_ERROR.to_owned())?;
    if let Some(certificate) = options.certificate_pem {
        trust_tunnel(home, certificate)?;
    }

    let (x, y, width, height) = options.bounds;
    // Chromium reads and writes its JSON protocol on inherited descriptors 3 and 4.
    // Redirect its usual stdin/stdout only after copying the two dedicated pipes.
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            r#"exec 3<&0 4>&1; exec /usr/bin/chromium "$@" </dev/null >/dev/null"#,
            "chromium",
        ])
        .args([
            "--remote-debugging-pipe",
            "--ozone-platform=x11",
            "--app=about:blank",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-sync",
        ])
        .arg(format!("--window-position={x},{y}"))
        .arg(format!("--window-size={width},{height}"))
        .arg(format!("--user-data-dir={}", user_data.display()))
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if std::env::var_os("XAUTHORITY").is_none()
        && let Some(original_home) = std::env::var_os("HOME")
    {
        let authority = Path::new(&original_home).join(".Xauthority");
        if authority.is_file() {
            command.env("XAUTHORITY", authority);
        }
    }
    if let Some(proxy) = options.proxy {
        command.arg(format!("--proxy-server=http://{proxy}")).args([
            "--proxy-bypass-list=<-loopback>",
            "--disable-quic",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        ]);
    }
    let mut process = Process {
        child: command.spawn().map_err(|_| BROWSER_ERROR.to_owned())?,
        pipe: None,
    };
    let input = process
        .child
        .stdin
        .take()
        .ok_or_else(|| BROWSER_ERROR.to_owned())?;
    let output = process
        .child
        .stdout
        .take()
        .ok_or_else(|| BROWSER_ERROR.to_owned())?;
    Ok((process, input, output))
}

fn trust_tunnel(home: &Path, certificate: &str) -> Result<(), String> {
    let install = || -> std::io::Result<()> {
        let database = home.join(".local/share/pki/nssdb");
        let legacy = home.join(".pki");
        fs::create_dir_all(&database)?;
        fs::create_dir(&legacy)?;
        // Chromium before M146 looks in .pki; both names remain within this home.
        symlink(&database, legacy.join("nssdb"))?;
        let certificate_path = home.join("tunnel.pem");
        fs::write(&certificate_path, certificate)?;
        let args = format!("sql:{}", database.display());
        let run = |options: &[&str], path: Option<&Path>| -> std::io::Result<()> {
            let mut certutil = Command::new("/usr/bin/certutil");
            certutil
                .args(["-d", &args])
                .args(options)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(path) = path {
                certutil.arg("-i").arg(path);
            }
            if certutil.status()?.success() {
                Ok(())
            } else {
                Err(std::io::Error::other(CERT_ERROR))
            }
        };
        run(&["-N", "--empty-password"], None)?;
        // P trusts the exact self-signed TLS peer in this view. It is not a CA trust entry.
        run(
            &["-A", "-t", "P,,", "-n", "Display Control local TLS peer"],
            Some(&certificate_path),
        )?;
        Ok(())
    };
    install().map_err(|_| CERT_ERROR.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_navigation_is_bound_to_https_host_and_port_and_rejects_credentials() {
        let policy = Navigation::Pinned(Url::parse("https://127.0.0.1:18443").unwrap().origin());
        assert!(policy.permits_document("https://127.0.0.1:18443/"));
        assert!(!policy.permits_document("https://127.0.0.1/"));
        assert!(!policy.permits_document("https://user@127.0.0.1:18443/"));
        assert!(!policy.permits_document("http://127.0.0.1:18443/"));
        assert!(!policy.permits_document("https://localhost:18443/"));
        assert!(!policy.permits_document("about:blank"));
        assert!(Navigation::Local.permits_document("about:blank"));
        assert!(!Navigation::Local.permits_document("https://example.test/"));
    }
}
