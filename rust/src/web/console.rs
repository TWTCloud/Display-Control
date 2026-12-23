// SPDX-License-Identifier: AGPL-3.0-only

//! The React console, served under `/app/` next to the pages it will replace.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing::get};
use serde_json::json;

use super::access::{View, blocking};
use super::session::secure_response;
use super::{App, WebError};

const CONTENT_POLICY: &str = "default-src 'none'; style-src 'self'; img-src 'self'; \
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
        eprintln!(
            "DISPLAY_CONTROL_CONSOLE_APP=1 is ignored: this build does not contain the console."
        );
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

/// What every page of the console needs. Read by `console/src/api/etat.ts`.
async fn state(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?.answering_json();
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::FOUND, "/login");
    };
    let worker = Arc::clone(&app);
    let (email, local_pairing) = blocking(move || {
        let user = worker
            .accounts
            .user(&principal.account)
            .map_err(WebError::internal)?;
        let local_pairing = worker
            .accounts
            .lan_access(&principal.workspace_id)
            .map_err(WebError::internal)?;
        Ok((user.map(|user| user.email), local_pairing))
    })
    .await?;
    let body = json!({
        "csrf": view.session.csrf()?,
        "language": view.text("fr", "en"),
        "version": crate::APPLICATION_VERSION,
        "accounts": app.shared_password.is_none(),
        "email": email.filter(|email| !email.is_empty()),
        "controller": { "url": app.local_url, "fingerprint": app.local_fingerprint },
        "features": {
            "reader": app.reader.is_some(),
            "relay": app.relay.is_some(),
            "local_pairing": local_pairing,
        },
    });
    view.json(&app, StatusCode::OK, body)
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use axum::body::{Body, to_bytes};
    use axum::extract::ConnectInfo;
    use axum::http::{Request, header::HeaderName};
    use serde_json::Value;
    use tempfile::{TempDir, tempdir};
    use tower::ServiceExt;

    use super::super::reader::ReaderSettings;
    use super::super::session::Session;
    use super::super::{epoch_seconds, routes, runtime::test_app};
    use super::*;
    use crate::storage::sessions::SHARED_PASSWORD_ACCOUNT;
    use crate::storage::{DATABASE_NAME, connect};

    const PAGE: &str = "<!doctype html><title>Fixture console</title>";
    const SCRIPT: &str = "/app/assets/index-Ab3_d-9Z.js";
    const ADMIN: &str = "display.example.com";
    const CSRF: &str = "fixture-csrf";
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

        /// A remote display, whose update channel can change without reaching it.
        fn add_remote_display(&self) {
            let workspace = self.app.accounts.origin_workspace().unwrap();
            connect(
                &self.app.directory.join(DATABASE_NAME),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
            )
            .unwrap()
            .execute(
                "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                    state,workspace_id,transport,revision)
                 VALUES ('hall','','','hall','Hall','ticket-hall','paired',?,'remote',1)",
                [workspace],
            )
            .unwrap();
        }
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
        let dashboard = bench.get("/", &[bench.session()]).await;
        assert!(dashboard.body.contains("href=\"/app/\""));
    }

    #[tokio::test]
    async fn the_page_has_its_own_content_policy() {
        let bench = Bench::new(true);
        let reply = bench.get("/app/", &[bench.session()]).await;
        assert_eq!(
            reply.header(header::CONTENT_SECURITY_POLICY),
            "default-src 'none'; style-src 'self'; img-src 'self'; font-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'; script-src 'self'; connect-src 'self'"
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
        let bench = Bench::with(true, |app| {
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
        });
        for path in ["/app", "/app/", SCRIPT, "/app/api/state"] {
            for host in ["reader.example.com", "other.example.com"] {
                let reply = bench.send(host, path, None, &[bench.session()]).await;
                assert_eq!((reply.status, reply.body.as_str()), (404, ""), "{path}");
            }
            assert_eq!(bench.get(path, &[bench.session()]).await.status, 200);
        }
        let state = bench.get("/app/api/state", &[bench.session()]).await.json();
        assert_eq!(state["features"]["reader"], true);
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
                "accounts": false,
                "email": null,
                "controller": {
                    "url": "https://192.0.2.10:8780",
                    "fingerprint": "FIXTURE-FINGERPRINT",
                },
                "features": { "reader": false, "relay": false, "local_pairing": true },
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
