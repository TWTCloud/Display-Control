// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;
use std::fmt;
use std::io;
use std::net::{Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderValue, Method, Request, header};
use data_encoding::HEXLOWER;
use http_body_util::{BodyExt as _, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;
use tokio::{
    net::{TcpStream, lookup_host},
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{
        self, CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme,
        client::{
            Resumption,
            danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        },
        crypto::{
            WebPkiSupportedAlgorithms, aws_lc_rs, verify_tls12_signature, verify_tls13_signature,
        },
        pki_types::{CertificateDer, ServerName, UnixTime},
    },
};

use crate::relay::policy::is_display_address;

pub(crate) const DEFAULT_AGENT_PORT: u16 = 8781;
const RESPONSE_LIMIT: usize = 1024 * 1024;
const DISPLAY_PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AgentHttpError {
    InvalidPairingDetails,
    HttpsRequired,
    CredentialsForbidden,
    InvalidUrl,
    InvalidFingerprint,
    FingerprintMismatch,
    AddressRefused,
    AgentUnreachable,
}

impl AgentHttpError {
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::InvalidPairingDetails => "invalid_pairing_details",
            Self::HttpsRequired => "https_url_required",
            Self::CredentialsForbidden => "url_credentials_forbidden",
            Self::InvalidUrl => "invalid_url",
            Self::InvalidFingerprint => "invalid_certificate_fingerprint",
            Self::FingerprintMismatch => "certificate_fingerprint_mismatch",
            Self::AddressRefused => "agent_address_refused",
            Self::AgentUnreachable => "agent_unreachable",
        }
    }

    pub(crate) const fn status(self) -> u16 {
        match self {
            Self::FingerprintMismatch => 502,
            Self::AgentUnreachable => 503,
            _ => 422,
        }
    }
}

impl fmt::Display for AgentHttpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for AgentHttpError {}

struct UrlParts<'a> {
    scheme: &'a str,
    host: &'a str,
    port: Option<&'a str>,
    credentials: bool,
    target: &'a str,
}

impl<'a> UrlParts<'a> {
    fn parse(value: &'a str) -> Option<Self> {
        let (scheme, after_scheme) = value.split_once("://")?;
        let end = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..end];
        let (userinfo, address) = authority.rsplit_once('@').unwrap_or(("", authority));
        let (host, port) = if let Some(bracketed) = address.strip_prefix('[') {
            let (host, suffix) = bracketed.split_once(']')?;
            let port = if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix(':')?)
            };
            let (ip, scope) = host.split_once('%').unwrap_or((host, ""));
            ip.parse::<Ipv6Addr>().ok()?;
            if host.contains('%')
                && (scope.is_empty()
                    || scope.chars().any(|c| {
                        c.is_whitespace() || c.is_control() || matches!(c, '%' | '[' | ']')
                    }))
            {
                return None;
            }
            (host, port)
        } else {
            let (host, port) = address
                .split_once(':')
                .map_or((address, None), |(host, port)| (host, Some(port)));
            if host.contains(|c: char| matches!(c, '[' | ']') || c.is_whitespace()) {
                return None;
            }
            (host, port)
        };
        let target = &after_scheme[end..];
        let target = target.split_once('#').map_or(target, |(path, _)| path);
        let target = match target.split_once('?') {
            Some((path, "")) => path,
            _ => target,
        };
        Some(Self {
            scheme,
            host,
            port,
            credentials: !userinfo.is_empty() && userinfo != ":",
            target,
        })
    }

    fn port_or(&self, default: u16) -> Result<u16, AgentHttpError> {
        let Some(port) = self.port.filter(|port| !port.is_empty()) else {
            return Ok(default);
        };
        if !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(AgentHttpError::InvalidPairingDetails);
        }
        match port.parse() {
            Ok(0) => Ok(default),
            Ok(port) => Ok(port),
            Err(_) => Err(AgentHttpError::InvalidPairingDetails),
        }
    }
}

fn dns_host(host: &str) -> Option<String> {
    if host.contains('%') {
        return None;
    }
    let ascii = if host.is_ascii() {
        host.to_ascii_lowercase()
    } else {
        url::Host::parse(host).ok()?.to_string()
    };
    let name = ascii.strip_suffix('.').unwrap_or(&ascii);
    name.split('.')
        .all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        })
        .then_some(ascii)
}

