// SPDX-License-Identifier: AGPL-3.0-only

//! Host-bound browser sessions and streamed responses on the isolated relay listener.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::http::{HeaderName, StatusCode};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ipnet::IpNet;
use percent_encoding::percent_decode_str;
use tokio::io::AsyncWrite;
use url::Url;

use crate::auth::rate_limit::AttemptLimiter;

use super::broker::{RelayFailure, RelayRequest, RelayStream, ResponseHead};
use super::catalogue::valid_host_label;
use super::cookie::{RelayCookies, cookie_max_age, cookie_value};
use super::headers::{
    Header, request_headers, response_headers, security_headers, valid_header_name,
    valid_header_value,
};
use super::http::{Request, write_bytes};
use super::policy::{ControlPorts, check_method, check_target};
use super::service::{RelayAccess, RelayService, Resolution};

#[cfg(test)]
mod tests;

const BOOTSTRAP_BYTES: usize = 2048;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_CSP: &str =
    "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const COOKIE_NAME: &str = "__Host-relay";
const ENTER_PATH: &str = "/_relay/enter";
const SESSION_PATH: &str = "/_relay/session";

pub fn validate_relay_domain(
    value: &str,
    admin: &str,
    reader: &str,
) -> Result<String, &'static str> {
    let invalid = "DISPLAY_RELAY_DOMAIN doit être un domaine DNS ASCII distinct des hôtes du contrôleur et du lecteur.";
    if value.trim().is_empty() {
        return Ok(String::new());
    }
    let domain = value.to_ascii_lowercase();
    let valid_label = |label: &str| {
        (1..=63).contains(&label.len())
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
    };
    let last = domain.rsplit('.').next().ok_or(invalid)?;
    if !domain.is_ascii()
        || domain.len() > 236
        || !domain.contains('.')
        || !domain.split('.').all(valid_label)
        || last.bytes().all(|byte| byte.is_ascii_digit())
        || last.strip_prefix("0x").is_some_and(|tail| {
            !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        || domain.parse::<IpAddr>().is_ok()
    {
        return Err(invalid);
    }
    for origin in [admin, reader]
        .into_iter()
        .filter(|origin| !origin.is_empty())
    {
        let parsed = Url::parse(origin).map_err(|_| invalid)?;
        let host = parsed.host_str().ok_or(invalid)?.trim_end_matches('.');
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || host.eq_ignore_ascii_case(&domain)
            || host
                .strip_suffix(&domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
        {
            return Err(invalid);
        }
    }
    Ok(domain)
}

pub struct RelayFront {
    pub service: Arc<RelayService>,
    domain: String,
    ports: ControlPorts,
    cookies: RelayCookies,
    limiter: AttemptLimiter,
    trusted: Vec<IpNet>,
    client_ip_header: HeaderName,
}

impl RelayFront {
    pub fn new(
        service: Arc<RelayService>,
        secret: [u8; 32],
        domain: String,
        ports: ControlPorts,
        trusted: Vec<IpNet>,
        client_ip_header: HeaderName,
    ) -> Self {
        Self {
            service,
            domain,
            ports,
            trusted,
            client_ip_header,
            cookies: RelayCookies::new(secret),
            limiter: AttemptLimiter::default(),
        }
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }

    fn host_label(&self, host: &str) -> Option<String> {
        if !host.is_ascii() || host.len() > 257 {
            return None;
        }
        let hostname = host
            .strip_suffix(":443")
            .unwrap_or(host)
            .to_ascii_lowercase();
        let (label, suffix) = hostname.split_once('.')?;
        (suffix == self.domain && valid_host_label(label)).then(|| label.to_owned())
    }

    fn client(&self, request: &Request, peer: SocketAddr) -> String {
        let mut address = peer.ip().to_canonical();
        let in_trusted = |address: IpAddr| {
            self.trusted
                .iter()
                .any(|network| network.contains(&address))
        };
        if in_trusted(address)
            && let Some(candidate) = request
                .header(self.client_ip_header.as_str())
                .rsplit(',')
                .filter_map(|value| value.trim().parse::<IpAddr>().ok())
                .map(|address| address.to_canonical())
                .find(|candidate| !in_trusted(*candidate))
        {
            address = candidate;
        }
        address.to_string()
    }

    fn failure(&self, request: &Request, peer: SocketAddr) -> Response {
        let client = self.client(request, peer);
        let wait = self.limiter.retry_after(&client, None);
        if wait > 0 {
            return error_response(StatusCode::TOO_MANY_REQUESTS, Some(wait), None);
        }
        self.limiter.record_failure(&client, None);
        error_response(StatusCode::FORBIDDEN, None, None)
    }

    pub(super) async fn dispatch(self: &Arc<Self>, request: Request, peer: SocketAddr) -> Response {
        let Some(label) = self.host_label(request.header("host")) else {
            return self.failure(&request, peer);
        };
        let origin = format!("https://{label}.{}", self.domain);
        let path = request.raw_target.split('?').next().unwrap_or_default();
        if path == ENTER_PATH && request.method == "GET" {
            return if request.raw_target == path {
                enter()
            } else {
                error_response(StatusCode::BAD_REQUEST, None, None)
            };
        }
        if path == SESSION_PATH && request.method == "POST" {
            return self.exchange(request, peer, &origin, label).await;
        }
        let now = epoch_seconds();
        let cookie = cookie_value(request.header("cookie")).unwrap_or_default();
        let checked = self.cookies.read(cookie, &label, now);
        if !checked.signature_valid {
            return self.failure(&request, peer);
        }
        let Some(access) = checked.access.filter(|_| !checked.expired) else {
            return error_response(StatusCode::FORBIDDEN, None, None);
        };
        let resolution = self.resolve(access.clone(), label.clone()).await;
        let resolution = match resolution {
            Ok(Some(resolution)) => resolution,
            Ok(None) => return error_response(StatusCode::FORBIDDEN, None, None),
            Err(_) => return error_response(StatusCode::SERVICE_UNAVAILABLE, None, None),
        };
        if reserved(path) {
            return error_response(StatusCode::NOT_FOUND, None, None);
        }
        let (mut response, may_refresh) = self.proxy(resolution, &request, &origin).await;
        if may_refresh
            && checked.refresh
            && self
                .resolve(access.clone(), label.clone())
                .await
                .is_ok_and(|value| value.is_some())
        {
            let _ = self.set_cookie(&mut response, &access, &label, checked.born_at);
        }
        response
    }

    async fn resolve(&self, access: RelayAccess, label: String) -> Result<Option<Resolution>, ()> {
        let service = Arc::clone(&self.service);
        tokio::task::spawn_blocking(move || service.resolve(&access, &label))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())
    }

    async fn exchange(
        &self,
        request: Request,
        peer: SocketAddr,
        origin: &str,
        label: String,
    ) -> Response {
        if request.header("origin") != origin {
            return self.failure(&request, peer);
        }
        let mime = request
            .header("content-type")
            .split(';')
            .next()
            .unwrap_or_default();
        if request.raw_target != SESSION_PATH
            || !mime
                .trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        {
            return error_response(StatusCode::BAD_REQUEST, None, None);
        }
        if request.body.len() > BOOTSTRAP_BYTES {
            return error_response(StatusCode::PAYLOAD_TOO_LARGE, None, None);
        }
        let Some(capability) = capability_field(&request.body) else {
            return error_response(StatusCode::BAD_REQUEST, None, None);
        };
        let service = Arc::clone(&self.service);
        let lookup_label = label.clone();
        let result =
            tokio::task::spawn_blocking(move || service.verify(&lookup_label, &capability)).await;
        let (access, resolution) = match result {
            Ok(Ok(Some(values))) => values,
            Ok(Ok(None)) => return self.failure(&request, peer),
            _ => return error_response(StatusCode::SERVICE_UNAVAILABLE, None, None),
        };
        let Ok(policy) = resolution.announcement.request_policy(&self.ports) else {
            return error_response(StatusCode::FORBIDDEN, None, None);
        };
        let Ok(start) = check_target(&policy, policy.start()) else {
            return error_response(StatusCode::FORBIDDEN, None, None);
        };
        if decoded_path(start).is_none_or(|path| reserved(&path)) {
            return error_response(StatusCode::FORBIDDEN, None, None);
        }
        let mut response = Response::small(
            StatusCode::SEE_OTHER,
            "text/html; charset=utf-8",
            Vec::new(),
        );
        response.headers.push(("Location".into(), start.to_owned()));
        if self
            .set_cookie(&mut response, &access, &label, None)
            .is_err()
        {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, None, None);
        }
        response
    }

    async fn proxy(
        &self,
        resolution: Resolution,
        request: &Request,
        origin: &str,
    ) -> (Response, bool) {
        let Ok(policy) = resolution.announcement.request_policy(&self.ports) else {
            return (error_response(StatusCode::FORBIDDEN, None, None), false);
        };
        let allowed = policy
            .methods()
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let fields =
            match request_headers(&request.headers, &request.method, origin, &policy.origin()) {
                Ok(fields) => fields,
                Err(error) => {
                    return (
                        error_response(status(error.status), None, Some(&allowed)),
                        false,
                    );
                }
            };
        if check_method(&policy, &request.method).is_err() {
            return (
                error_response(StatusCode::METHOD_NOT_ALLOWED, None, Some(&allowed)),
                false,
            );
        }
        let target = match check_target(&policy, &request.raw_target) {
            Ok(target) => target,
            Err(error) => {
                let status = if error.code == "target_denied" {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::BAD_REQUEST
                };
                return (error_response(status, None, None), false);
            }
        };
        let Some(path) = decoded_path(target) else {
            return (error_response(StatusCode::BAD_REQUEST, None, None), false);
        };
        if reserved(&path) {
            return (error_response(StatusCode::NOT_FOUND, None, None), false);
        }
        if !request.body.is_empty() {
            return (error_response(StatusCode::BAD_REQUEST, None, None), false);
        }
        let definition = RelayRequest {
            method: request.method.clone(),
            path: target.to_owned(),
            headers: fields,
            window: 8,
            timeout_ms: 60_000,
        };
        (self.upstream(resolution, definition).await, true)
    }

    async fn upstream(&self, resolution: Resolution, request: RelayRequest) -> Response {
        let method_is_head = request.method == "HEAD";
        let broker = self.service.broker.clone();
        let result =
            tokio::task::spawn_blocking(move || broker.open(resolution.authorization, request))
                .await;
        let stream = match result {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => return broker_error(error),
            Err(_) => return error_response(StatusCode::SERVICE_UNAVAILABLE, None, None),
        };
        let header = match stream.wait_head().await {
            Ok(head) => head,
            Err(error) => return broker_error(error),
        };
        let no_content_status = matches!(header.status, 204 | 304);
        let policy = response_headers(&header.headers);
        let Ok(mut policy) = policy else {
            stream.reject_provider();
            return error_response(StatusCode::BAD_GATEWAY, None, None);
        };
        if !(200..=599).contains(&header.status)
            || (header.body && (method_is_head || no_content_status))
            || (!header.body
                && !method_is_head
                && !no_content_status
                && policy.content_length.is_some_and(|size| size != 0))
        {
            stream.reject_provider();
            return error_response(StatusCode::BAD_GATEWAY, None, None);
        }
        if !policy
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        {
            policy.headers.push((
                "Content-Type".to_owned(),
                "application/octet-stream".to_owned(),
            ));
        }
        Response {
            status: status(header.status),
            headers: policy.headers,
            body: Body::Proxy(Proxy {
                stream,
                head: header,
                length: policy.content_length,
            }),
        }
    }

    fn set_cookie(
        &self,
        response: &mut Response,
        access: &RelayAccess,
        label: &str,
        born_at: Option<i64>,
    ) -> Result<(), ()> {
        let now = epoch_seconds();
        let value = self
            .cookies
            .issue(access, label, now, born_at)
            .map_err(|_| ())?;
        let age = cookie_max_age(now, born_at);
        let expires = now
            .checked_add(age)
            .and_then(|seconds| u64::try_from(seconds).ok())
            .and_then(|seconds| UNIX_EPOCH.checked_add(Duration::from_secs(seconds)))
            .ok_or(())?;
        let expires = httpdate::fmt_http_date(expires);
        response.headers.push(("Set-Cookie".to_owned(), format!(
            "{COOKIE_NAME}={value}; Expires={expires}; Max-Age={age}; Secure; HttpOnly; Path=/; SameSite=Lax"
        )));
        Ok(())
    }
}

