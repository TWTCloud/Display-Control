// SPDX-License-Identifier: AGPL-3.0-only

//! The Debian browser with a private profile and a local DevTools pipe.

use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, WaitIdStatus, kill_process_group, waitid,
};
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
const MAX_CLOSING_POPUPS: usize = 32;
const SYSTEM_PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
const DESKTOP_ENV: &[&str] = &[
    "DISPLAY",
    "XAUTHORITY",
    "XAUTHLOCALHOSTNAME",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_RUNTIME_DIR",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "TZ",
    "PULSE_SERVER",
    "PULSE_COOKIE",
    "PIPEWIRE_REMOTE",
    "PIPEWIRE_RUNTIME_DIR",
    "GDK_SCALE",
    "GDK_DPI_SCALE",
    "LIBGL_ALWAYS_SOFTWARE",
];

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
            Self::Local => blank_document(value),
            Self::Ordinary => {
                Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            }
            Self::Pinned(origin) => Url::parse(value).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.origin() == *origin
                    && url.username().is_empty()
                    && url.password().is_none()
            }),
        }
    }

    fn permits_request(&self, url: &str, resource_type: Option<&str>) -> bool {
        self.permits_document(url)
            || (matches!(self, Self::Local)
                && resource_type == Some("Image")
                && url.starts_with("data:image/"))
    }

    fn permits_commit(&self, url: &str, bootstrapping: bool) -> bool {
        matches!(self, Self::Ordinary)
            || self.permits_document(url)
            || (bootstrapping && blank_document(url))
    }
}

fn blank_document(url: &str) -> bool {
    matches!(url, "" | "about:blank")
}

#[derive(Default)]
struct PageState {
    target: String,
    session: String,
    frame: String,
    closing_popups: HashSet<String>,
    document_request: Option<String>,
    navigation: u64,
    loading: bool,
    /// The page asked for is not the one shown. Chromium loads its own error
    /// pages again, so only a new document settles this.
    failed: bool,
    server_error: bool,
}

