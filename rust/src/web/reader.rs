// SPDX-License-Identifier: AGPL-3.0-only

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use axum::body::{Body, to_bytes};
use axum::extract::{
    ConnectInfo, Path, Request, State, WebSocketUpgrade, ws::rejection::WebSocketUpgradeRejection,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header, uri::Authority};
use axum::response::{IntoResponse, Response};
use axum::{
    Json, Router,
    routing::{get, post},
};
use data_encoding::HEXLOWER;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

use crate::auth::ui::FONT;
use crate::entitlements;
use crate::reader::hub::{ReaderHub, SyncBatch};
use crate::reader::protocol::{MAX_FRAME_BYTES, WS_PATH};
use crate::reader::service::{
    PAIRING_COOKIE, READER_COOKIE, ReaderError, ReaderPost, ReaderResult, ReaderService,
};
use crate::remote::hub::{RemoteHub, Version as RemoteVersion};

use super::{App, WebError, epoch_seconds, reader_socket, session};

const READER_MAX_FORM_BYTES: usize = 16_384;
const JSON_TYPE: &str = "application/json";
const READER_ORIGIN_ERROR: &str = "DISPLAY_READER_URL doit être une origine HTTPS valide avec un hôte distinct de DISPLAY_PUBLIC_URL.";

macro_rules! asset {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../twt_cast/reader/",
                $name
            )),
        )
    };
}

// Keep this ordered for the reader build id (Python hashes names and bytes).
const ASSETS: [(&str, &[u8]); 9] = [
    asset!("commands.js"),
    asset!("connection.js"),
    asset!("index.html"),
    asset!("instance.js"),
    asset!("main.js"),
    asset!("pairing.js"),
    asset!("player.js"),
    asset!("reader.css"),
    asset!("screens.js"),
];

pub(super) struct ReaderSettings {
    reader: Url,
    admin: Url,
    max_days: Option<i64>,
}

impl ReaderSettings {
    pub(super) fn from_environment(public_url: &str) -> Result<Option<Self>, String> {
        let reader = std::env::var("DISPLAY_READER_URL").unwrap_or_default();
        let max_days = std::env::var("DISPLAY_READER_MAX_DAYS").unwrap_or_default();
        let reader = reader.trim();
        let max_days = max_days.trim();
        if !reader.is_empty() && public_url.is_empty() {
            return Err("DISPLAY_READER_URL demande DISPLAY_PUBLIC_URL.".into());
        }
        let origins = if reader.is_empty() {
            None
        } else {
            let reader = normalize_origin(reader).ok_or(READER_ORIGIN_ERROR)?;
            let admin = normalize_origin(public_url).ok_or(READER_ORIGIN_ERROR)?;
            if host(&reader) == host(&admin) {
                return Err(READER_ORIGIN_ERROR.into());
            }
            Some((reader, admin))
        };
        let max_days =
            if max_days.is_empty() {
                None
            } else {
                Some(entitlements::nonnegative_integer::<i64>(max_days).filter(|days| *days > 0)
                .ok_or("DISPLAY_READER_MAX_DAYS doit être un entier ASCII strictement positif.")?)
            };
        Ok(origins.map(|(reader, admin)| Self {
            reader,
            admin,
            max_days,
        }))
    }

    #[cfg(test)]
    pub(super) fn between(reader: &str, admin: &str) -> Self {
        Self {
            reader: normalize_origin(reader).unwrap(),
            admin: normalize_origin(admin).unwrap(),
            max_days: None,
        }
    }

