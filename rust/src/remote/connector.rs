// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{Resumption, verify_server_name};
use rustls::crypto::{
    WebPkiSupportedAlgorithms, aws_lc_rs, verify_tls12_signature, verify_tls13_signature,
};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
};
use subtle::ConstantTimeEq;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout_at};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_tungstenite::tungstenite::{
    Error as WebSocketError, http::Uri, protocol::WebSocketConfig,
};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_CONNECT_CANDIDATES: usize = 16;

static DNS_SLOT: Semaphore = Semaphore::const_new(1);

pub type RemoteSocket = WebSocketStream<TlsStream<TcpStream>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ConnectError {
    #[error("invalid remote WebSocket URL")]
    InvalidUrl,
    #[error("remote TLS trust configuration unavailable")]
    TrustUnavailable,
    #[error("invalid pinned remote certificate")]
    InvalidCertificate,
    #[error("remote handshake timed out")]
    HandshakeTimeout,
    #[error("remote name resolution failed")]
    Dns,
    #[error("remote TCP connection failed")]
    Tcp,
    #[error("remote TLS handshake failed")]
    Tls,
    #[error("remote WebSocket upgrade failed")]
    Upgrade,
    #[error("remote WebSocket upgrade returned HTTP {0}")]
    HttpStatus(u16),
}

impl ConnectError {
    pub fn status(self) -> Option<u16> {
        match self {
            Self::HttpStatus(status) => Some(status),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct RemoteConnector {
    tls: TlsConnector,
}

impl RemoteConnector {
    pub fn system() -> Result<Self, ConnectError> {
        let native = rustls_native_certs::load_native_certs();
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(native.certs);
        if roots.is_empty() {
            return Err(ConnectError::TrustUnavailable);
        }
        let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|_| ConnectError::TrustUnavailable)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self::with_config(config))
    }

    pub fn pinned_certificate(pem: &[u8]) -> Result<Self, ConnectError> {
        let invalid = ConnectError::InvalidCertificate;
        let mut input = pem;
        let mut certificates = rustls_pemfile::certs(&mut input);
        let der = certificates.next().ok_or(invalid)?.map_err(|_| invalid)?;
        if certificates.next().is_some() {
            return Err(invalid);
        }
        let (remaining, parsed) =
            x509_parser::parse_x509_certificate(der.as_ref()).map_err(|_| invalid)?;
        if !remaining.is_empty()
            || parsed
                .key_usage()
                .map_err(|_| invalid)?
                .is_some_and(|usage| !usage.value.digital_signature())
            || parsed
                .extended_key_usage()
                .map_err(|_| invalid)?
                .is_some_and(|usage| !usage.value.server_auth)
        {
            return Err(invalid);
        }
        let validity = parsed.validity();
        let not_before = validity.not_before.timestamp();
        let not_after = validity.not_after.timestamp();
        if not_before > not_after {
            return Err(invalid);
        }

        let provider = aws_lc_rs::default_provider();
        let verifier = PinnedVerifier {
            der,
            not_before,
            not_after,
            algorithms: provider.signature_verification_algorithms,
        };
        let config = ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .map_err(|_| ConnectError::TrustUnavailable)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        Ok(Self::with_config(config))
    }

    fn with_config(mut config: ClientConfig) -> Self {
        // Check the certificate on every connection, including when a pin has expired.
        config.resumption = Resumption::disabled();
        Self {
            tls: TlsConnector::from(Arc::new(config)),
        }
    }

    pub async fn connect(
        &self,
        wss_url: &str,
        max_message_size: usize,
        timeout: Duration,
    ) -> Result<RemoteSocket, ConnectError> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(ConnectError::HandshakeTimeout)?;
        let url = RemoteUrl::parse(wss_url, "wss")?;
        let uri = url.request_uri()?;
        let configuration = WebSocketConfig::default()
            .max_message_size(Some(max_message_size))
            .max_frame_size(Some(max_message_size));
        let result = timeout_at(deadline, async {
            let tcp = bounded_tcp(url.host, url.port, deadline).await?;
            let tls = self
                .tls
                .connect(url.server_name, tcp)
                .await
                .map_err(|_| ConnectError::Tls)?;
            client_async_with_config(uri, tls, Some(configuration))
                .await
                .map(|(socket, _)| socket)
                .map_err(upgrade_error)
        })
        .await;
        if Instant::now() >= deadline {
            return Err(ConnectError::HandshakeTimeout);
        }
        result.map_err(|_| ConnectError::HandshakeTimeout)?
    }
}