impl PageState {
    fn begin_navigation(&mut self) -> u64 {
        self.navigation = self.navigation.wrapping_add(1);
        self.loading = true;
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
            Some("Target.targetDestroyed") => {
                if let Some(target) = params["targetId"].as_str() {
                    if target == self.target {
                        pipe.close();
                    } else {
                        self.closing_popups.remove(target);
                    }
                }
                return;
            }
            Some("Target.targetCrashed")
                if params["targetId"].as_str() == Some(self.target.as_str()) =>
            {
                pipe.close();
                return;
            }
            Some("Target.detachedFromTarget")
                if !self.session.is_empty()
                    && params["sessionId"].as_str() == Some(self.session.as_str()) =>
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
                if frame_matches
                    && params["url"]
                        .as_str()
                        .is_some_and(|url| !policy.permits_commit(url, self.navigation == 0)) =>
            {
                pipe.require(Some(&self.session), "Page.stopLoading", json!({}));
            }
            Some("Page.frameNavigated") if params["frame"]["parentId"].is_null() => {
                let frame = &params["frame"];
                if let Some(id) = frame["id"].as_str() {
                    self.frame = id.to_owned();
                }
                if frame["unreachableUrl"].is_string() {
                    self.fail();
                } else if let Some(url) = frame["url"].as_str()
                    && !policy.permits_commit(url, self.navigation == 0)
                {
                    pipe.close();
                } else {
                    self.failed = false;
                }
            }
            Some("Network.requestWillBeSent") if frame_matches && params["type"] == "Document" => {
                self.document_request = params["requestId"].as_str().map(str::to_owned);
            }
            Some("Network.responseReceived") if frame_matches && params["type"] == "Document" => {
                self.server_error = params["response"]["status"]
                    .as_u64()
                    .is_some_and(|status| status >= 500);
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
                    let allowed = params["request"]["url"].as_str().is_some_and(|url| {
                        policy.permits_request(url, params["resourceType"].as_str())
                    });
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

    fn close_popup(&mut self, pipe: &Pipe, info: &Value) {
        let Some(target) = info["targetId"].as_str() else {
            return;
        };
        if info["type"] != "page" || target == self.target || self.closing_popups.contains(target) {
            return;
        }
        if self.closing_popups.len() >= MAX_CLOSING_POPUPS {
            pipe.close();
            return;
        }
        self.closing_popups.insert(target.to_owned());
        let manager = pipe.clone();
        let popup = target.to_owned();
        let closed = move |result: Response| {
            if result.is_ok_and(|response| response["success"] == true) {
                return;
            }
            // A popup may close itself before Chromium processes our command.
            // Verify that the exact target is gone after an unsuccessful reply.
            let controller = manager.clone();
            let checked = move |result: Response| {
                if !result.is_ok_and(|targets| target_absent(&targets, &popup)) {
                    controller.close();
                }
            };
            if manager
                .send(
                    None,
                    "Target.getTargets",
                    json!({}),
                    Some(Box::new(checked)),
                )
                .is_err()
            {
                manager.close();
            }
        };
        if pipe
            .send(
                None,
                "Target.closeTarget",
                json!({"targetId": target}),
                Some(Box::new(closed)),
            )
            .is_err()
        {
            pipe.close();
        }
    }
}

fn target_absent(targets: &Value, id: &str) -> bool {
    targets["targetInfos"].as_array().is_some_and(|targets| {
        targets.iter().all(|target| {
            target["targetId"]
                .as_str()
                .is_some_and(|target| target != id)
        })
    })
}

pub(super) struct Chromium {
    // Drop the browser before removing its private user-data and NSS directories.
    process: Process,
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
            .prefix("twt-cast-chromium-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .map_err(|_| PROFILE_ERROR.to_owned())?;
        let bootstrap = options
            .local
            .then(|| create_bootstrap(profile.path()))
            .transpose()?;
        let (mut process, input, output) =
            launch_process(profile.path(), &options, bootstrap.as_ref())?;
        let state = Arc::new(Mutex::new(PageState::default()));
        let events = Arc::clone(&state);
        let event_policy = Arc::clone(&policy);
        let pipe = Pipe::open(input, output, move |pipe, message| {
            if let Ok(mut page) = events.lock() {
                page.handle(&event_policy, pipe, &message);
            }
        })?;
        process.pipe = Some(pipe.clone());
        let target = match bootstrap.as_ref() {
            Some(url) => local_page(&pipe, url.as_str())?,
            None => create_page(&pipe, options.bounds)?,
        };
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
        if bootstrap.is_some() {
            leave_bootstrap(&pipe, &session)?;
        }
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
            process,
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
        self.pipe.is_closed() || !self.process.is_running()
    }

    pub fn has_failed(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.failed || (state.server_error && !self.interactive))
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

fn create_page(pipe: &Pipe, bounds: Bounds) -> Result<String, String> {
    let targets = pipe.call(None, "Target.getTargets", json!({}))?;
    if targets["targetInfos"]
        .as_array()
        .is_none_or(|targets| targets.iter().any(|target| target["type"] == "page"))
    {
        return Err(
            "Chromium a déjà ouvert une page avant l’initialisation du kiosque.".to_owned(),
        );
    }
    let (left, top, width, height) = bounds;
    pipe.call(
        None,
        "Target.createTarget",
        json!({"url": "about:blank", "newWindow": true,
               "left": left, "top": top, "width": width, "height": height}),
    )?["targetId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| BROWSER_ERROR.to_owned())
}

fn create_bootstrap(home: &Path) -> Result<Url, String> {
    let path = home.join("bootstrap.html");
    fs::write(&path, b"<!doctype html><meta charset=utf-8>")
        .map_err(|_| PROFILE_ERROR.to_owned())?;
    Url::from_file_path(path).map_err(|_| PROFILE_ERROR.to_owned())
}

fn local_page(pipe: &Pipe, bootstrap: &str) -> Result<String, String> {
    let deadline = Instant::now() + WINDOW_TIMEOUT;
    loop {
        let targets = pipe.call(None, "Target.getTargets", json!({}))?;
        let mut pages = targets["targetInfos"]
            .as_array()
            .ok_or_else(|| BROWSER_ERROR.to_owned())?
            .iter()
            .filter(|target| target["type"] == "page");
        if let Some(page) = pages.next() {
            let url = page["url"]
                .as_str()
                .ok_or_else(|| BROWSER_ERROR.to_owned())?;
            if pages.next().is_some() || !(url == bootstrap || blank_document(url)) {
                return Err(BROWSER_ERROR.to_owned());
            }
            if url == bootstrap {
                return page["targetId"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| BROWSER_ERROR.to_owned());
            }
        }
        if Instant::now() >= deadline {
            return Err(BROWSER_ERROR.to_owned());
        }
        thread::sleep(POLL_DELAY);
    }
}

fn leave_bootstrap(pipe: &Pipe, session: &str) -> Result<(), String> {
    let navigation = pipe.call(
        Some(session),
        "Page.navigate",
        json!({"url": "about:blank"}),
    )?;
    if navigation["errorText"].is_string() {
        return Err(BROWSER_ERROR.to_owned());
    }
    let deadline = Instant::now() + WINDOW_TIMEOUT;
    loop {
        let frame = pipe.call(Some(session), "Page.getFrameTree", json!({}))?;
        if frame["frameTree"]["frame"]["url"] == "about:blank" {
            return Ok(());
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
    fn is_running(&self) -> bool {
        matches!(self.exit_status(), Ok(None))
    }

    fn exit_status(&self) -> rustix::io::Result<Option<WaitIdStatus>> {
        let pid = Pid::from_child(&self.child);
        loop {
            match waitid(
                WaitId::Pid(pid),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            ) {
                Err(Errno::INTR) => {}
                result => return result,
            }
        }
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
        if let Some(pipe) = &self.pipe {
            pipe.close();
        }
        if let Ok(status) = self.exit_status() {
            // We are the only waiter. WNOWAIT leaves even a terminated leader
            // waitable and keeps its PID reserved through the group signal.
            let signal = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
            if signal.is_ok() || status.is_some() {
                let _ = self.child.wait();
                return;
            }
        }
        let _ = self.child.try_wait();
    }
}

fn launch_process(
    home: &Path,
    options: &Options<'_>,
    bootstrap: Option<&Url>,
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

    let mut profile_arg = OsString::from("--user-data-dir=");
    profile_arg.push(user_data);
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
            "--kiosk",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-sync",
        ])
        .arg(profile_arg)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(url) = bootstrap {
        // Pairing and status show only local HTML, without video or WebGL.
        // An app window avoids loading the separate tabbed browser interface.
        command.arg(format!("--app={url}")).arg("--disable-gpu");
    } else {
        command.arg("--no-startup-window");
    }
    desktop_environment(&mut command, home);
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

fn desktop_environment(command: &mut Command, home: &Path) {
    command
        .env_clear()
        .env("PATH", SYSTEM_PATH)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_STATE_HOME", home.join(".local/state"));
    for &name in DESKTOP_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some(original_home) = std::env::var_os("HOME") {
        let original_home = Path::new(&original_home);
        // Xlib normally searches the login home when XAUTHORITY is unset.
        let authority = original_home.join(".Xauthority");
        if std::env::var_os("XAUTHORITY").is_none()
            && authority.is_absolute()
            && authority.is_file()
        {
            command.env("XAUTHORITY", authority);
        }
        if std::env::var_os("PULSE_COOKIE").is_none() {
            // PulseAudio can need the session's cookie after HOME is isolated.
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| original_home.join(".config"));
            if let Some(cookie) = [
                config.join("pulse/cookie"),
                original_home.join(".pulse-cookie"),
            ]
            .into_iter()
            .find(|path| path.is_absolute() && path.is_file())
            {
                command.env("PULSE_COOKIE", cookie);
            }
        }
    }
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
        let mut database_arg = OsString::from("sql:");
        database_arg.push(database);
        let run = |options: &[&str], path: Option<&Path>| -> std::io::Result<()> {
            let mut certutil = Command::new("/usr/bin/certutil");
            certutil
                .arg("-d")
                .arg(&database_arg)
                .args(options)
                .env_clear()
                .env("PATH", SYSTEM_PATH)
                .env("HOME", home)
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
            &["-A", "-t", "P,,", "-n", "TWT Cast local TLS peer"],
            Some(&certificate_path),
        )?;
        Ok(())
    };
    install().map_err(|_| CERT_ERROR.to_owned())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn pinned_navigation_is_bound_to_https_host_and_port_and_rejects_credentials() {
        let origin = Url::parse("https://127.0.0.1:18443").unwrap().origin();
        let blob = "blob:https://127.0.0.1:18443/fixture";
        assert_eq!(Url::parse(blob).unwrap().origin(), origin);
        let policy = Navigation::Pinned(origin);
        assert!(policy.permits_document("https://127.0.0.1:18443/"));
        assert!(!policy.permits_document("https://127.0.0.1/"));
        assert!(!policy.permits_document("https://user@127.0.0.1:18443/"));
        assert!(!policy.permits_document("http://127.0.0.1:18443/"));
        assert!(!policy.permits_document("https://localhost:18443/"));
        assert!(!policy.permits_document(blob));
        assert!(!policy.permits_document("about:blank"));
        assert!(policy.permits_commit("about:blank", true));
        assert!(!policy.permits_commit("about:blank", false));
        assert!(policy.permits_commit("", true));
        assert!(!policy.permits_commit("", false));
        assert!(Navigation::Local.permits_document("about:blank"));
        assert!(!Navigation::Local.permits_document("https://example.test/"));
    }

    #[test]
    fn a_failure_lasts_until_another_document_is_shown() {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pipe = Pipe::open(
            child.stdin.take().unwrap(),
            child.stdout.take().unwrap(),
            |_, _| {},
        )
        .unwrap();
        let mut page = PageState {
            session: "session".to_owned(),
            frame: "frame".to_owned(),
            ..PageState::default()
        };
        let receive = |page: &mut PageState, method: &str, params: Value| {
            let message = json!({"sessionId": "session", "method": method, "params": params});
            page.handle(&Navigation::Ordinary, &pipe, &message);
        };
        let shown = |url: &str| json!({"frame": {"id": "frame", "url": url}});
        let answered = |status: u16| json!({"frameId": "frame", "type": "Document", "response": {"status": status}});

        page.begin_navigation();
        receive(
            &mut page,
            "Page.frameNavigated",
            json!({"frame": {"id": "frame", "url": "chrome-error://chromewebdata/",
                "unreachableUrl": "https://menu.example.test/"}}),
        );
        assert!(page.failed);
        page.begin_navigation();
        assert!(page.failed);

        receive(&mut page, "Network.responseReceived", answered(200));
        receive(
            &mut page,
            "Page.frameNavigated",
            shown("https://menu.example.test/"),
        );
        assert!(!page.failed && !page.server_error);

        receive(&mut page, "Network.responseReceived", answered(502));
        assert!(page.server_error);
        receive(&mut page, "Network.responseReceived", answered(200));
        assert!(!page.server_error);

        pipe.close();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn local_data_images_are_limited_to_image_requests() {
        let image = "data:image/svg+xml;base64,fixture";
        let policy = Navigation::Local;
        assert!(policy.permits_request(image, Some("Image")));
        assert!(!policy.permits_request(image, Some("Document")));
        assert!(!policy.permits_request(image, None));
        assert!(!policy.permits_request("data:text/html,fixture", Some("Image")));
        assert!(!Navigation::Ordinary.permits_request(image, Some("Image")));
    }

    #[test]
    fn a_failed_popup_close_is_harmless_only_when_the_target_is_gone() {
        assert!(target_absent(
            &json!({"targetInfos": [{"targetId": "main"}]}),
            "popup"
        ));
        assert!(!target_absent(
            &json!({"targetInfos": [{"targetId": "popup"}]}),
            "popup"
        ));
        assert!(!target_absent(&json!({}), "popup"));
    }

    #[test]
    fn the_browser_environment_uses_the_private_home_and_drops_service_secrets() {
        let mut browser = Command::new("/usr/bin/chromium");
        browser.env("AUTH_OIDC_CLIENT_SECRET", "fixture");
        browser.env("LD_PRELOAD", "/fixture");
        desktop_environment(&mut browser, Path::new("/tmp/chromium-fixture"));
        let variables = browser
            .get_envs()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert!(!variables.contains_key(OsStr::new("AUTH_OIDC_CLIENT_SECRET")));
        assert!(!variables.contains_key(OsStr::new("LD_PRELOAD")));
        assert_eq!(variables[OsStr::new("PATH")], Some(OsStr::new(SYSTEM_PATH)));
        assert_eq!(
            variables[OsStr::new("HOME")],
            Some(OsStr::new("/tmp/chromium-fixture"))
        );
    }

    #[test]
    fn a_browser_group_is_cleaned_even_after_its_leader_has_exited() {
        let child = Command::new("/bin/sh")
            .args(["-c", "sleep 30 & printf 'ready\\n'"])
            .env_clear()
            .env("PATH", SYSTEM_PATH)
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut process = Process { child, pipe: None };
        let mut stdout = BufReader::new(process.child.stdout.take().unwrap());
        let (sender, received) = mpsc::channel();
        thread::spawn(move || {
            for _ in 0..2 {
                let mut line = String::new();
                let result = stdout.read_line(&mut line).map(|_| line);
                if sender.send(result).is_err() {
                    return;
                }
            }
        });
        let timeout = Duration::from_secs(3);
        assert_eq!(received.recv_timeout(timeout).unwrap().unwrap(), "ready\n");
        let deadline = Instant::now() + timeout;
        while process.is_running() && Instant::now() < deadline {
            thread::sleep(POLL_DELAY);
        }
        assert!(matches!(process.exit_status(), Ok(Some(_))));
        assert!(matches!(
            received.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        drop(process);
        assert_eq!(received.recv_timeout(timeout).unwrap().unwrap(), "");
    }
}
