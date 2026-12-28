// SPDX-License-Identifier: AGPL-3.0-only

//! The React console, served under `/app/`. `TWT_CAST_CONSOLE_APP=0` keeps the former pages.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing::get};
use serde::Deserialize;
use serde_json::{Value, json};

use super::access::{View, blocking};
use super::account;
use super::account_sessions;
use super::dashboard::{Arrival, Displays, Notice};
use super::reader_claim;
use super::saved_pages;
use super::schedules;
use super::session::secure_response;
use super::{App, WebError};

const CONTENT_POLICY: &str = "default-src 'none'; style-src 'self'; img-src 'self' data:; \
    font-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'; \
    script-src 'self'; connect-src 'self'";

/// The result of `npm run build`: a page, and files whose names change with their content.
pub(super) struct Console {
    page: &'static [u8],
    assets: &'static [(&'static str, &'static str, &'static [u8])],
}

static EMBEDDED: Option<Console> = include!(concat!(env!("OUT_DIR"), "/console.rs"));

pub(super) fn embedded() -> Option<&'static Console> {
    if EMBEDDED.is_none() {
        eprintln!("This build does not contain the console: the former pages are served.");
    }
    EMBEDDED.as_ref()
}

pub(super) fn router(console: &'static Console) -> Router<Arc<App>> {
    let page = get(move |State(app), headers| page(console, app, headers));
    Router::new()
        .route("/app", page.clone())
        .route("/app/", page)
        .route(
            "/app/assets/{name}",
            get(move |State(app), headers, Path(name)| asset(console, app, headers, name)),
        )
        .route("/app/api/state", get(state))
        .merge(account_sessions::router())
        .merge(saved_pages::router())
        .merge(schedules::router())
}

async fn page(
    console: &'static Console,
    app: Arc<App>,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    if view.principal(&app).await?.is_none() {
        return view.redirect(&app, StatusCode::FOUND, "/login");
    }
    let mut response = (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        console.page,
    )
        .into_response();
    secure_response(&mut response, None)?;
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_POLICY),
    );
    view.session.apply(&app, &mut response)?;
    Ok(response)
}

/// Served without a session and without a cookie: the code is public and shared caches may keep it.
async fn asset(
    console: &'static Console,
    app: Arc<App>,
    headers: HeaderMap,
    name: String,
) -> Result<Response, WebError> {
    let Some((_, kind, data)) = console.assets.iter().find(|(file, ..)| *file == name) else {
        return View::new(&app, &headers)?.error(&app, StatusCode::NOT_FOUND, None);
    };
    let mut response = (
        [
            (header::CONTENT_TYPE, *kind),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        *data,
    )
        .into_response();
    secure_response(&mut response, None)?;
    Ok(response)
}

#[derive(Deserialize)]
struct StateQuery {
    /// Set by the periodic reads, which must not keep an unattended session open.
    #[serde(default)]
    background: bool,
}

/// What every page of the console needs. Read by `console/src/api/etat.ts`.
async fn state(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(query): Query<StateQuery>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?.answering_json();
    view.session.background = query.background;
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::FOUND, "/login");
    };
    let worker = Arc::clone(&app);
    // The schedule stays out of reach of an API token.
    let with_pages = view.session.api_token.is_none();
    let (user, displays, pages) = blocking(move || {
        let user = worker
            .accounts
            .user(&principal.account)
            .map_err(WebError::internal)?;
        let displays = Displays::load(&worker, &principal.workspace_id)?;
        let pages = with_pages
            .then(|| saved_pages::describe(&worker, &principal.workspace_id))
            .transpose()?;
        Ok((user, displays, pages))
    })
    .await?;
    // An API token drives the displays, and learns nothing of the account, not even its address.
    let user = user.filter(|_| view.session.api_token.is_none());
    let email = user.as_ref().map(|user| user.email.clone());
    let account = match user.filter(|_| app.shared_password.is_none()) {
        Some(user) => Some(account::describe(&app, &view, user).await?),
        None => None,
    };
    let discovery = app.discovery.as_ref().filter(|_| displays.lan);
    let discovered: Option<Vec<_>> = discovery.map(|service| {
        let found = service.snapshot();
        let rows = found.iter().map(|display| {
            json!({
                "service": display.key,
                "label": display.label(),
                "agent_url": display.agent_url,
                "paired": display.paired,
            })
        });
        rows.collect()
    });
    // Left for the next page, as on the dashboard. A background read leaves them there.
    let (message, scanned) = if query.background {
        (None, Value::Null)
    } else {
        let player = reader_claim::take_pending(&mut view.session);
        let display = Arrival::take(&mut view.session).describe(displays.lan);
        (
            Notice::take(&mut view.session).map(|notice| notice.text),
            player.unwrap_or(display),
        )
    };
    let (cards, quota) = displays.describe(&app, view.locale());
    let body = json!({
        "csrf": view.session.csrf()?,
        "language": view.text("fr", "en"),
        "version": crate::APPLICATION_VERSION,
        "source_url": crate::APPLICATION_SOURCE_URL,
        "accounts": app.shared_password.is_none(),
        "email": email.filter(|email| !email.is_empty()),
        "account": account,
        "controller": {
            "url": app.local_url,
            "fingerprint": app.local_fingerprint,
            "remote_url": app.remote.public_url,
            "public": !app.public_url.is_empty(),
            "reader_url": app.reader.as_ref().map(|reader| reader.origin.as_str()),
        },
        "features": {
            "reader": app.reader.is_some(),
            "relay": app.relay.is_some(),
            "local_pairing": displays.lan,
        },
        "message": message,
        "scanned": scanned,
        "displays": cards,
        "saved_pages": pages,
        "quota": quota,
        "discovered": discovered,
        "relay": displays.relay.as_ref().map(|relay| relay.describe(view.locale())),
    });
    view.json(&app, StatusCode::OK, body)
}

#[cfg(test)]
mod tests {
    mod account_sessions;
    mod api_tokens;
    mod saved_pages;
    mod schedules;

    use std::collections::HashMap;
    use std::net::SocketAddr;

    use axum::body::{Body, to_bytes};
    use axum::extract::ConnectInfo;
    use axum::http::{Request, header::HeaderName};
    use futures_util::future::join_all;
    use serde_json::Value;
    use tempfile::{TempDir, tempdir};
    use tower::ServiceExt;

    use super::super::reader::ReaderSettings;
    use super::super::session::Session;
    use super::super::{epoch_seconds, routes, runtime::test_app};
    use super::*;
    use crate::APPLICATION_VERSION;
    use crate::auth::email_accounts::EmailAccounts;
    use crate::auth::factors::totp_code;
    use crate::discovery::{DiscoveredDisplay, DisplayDiscovery};
    use crate::entitlements::{self, Mode};
    use crate::mail::{MailDispatcher, parse_smtp_config};
    use crate::reader::service::ReaderPost;
    use crate::relay::catalogue::announce_catalogue;
    use crate::relay::front::RelayFront;
    use crate::relay::policy::{ControlPorts, parse_resource};
    use crate::relay::service::{Attachment, RelayService};
    use crate::remote::hub::{Link, Outbox, RemoteHub};
    use crate::remote::protocol::Hello;
    use crate::remote::store::RemoteStore;
    use crate::schedule::{Days, Slot};
    use crate::storage::schedules::{Screen, SlotContent};
    use crate::storage::sessions::SHARED_PASSWORD_ACCOUNT;
    use crate::storage::{DATABASE_NAME, connect};

    const PAGE: &str = "<!doctype html><title>Fixture console</title>";
    const SCRIPT: &str = "/app/assets/index-Ab3_d-9Z.js";
    const ADMIN: &str = "display.example.com";
    const CSRF: &str = "fixture-csrf";
    const PASSWORD: &str = "fixture-account-password";
    const JSON: (HeaderName, &str) = (header::ACCEPT, "application/json");
    static CONSOLE: Console = Console {
        page: PAGE.as_bytes(),
        assets: &[(
            "index-Ab3_d-9Z.js",
            "text/javascript; charset=utf-8",
            b"start()",
        )],
    };

    struct Bench {
        app: Arc<App>,
        cookie: String,
        _directory: TempDir,
    }

    struct Reply {
        status: u16,
        headers: HeaderMap,
        body: String,
    }

    impl Reply {
        fn header(&self, name: HeaderName) -> &str {
            self.headers
                .get(&name)
                .map_or("", |value| value.to_str().unwrap())
        }

        fn json(&self) -> Value {
            assert_eq!(self.header(header::CONTENT_TYPE), "application/json");
            assert_eq!(self.header(header::CACHE_CONTROL), "no-store");
            serde_json::from_str(&self.body).unwrap()
        }
    }

    impl Bench {
        fn new(enabled: bool) -> Self {
            Self::with(enabled, |_| SHARED_PASSWORD_ACCOUNT.to_owned())
        }

