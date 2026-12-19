// SPDX-License-Identifier: AGPL-3.0-only

//! One HTTP exchange on a socket selected from the operator's relay inventory.

use std::collections::HashSet;
use std::error::Error;
use std::future::{Future, poll_fn};
use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::pin::{Pin, pin};
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{Method, Request as HttpRequest, header};
use http_body_util::{BodyExt as _, Empty};
use hyper::body::{Body as _, Incoming};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::client::Resumption;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::{Instant, timeout_at};
use tokio_rustls::TlsConnector;

use crate::controller::agent_http::tls_with_pin;
use crate::relay::headers::{self, without_relay_cookie};
use crate::relay::policy::{
    RelayError, Resource, check_method, check_socket_address, check_target, rewrite_location,
};
use crate::relay::protocol::{Headers, MAX_DATA_BYTES, RelayRequest};

use super::TIMEOUT;

mod head;

const CONNECT: Duration = Duration::from_secs(5);
pub(super) const SILENCE: Duration = Duration::from_secs(15);
const BAD_REQUEST: RelayError = RelayError::new("bad_request");
const UNREACHABLE: RelayError = RelayError::new("target_unreachable");
const TOO_LARGE: RelayError = RelayError::new("too_large");
const TLS_ERROR: RelayError = RelayError::new("target_tls_error");
const REDIRECT_REFUSED: RelayError = RelayError::new("redirect_refused");

static DNS_SLOTS: Semaphore = Semaphore::const_new(8);
static TRUST_SLOT: Semaphore = Semaphore::const_new(1);
static SYSTEM_TLS: OnceLock<Option<TlsConnector>> = OnceLock::new();

pub(super) struct Request {
    http: HttpRequest<Empty<Bytes>>,
    target: String,
}

pub(super) fn prepare(resource: &Resource, request: &RelayRequest) -> Result<Request, RelayError> {
    check_method(resource, &request.method)?;
    let target = check_target(resource, &request.path)?;
    let method = Method::from_bytes(request.method.as_bytes()).map_err(|_| BAD_REQUEST)?;
    let mut http = HttpRequest::builder()
        .method(method)
        .uri(target)
        .header(header::HOST, resource.host_header())
        .header(header::CONNECTION, "close");
    for (name, value) in request_headers(resource, &request.headers)? {
        http = http.header(name, value);
    }
    Ok(Request {
        http: http.body(Empty::new()).map_err(|_| BAD_REQUEST)?,
        target: target.to_owned(),
    })
}

fn request_headers(resource: &Resource, pairs: &Headers) -> Result<Headers, RelayError> {
    if pairs.len() > headers::MAX_HEADERS {
        return Err(BAD_REQUEST);
    }
    let mut seen = HashSet::with_capacity(pairs.len());
    let mut accepted = Vec::new();
    let mut bytes = 0;
    for (name, value) in pairs {
        bytes += name.len() + value.len() + 4;
        let lower = name.to_ascii_lowercase();
        if bytes > headers::MAX_HEADER_BYTES
            || !headers::valid_header_name(name)
            || !headers::valid_header_value(value)
            || !seen.insert(lower.clone())
        {
            return Err(BAD_REQUEST);
        }
        let Some(name) = headers::request_header_name(&lower) else {
            continue;
        };
        let value = match name {
            "Origin" if *value != resource.origin() => return Err(BAD_REQUEST),
            "Cookie" => {
                let cookie = without_relay_cookie(value);
                if cookie.is_empty() {
                    continue;
                }
                cookie
            }
            _ => value.clone(),
        };
        accepted.push((name.to_owned(), value));
    }
    Ok(accepted)
}

pub(super) async fn open(
    resource: &Resource,
    request: Request,
    deadline: Instant,
) -> Result<Response, RelayError> {
    let addresses = resolve(resource, deadline).await?;
    let socket = connect(&addresses, deadline).await?;
    if resource.scheme() == "https" {
        let server_name =
            ServerName::try_from(resource.host().to_owned()).map_err(|_| TLS_ERROR)?;
        let tls_deadline = deadline.min(Instant::now() + SILENCE);
        let tls = if resource.tls_fingerprint().is_empty() {
            let connector = system_tls(tls_deadline).await?;
            timeout_at(tls_deadline, connector.connect(server_name, socket))
                .await
                .map_err(|_| TIMEOUT)?
                .map_err(|_| TLS_ERROR)?
        } else {
            timeout_at(
                tls_deadline,
                tls_with_pin(socket, server_name, resource.tls_fingerprint()),
            )
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|_| TLS_ERROR)?
        };
        exchange(resource, request, tls, deadline).await
    } else {
        exchange(resource, request, socket, deadline).await
    }
}

