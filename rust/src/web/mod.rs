// SPDX-License-Identifier: AGPL-3.0-only

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json, Router, routing::get};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ipnet::IpNet;
use serde_json::json;
use tokio::sync::{Notify, Semaphore};

use crate::auth::manage::RecoveryDisclosures;
use crate::auth::rate_limit::AttemptLimiter;
use crate::auth::secrets::Secrets;
use crate::auth::ui::{Locale, Screen};
use crate::controller::displays::DisplayService;
use crate::controller::orders::{ScreenOrders, Turns};
use crate::discovery::DisplayDiscovery;
use crate::relay::front::RelayFront;
use crate::remote::hub::RemoteHub;
use crate::storage::accounts::Accounts;
use crate::storage::schedules::ScheduleStore;
use crate::storage::sessions::SessionStore;

mod access;
mod account;
mod account_sessions;
mod api_tokens;
mod console;
mod dashboard;
mod email;
mod identity;
mod reader;
mod reader_claim;
mod reader_socket;
mod relay_admin;
mod remote_admin;
mod remote_socket;
mod runtime;
mod saved_pages;
mod schedules;
mod session;
mod setup;
mod update_preference;

pub use runtime::serve_from_environment;
#[cfg(all(target_os = "linux", feature = "kiosk"))]
pub(crate) use runtime::{
    certificate_fingerprint, listen, local_identity, serve_for_kiosk, wait_for_kiosk_shutdown,
    wait_for_shutdown,
};

struct App {
    directory: PathBuf,
    accounts: Accounts,
    federation: crate::auth::federation::Federation,
    sessions: SessionStore,
    secrets: Arc<Secrets>,
    displays: Arc<DisplayService>,
    schedules: ScheduleStore,
    /// Told each time a schedule, or a page it uses, changes.
    schedule_changed: Arc<Notify>,
    turns: Arc<Turns>,
    discovery: Option<DisplayDiscovery>,
    reader: Option<reader::ReaderSite>,
    relay: Option<Arc<RelayFront>>,
    remote: Arc<RemoteHub>,
    limiter: Arc<AttemptLimiter>,
    credential_checks: Arc<Semaphore>,
    disclosures: RecoveryDisclosures,
    setup_code: Mutex<Option<String>>,
    onboarding: bool,
    signup_enabled: bool,
    email_accounts: Option<Arc<crate::auth::email_accounts::EmailAccounts>>,
    session_seconds: i64,
    shared_password: Option<String>,
    configured_account: Option<String>,
    dummy_hash: String,
    local_url: String,
    local_fingerprint: String,
    public_url: String,
    local_addresses: Vec<IpAddr>,
    trusted_proxies: Vec<IpNet>,
    client_ip_header: HeaderName,
    timezone: String,
    low_power: bool,
    console: Option<&'static console::Console>,
}

impl App {
    fn orders(&self) -> ScreenOrders {
        ScreenOrders {
            displays: Arc::clone(&self.displays),
            remote: Arc::clone(&self.remote),
            reader: self.reader.as_ref().map(|site| Arc::clone(&site.hub)),
            secrets: Arc::clone(&self.secrets),
            schedules: self.schedules.clone(),
            turns: Arc::clone(&self.turns),
        }
    }

    fn trusted(&self, address: IpAddr) -> bool {
        self.trusted_proxies
            .iter()
            .any(|network| network.contains(&address))
    }

    fn request_ip(&self, peer: SocketAddr, headers: &HeaderMap) -> String {
        let address = peer.ip().to_canonical();
        if self.trusted(address)
            && let Some(value) = headers
                .get(&self.client_ip_header)
                .and_then(|value| value.to_str().ok())
            && let Some(client) = value
                .rsplit(',')
                .filter_map(|item| item.trim().parse::<IpAddr>().ok())
                .map(|candidate| candidate.to_canonical())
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

    fn screen<'a>(
        &'a self,
        locale: Locale,
        nonce: &'a str,
        version: Option<&'a str>,
    ) -> Screen<'a> {
        Screen {
            locale,
            nonce,
            timezone: &self.timezone,
            version,
            low_power: self.low_power,
        }
    }
}