fn capability_field(body: &[u8]) -> Option<String> {
    if !body.is_ascii() || body.contains(&b'&') {
        return None;
    }
    let (key, value) = std::str::from_utf8(body).ok()?.split_once('=')?;
    let key = percent_decode_str(key).decode_utf8().ok()?;
    if key != "capability" {
        return None;
    }
    let value = value.replace('+', " ");
    percent_decode_str(&value)
        .decode_utf8()
        .ok()
        .map(|value| value.into_owned())
}

fn reserved(path: &str) -> bool {
    path == "/_relay" || path.starts_with("/_relay/")
}

fn decoded_path(target: &str) -> Option<String> {
    let path = target.split('?').next()?;
    percent_decode_str(path)
        .decode_utf8()
        .ok()
        .map(|value| value.into_owned())
}

fn epoch_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or_default()
}

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn broker_error(error: RelayFailure) -> Response {
    error_response(status(error.status), error.retry_after, None)
}

pub(super) struct Response {
    status: StatusCode,
    headers: Vec<Header>,
    body: Body,
}

enum Body {
    Small(Vec<u8>),
    Proxy(Proxy),
}

struct Proxy {
    stream: RelayStream,
    head: Arc<ResponseHead>,
    length: Option<usize>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stream.close();
    }
}