    pub(super) fn create(
        self,
        path: PathBuf,
        key: [u8; 32],
        local_url: &str,
        local_addresses: &[IpAddr],
        entitlements: entitlements::Settings,
        remote: Arc<RemoteHub>,
    ) -> Result<ReaderSite, String> {
        let reader = self.reader.origin().ascii_serialization();
        let admin = self.admin.origin().ascii_serialization();
        let remote_codes = Arc::downgrade(&remote);
        let service = ReaderService::new(
            path.clone(),
            key,
            &reader,
            &admin,
            self.max_days,
            move |db, workspace, adding, replacing, now| {
                let id = Uuid::parse_str(workspace)
                    .map_err(|_| ReaderError::protocol("entitlements_unavailable", 503))?;
                let decision =
                    entitlements::decide_new_screens(db, id, adding, replacing, entitlements, now);
                if decision.allowed {
                    Ok(())
                } else {
                    let status = if decision.code == "entitlements_unavailable" {
                        503
                    } else {
                        403
                    };
                    Err(ReaderError::protocol(decision.code, status))
                }
            },
        )
        .map_err(|error| error.to_string())?
        .with_code_in_use(move |code| {
            remote_codes
                .upgrade()
                .is_some_and(|hub| hub.code_in_use(code, epoch_seconds()))
        });
        service
            .startup_cleanup(epoch_seconds())
            .map_err(|error| error.to_string())?;
        let service = Arc::new(service);
        remote.register_reader(Arc::clone(&service));
        let reader_host = host(&self.reader);
        let mut admin_hosts = vec![host(&self.admin)];
        if let Ok(local) = Url::parse(local_url) {
            admin_hosts.push(host(&local));
        }
        admin_hosts.extend(local_addresses.iter().map(IpAddr::to_string));
        admin_hosts.retain(|name| name != &reader_host);
        let mut build_id = Sha256::new();
        for (name, data) in ASSETS {
            build_id.update(name.as_bytes());
            build_id.update([0]);
            build_id.update(data);
        }
        let policy = format!(
            "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'self' wss://{}; frame-src https:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            reader.strip_prefix("https://").ok_or(READER_ORIGIN_ERROR)?,
        );
        Ok(ReaderSite {
            hub: Arc::new(ReaderHub::new(service, path, reader.clone(), admin)),
            origin: reader,
            reader_host,
            admin_hosts,
            build_id: HEXLOWER.encode(&build_id.finalize()),
            policy: HeaderValue::from_str(&policy).map_err(|_| READER_ORIGIN_ERROR)?,
        })
    }
}

fn normalize_origin(value: &str) -> Option<Url> {
    let (_, address) = value.split_once("://")?;
    let raw = address.strip_suffix('/').unwrap_or(address);
    if raw.chars().any(|ch| {
        matches!(ch, '/' | '\\' | '@' | '%' | '?' | '#') || ch.is_control() || ch.is_whitespace()
    }) {
        return None;
    }
    let parsed = Url::parse(value).ok()?;
    if parsed.scheme() != "https" || parsed.host().is_none() {
        return None;
    }
    if matches!(parsed.host(), Some(url::Host::Ipv4(_))) {
        let address = raw.split(':').next()?.trim_end_matches('.');
        if address.parse::<std::net::Ipv4Addr>().is_err() {
            return None;
        }
    }
    if let Some(domain) = parsed.domain()
        && (domain.len() > 254
            || !domain.trim_end_matches('.').split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphanumeric)
                    && label
                        .as_bytes()
                        .last()
                        .is_some_and(u8::is_ascii_alphanumeric)
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            }))
    {
        return None;
    }
    Some(parsed)
}

fn host(url: &Url) -> String {
    url.host_str()
        .unwrap_or_default()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn request_host(headers: &HeaderMap) -> Option<String> {
    let authority = headers
        .get(header::HOST)?
        .to_str()
        .ok()?
        .parse::<Authority>()
        .ok()?;
    Some(
        authority
            .host()
            .trim_matches(['[', ']'])
            .trim_end_matches('.')
            .to_ascii_lowercase(),
    )
}

pub(super) struct ReaderSite {
    pub(super) hub: Arc<ReaderHub>,
    pub(super) origin: String,
    reader_host: String,
    admin_hosts: Vec<String>,
    build_id: String,
    policy: HeaderValue,
}

impl ReaderSite {
    pub(super) fn is_reader(&self, headers: &HeaderMap) -> bool {
        request_host(headers).as_deref() == Some(&self.reader_host)
    }

    pub(super) fn allowed(&self, request: &Request) -> bool {
        let path = request.uri().path();
        let api = path.starts_with("/v2/reader/");
        let asset = path
            .strip_prefix("/reader/")
            .and_then(named_asset)
            .is_some();
        if self.is_reader(request.headers()) {
            let root = path == "/" && matches!(*request.method(), Method::GET | Method::HEAD);
            let lan_preference = *request.method() == Method::GET
                && path
                    .strip_prefix("/v1/pairings/")
                    .and_then(|rest| rest.strip_suffix("/update-channel"))
                    .is_some_and(|ticket| !ticket.is_empty() && !ticket.contains('/'));
            return root
                || lan_preference
                || api
                || asset
                || matches!(path, "/v1/health" | "/v1/agent/ws" | WS_PATH)
                || path.starts_with("/pairing/success/");
        }
        let known_admin =
            request_host(request.headers()).is_some_and(|host| self.admin_hosts.contains(&host));
        known_admin
            && !api
            && (!path.starts_with("/reader/")
                || matches!(path, "/reader/claim" | "/reader/claim/confirm"))
    }

    pub(super) fn shell(&self) -> Result<Response, WebError> {
        let data = ASSETS
            .iter()
            .find(|(name, _)| *name == "index.html")
            .map(|(_, data)| *data)
            .ok_or_else(|| WebError::internal("reader shell"))?;
        let mut response =
            ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], data).into_response();
        session::secure_response(&mut response, None)?;
        response
            .headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, self.policy.clone());
        Ok(response)
    }
}