        fn with(enabled: bool, prepare: impl FnOnce(&mut App) -> String) -> Self {
            let directory = tempdir().unwrap();
            let mut app = test_app(directory.path());
            app.console = enabled.then_some(&CONSOLE);
            let account = prepare(&mut app);
            let sid = app
                .sessions
                .create_session(&account, 3_600, epoch_seconds())
                .unwrap();
            let mut session = Session::default();
            session.open(sid);
            session.insert("csrf", json!(CSRF));
            let mut signed = Response::new(Body::empty());
            session.apply(&app, &mut signed).ok().unwrap();
            let cookie = signed.headers()[header::SET_COOKIE].to_str().unwrap();
            Self {
                cookie: cookie.split(';').next().unwrap().to_owned(),
                app: Arc::new(app),
                _directory: directory,
            }
        }

        async fn send(
            &self,
            host: &str,
            path: &str,
            form: Option<&str>,
            headers: &[(HeaderName, &str)],
        ) -> Reply {
            let mut request = Request::builder()
                .uri(path)
                .method(if form.is_some() { "POST" } else { "GET" })
                .header(header::HOST, host);
            if form.is_some() {
                request = request.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            }
            for (name, value) in headers {
                request = request.header(name, *value);
            }
            let mut request = request
                .body(Body::from(form.unwrap_or_default().to_owned()))
                .unwrap();
            let peer = SocketAddr::from(([192, 0, 2, 20], 50_000));
            request.extensions_mut().insert(ConnectInfo(peer));
            let response = routes(Arc::clone(&self.app))
                .oneshot(request)
                .await
                .unwrap();
            let (parts, body) = response.into_parts();
            Reply {
                status: parts.status.as_u16(),
                headers: parts.headers,
                body: String::from_utf8(to_bytes(body, 1 << 20).await.unwrap().to_vec()).unwrap(),
            }
        }

        fn session(&self) -> (HeaderName, &str) {
            (header::COOKIE, &self.cookie)
        }

        async fn get(&self, path: &str, headers: &[(HeaderName, &str)]) -> Reply {
            self.send(ADMIN, path, None, headers).await
        }

        async fn post(&self, path: &str, form: &str, headers: &[(HeaderName, &str)]) -> Reply {
            self.send(ADMIN, path, Some(form), headers).await
        }

        fn database(&self) -> rusqlite::Connection {
            connect(
                &self.app.directory.join(DATABASE_NAME),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
            )
            .unwrap()
        }

        /// The code of a remote agent that is waiting for it, and what keeps the agent connected.
        fn waiting_agent(&self) -> (String, Outbox) {
            let (link, mut outbox) = Link::new();
            let hello = Hello {
                agent_id: "fixture".into(),
                hostname: "vitrine".into(),
                outputs: vec!["HDMI-1".into()],
                screen_tokens: Default::default(),
                enrolment_token: String::new(),
            };
            let now = epoch_seconds() - 120;
            let remote = &self.app.remote;
            remote
                .accept_v1(link, "198.51.100.24".into(), hello, now)
                .ok()
                .unwrap();
            let code = std::iter::from_fn(|| outbox.frames.try_recv().ok())
                .map(|frame| serde_json::from_str::<Value>(&frame).unwrap())
                .find(|message| message["type"] == "code")
                .unwrap()["code"]
                .as_str()
                .unwrap()
                .to_owned();
            (code, outbox)
        }

        /// The code of a web player that is waiting for it.
        fn waiting_player(&self) -> String {
            let service = &self.app.reader.as_ref().unwrap().hub.service;
            let request = ReaderPost {
                cookie: "",
                csrf_token: "",
                origin: "https://reader.example.com",
                content_type: "application/json",
                ip: "203.0.113.41",
                user_agent: "fixture Firefox/1",
                now: epoch_seconds(),
            };
            let waiting = service.pairing(request).ok().unwrap();
            waiting.payload["code"].as_str().unwrap().to_owned()
        }

        /// A remote display, whose update channel can change without reaching it.
        fn add_remote_display(&self) {
            let workspace = self.app.accounts.origin_workspace().unwrap();
            self.database()
                .execute(
                    "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                        state,workspace_id,transport,revision)
                     VALUES ('hall','','','hall','Hall','ticket-hall','paired',?,'remote',1)",
                    [workspace],
                )
                .unwrap();
        }
    }