impl Response {
    fn small(status: StatusCode, mime: &str, body: Vec<u8>) -> Self {
        let length = body.len().to_string();
        Self {
            status,
            headers: vec![
                ("Content-Type".to_owned(), mime.to_owned()),
                ("Content-Length".to_owned(), length),
                ("Content-Security-Policy".to_owned(), DEFAULT_CSP.to_owned()),
            ],
            body: Body::Small(body),
        }
    }

    pub(super) fn status(&self) -> StatusCode {
        self.status
    }
}

pub(super) fn transport_rejection(status: StatusCode) -> Response {
    Response::small(
        status,
        "text/plain; charset=utf-8",
        b"Request rejected.\n".to_vec(),
    )
}

pub(super) fn error_response(
    status: StatusCode,
    retry: Option<u64>,
    allow: Option<&str>,
) -> Response {
    let text = match status {
        StatusCode::BAD_REQUEST => "Requête invalide.\n",
        StatusCode::FORBIDDEN => "Accès refusé.\n",
        StatusCode::NOT_FOUND => "Introuvable.\n",
        StatusCode::METHOD_NOT_ALLOWED => "Méthode refusée.\n",
        StatusCode::PAYLOAD_TOO_LARGE => "Requête trop volumineuse.\n",
        StatusCode::TOO_MANY_REQUESTS => "Trop de tentatives.\n",
        StatusCode::INTERNAL_SERVER_ERROR => "Erreur interne.\n",
        _ => "Relais indisponible.\n",
    };
    let mut response = Response::small(
        status,
        "text/plain; charset=utf-8",
        text.as_bytes().to_vec(),
    );
    if let Some(wait) = retry {
        response
            .headers
            .push(("Retry-After".to_owned(), wait.to_string()));
    }
    if status == StatusCode::METHOD_NOT_ALLOWED {
        response
            .headers
            .push(("Allow".to_owned(), allow.unwrap_or("GET, HEAD").to_owned()));
    }
    response
}