async fn resolve(resource: &Resource, deadline: Instant) -> Result<Vec<SocketAddr>, RelayError> {
    let port = resource.port();
    let addresses = if let Some(address) = resource.address() {
        vec![SocketAddr::new(address, port)]
    } else {
        let permit = timeout_at(deadline, DNS_SLOTS.acquire())
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|_| UNREACHABLE)?;
        let host = resource.host().to_owned();
        let resolve = spawn_blocking(move || {
            // Keep the slot even if the request stops waiting for the OS resolver.
            let _permit = permit;
            (host.as_str(), port)
                .to_socket_addrs()
                .map(|addresses| addresses.collect())
        });
        timeout_at(deadline, resolve)
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|_| UNREACHABLE)?
            .map_err(|_| UNREACHABLE)?
    };
    let mut seen = HashSet::new();
    let mut validated = Vec::new();
    for address in addresses {
        // A single denied result rules out the entire answer set before dialing.
        if address.port() != port {
            return Err(RelayError::new("target_denied"));
        }
        check_socket_address(resource, address)?;
        if seen.insert(address) {
            validated.push(address);
        }
    }
    Ok(validated)
}

async fn connect(addresses: &[SocketAddr], deadline: Instant) -> Result<TcpStream, RelayError> {
    let until = deadline.min(Instant::now() + CONNECT);
    for &address in addresses {
        if Instant::now() >= until {
            break;
        }
        if let Ok(Ok(socket)) = timeout_at(until, TcpStream::connect(address)).await {
            return Ok(socket);
        }
    }
    if Instant::now() >= deadline {
        Err(TIMEOUT)
    } else {
        Err(UNREACHABLE)
    }
}

async fn system_tls(deadline: Instant) -> Result<TlsConnector, RelayError> {
    if let Some(connector) = SYSTEM_TLS.get() {
        return connector.clone().ok_or(TLS_ERROR);
    }
    let permit = timeout_at(deadline, TRUST_SLOT.acquire())
        .await
        .map_err(|_| TIMEOUT)?
        .map_err(|_| TLS_ERROR)?;
    let load = spawn_blocking(move || {
        let _permit = permit;
        SYSTEM_TLS
            .get_or_init(|| {
                let certificates = rustls_native_certs::load_native_certs();
                let mut roots = RootCertStore::empty();
                roots.add_parsable_certificates(certificates.certs);
                if roots.is_empty() {
                    return None;
                }
                let mut config =
                    ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
                        .with_safe_default_protocol_versions()
                        .ok()?
                        .with_root_certificates(roots)
                        .with_no_client_auth();
                config.resumption = Resumption::disabled();
                Some(TlsConnector::from(Arc::new(config)))
            })
            .clone()
            .ok_or(TLS_ERROR)
    });
    timeout_at(deadline, load)
        .await
        .map_err(|_| TIMEOUT)?
        .map_err(|_| TLS_ERROR)?
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    resource: &Resource,
    request: Request,
    socket: S,
    deadline: Instant,
) -> Result<Response, RelayError> {
    let head_only = request.http.method() == Method::HEAD;
    let Request { http, target } = request;
    let mut builder = http1::Builder::new();
    builder
        .max_headers(headers::MAX_HEADERS)
        .max_header_size(headers::MAX_HEADER_BYTES)
        .max_buf_size(headers::MAX_HEADER_BYTES)
        .title_case_headers(true);
    let guarded_socket = TokioIo::new(head::GuardedIo::new(socket));
    let (mut sender, connection) = timeout_at(deadline, builder.handshake(guarded_socket))
        .await
        .map_err(|_| TIMEOUT)?
        .map_err(http_error)?;
    let mut driver = Driver {
        connection: Some(Box::pin(connection)),
        error: None,
    };
    let response = driver
        .drive(sender.send_request(http), deadline)
        .await?
        .map_err(|error| driver.error.unwrap_or_else(|| http_error(error)))?;
    let (parts, body) = response.into_parts();
    let status = parts.status.as_u16();
    if !(200..=599).contains(&status) {
        return Err(UNREACHABLE);
    }
    let has_body = !head_only && !matches!(status, 204 | 304);
    let expected = body.size_hint().exact();
    if has_body && expected.is_some_and(|size| size > headers::MAX_BODY_BYTES as u64) {
        return Err(TOO_LARGE);
    }
    Ok(Response {
        status,
        headers: response_headers(resource, &target, &parts.headers)?,
        has_body,
        _sender: sender,
        driver,
        body,
        buffered: Bytes::new(),
        size: 0,
        expected,
    })
}