fn named_asset(name: &str) -> Option<&'static [u8]> {
    if name == "hanken-grotesk.woff2" {
        return Some(FONT);
    }
    ASSETS
        .iter()
        .find(|(key, _)| key == &name && *key != "index.html")
        .map(|(_, data)| *data)
}

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/reader/{name}", get(reader_asset))
        .route("/v2/reader/session", get(reader_session))
        .route("/v2/reader/{operation}", post(reader_post))
        .route(WS_PATH, get(reader_upgrade))
}

fn response_error(code: &str, status: u16) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(json!({ "error": code }))).into_response()
}

impl IntoResponse for ReaderError {
    fn into_response(self) -> Response {
        response_error(self.code(), self.status())
    }
}

fn request_header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

fn request_cookie<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
        .unwrap_or_default()
}

async fn reader_session(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Response, ReaderError> {
    let site = app
        .reader
        .as_ref()
        .filter(|site| site.is_reader(&headers))
        .ok_or_else(|| ReaderError::protocol("not_found", 404))?;
    let hub = Arc::clone(&site.hub);
    let reader = request_cookie(&headers, READER_COOKIE).to_owned();
    let pairing = request_cookie(&headers, PAIRING_COOKIE).to_owned();
    let mut body =
        worker(move || hub.service.bootstrap(&reader, &pairing, epoch_seconds())).await?;
    body["application_version"] = json!(crate::APPLICATION_VERSION);
    body["build_id"] = json!(site.build_id);
    Ok(Json(body).into_response())
}

async fn worker<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ReaderError> + Send + 'static,
) -> Result<T, ReaderError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ReaderError::protocol("internal_error", 500))?
}

async fn reader_post(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(operation): Path<String>,
    request: Request,
) -> Result<Response, ReaderError> {
    let (parts, body) = request.into_parts();
    let site = app
        .reader
        .as_ref()
        .filter(|site| site.is_reader(&parts.headers))
        .ok_or_else(|| ReaderError::protocol("not_found", 404))?;
    let maximum = match operation.as_str() {
        "pairing" | "renew" | "ticket" => READER_MAX_FORM_BYTES,
        "sync" => MAX_FRAME_BYTES,
        _ => return Err(ReaderError::protocol("not_found", 404)),
    };
    if request_header(&parts.headers, "origin") != site.origin {
        return Err(ReaderError::protocol("origin_refused", 403));
    }
    let mime = request_header(&parts.headers, "content-type");
    if !mime
        .split(';')
        .next()
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case(JSON_TYPE))
    {
        return Err(ReaderError::protocol("invalid_message", 415));
    }
    let bytes = to_bytes(body, maximum)
        .await
        .map_err(|_| ReaderError::protocol("frame_too_large", 413))?;
    let body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| ReaderError::protocol("invalid_message", 400))?;
    let object = body
        .as_object()
        .ok_or_else(|| ReaderError::protocol("invalid_message", 400))?;
    let sync = if operation == "sync" {
        if !["instance", "applied_revision", "messages"]
            .iter()
            .all(|key| object.contains_key(*key))
            || object.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "instance" | "applied_revision" | "messages" | "generation"
                )
            })
        {
            return Err(ReaderError::protocol("invalid_message", 400));
        }
        Some(
            SyncBatch::from_json(&body)
                .map_err(|error| ReaderError::protocol(error.code, error.status))?,
        )
    } else {
        None
    };
    let ip = app.request_ip(peer, &parts.headers);
    let live = ReaderRequest {
        headers: parts.headers,
        ip,
        operation,
        sync,
    };
    let hub = Arc::clone(&site.hub);
    let (result, clear_reader) = worker(move || live.process(&hub)).await?;
    reader_result(result, clear_reader, site)
}