fn enter() -> Response {
    let mut nonce = [0; 24];
    if getrandom::fill(&mut nonce).is_err() {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, None, None);
    }
    let nonce = URL_SAFE_NO_PAD.encode(nonce);
    // Under the listener's no-referrer policy, browsers submit this form with "Origin: null".
    // The page may name its origin to its own host, which is what the session check requires.
    let body = format!(
        concat!(
            "<!doctype html><html lang=\"fr\"><meta charset=\"utf-8\">",
            "<meta name=\"referrer\" content=\"same-origin\">",
            "<title>Ouverture de la ressource</title><body><p>Ouverture de la ressource…</p>",
            "<script nonce=\"{}\">",
            "const capability = location.hash.slice(1);",
            "history.replaceState(null, \"\", \"/_relay/enter\");",
            "if (capability) {{",
            "const form = document.createElement(\"form\");",
            "form.method = \"POST\"; form.action = \"/_relay/session\";",
            "const field = document.createElement(\"input\");",
            "field.type = \"hidden\"; field.name = \"capability\"; field.value = capability;",
            "form.appendChild(field); document.body.appendChild(form); form.submit();",
            "}}</script></body></html>"
        ),
        nonce
    );
    let mut response = Response::small(
        StatusCode::OK,
        "text/html; charset=utf-8",
        body.into_bytes(),
    );
    response
        .headers
        .retain(|(name, _)| name != "Content-Security-Policy");
    response.headers.push(("Content-Security-Policy".into(), format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
    )));
    response
}