pub(crate) fn normalize_agent_url(value: &str) -> Result<String, AgentHttpError> {
    let value = value.trim();
    let url = if value.contains("://") {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(format!("https://{value}"))
    };
    let parts = UrlParts::parse(&url).ok_or(AgentHttpError::InvalidPairingDetails)?;
    let port = parts.port_or(DEFAULT_AGENT_PORT)?;
    let (host, scope) = parts.host.split_once('%').unwrap_or((parts.host, ""));
    let host = host.to_lowercase();
    if !parts.host.is_empty() && !host.contains(':') && dns_host(parts.host).is_none() {
        return Err(AgentHttpError::InvalidPairingDetails);
    }
    if parts.host.is_empty() || !parts.scheme.eq_ignore_ascii_case("https") {
        return Err(AgentHttpError::HttpsRequired);
    }
    if parts.credentials {
        return Err(AgentHttpError::CredentialsForbidden);
    }
    if !host.contains(':') {
        return Ok(format!("https://{host}:{port}"));
    }
    if scope.is_empty() {
        Ok(format!("https://[{host}]:{port}"))
    } else {
        Ok(format!("https://[{host}%{scope}]:{port}"))
    }
}

pub(crate) fn normalize_http_url(value: &str) -> Result<String, AgentHttpError> {
    let value = value.trim();
    let parts = UrlParts::parse(value).ok_or(AgentHttpError::InvalidUrl)?;
    if parts.host.is_empty()
        || !(parts.scheme.eq_ignore_ascii_case("http")
            || parts.scheme.eq_ignore_ascii_case("https"))
    {
        return Err(AgentHttpError::InvalidUrl);
    }
    if parts.credentials {
        return Err(AgentHttpError::CredentialsForbidden);
    }
    Ok(value.to_owned())
}

/// Extract the host spelling used for LAN aliases, including any IPv6 scope.
pub(crate) fn agent_url_host(url: &str) -> Option<String> {
    let parts = UrlParts::parse(url)?;
    if parts.host.is_empty() || !parts.scheme.eq_ignore_ascii_case("https") || parts.credentials {
        return None;
    }
    let host = match parts.host.split_once('%') {
        Some((host, scope)) => format!("{}%{scope}", host.to_lowercase()),
        None => parts.host.to_lowercase(),
    };
    Some(host)
}

struct AgentEndpoint<'a> {
    host: String,
    port: u16,
    target: &'a str,
}

impl<'a> AgentEndpoint<'a> {
    fn parse(url: &'a str) -> Result<Self, AgentHttpError> {
        let parts = UrlParts::parse(url).ok_or(AgentHttpError::HttpsRequired)?;
        if !parts.scheme.eq_ignore_ascii_case("https") || parts.host.is_empty() || parts.credentials
        {
            return Err(AgentHttpError::HttpsRequired);
        }
        let host = if parts.host.contains(':') {
            parts.host.to_owned()
        } else {
            dns_host(parts.host).ok_or(AgentHttpError::InvalidPairingDetails)?
        };
        Ok(Self {
            host,
            port: parts.port_or(443)?,
            target: parts.target,
        })
    }

    fn tls_host(&self) -> &str {
        let host = self.host.as_str();
        host.split_once('%').map_or(host, |(address, _)| address)
    }

    fn host_header(&self) -> String {
        let host = self.tls_host();
        let mut authority = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        if self.port != 443 {
            authority.push(':');
            authority.push_str(&self.port.to_string());
        }
        authority
    }
}

#[derive(Debug)]
enum CertificateTrust {
    Discover,
    Pinned(String),
}