fn routes(app: Arc<App>) -> Router {
    app.console
        .map_or_else(Router::new, console::router)
        .merge(access::router())
        .merge(account::router())
        .merge(api_tokens::router())
        .merge(email::router())
        .merge(identity::router())
        .merge(dashboard::router())
        .merge(reader::router())
        .merge(reader_claim::router())
        .merge(relay_admin::router())
        .merge(remote_admin::router())
        .merge(update_preference::router())
        .route(
            "/v1/health",
            get(|| async { Json(json!({"ok": true, "api_version": 1})) }),
        )
        .layer(middleware::from_fn_with_state(
            Arc::clone(&app),
            api_tokens::guard,
        ))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&app),
            secure_controller_response,
        ))
        .with_state(app)
}

async fn secure_controller_response(
    State(app): State<Arc<App>>,
    mut request: Request,
    next: Next,
) -> Result<Response, WebError> {
    if request.version() == axum::http::Version::HTTP_2
        && !request.headers().contains_key(header::HOST)
        && let Some(authority) = request.uri().authority()
        && let Ok(host) = axum::http::HeaderValue::from_str(authority.as_str())
    {
        request.headers_mut().insert(header::HOST, host);
    }
    let restricted = app
        .reader
        .as_ref()
        .is_some_and(|reader| !reader.allowed(&request));
    let reader_api = app.reader.is_some() && request.uri().path().starts_with("/v2/reader/");
    let reader_host = app
        .reader
        .as_ref()
        .is_some_and(|reader| reader.is_reader(request.headers()));
    let cookie = if restricted || reader_api || reader_host {
        None
    } else {
        request.headers().get(header::COOKIE).cloned()
    };
    let path = request.uri().path();
    let machine = path.starts_with("/v1/") || path.starts_with("/v2/");
    let visitor = (!restricted && !reader_host && !machine).then(|| request.headers().clone());
    let mut response = if restricted {
        StatusCode::NOT_FOUND.into_response()
    } else {
        next.run(request).await
    };
    if let Some(headers) = visitor
        && let Some(page) = readable_error(&app, &headers, &response)
    {
        response = page;
    }
    if reader_api {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
    }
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

/// A wrong method or a failure has no page of its own: a visitor would get a blank or bare answer.
fn readable_error(app: &App, headers: &HeaderMap, response: &Response) -> Option<Response> {
    let status = response.status();
    if status != StatusCode::METHOD_NOT_ALLOWED && response.extensions().get::<Bare>().is_none() {
        return None;
    }
    let mut page = access::View::new(app, headers)
        .and_then(|view| view.error(app, status, None))
        .ok()?;
    if let Some(allow) = response.headers().get(header::ALLOW) {
        page.headers_mut().insert(header::ALLOW, allow.clone());
    }
    Some(page)
}

fn metrics(app: Arc<App>) -> Router {
    Router::new()
        .route("/metrics", get(controller_metrics))
        .with_state(app)
}

async fn controller_metrics(State(app): State<Arc<App>>) -> Result<String, WebError> {
    let displays =
        access::blocking(move || app.displays.store().count().map_err(WebError::internal)).await?;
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

/// Marks the answer of a `WebError`, which only knows its status.
#[derive(Clone)]
struct Bare;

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
        (self.0, Extension(Bare), label).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trusted_proxy_is_recognized_when_its_address_is_mapped_to_ipv6() {
        let directory = tempfile::tempdir().unwrap();
        let mut app = runtime::test_app(directory.path());
        app.trusted_proxies = vec!["10.0.0.0/8".parse().unwrap()];
        let mut headers = HeaderMap::new();
        headers.insert(
            app.client_ip_header.clone(),
            "203.0.113.7, ::ffff:10.0.0.2".parse().unwrap(),
        );
        let peer = "[::ffff:10.0.0.1]:50000".parse().unwrap();
        assert_eq!(app.request_ip(peer, &headers), "203.0.113.7");
    }
}