struct ReaderRequest {
    headers: HeaderMap,
    ip: String,
    operation: String,
    sync: Option<SyncBatch>,
}

impl ReaderRequest {
    fn process(self, hub: &ReaderHub) -> Result<(ReaderResult, bool), ReaderError> {
        let reader = request_cookie(&self.headers, READER_COOKIE);
        let pairing = request_cookie(&self.headers, PAIRING_COOKIE);
        let now = epoch_seconds();
        let post = ReaderPost {
            cookie: if self.operation == "pairing" {
                pairing
            } else {
                reader
            },
            csrf_token: request_header(&self.headers, "x-csrf-token"),
            origin: request_header(&self.headers, "origin"),
            content_type: request_header(&self.headers, "content-type"),
            ip: &self.ip,
            user_agent: request_header(&self.headers, "user-agent"),
            now,
        };
        let service = &hub.service;
        match self.operation.as_str() {
            "pairing" => {
                if !reader.is_empty() {
                    match service.authenticate(reader, now) {
                        Ok(_) => {
                            return Ok((
                                ReaderResult {
                                    payload: service.bootstrap(reader, "", now)?,
                                    reader_cookie: None,
                                    pairing_cookie: None,
                                    clear_pairing: false,
                                    cookie_max_age: 0,
                                },
                                false,
                            ));
                        }
                        Err(error) if matches!(error.code(), "session_expired" | "revoked") => {}
                        Err(error) => return Err(error),
                    }
                }
                let result = service.pairing(post)?;
                let clear = !reader.is_empty() && result.reader_cookie.is_none();
                Ok((result, clear))
            }
            "renew" => Ok((service.renew(post)?, false)),
            "ticket" => Ok((service.ticket(post)?, false)),
            "sync" => {
                let batch = self
                    .sync
                    .ok_or_else(|| ReaderError::protocol("invalid_message", 400))?;
                let mut result = service.refresh(post)?;
                let identity = service.authenticate(reader, now)?;
                result.payload = hub
                    .sync(identity, batch, now)
                    .map_err(|error| ReaderError::protocol(error.code, error.status))?;
                Ok((result, false))
            }
            _ => Err(ReaderError::protocol("not_found", 404)),
        }
    }
}

fn reader_result(
    mut result: ReaderResult,
    clear_reader: bool,
    site: &ReaderSite,
) -> Result<Response, ReaderError> {
    if result.payload.get("snapshot").is_some() {
        result.payload["build_id"] = json!(site.build_id);
    }
    let mut response = Json(result.payload).into_response();
    let headers = response.headers_mut();
    if let Some(cookie) = result.reader_cookie {
        append_reader_cookie(headers, READER_COOKIE, &cookie, result.cookie_max_age)?;
    }
    if let Some(cookie) = result.pairing_cookie {
        append_reader_cookie(headers, PAIRING_COOKIE, &cookie, result.cookie_max_age)?;
    }
    if result.clear_pairing {
        append_reader_cookie(headers, PAIRING_COOKIE, "", 0)?;
    }
    if clear_reader {
        append_reader_cookie(headers, READER_COOKIE, "", 0)?;
    }
    Ok(response)
}