#[derive(Debug)]
struct AgentCertificateVerifier {
    trust: CertificateTrust,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for AgentCertificateVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // The configured pin is the trust anchor for a self-signed LAN certificate.
        // The discovery handshake has no pin, but still verifies the handshake signature.
        if let CertificateTrust::Pinned(pin) = &self.trust
            && !bool::from(fingerprint(end_entity).as_bytes().ct_eq(pin.as_bytes()))
        {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn fingerprint(certificate: &CertificateDer<'_>) -> String {
    HEXLOWER.encode(&Sha256::digest(certificate.as_ref()))
}

fn handshake_error(error: io::Error) -> AgentHttpError {
    if matches!(
        error
            .get_ref()
            .and_then(|error| error.downcast_ref::<rustls::Error>()),
        Some(rustls::Error::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure
        ))
    ) {
        AgentHttpError::FingerprintMismatch
    } else {
        AgentHttpError::AgentUnreachable
    }
}

/// `agent_port` is given for an address that is not paired yet: it must then be a display's.
async fn connect(
    endpoint: &AgentEndpoint<'_>,
    trust: CertificateTrust,
    agent_port: Option<u16>,
) -> Result<TlsStream<TcpStream>, AgentHttpError> {
    let server_name = ServerName::try_from(endpoint.tls_host().to_owned())
        .map_err(|_| AgentHttpError::AgentUnreachable)?;
    let connector = tls_connector(trust)?;
    // The name is resolved once: the addresses checked are the ones used.
    let addresses: Vec<SocketAddr> = lookup_host((endpoint.host.as_str(), endpoint.port))
        .await
        .map_err(|_| AgentHttpError::AgentUnreachable)?
        .filter(|address| agent_port.is_none_or(|port| is_display_address(*address, port)))
        .collect();
    if addresses.is_empty() {
        return Err(AgentHttpError::AddressRefused);
    }
    let socket = TcpStream::connect(addresses.as_slice())
        .await
        .map_err(|_| AgentHttpError::AgentUnreachable)?;
    connector
        .connect(server_name, socket)
        .await
        .map_err(handshake_error)
}

fn tls_connector(trust: CertificateTrust) -> Result<TlsConnector, AgentHttpError> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let verifier = AgentCertificateVerifier {
        trust,
        algorithms: provider.signature_verification_algorithms,
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| AgentHttpError::AgentUnreachable)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    // Each request performs a full handshake and checks the presented certificate.
    config.resumption = Resumption::disabled();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// Verify the certificate on a socket whose IP address was already selected by the relay policy.
pub(crate) async fn tls_with_pin(
    socket: TcpStream,
    server_name: ServerName<'static>,
    pin: &str,
) -> Result<TlsStream<TcpStream>, AgentHttpError> {
    tls_connector(checked_pin(pin)?)?
        .connect(server_name, socket)
        .await
        .map_err(handshake_error)
}

fn checked_pin(pin: &str) -> Result<CertificateTrust, AgentHttpError> {
    if pin.len() != 64 || !pin.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AgentHttpError::InvalidFingerprint);
    }
    Ok(CertificateTrust::Pinned(pin.to_ascii_lowercase()))
}

/// Read the certificate fingerprint from a completed TLS handshake, with no HTTP exchange.
pub(crate) async fn fetch_fingerprint(
    url: &str,
    agent_port: u16,
    limit: Duration,
) -> Result<String, AgentHttpError> {
    let endpoint = AgentEndpoint::parse(url)?;
    let connection = connect(&endpoint, CertificateTrust::Discover, Some(agent_port));
    let socket = timeout(limit, connection)
        .await
        .map_err(|_| AgentHttpError::AgentUnreachable)??;
    socket
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|certificates| certificates.first())
        .map(fingerprint)
        .ok_or(AgentHttpError::AgentUnreachable)
}

/// Open a TLS stream for the exact origin selected by the kiosk.
pub(crate) async fn pinned_stream(
    origin: &str,
    pin: &str,
    limit: Duration,
) -> Result<TlsStream<TcpStream>, AgentHttpError> {
    let endpoint = AgentEndpoint::parse(origin)?;
    let name = ServerName::try_from(endpoint.tls_host().to_owned())
        .map_err(|_| AgentHttpError::AgentUnreachable)?;
    let tls = tls_connector(checked_pin(pin)?)?;
    let deadline = tokio::time::Instant::now() + limit;
    tokio::time::timeout_at(deadline, async {
        let socket = crate::remote::connector::bounded_tcp(endpoint.host, endpoint.port, deadline)
            .await
            .map_err(|_| AgentHttpError::AgentUnreachable)?;
        tls.connect(name, socket).await.map_err(handshake_error)
    })
    .await
    .map_err(|_| AgentHttpError::AgentUnreachable)?
}