fn response_headers(
    resource: &Resource,
    target: &str,
    received: &axum::http::HeaderMap,
) -> Result<Headers, RelayError> {
    if received.get_all(header::LOCATION).iter().count() > 1 {
        return Err(REDIRECT_REFUSED);
    }
    if received.get_all(header::SET_COOKIE).iter().count() > headers::MAX_TARGET_COOKIES {
        return Err(TOO_LARGE);
    }
    let mut accepted = Vec::new();
    for (name, value) in received {
        let Some(name) = headers::response_header_name(name.as_str()) else {
            continue;
        };
        let invalid = if name == "Location" {
            REDIRECT_REFUSED
        } else {
            UNREACHABLE
        };
        let value = std::str::from_utf8(value.as_bytes()).map_err(|_| invalid)?;
        if !headers::valid_header_value(value) {
            return Err(invalid);
        }
        let value = match name {
            "Location" => rewrite_location(resource, target, value)?,
            "Set-Cookie" => {
                if value.len() > headers::MAX_TARGET_COOKIE_BYTES {
                    return Err(TOO_LARGE);
                }
                let Some(cookie) = headers::target_cookie(value) else {
                    continue;
                };
                cookie
            }
            _ => value.to_owned(),
        };
        accepted.push((name.to_owned(), value));
    }
    Ok(accepted)
}

pub(super) struct Response {
    pub status: u16,
    pub headers: Headers,
    pub has_body: bool,
    _sender: http1::SendRequest<Empty<Bytes>>,
    driver: Driver,
    body: Incoming,
    buffered: Bytes,
    size: usize,
    expected: Option<u64>,
}

impl Response {
    pub(super) async fn next_chunk(
        &mut self,
        deadline: Instant,
    ) -> Result<Option<Bytes>, RelayError> {
        while self.buffered.is_empty() {
            let Some(frame) = self.driver.drive(self.body.frame(), deadline).await? else {
                if self
                    .expected
                    .is_some_and(|expected| self.size as u64 != expected)
                {
                    return Err(UNREACHABLE);
                }
                if self.expected.is_none()
                    && let Some(error) = self.driver.error
                {
                    return Err(error);
                }
                return Ok(None);
            };
            let frame =
                frame.map_err(|error| self.driver.error.unwrap_or_else(|| http_error(error)))?;
            if let Ok(bytes) = frame.into_data() {
                self.size += bytes.len();
                if self.size > headers::MAX_BODY_BYTES {
                    return Err(TOO_LARGE);
                }
                self.buffered = bytes;
            }
        }
        let size = self.buffered.len().min(MAX_DATA_BYTES);
        Ok(Some(self.buffered.split_to(size)))
    }
}

type Connection = Pin<Box<dyn Future<Output = Result<(), hyper::Error>> + Send>>;

struct Driver {
    connection: Option<Connection>,
    error: Option<RelayError>,
}

impl Driver {
    /// Poll the socket only while exchanging the head or reading a reserved chunk.
    async fn drive<F: Future>(
        &mut self,
        operation: F,
        deadline: Instant,
    ) -> Result<F::Output, RelayError> {
        let mut operation = pin!(operation);
        timeout_at(
            deadline,
            poll_fn(|context| {
                if let Poll::Ready(value) = operation.as_mut().poll(context) {
                    return Poll::Ready(Ok(value));
                }
                if let Some(connection) = &mut self.connection
                    && let Poll::Ready(closed) = connection.as_mut().poll(context)
                {
                    self.error = closed.err().map(http_error);
                    self.connection = None;
                }
                // Completion can enqueue a head or its last body frame during the final poll.
                if let Poll::Ready(value) = operation.as_mut().poll(context) {
                    return Poll::Ready(Ok(value));
                }
                if self.connection.is_none() {
                    Poll::Ready(Err(self.error.unwrap_or(UNREACHABLE)))
                } else {
                    Poll::Pending
                }
            }),
        )
        .await
        .map_err(|_| TIMEOUT)?
    }
}

fn http_error(error: hyper::Error) -> RelayError {
    if error.is_parse_too_large() {
        return TOO_LARGE;
    }
    let mut cause = error.source();
    while let Some(error) = cause {
        if error.downcast_ref::<head::HeadTooLarge>().is_some() {
            return TOO_LARGE;
        }
        if let Some(error) = error.downcast_ref::<io::Error>() {
            if error.kind() == io::ErrorKind::TimedOut {
                return TIMEOUT;
            }
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<head::HeadTooLarge>())
            {
                return TOO_LARGE;
            }
        }
        cause = error.source();
    }
    UNREACHABLE
}

#[cfg(test)]
mod tests;