pub(crate) async fn bounded_tcp(
    host: String,
    port: u16,
    deadline: Instant,
) -> Result<TcpStream, ConnectError> {
    let addresses = resolve(host, port, deadline).await?;
    connect_tcp(addresses).await
}

fn upgrade_error(error: WebSocketError) -> ConnectError {
    match error {
        WebSocketError::Http(response) => ConnectError::HttpStatus(response.status().as_u16()),
        _ => ConnectError::Upgrade,
    }
}

#[derive(Debug)]
struct PinnedVerifier {
    der: CertificateDer<'static>,
    not_before: i64,
    not_after: i64,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // An explicitly provisioned certificate is the trust anchor for this mode.
        if !bool::from(end_entity.as_ref().ct_eq(self.der.as_ref())) {
            return Err(CertificateError::ApplicationVerificationFailure.into());
        }
        let now = i64::try_from(now.as_secs()).map_err(|_| CertificateError::Expired)?;
        if now < self.not_before {
            return Err(CertificateError::NotValidYet.into());
        }
        if now > self.not_after {
            return Err(CertificateError::Expired.into());
        }
        verify_server_name(&ParsedCertificate::try_from(end_entity)?, server_name)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, certificate, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, certificate, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

pub fn websocket_url(https_origin: &str, path: &str) -> Result<String, ConnectError> {
    let origin = RemoteUrl::parse(https_origin.trim(), "https")?;
    if !matches!(origin.suffix, "" | "/") || !path.starts_with('/') || path.contains('#') {
        return Err(ConnectError::InvalidUrl);
    }
    let url = format!("wss://{}{path}", origin.authority);
    url.parse::<Uri>().map_err(|_| ConnectError::InvalidUrl)?;
    Ok(url)
}

struct RemoteUrl<'a> {
    authority: String,
    host: String,
    port: u16,
    server_name: ServerName<'static>,
    suffix: &'a str,
}

impl<'a> RemoteUrl<'a> {
    fn parse(value: &'a str, scheme: &str) -> Result<Self, ConnectError> {
        let invalid = ConnectError::InvalidUrl;
        let (prefix, rest) = value.split_once("://").ok_or(invalid)?;
        if !prefix.eq_ignore_ascii_case(scheme)
            || value.contains(|c: char| c.is_control() || c.is_whitespace() || c == '\\')
        {
            return Err(invalid);
        }

        let (authority, suffix) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        if authority.contains(['@', '%']) {
            return Err(invalid);
        }
        let (host, port_suffix) = if let Some(after_bracket) = authority.strip_prefix('[') {
            let (host, port_suffix) = after_bracket.split_once(']').ok_or(invalid)?;
            host.parse::<Ipv6Addr>().map_err(|_| invalid)?;
            (host, port_suffix)
        } else {
            authority.split_at(authority.find(':').unwrap_or(authority.len()))
        };
        let port = match port_suffix {
            "" | ":" => 443,
            suffix => {
                let digits = suffix.strip_prefix(':').ok_or(invalid)?;
                if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(invalid);
                }
                match digits.parse::<u16>().map_err(|_| invalid)? {
                    0 => 443,
                    port => port,
                }
            }
        };
        let (authority, host) = if host.is_ascii() {
            (authority.to_owned(), host.to_owned())
        } else {
            let url::Host::Domain(host) = url::Host::parse(host).map_err(|_| invalid)? else {
                return Err(invalid);
            };
            (format!("{host}{port_suffix}"), host)
        };
        let server_name = ServerName::try_from(host.clone()).map_err(|_| invalid)?;
        Ok(Self {
            authority,
            host,
            port,
            server_name,
            suffix,
        })
    }

    fn request_uri(&self) -> Result<Uri, ConnectError> {
        let target = self
            .suffix
            .split_once('#')
            .map_or(self.suffix, |(target, _)| target);
        let target = match target.split_once('?') {
            Some((path, "")) => path,
            _ => target,
        };
        let initial_slash = if target.starts_with('/') { "" } else { "/" };
        format!("wss://{}{initial_slash}{target}", self.authority)
            .parse()
            .map_err(|_| ConnectError::InvalidUrl)
    }
}