/// Send a single request on the TLS connection that authenticated the configured pin.
pub(crate) async fn pinned_request(
    url: &str,
    pin: &str,
    method: Method,
    payload: Option<&Value>,
    token: Option<&str>,
    limit: Duration,
) -> Result<(u16, Value), AgentHttpError> {
    send(url, pin, method, payload, token, None, limit).await
}

/// Ask an agent to pair one of its displays.
pub(crate) async fn request_pairing(
    agent_url: &str,
    pin: &str,
    pairing: &Value,
    agent_port: u16,
    limit: Duration,
) -> Result<(u16, Value), AgentHttpError> {
    let url = format!("{agent_url}/v1/pairings");
    let agent_port = Some(agent_port);
    send(
        &url,
        pin,
        Method::POST,
        Some(pairing),
        None,
        agent_port,
        limit,
    )
    .await
}

async fn send(
    url: &str,
    pin: &str,
    method: Method,
    payload: Option<&Value>,
    token: Option<&str>,
    agent_port: Option<u16>,
    limit: Duration,
) -> Result<(u16, Value), AgentHttpError> {
    let endpoint = AgentEndpoint::parse(url)?;
    if pin.chars().count() != 64 {
        return Err(AgentHttpError::InvalidFingerprint);
    }
    let target = if endpoint.target.starts_with('/') {
        Cow::Borrowed(endpoint.target)
    } else {
        Cow::Owned(format!("/{}", endpoint.target))
    };
    let mut request = Request::builder()
        .method(method)
        .uri(target.as_ref())
        .header(header::HOST, endpoint.host_header())
        .header(header::ACCEPT, "application/json")
        .header(header::ACCEPT_ENCODING, "identity");
    let body = if let Some(payload) = payload {
        request = request.header(header::CONTENT_TYPE, "application/json");
        serde_json::to_vec(payload).map_err(|_| AgentHttpError::InvalidPairingDetails)?
    } else {
        Vec::new()
    };
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| AgentHttpError::InvalidPairingDetails)?;
        authorization.set_sensitive(true);
        request = request.header(header::AUTHORIZATION, authorization);
    }
    let request = request
        .body(Full::new(Bytes::from(body)))
        .map_err(|_| AgentHttpError::InvalidPairingDetails)?;

    timeout(limit, async {
        let socket = connect(
            &endpoint,
            CertificateTrust::Pinned(pin.to_ascii_lowercase()),
            agent_port,
        )
        .await?;
        exchange(socket, request).await
    })
    .await
    .map_err(|_| AgentHttpError::AgentUnreachable)?
}

pub(crate) async fn observe_lan_display(
    origin: &str,
    fingerprint: &str,
    display_id: &str,
    token: &str,
    limit: Duration,
) -> Result<(u16, Value), AgentHttpError> {
    let display = utf8_percent_encode(display_id, DISPLAY_PATH_SEGMENT);
    pinned_request(
        &format!("{origin}/v1/displays/{display}"),
        fingerprint,
        Method::GET,
        None,
        Some(token),
        limit,
    )
    .await
}