pub(super) async fn write_response<S: AsyncWrite + Unpin>(
    outgoing: &mut S,
    method: &str,
    response: Response,
) -> io::Result<()> {
    let code = response.status;
    let body_allowed =
        method != "HEAD" && !matches!(code.as_u16(), 204 | 304) && code.as_u16() >= 200;
    let fixed = security_headers();
    let mut header = format!(
        "HTTP/1.1 {} {}\r\nDate: {}\r\n",
        code.as_u16(),
        code.canonical_reason().unwrap_or("Status"),
        httpdate::fmt_http_date(SystemTime::now())
    );
    let mut content_length = false;
    for (name, value) in response.headers {
        if fixed
            .iter()
            .any(|(fixed, _)| name.eq_ignore_ascii_case(fixed))
            || ["Connection", "Transfer-Encoding", "Date"]
                .iter()
                .any(|fixed| name.eq_ignore_ascii_case(fixed))
        {
            continue;
        }
        if !valid_header_name(&name) || !valid_header_value(&value) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        content_length |= name.eq_ignore_ascii_case("Content-Length");
        header.push_str(&format!("{name}: {value}\r\n"));
    }
    for (name, value) in fixed {
        header.push_str(&format!("{name}: {value}\r\n"));
    }
    let chunked = body_allowed && !content_length;
    if chunked {
        header.push_str("Transfer-Encoding: chunked\r\n");
    }
    header.push_str("Connection: close\r\n\r\n");

    match response.body {
        Body::Small(body) => {
            write_bytes(outgoing, header.as_bytes()).await?;
            if body_allowed {
                write_chunk(outgoing, &body, chunked).await?;
            }
        }
        Body::Proxy(proxy) => {
            write_guarded(outgoing, header.as_bytes(), &proxy.stream).await?;
            if !proxy.stream.acknowledge_head(&proxy.head) {
                return Err(io::Error::from(io::ErrorKind::ConnectionAborted));
            }
            if body_allowed && proxy.head.body {
                write_proxy_body(outgoing, &proxy, chunked).await?;
            }
        }
    }
    if chunked {
        write_bytes(outgoing, b"0\r\n\r\n").await?;
    }
    Ok(())
}

async fn write_proxy_body<S: AsyncWrite + Unpin>(
    outgoing: &mut S,
    proxy: &Proxy,
    chunked: bool,
) -> io::Result<()> {
    let mut total = 0usize;
    loop {
        let chunk = proxy
            .stream
            .next_chunk()
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::ConnectionAborted))?
            .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionAborted))?;
        total = total.saturating_add(chunk.data.len());
        if total > MAX_BODY_BYTES
            || proxy
                .length
                .is_some_and(|size| total > size || (chunk.last && total != size))
        {
            proxy.stream.reject_provider();
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let deadline = proxy
            .stream
            .observe()
            .deadline
            .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionAborted))?;
        tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            write_chunk(outgoing, &chunk.data, chunked),
        )
        .await
        .map_err(io::Error::from)??;
        if !proxy.stream.acknowledge_chunk(&chunk) {
            return Err(io::Error::from(io::ErrorKind::ConnectionAborted));
        }
        if chunk.last {
            return Ok(());
        }
    }
}

async fn write_guarded<S: AsyncWrite + Unpin>(
    outgoing: &mut S,
    bytes: &[u8],
    stream: &RelayStream,
) -> io::Result<()> {
    let deadline = stream
        .observe()
        .deadline
        .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionAborted))?;
    tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        write_bytes(outgoing, bytes),
    )
    .await
    .map_err(io::Error::from)?
}

async fn write_chunk<S: AsyncWrite + Unpin>(
    outgoing: &mut S,
    bytes: &[u8],
    chunked: bool,
) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    if chunked {
        let mut wire = format!("{:x}\r\n", bytes.len()).into_bytes();
        wire.extend_from_slice(bytes);
        wire.extend_from_slice(b"\r\n");
        write_bytes(outgoing, &wire).await
    } else {
        write_bytes(outgoing, bytes).await
    }
}
