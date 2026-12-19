// SPDX-License-Identifier: AGPL-3.0-only

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::get};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ipnet::IpNet;
use rusqlite::OpenFlags;
use serde_json::json;

use crate::auth::manage::RecoveryDisclosures;
use crate::auth::rate_limit::AttemptLimiter;
use crate::auth::secrets::Secrets;
use crate::auth::ui::{Locale, Screen};
use crate::storage::accounts::Accounts;
use crate::storage::{DATABASE_NAME, connect, sessions::SessionStore};

mod access;
mod account;
mod runtime;
mod session;
mod setup;

pub use runtime::serve_from_environment;

struct App {
    directory: PathBuf,
    accounts: Accounts,
    sessions: SessionStore,
    secrets: Secrets,
    limiter: AttemptLimiter,
    disclosures: RecoveryDisclosures,
    setup_code: Mutex<Option<String>>,
    onboarding: bool,
    signup_enabled: bool,
    session_seconds: i64,
    shared_password: Option<String>,
    configured_account: Option<String>,
    dummy_hash: String,
    local_url: String,
    public_url: String,
    local_addresses: Vec<IpAddr>,
    trusted_proxies: Vec<IpNet>,
    client_ip_header: HeaderName,
    timezone: String,
    low_power: bool,
}

impl App {
    fn trusted(&self, address: IpAddr) -> bool {
        self.trusted_proxies
            .iter()
            .any(|network| network.contains(&address))
    }

    fn request_ip(&self, peer: SocketAddr, headers: &HeaderMap) -> String {
        let address = peer.ip();
        if self.trusted(address)
            && let Some(value) = headers
                .get(&self.client_ip_header)
                .and_then(|value| value.to_str().ok())
            && let Some(client) = value
                .rsplit(',')
                .filter_map(|item| item.trim().parse::<IpAddr>().ok())
                .find(|candidate| !self.trusted(*candidate))
        {
            return client.to_string();
        }
        address.to_string()
    }

    fn is_local(&self, peer: SocketAddr, headers: &HeaderMap) -> bool {
        self.local_addresses.contains(&peer.ip())
            && !self.trusted(peer.ip())
            && !headers.contains_key(&self.client_ip_header)
            && ["x-forwarded-for", "x-real-ip", "forwarded"]
                .into_iter()
                .all(|header| !headers.contains_key(header))
    }

    fn screen<'a>(&'a self, locale: Locale, nonce: &'a str) -> Screen<'a> {
        Screen {
            locale,
            nonce,
            timezone: &self.timezone,
            release: crate::RELEASE_LABEL,
            low_power: self.low_power,
        }
    }
}

fn routes(app: Arc<App>) -> Router {
    Router::new()
        .merge(access::router())
        .merge(account::router())
        .route(
            "/v1/health",
            get(|| async { Json(json!({"ok": true, "api_version": 1})) }),
        )
        .layer(middleware::from_fn_with_state(
            Arc::clone(&app),
            secure_controller_response,
        ))
        .with_state(app)
}

async fn secure_controller_response(
    State(app): State<Arc<App>>,
    request: Request,
    next: Next,
) -> Result<Response, WebError> {
    let cookie = request.headers().get(header::COOKIE).cloned();
    let mut response = next.run(request).await;
    if !response
        .headers()
        .contains_key(header::STRICT_TRANSPORT_SECURITY)
    {
        session::secure_response(&mut response, None)?;
        if let Some(cookie) = cookie {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, cookie);
            session::Session::read(&app, &headers).apply(&app, &mut response)?;
        }
    }
    Ok(response)
}

fn metrics(app: Arc<App>) -> Router {
    Router::new()
        .route("/metrics", get(controller_metrics))
        .with_state(app)
}

async fn controller_metrics(State(app): State<Arc<App>>) -> Result<String, WebError> {
    let path = app.directory.join(DATABASE_NAME);
    let displays = tokio::task::spawn_blocking(move || {
        let database = connect(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        database.query_row("SELECT COUNT(*) FROM displays", [], |row| {
            row.get::<_, i64>(0)
        })
    })
    .await
    .map_err(WebError::internal)?
    .map_err(WebError::internal)?;
    Ok(format!(
        "# TYPE display_controller_up gauge\ndisplay_controller_up 1\n\
         # TYPE display_controller_displays gauge\ndisplay_controller_displays {displays}\n"
    ))
}

fn epoch_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or_default()
}

fn token<const N: usize>() -> Result<String, WebError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(WebError::internal)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

struct WebError(StatusCode);

impl WebError {
    fn internal(_: impl std::fmt::Display) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let label = match self.0 {
            StatusCode::NOT_FOUND => "Cette page n’existe pas.",
            StatusCode::FORBIDDEN => "La demande est refusée.",
            _ => "L’opération n’a pas pu aboutir. Veuillez réessayer.",
        };
        (self.0, label).into_response()
    }
}