async fn exchange(
    socket: TlsStream<TcpStream>,
    request: Request<Full<Bytes>>,
) -> Result<(u16, Value), AgentHttpError> {
    let (mut sender, connection) = http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| AgentHttpError::AgentUnreachable)?;
    let response = async move {
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| AgentHttpError::AgentUnreachable)?;
        let status = response.status().as_u16();
        let mut body = response.into_body();
        let mut raw = Vec::new();
        while raw.len() < RESPONSE_LIMIT
            && let Some(frame) = body.frame().await
        {
            let frame = frame.map_err(|_| AgentHttpError::AgentUnreachable)?;
            if let Some(data) = frame.data_ref() {
                raw.extend_from_slice(&data[..data.len().min(RESPONSE_LIMIT - raw.len())]);
            }
        }
        let data = if raw.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw))
                .unwrap_or_else(|_| json!({"error": "invalid_json_response"}))
        };
        Ok((status, data))
    };
    // Drive both halves together so cancellation drops the socket and the in-flight response.
    tokio::pin!(response);
    let outcome = tokio::select! {
        outcome = &mut response => Some(outcome),
        _ = connection => None,
    };
    match outcome {
        Some(outcome) => outcome,
        None => response.await,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::net::{Ipv4Addr, TcpListener};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::{Json, Router, routing::get};
    use axum_server::tls_rustls::RustlsConfig;

    use super::*;

    #[test]
    fn agent_url_preserves_typed_hosts_and_validates_ports() {
        for (input, expected) in [
            ("192.0.2.11", "https://192.0.2.11:8781"),
            (" 192.0.2.11:9000 ", "https://192.0.2.11:9000"),
            ("https://Ecran-1.example/", "https://ecran-1.example:8781"),
            ("écran.example", "https://écran.example:8781"),
            ("salle_2.example", "https://salle_2.example:8781"),
            ("https://[2001:DB8::1]:443", "https://[2001:db8::1]:443"),
        ] {
            assert_eq!(normalize_agent_url(input).as_deref(), Ok(expected));
        }
        let long_label = format!("{}.example", "a".repeat(64));
        for input in [
            "mon écran",
            "192.0.2.11:port",
            "192.0.2.11:99999",
            "écran..example",
            "[2001:db8::1",
            &long_label,
        ] {
            assert_eq!(
                normalize_agent_url(input),
                Err(AgentHttpError::InvalidPairingDetails)
            );
        }
        assert_eq!(
            normalize_agent_url("http://screen.example"),
            Err(AgentHttpError::HttpsRequired)
        );
        assert_eq!(
            normalize_agent_url("https://fixture@screen.example"),
            Err(AgentHttpError::CredentialsForbidden)
        );
        assert_eq!(
            normalize_http_url(" http://screen.example/path?x=1#top ").unwrap(),
            "http://screen.example/path?x=1#top"
        );
        assert_eq!(
            normalize_http_url("https://my screen"),
            Err(AgentHttpError::InvalidUrl)
        );
        assert!(normalize_http_url("https://screen.example/a b").is_ok());
    }

    #[tokio::test]
    async fn only_a_pinned_handshake_delivers_an_http_request() {
        let directory = tempfile::tempdir().unwrap();
        let certificate = directory.path().join("agent.pem");
        let key = directory.path().join("agent.key");
        let output = Command::new("openssl")
            .args([
                "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            ])
            .arg("-out")
            .arg(&certificate)
            .arg("-keyout")
            .arg(&key)
            .args(["-subj", "/CN=fixture.example"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let pem = fs::read(certificate).unwrap();
        let der = rustls_pemfile::certs(&mut pem.as_slice())
            .next()
            .unwrap()
            .unwrap();
        let config = RustlsConfig::from_pem(pem, fs::read(key).unwrap())
            .await
            .unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/v1/health",
            get({
                let requests = Arc::clone(&requests);
                move || async move {
                    requests.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"ok": true}))
                }
            }),
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let url = format!("https://{address}/v1/health");
        let server = axum_server::from_tcp_rustls(listener, config).unwrap();
        let task = tokio::spawn(server.serve(app.into_make_service()));

        let limit = Duration::from_secs(5);
        let fingerprint = fetch_fingerprint(&url, address.port(), limit)
            .await
            .unwrap();
        assert_eq!(fingerprint, HEXLOWER.encode(&Sha256::digest(der.as_ref())));
        assert_eq!(requests.load(Ordering::SeqCst), 0);

        let wrong_pin = "00".repeat(32);
        assert_eq!(
            pinned_request(&url, &wrong_pin, Method::GET, None, None, limit).await,
            Err(AgentHttpError::FingerprintMismatch)
        );
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        assert_eq!(
            pinned_request(
                &url,
                &fingerprint.to_ascii_uppercase(),
                Method::GET,
                None,
                None,
                limit,
            )
            .await,
            Ok((200, json!({"ok": true})))
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1);

        // The same server is not a display when the agent of this machine has another port.
        let other_port = address.port() ^ 1;
        for name in [address.to_string(), format!("localhost:{}", address.port())] {
            let origin = format!("https://{name}");
            assert_eq!(
                fetch_fingerprint(&origin, other_port, limit).await,
                Err(AgentHttpError::AddressRefused),
                "{name}"
            );
            assert_eq!(
                request_pairing(&origin, &fingerprint, &json!({}), other_port, limit).await,
                Err(AgentHttpError::AddressRefused),
                "{name}"
            );
        }
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        task.abort();
    }
}
