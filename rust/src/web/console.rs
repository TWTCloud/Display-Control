// SPDX-License-Identifier: AGPL-3.0-only

//! The React console, served under `/app/` next to the pages it will replace.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing::get};
use serde::Deserialize;
use serde_json::json;

use super::access::{View, blocking};
use super::dashboard::{Displays, Notice};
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
    let (email, displays) = blocking(move || {
        let user = worker
            .accounts
            .user(&principal.account)
            .map_err(WebError::internal)?;
        let displays = Displays::load(&worker, &principal.workspace_id)?;
        Ok((user.map(|user| user.email), displays))
    })
    .await?;
    let discovered = app
        .discovery
        .as_ref()
        .filter(|_| displays.lan)
        .map_or(0, |service| {
            let found = service.snapshot();
            found.iter().filter(|display| !display.paired).count()
        });
    // Left for the next page, as on the dashboard. A background read leaves it there.
    let message = if query.background {
        None
    } else {
        Notice::take(&mut view.session).map(|notice| notice.text)
    };
    let (cards, quota) = displays.describe(&app, view.locale());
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
            "local_pairing": displays.lan,
        },
        "message": message,
        "displays": cards,
        "quota": quota,
        "discovered": discovered,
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

        fn database(&self) -> rusqlite::Connection {
            connect(
                &self.app.directory.join(DATABASE_NAME),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
            )
            .unwrap()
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
                "message": null,
                "displays": [],
                "quota": { "caption": null, "notices": [] },
                "discovered": 0,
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
    async fn throttled_forms_keep_their_delay_in_json() {
        let bench = Bench::new(true);
        for _ in 0..10 {
            bench.app.limiter.record_failure("192.0.2.20", None);
        }
        let form = format!("csrf={CSRF}&code=000000");
        for (path, place) in [("/pair", "pair"), ("/remote/claim", "")] {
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
        const PASSWORD: &str = "fixture-account-password";
        let bench = Bench::with(true, |app| {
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
        });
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