async fn resolve(
    host: String,
    port: u16,
    deadline: Instant,
) -> Result<Vec<SocketAddr>, ConnectError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    // A timed-out caller leaves the permit with the blocking lookup until libc returns.
    let slot = DNS_SLOT.acquire().await.map_err(|_| ConnectError::Dns)?;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        if Instant::now() >= deadline {
            return Err(ConnectError::HandshakeTimeout);
        }
        let addresses = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|_| ConnectError::Dns)?;
        Ok(connect_candidates(addresses))
    })
    .await
    .map_err(|_| ConnectError::Dns)?
}

fn connect_candidates(addresses: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut families = [VecDeque::new(), VecDeque::new()];
    let mut first_family = None;
    for address in addresses {
        let family = if address.is_ipv6() { 1 } else { 0 };
        first_family.get_or_insert(family);
        let candidates = &mut families[family];
        if candidates.len() < MAX_CONNECT_CANDIDATES && !candidates.contains(&address) {
            candidates.push_back(address);
        }
        if families
            .iter()
            .all(|family| family.len() == MAX_CONNECT_CANDIDATES)
        {
            break;
        }
    }
    let Some(mut family) = first_family else {
        return Vec::new();
    };
    let mut candidates = Vec::with_capacity(MAX_CONNECT_CANDIDATES);
    while candidates.len() < MAX_CONNECT_CANDIDATES {
        let address = families[family]
            .pop_front()
            .or_else(|| families[1 - family].pop_front());
        let Some(address) = address else {
            break;
        };
        candidates.push(address);
        family = 1 - family;
    }
    candidates
}

async fn connect_tcp(addresses: Vec<SocketAddr>) -> Result<TcpStream, ConnectError> {
    let mut attempts: FuturesUnordered<_> = addresses.into_iter().map(TcpStream::connect).collect();
    while let Some(attempt) = attempts.next().await {
        if let Ok(socket) = attempt {
            return Ok(socket);
        }
    }
    Err(ConnectError::Tcp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wss_origin_keeps_explicit_ports_and_bracketed_ipv6() {
        assert_eq!(
            websocket_url(" HTTPS://Portal.Example:443/ ", "/v2/readers/ws").unwrap(),
            "wss://Portal.Example:443/v2/readers/ws"
        );
        assert_eq!(
            websocket_url("https://[2001:db8::1]:8443", "/v1/agent/ws").unwrap(),
            "wss://[2001:db8::1]:8443/v1/agent/ws"
        );
    }

    #[test]
    fn https_origin_has_no_path_query_or_fragment() {
        for origin in [
            "https://portal.example/subpath",
            "https://portal.example/?",
            "https://portal.example/#",
            "http://portal.example",
            "https://user@portal.example",
            "https://portal.example:65536",
        ] {
            assert_eq!(
                websocket_url(origin, "/v1/agent/ws"),
                Err(ConnectError::InvalidUrl)
            );
        }
    }

    #[test]
    fn wss_request_preserves_host_and_path_query() {
        let target = RemoteUrl::parse(
            "wss://Portal.Example:8443/path/../ws?mode=reader%3F?",
            "wss",
        )
        .unwrap();
        let request = target.request_uri().unwrap();
        assert_eq!(target.host, "Portal.Example");
        assert_eq!(target.port, 8443);
        assert_eq!(request.authority().unwrap().as_str(), "Portal.Example:8443");
        assert_eq!(
            request.path_and_query().unwrap().as_str(),
            "/path/../ws?mode=reader%3F?"
        );
    }

    #[test]
    fn tcp_candidates_keep_resolver_order_and_room_for_both_families() {
        let v6_first = "[2001:db8::1]:443".parse::<SocketAddr>().unwrap();
        let v4_first = "192.0.2.1:443".parse::<SocketAddr>().unwrap();
        let v6_rest = (2..=20).map(|id| {
            format!("[2001:db8::{id}]:443")
                .parse::<SocketAddr>()
                .unwrap()
        });
        let input = [v6_first, v6_first]
            .into_iter()
            .chain(v6_rest)
            .chain([v4_first, v4_first]);

        let candidates = connect_candidates(input);
        assert_eq!(candidates.len(), MAX_CONNECT_CANDIDATES);
        assert_eq!(candidates[0], v6_first);
        assert_eq!(candidates[1], v4_first);
        assert_eq!(
            candidates[2],
            "[2001:db8::2]:443".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            connect_candidates([v4_first, v6_first, v4_first]),
            [v4_first, v6_first]
        );
    }
}