fn append_reader_cookie(
    headers: &mut HeaderMap,
    name: &str,
    value: &str,
    max_age: i64,
) -> Result<(), ReaderError> {
    let internal = || ReaderError::protocol("internal_error", 500);
    let expiry = if max_age == 0 {
        UNIX_EPOCH
    } else {
        let timestamp = epoch_seconds()
            .checked_add(max_age)
            .and_then(|seconds| u64::try_from(seconds).ok())
            .ok_or_else(internal)?;
        UNIX_EPOCH
            .checked_add(Duration::from_secs(timestamp))
            .ok_or_else(internal)?
    };
    let expires = httpdate::fmt_http_date(expiry);
    let cookie = format!(
        "{name}={value}; Expires={expires}; Max-Age={max_age}; Secure; HttpOnly; Path=/; SameSite=Strict"
    );
    headers.append(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| internal())?,
    );
    Ok(())
}

async fn reader_asset(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Response, ReaderError> {
    let not_found = || ReaderError::protocol("not_found", 404);
    if !app
        .reader
        .as_ref()
        .is_some_and(|reader| reader.is_reader(&headers))
    {
        return Err(not_found());
    }
    let data = named_asset(&name).ok_or_else(not_found)?;
    let etag = format!("\"{}\"", HEXLOWER.encode(&Sha256::digest(data)));
    let content_type = if name.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if name.ends_with(".woff2") {
        "font/woff2"
    } else {
        "text/javascript; charset=utf-8"
    };
    let matches_tag = |header_name: &str, weak: bool| {
        request_header(&headers, header_name)
            .split(',')
            .any(|value| {
                let value = value.trim();
                value == "*"
                    || if weak {
                        value.strip_prefix("W/").unwrap_or(value) == etag
                    } else {
                        value == etag
                    }
            })
    };
    let mut response = if headers.contains_key(header::IF_MATCH) && !matches_tag("if-match", false)
    {
        StatusCode::PRECONDITION_FAILED.into_response()
    } else if matches_tag("if-none-match", true) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        asset_body(data, &headers, &etag)
    };
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::ETAG,
        HeaderValue::from_str(&etag).map_err(|_| ReaderError::protocol("internal_error", 500))?,
    );
    Ok(response)
}

fn asset_body(data: &'static [u8], headers: &HeaderMap, etag: &str) -> Response {
    let range = request_header(headers, "range");
    let if_range = request_header(headers, "if-range");
    if range.is_empty() || (!if_range.is_empty() && if_range != etag) {
        return Body::from(data).into_response();
    }
    let length = data.len();
    let mut response = if let Some((start, end)) = parse_range(range, length) {
        let mut response =
            (StatusCode::PARTIAL_CONTENT, Body::from(&data[start..=end])).into_response();
        if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{length}")) {
            response.headers_mut().insert(header::CONTENT_RANGE, value);
        }
        response
    } else {
        let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        if let Ok(value) = HeaderValue::from_str(&format!("bytes */{length}")) {
            response.headers_mut().insert(header::CONTENT_RANGE, value);
        }
        response
    };
    response
        .headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response
}

fn parse_range(value: &str, length: usize) -> Option<(usize, usize)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let last = length.checked_sub(1)?;
    let (start, end) = if start.is_empty() {
        let suffix = end.parse::<usize>().ok()?;
        (length.saturating_sub(suffix), last)
    } else {
        let start = start.parse().ok()?;
        let end = if end.is_empty() {
            last
        } else {
            end.parse::<usize>().ok()?.min(last)
        };
        (start, end)
    };
    (start <= end && end < length).then_some((start, end))
}

async fn reader_upgrade(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ReaderError> {
    if !headers.contains_key(header::ORIGIN) {
        return Ok(super::remote_admin::upgrade_agent(
            &app,
            peer,
            &headers,
            upgrade,
            RemoteVersion::Two,
        ));
    }
    let site = app
        .reader
        .as_ref()
        .filter(|site| {
            site.is_reader(&headers) && request_header(&headers, "origin") == site.origin
        })
        .ok_or_else(|| ReaderError::protocol("origin_refused", 403))?;
    let hub = Arc::clone(&site.hub);
    let cookie = request_cookie(&headers, READER_COOKIE).to_owned();
    let identity = worker({
        let hub = Arc::clone(&hub);
        let cookie = cookie.clone();
        move || hub.service.authenticate(&cookie, epoch_seconds())
    })
    .await?;
    let upgrade = upgrade.map_err(|_| ReaderError::protocol("invalid_message", 400))?;
    Ok(upgrade
        .max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| reader_socket::serve(socket, hub, identity, cookie)))
}