    fn with_account(app: &mut App) -> String {
        app.shared_password = None;
        let hash = crate::auth::password::hash_password(PASSWORD).unwrap();
        connect(
            &app.directory.join(DATABASE_NAME),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO workspaces (id, created_at) VALUES ('fixture',1);
             INSERT INTO users (id,email,password_hash,created_at,workspace_id)
             VALUES ('owner','owner@example.com','{hash}',1,'fixture');"
        ))
        .unwrap();
        "owner".to_owned()
    }

    fn with_signup(app: &mut App) -> String {
        let account = with_account(app);
        app.signup_enabled = true;
        let mailer = MailDispatcher::new(
            parse_smtp_config(&HashMap::from([
                (
                    "DISPLAY_SMTP_HOST".to_owned(),
                    "smtp.example.com".to_owned(),
                ),
                (
                    "DISPLAY_MAIL_FROM".to_owned(),
                    "console@example.com".to_owned(),
                ),
            ]))
            .unwrap()
            .unwrap(),
        )
        .unwrap();
        app.email_accounts = Some(Arc::new(
            EmailAccounts::new(
                app.directory.join(DATABASE_NAME),
                &format!("https://{ADMIN}"),
                Arc::new(mailer),
                app.secrets.session_key(),
            )
            .unwrap(),
        ));
        account
    }

    fn with_relay(app: &mut App) -> String {
        let ports = ControlPorts::new();
        let secret = [19; 32];
        let path = app.directory.join(DATABASE_NAME);
        app.relay = Some(Arc::new(RelayFront::new(
            RelayService::new(path, secret, ports.clone()),
            secret,
            "relay.example.test".into(),
            ports,
            Vec::new(),
            HeaderName::from_static("x-forwarded-for"),
        )));
        SHARED_PASSWORD_ACCOUNT.to_owned()
    }

    fn with_reader(app: &mut App) -> String {
        let reader =
            ReaderSettings::between("https://reader.example.com", &format!("https://{ADMIN}"));
        app.reader = Some(
            reader
                .create(
                    app.directory.join(DATABASE_NAME),
                    app.secrets.session_key(),
                    &app.local_url,
                    &app.local_addresses,
                    crate::entitlements::Settings::from_environment().unwrap(),
                    Arc::clone(&app.remote),
                )
                .ok()
                .unwrap(),
        );
        SHARED_PASSWORD_ACCOUNT.to_owned()
    }

    fn with_discovery(app: &mut App) -> String {
        let display = |host: &str, paired| DiscoveredDisplay {
            key: format!("{host}._display-control._tcp.local."),
            agent_url: "https://127.0.0.1:1".into(),
            fingerprint: "ab".repeat(32),
            display_id: "HDMI-1".into(),
            host_name: host.into(),
            paired,
        };
        app.discovery = Some(DisplayDiscovery::fixture(vec![
            display("hall", false),
            display("salle", true),
        ]));
        with_reader(app)
    }

    #[tokio::test]
    async fn a_disabled_console_changes_nothing() {
        let bench = Bench::new(false);
        bench.add_remote_display();
        let session = bench.session();
        let unknown = bench.get("/unknown", std::slice::from_ref(&session)).await;
        assert_eq!(unknown.status, 404);
        for path in ["/app", "/app/", SCRIPT, "/app/api/state"] {
            for headers in [vec![], vec![session.clone()], vec![session.clone(), JSON]] {
                let reply = bench.get(path, &headers).await;
                assert_eq!(reply.status, 404, "{path}");
                assert!(reply.body.contains("Page introuvable"), "{path}");
                assert!(!reply.body.contains(PAGE), "{path}");
            }
        }
        let dashboard = bench.get("/", &[session.clone(), JSON]).await;
        assert_eq!(dashboard.status, 200);
        assert!(!dashboard.body.contains("/app/"));

        let anonymous = bench.post("/displays/hall/refresh", "", &[JSON]).await;
        assert_eq!(anonymous.status, 303);
        assert_eq!(anonymous.header(header::LOCATION), "/login");
        let expired = bench
            .post("/displays/hall/refresh", "", &[session.clone(), JSON])
            .await;
        assert_eq!(expired.status, 403);
        assert!(expired.body.contains("Session expirée"));
        let failed = bench
            .post(
                "/displays/other/refresh",
                &format!("csrf={CSRF}"),
                &[session.clone(), JSON],
            )
            .await;
        assert_eq!(failed.status, 404);
        assert!(failed.body.contains("Tableau de bord"));
        let saved = bench
            .post(
                "/displays/hall/update-channel",
                &format!("csrf={CSRF}&value=test"),
                &[session, JSON],
            )
            .await;
        assert_eq!(saved.status, 302);
        assert_eq!(saved.header(header::LOCATION), "/");

        let (code, _agent) = bench.waiting_agent();
        for (path, form, expected) in [
            ("/remote/tokens", String::new(), "DISPLAY_ENROLMENT_TOKEN="),
            (
                "/remote/claim",
                format!("&code={code}"),
                "Ordinateur : vitrine",
            ),
        ] {
            let form = format!("csrf={CSRF}{form}");
            let page = bench.post(path, &form, &[bench.session(), JSON]).await;
            assert_eq!(page.status, 200, "{path}");
            assert!(page.body.contains(expected), "{path}");
        }
    }

    #[tokio::test]
    async fn a_wrong_method_or_a_failure_has_a_page_to_come_back_from() {
        for enabled in [false, true] {
            let bench = Bench::new(enabled);
            let wrong_method = bench.get("/pair", &[]).await;
            bench
                .database()
                .execute_batch("DROP TABLE auth_sessions;")
                .unwrap();
            let failure = bench.get("/", &[bench.session()]).await;
            for (reply, status, heading) in [
                (&wrong_method, 405, "Page introuvable"),
                (&failure, 500, "Une erreur est survenue"),
            ] {
                assert_eq!(reply.status, status);
                assert!(reply.body.contains(heading), "{status}");
                assert!(reply.body.contains("Retour au contrôleur"), "{status}");
                assert!(reply.body.contains("<html lang=\"fr\""), "{status}");
                assert_eq!(reply.header(header::CACHE_CONTROL), "no-store");
                assert!(reply.headers.contains_key(header::CONTENT_SECURITY_POLICY));
            }
            assert_eq!(wrong_method.header(header::ALLOW), "POST");
        }
    }

    #[tokio::test]
    async fn a_wrong_method_or_a_failure_answers_the_console_in_json() {
        let bench = Bench::new(true);
        let headers = [bench.session(), JSON];
        let wrong_method = bench.get("/pair", &headers).await;
        assert_eq!(wrong_method.status, 405);
        assert_eq!(wrong_method.json()["error"], "not_found");
        bench
            .database()
            .execute_batch("DROP TABLE displays;")
            .unwrap();
        let failure = bench.get("/app/api/state", &headers).await;
        assert_eq!(failure.status, 500);
        assert_eq!(failure.json()["error"], "internal_error");
    }

    #[tokio::test]
    async fn machines_and_the_reader_host_keep_their_bare_errors() {
        let bench = Bench::with(true, with_reader);
        let health = bench.post("/v1/health", "", &[]).await;
        assert_eq!((health.status, health.body.as_str()), (405, ""));
        for path in ["/pairing/success/unknown", "/v2/reader/session"] {
            let reader = bench.send("reader.example.com", path, Some(""), &[]).await;
            assert_eq!((reader.status, reader.body.as_str()), (405, ""), "{path}");
        }
    }

    #[tokio::test]
    async fn the_page_and_its_state_require_a_session() {
        let bench = Bench::new(true);
        let unknown = (header::COOKIE, "__Host-session=unknown");
        for headers in [vec![], vec![unknown]] {
            for path in ["/app", "/app/"] {
                let reply = bench.get(path, &headers).await;
                assert_eq!(reply.status, 302, "{path}");
                assert_eq!(reply.header(header::LOCATION), "/login");
                assert!(!reply.body.contains(PAGE));
            }
            let state = bench.get("/app/api/state", &headers).await;
            assert_eq!(state.status, 401);
            assert_eq!(state.json()["error"], "login_required");
        }
        for path in ["/app", "/app/"] {
            let reply = bench.get(path, &[bench.session()]).await;
            assert_eq!((reply.status, reply.body.as_str()), (200, PAGE), "{path}");
        }
        assert_eq!(
            bench.get("/app/unknown", &[bench.session()]).await.status,
            404
        );
    }

    #[tokio::test]
    async fn the_former_pages_lead_to_the_console() {
        let bench = Bench::with(true, |app| {
            with_reader(app);
            with_account(app)
        });
        for (path, place) in [
            ("/", "/app/"),
            ("/account", "/app/#/compte"),
            ("/claim", "/app/"),
            ("/claim?replace=hall", "/app/"),
        ] {
            let reply = bench.get(path, &[bench.session()]).await;
            assert_eq!(
                (reply.status, reply.header(header::LOCATION)),
                (302, place),
                "{path}"
            );
        }
        for path in ["/", "/account"] {
            let reply = bench.get(path, &[]).await;
            assert_eq!(reply.header(header::LOCATION), "/login", "{path}");
        }
        // Without a session, the page reads the code of the QR code and keeps it for later.
        assert_eq!(bench.get("/claim", &[]).await.status, 200);
    }

    #[tokio::test]
    async fn the_page_has_its_own_content_policy() {
        let bench = Bench::new(true);
        let reply = bench.get("/app/", &[bench.session()]).await;
        assert_eq!(
            reply.header(header::CONTENT_SECURITY_POLICY),
            "default-src 'none'; style-src 'self'; img-src 'self' data:; font-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'; script-src 'self'; connect-src 'self'"
        );
        assert_eq!(
            reply.header(header::CONTENT_TYPE),
            "text/html; charset=utf-8"
        );
        assert_eq!(reply.header(header::CACHE_CONTROL), "no-store");
        assert_eq!(reply.header(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
        assert_eq!(reply.header(header::X_FRAME_OPTIONS), "DENY");
    }

    #[tokio::test]
    async fn assets_are_cached_and_never_carry_a_cookie() {
        let bench = Bench::new(true);
        for headers in [vec![], vec![bench.session()]] {
            let reply = bench.get(SCRIPT, &headers).await;
            assert_eq!((reply.status, reply.body.as_str()), (200, "start()"));
            assert_eq!(
                reply.header(header::CACHE_CONTROL),
                "public, max-age=31536000, immutable"
            );
            assert_eq!(
                reply.header(header::CONTENT_TYPE),
                "text/javascript; charset=utf-8"
            );
            assert_eq!(reply.header(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
            assert!(!reply.headers.contains_key(header::SET_COOKIE));
            assert!(!reply.headers.contains_key(header::VARY));
        }
        for path in [
            "/app/assets/",
            "/app/assets/index-old.js",
            "/app/assets/..%2Findex.html",
        ] {
            let reply = bench.get(path, &[]).await;
            assert_eq!(reply.status, 404, "{path}");
            assert_eq!(reply.header(header::CACHE_CONTROL), "no-store", "{path}");
        }
    }

    #[tokio::test]
    async fn the_reader_host_never_serves_the_console() {
        let bench = Bench::with(true, with_reader);
        for path in ["/app", "/app/", SCRIPT, "/app/api/state"] {
            for host in ["reader.example.com", "other.example.com"] {
                let reply = bench.send(host, path, None, &[bench.session()]).await;
                assert_eq!((reply.status, reply.body.as_str()), (404, ""), "{path}");
            }
            assert_eq!(bench.get(path, &[bench.session()]).await.status, 200);
        }
        let state = bench.get("/app/api/state", &[bench.session()]).await.json();
        assert_eq!(state["features"]["reader"], true);
        assert_eq!(
            state["controller"]["reader_url"],
            "https://reader.example.com"
        );
    }

    #[tokio::test]
    async fn the_state_describes_the_controller_and_the_account() {
        let bench = Bench::new(true);
        let reply = bench
            .get(
                "/app/api/state",
                &[bench.session(), (header::ACCEPT_LANGUAGE, "en-GB")],
            )
            .await;
        assert_eq!(reply.status, 200);
        assert!(
            !reply
                .headers
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        );
        assert_eq!(
            reply.json(),
            json!({
                "csrf": CSRF,
                "language": "en",
                "version": crate::APPLICATION_VERSION,
                "source_url": crate::APPLICATION_SOURCE_URL,
                "accounts": false,
                "email": null,
                "controller": {
                    "url": "https://192.0.2.10:8780",
                    "fingerprint": "FIXTURE-FINGERPRINT",
                    "remote_url": "https://192.0.2.10:8780",
                    "public": false,
                    "reader_url": null,
                },
                "features": { "reader": false, "relay": false, "local_pairing": true },
                "message": null,
                "scanned": null,
                "displays": [],
                "saved_pages": [],
                "quota": { "caption": null, "notices": [] },
                "discovered": null,
                "account": null,
                "relay": null,
            })
        );

        let bench = Bench::with(true, |app| {
            app.shared_password = None;
            app.accounts
                .sync_admin("owner@example.com", "fixture-account-password", 1)
                .unwrap()
                .account_id
        });
        let state = bench.get("/app/api/state", &[bench.session()]).await.json();
        assert_eq!(state["language"], "fr");
        assert_eq!(state["accounts"], true);
        assert_eq!(state["email"], "owner@example.com");
        assert_eq!(
            state["account"],
            json!({
                "password_managed": false,
                "config_managed": true,
                "minimum_password_length": 12,
                "recovery": null,
                "identity": null,
                "require_local_proof": true,
                "can_submit_change": true,
                "can_start_totp": true,
                "api_tokens": [],
            })
        );
    }

    #[tokio::test]
    async fn the_state_lists_local_remote_and_web_displays_of_the_workspace() {
        let bench = Bench::with(true, with_reader);
        let workspace = bench.app.accounts.origin_workspace().unwrap();
        let seen = epoch_seconds() - 3 * 3_600;
        bench
            .database()
            .execute_batch(&format!(
                "INSERT INTO workspaces (id, created_at) VALUES ('other',1);
                 INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,state,
                    url,power,workspace_id,transport,revision,applied_revision,last_seen,
                    protocol_major,capabilities,restore_pending,update_channel)
                 VALUES
                  ('a','https://192.0.2.11:8765','','HDMI-1','A local','t-a','paired',
                   'https://menu.example.com/','on','{workspace}','lan',4,0,NULL,NULL,NULL,0,'test'),
                  ('b','','','DP-1','B remote','t-b','paired',
                   'https://relay.example.com/_relay/enter#secret','off','{workspace}','remote',4,3,{seen},
                   2,'[\"content.navigate\"]',0,'stable'),
                  ('c','','','web','C web','t-c','paired','','on','{workspace}','web',1,1,{seen},
                   2,'[]',1,'stable'),
                  ('z','','','DP-1','Other','t-z','paired','','on','other','remote',1,1,{seen},
                   1,NULL,0,'stable');"
            ))
            .unwrap();
        let reply = bench.get("/app/api/state", &[bench.session()]).await;
        assert!(!reply.body.contains("secret"));
        let displays = reply.json()["displays"].clone();
        assert_eq!(
            displays,
            json!([
                {
                    "id": "a", "label": "A local", "output": "HDMI-1", "transport": "lan",
                    "kind": "Écran du réseau local", "agent_url": "https://192.0.2.11:8765",
                    "status": { "code": "on", "label": "Allumé", "detail": "D’après la dernière commande" },
                    "link": "État relevé à la dernière commande. Le contrôleur ne surveille pas cet écran en continu.",
                    "render": null, "refresh_result": null,
                    "url": "https://menu.example.com/", "input_url": "https://menu.example.com/",
                    "restore_pending": false, "navigate": true, "refresh": true, "refresh_disabled": false,
                    "power": { "value": "off", "label": "Éteindre" }, "update_channel": "test",
                    "revoke": {
                        "question": "Dissocier « A local » ?",
                        "effect": "Pour le piloter ensuite, il faudra l’appairer avec le code affiché dessus.",
                    },
                },
                {
                    "id": "b", "label": "B remote", "output": "DP-1", "transport": "remote",
                    "kind": "Écran distant", "agent_url": "",
                    "status": { "code": "offline", "label": "Hors ligne", "detail": "Depuis 3 h, changement en attente" },
                    "link": "Hors ligne depuis 3 h",
                    "render": "Rendu du contenu non vérifié", "refresh_result": null,
                    "url": "Ressource relayée", "input_url": "",
                    "restore_pending": false, "navigate": true, "refresh": false, "refresh_disabled": true,
                    "power": null, "update_channel": "stable",
                    "revoke": {
                        "question": "Dissocier « B remote » ?",
                        "effect": "Pour le piloter ensuite, il faudra l’appairer avec le code affiché dessus.",
                    },
                },
                {
                    "id": "c", "label": "C web", "output": "web", "transport": "web",
                    "kind": "Lecteur web expérimental", "agent_url": "",
                    "status": { "code": "restore", "label": "À réassocier", "detail": "Après la restauration du contrôleur" },
                    "link": "Hors ligne", "render": null, "refresh_result": null,
                    "url": "", "input_url": "",
                    "restore_pending": true, "navigate": false, "refresh": false, "refresh_disabled": true,
                    "power": null, "update_channel": null,
                    "revoke": {
                        "question": "Dissocier « C web » ?",
                        "effect": "Pour le piloter ensuite, il faudra l’appairer avec le code affiché dessus.",
                    },
                },
            ])
        );
    }

    #[tokio::test]
    async fn each_display_action_answers_in_json() {
        let bench = Bench::with(true, with_reader);
        bench.add_remote_display();
        let workspace = bench.app.accounts.origin_workspace().unwrap();
        let token = bench.app.secrets.seal(b"fixture-token");
        bench
            .database()
            .execute(
                "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                    token,state,workspace_id,transport,revision,protocol_major,capabilities)
                 VALUES ('bar','https://127.0.0.1:1',?3,'HDMI-1','Bar','ticket-bar',?1,'paired',?2,'lan',1,
                         NULL,NULL),
                        ('tablet','','','web','Tablet','ticket-tablet',NULL,'paired',?2,'web',1,
                         2,'[\"content.navigate\"]')",
                rusqlite::params![token, workspace, "ab".repeat(32)],
            )
            .unwrap();
        let headers = [bench.session(), JSON];
        for (path, value, status, message, place) in [
            (
                "hall/url",
                "https://menu.example.com/",
                200,
                "Page envoyée à « Hall ». Cet écran est hors ligne : la commande sera appliquée à son retour.",
                "display:hall",
            ),
            (
                "hall/url",
                "https://user:secret@menu.example.com/",
                422,
                "Adresse non acceptée. L’adresse ne doit contenir ni identifiant ni mot de passe.",
                "display:hall",
            ),
            (
                "hall/power",
                "off",
                200,
                "Extinction demandée pour « Hall ». Cet écran est hors ligne : la commande sera appliquée à son retour.",
                "display:hall",
            ),
            (
                "hall/refresh",
                "",
                409,
                "Écran éteint. Allumez l’écran avant de lui envoyer cette commande.",
                "display:hall",
            ),
            (
                "hall/update-channel",
                "nightly",
                422,
                "Canal de mise à jour invalide. Choisissez Stable ou Test.",
                "display:hall",
            ),
            (
                "bar/power",
                "off",
                503,
                "Écran injoignable. Le contrôleur n’a pas pu joindre cet écran. Vérifiez qu’il est allumé et connecté au réseau.",
                "display:bar",
            ),
            (
                "tablet/url",
                "http://menu.example.com/",
                422,
                "Adresse non acceptée. Le contenu doit être servi en HTTPS.",
                "display:tablet",
            ),
            (
                "tablet/url",
                "https://menu.example.com/",
                200,
                "Page envoyée à « Tablet ». Cet écran est hors ligne : la commande sera appliquée à son retour.",
                "display:tablet",
            ),
            ("tablet/revoke", "", 200, "« Tablet » est dissocié.", ""),
            ("hall/revoke", "", 200, "« Hall » est dissocié.", ""),
        ] {
            let form = format!("csrf={CSRF}&value={value}");
            let reply = bench
                .post(&format!("/displays/{path}"), &form, &headers)
                .await;
            let body = reply.json();
            assert_eq!(
                (reply.status, &body["message"], &body["place"]),
                (status, &json!(message), &json!(place)),
                "{path} {value}"
            );
        }
        let state = bench.get("/app/api/state", &headers).await.json();
        assert_eq!(state["displays"].as_array().unwrap().len(), 1);
        assert_eq!(state["message"], Value::Null);
    }

    #[tokio::test]
    async fn discovered_displays_are_listed_and_paired_in_json() {
        let bench = Bench::with(true, with_discovery);
        let headers = [bench.session(), JSON];
        let state = bench.get("/app/api/state", &headers).await.json();
        assert_eq!(
            state["discovered"],
            json!([
                {
                    "service": "hall._display-control._tcp.local.", "label": "hall · HDMI-1",
                    "agent_url": "https://127.0.0.1:1", "paired": false,
                },
                {
                    "service": "salle._display-control._tcp.local.", "label": "salle · HDMI-1",
                    "agent_url": "https://127.0.0.1:1", "paired": true,
                },
            ])
        );
        for (host, code, status, error) in [
            ("hall", "123456", 422, "agent_address_refused"),
            ("hall", "12345", 422, "invalid_pairing_details"),
            ("salle", "123456", 409, "already_paired"),
            ("gone", "123456", 409, "discovered_display_expired"),
        ] {
            let service = format!("{host}._display-control._tcp.local.");
            let form = format!("csrf={CSRF}&service={service}&code={code}");
            let reply = bench.post("/pair/discovered", &form, &headers).await;
            let body = reply.json();
            assert_eq!(
                (reply.status, &body["error"], &body["place"]),
                (
                    status,
                    &json!(error),
                    &json!(format!("discovered:{service}"))
                )
            );
            assert!(!body["message"].as_str().unwrap().is_empty());
        }
        let expired = bench.post("/pair/discovered", "code=123456", &headers);
        assert_eq!(expired.await.json()["error"], "session_expired");
    }

    #[tokio::test]
    async fn a_remote_display_is_confirmed_in_json() {
        let bench = Bench::new(true);
        let headers = [bench.session(), JSON];
        let (code, _agent) = bench.waiting_agent();
        let form = format!("csrf={CSRF}&code={code}");

        let page = bench.post("/remote/claim", &form, &[bench.session()]).await;
        assert!(page.body.contains("Ordinateur : vitrine"));
        let facts = bench.post("/remote/claim", &form, &headers).await;
        assert_eq!(facts.status, 200);
        assert_eq!(
            facts.json(),
            json!({
                "computer": "vitrine", "output": "HDMI-1", "address": "198.51.100.24", "age": "2 min",
            })
        );

        for path in ["/remote/claim", "/remote/claim/confirm"] {
            let expired = bench.post(path, &format!("code={code}"), &headers).await;
            assert_eq!(expired.status, 403, "{path}");
            assert_eq!(expired.json()["error"], "session_expired", "{path}");
            let wrong = format!("csrf={CSRF}&code=22222222");
            let refused = bench.post(path, &wrong, &headers).await;
            assert_eq!(refused.status, 403, "{path}");
            assert_eq!(
                refused.json(),
                json!({
                    "error": "invalid_enrolment_code",
                    "message": "Code incorrect. Ce code d’écran est incorrect ou a expiré.",
                    "place": "remote",
                }),
                "{path}"
            );
        }

        let paired = bench.post("/remote/claim/confirm", &form, &headers).await;
        assert_eq!(paired.status, 200);
        let state = bench.get("/app/api/state", &headers).await.json();
        let display = &state["displays"][0];
        assert_eq!(
            paired.json(),
            json!({
                "message": "« vitrine · HDMI-1 » est appairé.",
                "place": format!("display:{}", display["id"].as_str().unwrap()),
            })
        );
        assert_eq!(state["message"], Value::Null);
    }

    #[tokio::test]
    async fn a_full_workspace_refuses_a_remote_display_in_json() {
        let bench = Bench::with(true, |app| {
            let mut settings = entitlements::Settings::from_environment().unwrap();
            settings.mode = Mode::Limits;
            let path = app.directory.join(DATABASE_NAME);
            let store = RemoteStore::new(path, app.local_url.clone(), settings);
            app.remote = Arc::new(RemoteHub::new(store, app.local_url.clone(), None));
            SHARED_PASSWORD_ACCOUNT.to_owned()
        });
        bench
            .database()
            .execute(
                "INSERT INTO workspace_plans (workspace_id,max_screens,source,updated_at)
                 VALUES (?,0,'manual',1)",
                [bench.app.accounts.origin_workspace().unwrap()],
            )
            .unwrap();
        let headers = [bench.session(), JSON];
        let state = bench.get("/app/api/state", &headers).await.json();
        assert_eq!(
            state["quota"]["notices"],
            json!([
                "Vous avez atteint votre limite d’écrans. Un nouvel écran serait refusé. Vous pouvez encore remplacer un écran existant."
            ])
        );
        let (code, _agent) = bench.waiting_agent();
        let form = format!("csrf={CSRF}&code={code}");
        let refused = bench.post("/remote/claim/confirm", &form, &headers).await;
        assert_eq!(refused.status, 403);
        assert_eq!(refused.json()["error"], "screen_limit_reached");
        assert_eq!(bench.app.limiter.retry_after("192.0.2.20", None), 0);
    }

    #[tokio::test]
    async fn an_enrolment_token_is_given_once_in_json() {
        let bench = Bench::new(true);
        let headers = [bench.session(), JSON];
        let form = format!("csrf={CSRF}");
        let page = bench
            .post("/remote/tokens", &form, &[bench.session()])
            .await;
        assert!(page.body.contains("DISPLAY_ENROLMENT_TOKEN="));
        let expired = bench.post("/remote/tokens", "", &headers).await;
        assert_eq!(expired.status, 403);
        assert_eq!(expired.json()["error"], "session_expired");

        let given = bench.post("/remote/tokens", &form, &headers).await;
        assert_eq!(given.status, 200);
        let token = given.json()["token"].as_str().unwrap().to_owned();
        assert!(!token.is_empty());
        let state = bench.get("/app/api/state", &headers).await;
        assert!(!state.body.contains(&token));

        let refused = loop {
            let reply = bench.post("/remote/tokens", &form, &headers).await;
            if reply.status != 200 {
                break reply;
            }
        };
        assert_eq!(refused.status, 429);
        assert_eq!(refused.json()["error"], "too_many_enrolment_tokens");
    }

    #[tokio::test]
    async fn a_web_player_is_confirmed_in_json() {
        let bench = Bench::with(true, with_reader);
        let headers = [bench.session(), JSON];
        let code = bench.waiting_player();
        let form = format!("csrf={CSRF}&code={code}&name=Hall");

        let page = bench.post("/reader/claim", &form, &[bench.session()]).await;
        assert!(page.body.contains("Navigateur : Firefox"));
        let facts = bench.post("/reader/claim", &form, &headers).await;
        assert_eq!(facts.status, 200);
        assert_eq!(
            facts.json(),
            json!({ "browser": "Firefox", "address": "203.0.113.41", "age": "moins d’une minute" })
        );

        for path in ["/reader/claim", "/reader/claim/confirm"] {
            let expired = bench.post(path, &format!("code={code}"), &headers).await;
            assert_eq!(expired.status, 403, "{path}");
            assert_eq!(expired.json()["error"], "session_expired", "{path}");
            let wrong = format!("csrf={CSRF}&code=22222222&name=Hall");
            let refused = bench.post(path, &wrong, &headers).await;
            assert_eq!(refused.status, 403, "{path}");
            assert_eq!(refused.json()["error"], "invalid_enrolment_code", "{path}");
        }

        let paired = bench.post("/reader/claim/confirm", &form, &headers).await;
        assert_eq!(paired.status, 200);
        let place = paired.json()["place"].as_str().unwrap().to_owned();
        let id = place.strip_prefix("display:").unwrap();

        let code = bench.waiting_player();
        let again = format!("csrf={CSRF}&code={code}&name=&replace_surface_id={id}");
        let known = bench.post("/reader/claim", &again, &headers).await;
        assert_eq!(known.status, 404);
        assert_eq!(known.json()["error"], "not_found");
        bench
            .database()
            .execute_batch("DELETE FROM reader_pairings; UPDATE displays SET restore_pending=1;")
            .unwrap();
        let restored = bench.post("/reader/claim", &again, &headers).await;
        assert_eq!(restored.json()["browser"], "Firefox");
        let paired = bench.post("/reader/claim/confirm", &again, &headers).await;
        assert_eq!(
            paired.json(),
            json!({ "message": "« Hall » est appairé.", "place": place })
        );
    }

    #[tokio::test]
    async fn an_ended_session_never_receives_the_code_of_the_console() {
        let bench = Bench::with(true, with_reader);
        bench
            .database()
            .execute("UPDATE auth_sessions SET expires_at = 1", [])
            .unwrap();
        let form = format!("csrf={CSRF}&code=ABCD2345&name=Hall");
        for (headers, status, kept) in [
            (vec![bench.session()], 303, true),
            (vec![bench.session(), JSON], 401, false),
        ] {
            let reply = bench.post("/reader/claim", &form, &headers).await;
            assert_eq!(reply.status, status);
            let cookie = reply.header(header::SET_COOKIE).split(';').next().unwrap();
            let page = bench.get("/claim", &[(header::COOKIE, cookie)]).await;
            assert_eq!(page.status, 200);
            assert_eq!(page.body.contains("ABCD2345"), kept);
        }
    }

    #[tokio::test]
    async fn a_background_read_leaves_the_session_as_it_was() {
        let bench = Bench::new(true);
        bench.add_remote_display();
        let left = bench
            .post(
                "/displays/hall/update-channel",
                &format!("csrf={CSRF}&value=test"),
                &[bench.session()],
            )
            .await;
        let cookie = left.header(header::SET_COOKIE).split(';').next().unwrap();
        let session = (header::COOKIE, cookie);
        let expiry = epoch_seconds() + 600;
        bench
            .database()
            .execute("UPDATE auth_sessions SET expires_at = ?", [expiry])
            .unwrap();
        let stored = || -> i64 {
            bench
                .database()
                .query_row("SELECT expires_at FROM auth_sessions", [], |row| row.get(0))
                .unwrap()
        };

        let path = "/app/api/state?background=true";
        let read = bench.get(path, std::slice::from_ref(&session)).await;
        assert_eq!(read.status, 200);
        assert_eq!(read.json()["message"], Value::Null);
        assert!(!read.headers.contains_key(header::SET_COOKIE));
        assert_eq!(stored(), expiry);

        let opened = bench.get("/app/api/state", &[session]).await;
        assert_eq!(
            opened.json()["message"],
            "Canal de mise à jour enregistré pour « Hall »."
        );
        assert!(opened.headers.contains_key(header::SET_COOKIE));
        assert!(stored() > expiry);

        bench
            .database()
            .execute("UPDATE auth_sessions SET expires_at = 1", [])
            .unwrap();
        let ended = bench.get(path, &[bench.session()]).await;
        assert_eq!(ended.status, 401);
        assert_eq!(ended.json()["error"], "login_required");
    }

    #[tokio::test]
    async fn forms_answer_in_json_only_when_asked() {
        let bench = Bench::new(true);
        bench.add_remote_display();
        let session = bench.session();
        let path = "/displays/hall/update-channel";
        let form = format!("csrf={CSRF}&value=test");

        let page = bench
            .post(
                path,
                &form,
                &[session.clone(), (header::ACCEPT, "text/html,*/*;q=0.8")],
            )
            .await;
        assert_eq!(page.status, 302);
        assert_eq!(page.header(header::LOCATION), "/");

        let saved = bench.post(path, &form, &[session.clone(), JSON]).await;
        assert_eq!(saved.status, 200);
        assert_eq!(
            saved.json(),
            json!({
                "message": "Canal de mise à jour enregistré pour « Hall ».",
                "place": "display:hall",
            })
        );

        let anonymous = bench.post(path, &form, &[JSON]).await;
        assert_eq!(anonymous.status, 401);
        assert_eq!(anonymous.json()["error"], "login_required");

        let expired = bench
            .post(path, "value=test", &[session.clone(), JSON])
            .await;
        assert_eq!(expired.status, 403);
        assert_eq!(expired.json()["error"], "session_expired");

        let missing = bench
            .post(
                "/displays/other/refresh",
                &format!("csrf={CSRF}"),
                &[session, JSON, (header::ACCEPT_LANGUAGE, "en")],
            )
            .await;
        assert_eq!(missing.status, 404);
        assert_eq!(
            missing.json(),
            json!({
                "error": "unknown_display",
                "message": "Display not found. This display is no longer paired with the controller.",
                "place": "display:other",
            })
        );
    }

    #[tokio::test]
    async fn simultaneous_attempts_share_one_limit() {
        let sign_in = format!("csrf={CSRF}&email=owner%40example.com&password=wrong-password");
        let link = format!(
            "csrf={CSRF}&token={}&password=wrong-password",
            "T".repeat(43)
        );
        // Five attempts are free on an account, then ten on an address. One more can start
        // before the last one is counted.
        for (path, form, refused, limit) in
            [("/login", &sign_in, 401, 5), ("/join", &link, 400, 10)]
        {
            let bench = Bench::with(false, with_signup);
            let headers = [bench.session()];
            let attempts = (0..14).map(|_| bench.post(path, form, &headers));
            let statuses: Vec<_> = join_all(attempts)
                .await
                .into_iter()
                .map(|reply| reply.status)
                .collect();
            let checked = statuses.iter().filter(|status| **status == refused).count();
            let blocked = statuses.iter().filter(|status| **status == 429).count();
            assert!(
                (limit..=limit + 1).contains(&checked),
                "{path} {statuses:?}"
            );
            assert_eq!(checked + blocked, statuses.len(), "{path} {statuses:?}");
        }
    }

    #[tokio::test]
    async fn throttled_forms_keep_their_delay_in_json() {
        let bench = Bench::with(true, with_discovery);
        for _ in 0..10 {
            bench.app.limiter.record_failure("192.0.2.20", None);
        }
        const SERVICE: &str = "hall._display-control._tcp.local.";
        let form = format!("csrf={CSRF}&code=000000&service={SERVICE}");
        let discovered = format!("discovered:{SERVICE}");
        for (path, place) in [
            ("/pair", "pair"),
            ("/pair/discovered", discovered.as_str()),
            ("/remote/claim", ""),
            ("/remote/claim/confirm", ""),
            ("/reader/claim", ""),
            ("/reader/claim/confirm", ""),
        ] {
            let reply = bench.post(path, &form, &[bench.session(), JSON]).await;
            assert_eq!(reply.status, 429, "{path}");
            let wait: u64 = reply.header(header::RETRY_AFTER).parse().unwrap();
            assert!(wait > 0);
            let body = reply.json();
            assert_eq!(body["error"], "too_many_attempts");
            assert_eq!(body["place"], place);
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("{wait} s"))
            );
        }
    }

    #[tokio::test]
    async fn deleting_the_account_is_not_reported_as_a_missing_session() {
        let bench = Bench::with(true, with_account);
        let headers = [bench.session(), JSON];
        let refused = bench
            .post(
                "/account/delete",
                &format!("csrf={CSRF}&password=wrong"),
                &headers,
            )
            .await;
        assert_eq!(refused.status, 401);
        assert_eq!(refused.json()["error"], "incorrect_credentials");
        let deleted = bench
            .post(
                "/account/delete",
                &format!("csrf={CSRF}&password={PASSWORD}"),
                &headers,
            )
            .await;
        assert_eq!(deleted.status, 200);
        assert_eq!(deleted.json(), json!({ "location": "/login" }));
        assert_eq!(bench.get("/app/api/state", &headers).await.status, 401);
    }

    /// Posts a form of the account and keeps the cookie of the answer, as a browser does.
    async fn change(bench: &mut Bench, path: &str, form: &str) -> Reply {
        let form = format!("csrf={CSRF}&{form}");
        let reply = bench.post(path, &form, &[bench.session(), JSON]).await;
        if let Some(cookie) = reply.header(header::SET_COOKIE).split(';').next()
            && !cookie.is_empty()
        {
            bench.cookie = cookie.to_owned();
        }
        reply
    }

    /// Follows the answers as a browser does: the last cookie given goes with the next request.
    async fn browse(bench: &mut Bench, path: &str, form: Option<&str>) -> Reply {
        let reply = bench.send(ADMIN, path, form, &[bench.session()]).await;
        if let Some(cookie) = reply.header(header::SET_COOKIE).split(';').next()
            && !cookie.is_empty()
        {
            bench.cookie = cookie.to_owned();
        }
        reply
    }

    #[tokio::test]
    async fn a_qr_code_opens_the_console_with_what_it_carries() {
        let fingerprint = "ab".repeat(32);
        let local = format!(
            "/?pair=482915&agent_url=https%3A%2F%2F192.0.2.11%3A8781\
             &agent_fingerprint={fingerprint}&display_id=HDMI-1"
        );
        for (link, scanned) in [
            (
                "/?claim=abcd-2345",
                json!({ "kind": "remote", "code": "ABCD2345" }),
            ),
            (
                local.as_str(),
                json!({
                    "kind": "lan",
                    "agent_url": "https://192.0.2.11:8781",
                    "agent_fingerprint": fingerprint,
                    "display_id": "HDMI-1",
                    "code": "482915",
                }),
            ),
        ] {
            let mut bench = Bench::new(true);
            let kept = browse(&mut bench, link, None).await;
            assert_eq!((kept.status, kept.header(header::LOCATION)), (303, "/"));
            let sent = browse(&mut bench, "/", None).await;
            assert_eq!((sent.status, sent.header(header::LOCATION)), (302, "/app/"));

            let unattended = browse(&mut bench, "/app/api/state?background=true", None).await;
            assert_eq!(unattended.json()["scanned"], Value::Null);
            let opened = browse(&mut bench, "/app/api/state", None).await;
            assert_eq!(opened.json()["scanned"], scanned, "{link}");
            let again = browse(&mut bench, "/app/api/state", None).await;
            assert_eq!(again.json()["scanned"], Value::Null);
        }

        let mut disabled = Bench::new(false);
        browse(&mut disabled, "/?claim=ABCD2345", None).await;
        let dashboard = browse(&mut disabled, "/", None).await;
        assert_eq!(dashboard.status, 200);
        assert!(dashboard.body.contains("value=\"ABCD2345\""));
    }

    /// The token of the form a visitor is about to send.
    fn csrf_of(page: &Reply) -> &str {
        let (_, rest) = page.body.split_once("name=\"csrf\" value=\"").unwrap();
        rest.split_once('"').unwrap().0
    }

    #[tokio::test]
    async fn signing_in_opens_the_console_with_what_a_qr_code_carried() {
        let remote = json!({ "kind": "remote", "code": "ABCD2345" });
        let player = json!({ "kind": "web", "code": "ABCD2345", "name": "Hall" });
        for (asked, scanned) in [
            ("/", Value::Null),
            ("/app/", Value::Null),
            ("/?claim=ABCD2345", remote),
            ("/claim", player),
        ] {
            let mut bench = Bench::with(true, with_reader);
            bench.cookie = "__Host-session=".to_owned();
            let mut reply = browse(&mut bench, asked, None).await;
            if asked == "/?claim=ABCD2345" {
                assert_eq!(reply.header(header::LOCATION), "/");
                reply = browse(&mut bench, "/", None).await;
            } else if asked == "/claim" {
                let form = format!("csrf={}&code=ABCD2345&name=Hall", csrf_of(&reply));
                reply = browse(&mut bench, "/reader/claim", Some(&form)).await;
            }
            assert_eq!(reply.header(header::LOCATION), "/login", "{asked}");

            let page = browse(&mut bench, "/login", None).await;
            let form = format!("csrf={}&password=fixture-shared-password", csrf_of(&page));
            let signed = browse(&mut bench, "/login", Some(&form)).await;
            assert_eq!(signed.status, 302, "{asked}");
            let place = signed.header(header::LOCATION).to_owned();
            let sent = browse(&mut bench, &place, None).await;
            assert_eq!(sent.header(header::LOCATION), "/app/", "{asked}");
            let state = browse(&mut bench, "/app/api/state", None).await;
            assert_eq!(state.json()["scanned"], scanned, "{asked}");
            let again = browse(&mut bench, "/app/api/state", None).await;
            assert_eq!(again.json()["scanned"], Value::Null, "{asked}");
        }
    }

    /// The cookie and the state, where no secret may remain.
    async fn remains(bench: &Bench) -> String {
        let state = bench.get("/app/api/state", &[bench.session(), JSON]).await;
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, bench.cookie.parse().unwrap());
        let session = Session::read(&bench.app, &headers);
        assert!(session.sid().is_some());
        let stored = ["totp_setup", "recovery_codes_once", "password_changed"]
            .map(|key| session.get(key).cloned());
        format!("{} {}", state.body, json!(stored))
    }

    #[tokio::test]
    async fn the_password_changes_in_json() {
        const NEXT: &str = "fixture-next-password";
        let mut bench = Bench::with(true, with_account);
        for (form, status, error, message) in [
            (
                format!("current=wrong&password={NEXT}&confirmation={NEXT}"),
                401,
                "incorrect_password",
                "Mot de passe actuel incorrect.",
            ),
            (
                format!("current={PASSWORD}&password={NEXT}&confirmation=other"),
                400,
                "invalid_password",
                "Les deux mots de passe ne correspondent pas.",
            ),
            (
                format!("current={PASSWORD}&password=short&confirmation=short"),
                400,
                "invalid_password",
                "Le mot de passe doit comporter au moins 12 caractères.",
            ),
        ] {
            let refused = change(&mut bench, "/account/password", &form).await;
            assert_eq!(refused.status, status, "{error}");
            assert_eq!(
                refused.json(),
                json!({ "error": error, "message": message, "place": "" })
            );
        }
        let form = format!("current={PASSWORD}&password={NEXT}&confirmation={NEXT}");
        let expired = bench
            .post("/account/password", &form, &[bench.session(), JSON])
            .await;
        assert_eq!(expired.status, 403);
        assert_eq!(expired.json()["error"], "session_expired");
        let changed = change(&mut bench, "/account/password", &form).await;
        assert_eq!(changed.status, 200);
        assert_eq!(
            changed.json(),
            json!({ "message": "Mot de passe modifié.", "place": "" })
        );
        assert!(remains(&bench).await.ends_with("[null,null,null]"));

        for _ in 0..10 {
            bench.app.limiter.record_failure("192.0.2.20", None);
        }
        let blocked = change(&mut bench, "/account/password", &form).await;
        assert_eq!(blocked.status, 429);
        assert_eq!(blocked.json()["error"], "too_many_attempts");
        assert!(blocked.headers.contains_key(header::RETRY_AFTER));
    }

    #[tokio::test]
    async fn the_second_factor_is_set_up_in_json_and_its_secrets_are_given_once() {
        let mut bench = Bench::with(true, with_account);
        let stale = change(&mut bench, "/account/totp/enable", "code=123456").await;
        assert_eq!(stale.status, 409);
        assert_eq!(stale.json()["error"], "setup_expired");

        let started = change(&mut bench, "/account/totp/start", "").await;
        assert_eq!(started.status, 200);
        let setup = started.json();
        let secret = setup["secret"].as_str().unwrap();
        let qr = setup["qr"].as_str().unwrap();
        assert!(qr.starts_with("data:image/svg+xml;base64,"));
        assert!(!remains(&bench).await.contains(secret));

        let refused = change(&mut bench, "/account/totp/enable", "code=abcdef").await;
        assert_eq!(refused.status, 400);
        assert_eq!(refused.json()["error"], "incorrect_code");
        let code = totp_code(secret, epoch_seconds());
        let form = format!("code={code}");
        let enabled = change(&mut bench, "/account/totp/enable", &form).await;
        assert_eq!(enabled.status, 200);
        let first = enabled.json();
        assert!(first["message"].as_str().unwrap().contains("qu’une fois"));
        let first = first["codes"].as_array().unwrap().clone();
        assert_eq!(first.len(), 10);
        let left = remains(&bench).await;
        assert!(left.ends_with("[null,null,null]"));
        assert!(left.contains("10 codes de secours disponibles."));
        assert!(
            first
                .iter()
                .all(|code| !left.contains(code.as_str().unwrap()))
        );
        let again = change(&mut bench, "/account/totp/start", "").await;
        assert_eq!(again.status, 409);

        const CODES: &str = "/account/recovery-codes";
        let wrong = format!("password=wrong&code={}", first[0].as_str().unwrap());
        let refused = change(&mut bench, CODES, &wrong).await;
        assert_eq!(refused.status, 401);
        assert_eq!(refused.json()["error"], "incorrect_credentials");
        let form = format!("password={PASSWORD}&code={}", first[0].as_str().unwrap());
        let renewed = change(&mut bench, CODES, &form).await;
        assert_eq!(renewed.status, 200);
        let second = renewed.json()["codes"].as_array().unwrap().clone();
        assert_eq!(second.len(), 10);
        assert!(second.iter().all(|code| !first.contains(code)));
        assert!(remains(&bench).await.ends_with("[null,null,null]"));

        let form = format!("password={PASSWORD}&code={}", second[0].as_str().unwrap());
        let disabled = change(&mut bench, "/account/totp/disable", &form).await;
        assert_eq!(disabled.status, 200);
        assert_eq!(
            disabled.json(),
            json!({ "message": "Le second facteur est désactivé.", "place": "" })
        );
        let state = bench.get("/app/api/state", &[bench.session()]).await.json();
        assert_eq!(state["account"]["recovery"], Value::Null);
        assert_eq!(change(&mut bench, CODES, &form).await.status, 404);
    }

    #[tokio::test]
    async fn an_external_session_proves_the_identity_before_a_change_in_json() {
        let mut bench = Bench::with(true, with_account);
        bench
            .database()
            .execute_batch(
                "INSERT INTO user_identities VALUES ('owner','https://issuer.example.test','one',1);
                 INSERT INTO auth_external_sessions
                 SELECT id_hash,'company-idp','https://issuer.example.test','one',NULL FROM auth_sessions;",
            )
            .unwrap();
        let account = |state: Reply| state.json()["account"].clone();
        let state = account(bench.get("/app/api/state", &[bench.session()]).await);
        assert_eq!(state["identity"]["provider"], "company-idp");
        assert_eq!(state["identity"]["confirmed"], false);
        assert_eq!(state["require_local_proof"], true);
        assert_eq!(state["can_submit_change"], true);
        assert_eq!(state["can_start_totp"], false);
        const NEXT: &str = "password=fixture-next-password&confirmation=fixture-next-password";
        for (path, form) in [
            ("/account/totp/start", ""),
            ("/account/password", NEXT),
            ("/account/delete", ""),
        ] {
            let refused = change(&mut bench, path, form).await;
            assert_eq!(refused.status, 403, "{path}");
            assert_eq!(refused.json()["error"], "identity_proof_required", "{path}");
        }

        bench
            .database()
            .execute(
                "UPDATE auth_external_sessions SET confirmed_at=?",
                [epoch_seconds()],
            )
            .unwrap();
        let state = account(bench.get("/app/api/state", &[bench.session()]).await);
        assert_eq!(state["identity"]["confirmed"], true);
        assert_eq!(state["require_local_proof"], false);
        assert_eq!(state["can_start_totp"], true);
        let changed = change(&mut bench, "/account/password", NEXT).await;
        assert_eq!(changed.status, 200);
        let state = account(bench.get("/app/api/state", &[bench.session()]).await);
        assert_eq!(state["identity"]["confirmed"], false);
    }

    #[tokio::test]
    async fn what_the_configuration_manages_is_refused_in_json() {
        let mut bench = Bench::with(true, |app| {
            app.shared_password = None;
            let owner = app
                .accounts
                .sync_admin("owner@example.com", PASSWORD, 1)
                .unwrap()
                .account_id;
            app.configured_account = Some(owner.clone());
            owner
        });
        let state = bench.get("/app/api/state", &[bench.session()]).await.json();
        assert_eq!(state["account"]["password_managed"], true);
        assert_eq!(state["account"]["config_managed"], true);
        let form = format!("current={PASSWORD}&password={PASSWORD}&confirmation={PASSWORD}");
        for path in ["/account/password", "/account/delete"] {
            let refused = change(&mut bench, path, &form).await;
            assert_eq!(refused.status, 404, "{path}");
            assert_eq!(refused.json()["error"], "not_found", "{path}");
        }

        let mut shared = Bench::new(true);
        let refused = change(&mut shared, "/account/totp/start", "").await;
        assert_eq!(refused.status, 404);
        assert_eq!(refused.json()["error"], "not_found");
    }

    #[tokio::test]
    async fn a_disabled_console_keeps_the_account_page_and_its_secrets() {
        let mut bench = Bench::with(false, with_account);
        let started = change(&mut bench, "/account/totp/start", "").await;
        assert_eq!(started.status, 302);
        assert_eq!(started.header(header::LOCATION), "/account");
        let page = bench.get("/account", &[bench.session(), JSON]).await;
        assert!(page.body.contains("class=\"totp-qr\""));
        let refused = change(&mut bench, "/account/password", "current=wrong").await;
        assert_eq!(refused.status, 401);
        assert!(refused.body.contains("Mot de passe actuel incorrect."));
    }

    #[tokio::test]
    async fn only_an_open_session_is_told_the_version() {
        let publisher = |version: &str| {
            format!(
                "TWT Cast{version} · Propulsé par <a href=\"https://www.twtcloud.com\" \
                 target=\"_blank\" rel=\"noopener noreferrer\">TWT Cloud</a>"
            )
        };
        let versioned = format!(
            "{} · <a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">Code source</a>",
            publisher(&format!(" {APPLICATION_VERSION}")),
            crate::APPLICATION_SOURCE_URL
        );
        for enabled in [false, true] {
            let bench = Bench::with(enabled, with_account);
            for path in ["/", "/account"] {
                if enabled {
                    break;
                }
                let page = bench.get(path, &[bench.session()]).await;
                assert_eq!(page.status, 200, "{path}");
                assert!(page.body.contains(&versioned), "{path}");
                assert!(
                    page.body
                        .contains(&format!("BETA · v{APPLICATION_VERSION}<")),
                    "{path}"
                );
            }
            let refused = bench
                .post("/logout", "csrf=wrong", &[bench.session()])
                .await;
            assert_eq!(refused.status, 403);
            assert!(refused.body.contains(&versioned));

            for path in ["/login", "/unknown", "/signup"] {
                let page = bench.get(path, &[]).await;
                assert!(page.body.contains(&publisher("")), "{path}");
                assert!(page.body.contains(">BETA<"), "{path}");
                assert!(!page.body.contains(APPLICATION_VERSION), "{path}");
                assert!(!page.body.contains("Code source"), "{path}");
            }
            let shown_by_the_display = bench.get("/pairing/success/unknown", &[]).await;
            assert!(shown_by_the_display.body.contains("class=\"device\""));
            assert!(!shown_by_the_display.body.contains("TWT Cloud"));
            assert!(!shown_by_the_display.body.contains(APPLICATION_VERSION));
        }
    }

    #[tokio::test]
    async fn the_pages_carry_their_font_and_their_policy_allows_nothing_more() {
        let page = Bench::new(false).get("/login", &[]).await;
        assert!(page.body.contains("src:url(data:font/woff2;base64,d09GMg"));
        assert_eq!(page.body.matches("url(").count(), 1);
        assert!(
            page.header(header::CONTENT_SECURITY_POLICY)
                .contains("; font-src data:; ")
        );
    }

    #[tokio::test]
    async fn shared_resources_are_listed_and_changed_in_json() {
        let bench = Bench::with(true, with_relay);
        let headers = [bench.session(), JSON];
        let empty = bench.get("/app/api/state", &headers).await.json();
        assert_eq!(empty["features"]["relay"], true);
        assert_eq!(empty["relay"], json!({ "owners": [], "eligible": [] }));

        bench.add_remote_display();
        let workspace = bench.app.accounts.origin_workspace().unwrap();
        bench
            .database()
            .execute(
                "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                    state,workspace_id,transport,protocol_major,generation)
                 VALUES ('atelier','','','HDMI-1','Atelier','ticket-atelier','paired',?,'remote',2,1)",
                [&workspace],
            )
            .unwrap();
        let service = &bench.app.relay.as_ref().unwrap().service;
        let (link, _outbox) = Link::new();
        let agent = service
            .attach(
                link,
                vec![Attachment {
                    workspace_id: workspace.clone(),
                    surface_id: "atelier".into(),
                    generation: 1,
                    output: "HDMI-1".into(),
                }],
            )
            .unwrap();
        let ports = ControlPorts::new();
        let definition = parse_resource(
            &json!({
                "id": "suivi", "label": "Suivi", "url": "http://192.0.2.33:18080/ecran",
                "paths": ["/ecran", "/static"], "methods": ["GET", "HEAD"],
                "networks": ["192.0.2.0/24"],
            }),
            &ports,
        )
        .unwrap();
        let entries = announce_catalogue(&[definition], &ports).unwrap();
        assert!(service.announce(agent, &entries, epoch_seconds()).unwrap());

        let read = async || bench.get("/app/api/state", &headers).await.json()["relay"].clone();
        let section = read().await;
        assert_eq!(
            section["eligible"],
            json!([{ "id": "hall", "label": "Hall" }])
        );
        let owner = &section["owners"][0];
        assert_eq!(owner["label"], "Atelier");
        assert_eq!(
            owner["status"],
            json!({ "code": "ready", "label": "Agent en ligne" })
        );
        let mut resource = owner["resources"][0].clone();
        let action = resource["action"].take();
        let digest = resource["digest"].take();
        let action = action.as_str().unwrap();
        let digest = digest.as_str().unwrap();
        assert!(action.starts_with("/relay/"));
        assert_eq!(
            resource,
            json!({
                "action": null,
                "label": "Suivi",
                "digest": null,
                "status": { "code": "pending", "label": "À approuver" },
                "identifier": "suivi",
                "scheme": "http",
                "host": "192.0.2.33",
                "port": "18080",
                "start": "/ecran",
                "paths": "/ecran, /static",
                "methods": "GET, HEAD",
                "networks": "192.0.2.0/24",
                "allow_loopback": false,
                "tls_pinned": false,
                "broader_networks": true,
                "grants": [],
            })
        );

        let post = async |verb: &str, fields: &str| {
            let form = format!("csrf={CSRF}&{fields}");
            bench
                .post(&format!("{action}/{verb}"), &form, &headers)
                .await
        };
        for (verb, fields, status, error) in [
            ("enable", "digest=other", 409, "relay_definition_changed"),
            ("assign", "screen_id=hall", 409, "relay_resource_disabled"),
            ("assign", "screen_id=none", 400, "relay_remote_required"),
            (
                "assign",
                "screen_id=atelier",
                400,
                "relay_navigation_required",
            ),
        ] {
            let refused = post(verb, fields).await;
            assert_eq!(refused.json()["error"], error);
            assert_eq!(refused.status, status, "{error}");
        }
        let enabled = post("enable", &format!("digest={digest}")).await;
        assert_eq!(enabled.status, 200);
        assert_eq!(
            enabled.json()["message"],
            "La ressource « Suivi » est activée."
        );
        let hall = Screen {
            workspace: workspace.clone(),
            id: "hall".into(),
        };
        let all_day = Slot {
            id: String::new(),
            days: Days::Weekly {
                weekdays: jiff::civil::Weekday::Monday
                    .cycle_forward()
                    .take(7)
                    .collect(),
                first: jiff::civil::Date::constant(2026, 1, 1),
                last: None,
            },
            start: jiff::civil::Time::midnight(),
            end: jiff::civil::Time::midnight(),
        };
        let schedules = &bench.app.schedules;
        assert_eq!(post("assign", "screen_id=hall").await.status, 200);
        schedules
            .add_slot(
                &hall,
                &all_day,
                SlotContent::Usual,
                &[],
                jiff::Timestamp::now(),
            )
            .unwrap();
        let first = schedules.program(&hall).unwrap().unwrap().usual_url;
        assert_eq!(post("assign", "screen_id=hall").await.status, 200);
        // The schedule must not take the shared resource away.
        let program = schedules.program(&hall).unwrap().unwrap();
        let manual = program.manual.unwrap().url.unwrap();
        assert!(manual.contains(".relay.example.test/_relay/enter#"));
        // Sharing it again ended the previous link.
        assert_ne!(first, manual);
        assert_eq!(program.usual_url, manual);
        let resource = read().await["owners"][0]["resources"][0].clone();
        assert_eq!(resource["status"]["code"], "enabled");
        assert_eq!(
            resource["grants"],
            json!([{ "id": "hall", "label": "Hall" }])
        );
        assert_eq!(post("unassign", "screen_id=hall").await.status, 200);
        assert_eq!(post("disable", "").await.status, 200);
        service.detach(agent).unwrap();
        let owner = read().await["owners"][0].clone();
        assert_eq!(owner["status"]["code"], "offline");
        assert_eq!(owner["resources"][0]["status"]["code"], "pending");
        assert_eq!(owner["resources"][0]["grants"], json!([]));
    }

    #[test]
    fn the_embedded_page_only_requests_embedded_files() {
        let Some(console) = &EMBEDDED else { return };
        let page = std::str::from_utf8(console.page).unwrap();
        let requested: Vec<_> = page
            .split('"')
            .filter(|value| value.starts_with('/'))
            .collect();
        assert!(!requested.is_empty());
        for path in requested {
            let name = path.strip_prefix("/app/assets/").expect(path);
            assert!(
                console.assets.iter().any(|(file, ..)| *file == name),
                "{path}"
            );
        }
    }
}
