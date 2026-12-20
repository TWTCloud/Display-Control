// SPDX-License-Identifier: AGPL-3.0-only

//! A per-view tunnel for a provisioned, exact HTTPS origin.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener as StdListener};
use std::sync::Arc;
use std::time::Duration;

use axum::http::uri::Authority;
use rustls::ServerConfig;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_rustls::TlsAcceptor;
use url::{Origin, Url};

use crate::controller::agent_http::pinned_stream;

const MAX_HEADERS: usize = 32;
const MAX_REQUEST: usize = 4096;
const MAX_CONNECTIONS: usize = 16;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TLS_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const TUNNEL_ERROR: &str = "Impossible d’établir le tunnel TLS du kiosque.";

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Pin {
    origin: Origin,
    fingerprint: String,
}

impl Pin {
    pub fn new(url: &str, fingerprint: &str) -> Result<Self, String> {
        let origin = https_origin(url)
            .ok_or_else(|| "L’origine HTTPS épinglée du kiosque est invalide.".to_owned())?;
        if fingerprint.len() != 64 || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("L’empreinte TLS épinglée du kiosque est invalide.".to_owned());
        }
        Ok(Self {
            origin,
            fingerprint: fingerprint.to_ascii_lowercase(),
        })
    }

    pub fn permits_url(&self, url: &str) -> bool {
        https_origin(url).as_ref() == Some(&self.origin)
    }

    pub fn origin_url(&self) -> String {
        self.origin.ascii_serialization()
    }

    fn permits_connect(&self, raw: &str) -> bool {
        let Ok(authority) = raw.parse::<Authority>() else {
            return false;
        };
        !raw.contains('@')
            && authority.port_u16().is_some_and(|port| port != 0)
            && self.permits_url(&format!("https://{authority}"))
    }

    fn permits_host_header(&self, raw: &str) -> bool {
        raw.parse::<Authority>().is_ok()
            && !raw.contains('@')
            && self.permits_url(&format!("https://{raw}"))
    }

    pub fn host(&self) -> String {
        match &self.origin {
            Origin::Tuple(_, host, _) => host.to_string().trim_matches(['[', ']']).to_owned(),
            Origin::Opaque(_) => String::new(),
        }
    }
}

fn https_origin(value: &str) -> Option<Origin> {
    let (scheme, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if !scheme.eq_ignore_ascii_case("https")
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '@' | '\\'))
    {
        return None;
    }
    let url = Url::parse(value).ok()?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
    {
        return None;
    }
    Some(url.origin())
}

pub(super) struct Tunnel {
    address: SocketAddr,
    pem: String,
    listener: JoinHandle<()>,
}

impl Tunnel {
    pub fn start(runtime: &Handle, pin: Pin) -> Result<Self, String> {
        let certificate = rcgen::generate_simple_self_signed(vec![pin.host()])
            .map_err(|_| TUNNEL_ERROR.to_owned())?;
        let pem = certificate.cert.pem();
        let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            certificate.signing_key.serialize_der(),
        ));
        let mut server =
            ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|_| TUNNEL_ERROR.to_owned())?
                .with_no_client_auth()
                .with_single_cert(vec![certificate.cert.der().clone()], private_key)
                .map_err(|_| TUNNEL_ERROR.to_owned())?;
        server.alpn_protocols = vec![b"http/1.1".to_vec()];

        let listener =
            StdListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| TUNNEL_ERROR.to_owned())?;
        listener
            .set_nonblocking(true)
            .map_err(|_| TUNNEL_ERROR.to_owned())?;
        let address = listener.local_addr().map_err(|_| TUNNEL_ERROR.to_owned())?;
        let listener = {
            let _context = runtime.enter();
            TcpListener::from_std(listener).map_err(|_| TUNNEL_ERROR.to_owned())?
        };
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let listener = runtime.spawn(serve(listener, pin, acceptor));
        Ok(Self {
            address,
            pem,
            listener,
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn certificate_pem(&self) -> &str {
        &self.pem
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // Dropping the listener's task aborts its connection set. Closing a view
        // does not drain queued requests or wait for the remote controller.
        self.listener.abort();
    }
}

async fn serve(listener: TcpListener, pin: Pin, acceptor: TlsAcceptor) {
    let mut connections = JoinSet::new();
    let pin = Arc::new(pin);
    loop {
        tokio::select! {
            _ = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                let Ok((socket, _)) = accepted else {
                    return;
                };
                let pin = Arc::clone(&pin);
                let acceptor = acceptor.clone();
                connections.spawn(async move {
                    let _ = handle(socket, pin, acceptor).await;
                });
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrontError {
    BadRequest,
    Forbidden,
}

fn allowed_connect(request: &httparse::Request<'_, '_>, pin: &Pin) -> Result<(), FrontError> {
    let path = request.path.ok_or(FrontError::BadRequest)?;
    if request.method != Some("CONNECT") || !pin.permits_connect(path) {
        return Err(FrontError::Forbidden);
    }
    for header in request.headers.iter() {
        if header.name.eq_ignore_ascii_case("transfer-encoding")
            || (header.name.eq_ignore_ascii_case("content-length") && header.value != b"0")
        {
            return Err(FrontError::BadRequest);
        }
        if header.name.eq_ignore_ascii_case("host")
            && !std::str::from_utf8(header.value).is_ok_and(|host| pin.permits_host_header(host))
        {
            return Err(FrontError::Forbidden);
        }
    }
    Ok(())
}

async fn request(socket: &mut TcpStream, pin: &Pin) -> Result<(), FrontError> {
    let mut data = [0; MAX_REQUEST];
    let mut length = 0;
    while length < data.len() {
        let read = socket
            .read(&mut data[length..])
            .await
            .map_err(|_| FrontError::BadRequest)?;
        if read == 0 {
            return Err(FrontError::BadRequest);
        }
        length += read;
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut request = httparse::Request::new(&mut headers);
        match request.parse(&data[..length]) {
            Ok(httparse::Status::Complete(consumed)) if consumed == length => {
                return allowed_connect(&request, pin);
            }
            Ok(httparse::Status::Partial) => {}
            _ => return Err(FrontError::BadRequest),
        }
    }
    Err(FrontError::BadRequest)
}

async fn handle(mut socket: TcpStream, pin: Arc<Pin>, acceptor: TlsAcceptor) -> io::Result<()> {
    let denial = match timeout(REQUEST_TIMEOUT, request(&mut socket, &pin)).await {
        Ok(Ok(())) => None,
        Ok(Err(FrontError::Forbidden)) => Some("403 Forbidden"),
        Ok(Err(FrontError::BadRequest)) => Some("400 Bad Request"),
        Err(_) => Some("408 Request Timeout"),
    };
    if let Some(denial) = denial {
        return reply(&mut socket, denial).await;
    }

    let origin = pin.origin_url();
    let Ok(upstream) = pinned_stream(&origin, &pin.fingerprint, CONNECT_TIMEOUT).await else {
        return reply(&mut socket, "502 Bad Gateway").await;
    };
    reply(&mut socket, "200 Connection established").await?;
    let downstream = timeout(TLS_TIMEOUT, acceptor.accept(socket)).await??;
    forward(downstream, upstream).await
}

async fn reply(socket: &mut TcpStream, status: &str) -> io::Result<()> {
    let response = format!("HTTP/1.1 {status}\r\n\r\n");
    timeout(REQUEST_TIMEOUT, socket.write_all(response.as_bytes())).await?
}

async fn forward<A, B>(downstream: A, upstream: B) -> io::Result<()>
where
    A: AsyncRead + AsyncWrite,
    B: AsyncRead + AsyncWrite,
{
    let (client_read, client_write) = tokio::io::split(downstream);
    let (server_read, server_write) = tokio::io::split(upstream);
    let (active, mut activity) = watch::channel(Instant::now());
    let copy = async {
        tokio::try_join!(
            pipe(client_read, server_write, &active),
            pipe(server_read, client_write, &active)
        )
        .map(|_| ())
    };
    let idle = async {
        loop {
            let deadline = *activity.borrow_and_update() + IDLE_TIMEOUT;
            tokio::select! {
                biased;
                changed = activity.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                () = sleep_until(deadline) => return,
            }
        }
    };
    tokio::select! {
        result = copy => result,
        () = idle => Ok(()),
    }
}

async fn pipe<R, W>(mut reader: R, mut writer: W, active: &watch::Sender<Instant>) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = [0; 8192];
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 {
            return writer.shutdown().await;
        }
        writer.write_all(&buffer[..count]).await?;
        writer.flush().await?;
        active.send_replace(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn connect_is_limited_to_the_exact_origin_port() {
        let pin = Pin::new("https://controller.example.test:8443/login", FP).unwrap();
        assert!(pin.permits_connect("controller.example.test:8443"));
        assert!(!pin.permits_connect("controller.example.test:8444"));
        assert!(!pin.permits_connect("controller.example.test"));
        assert!(!pin.permits_connect("www.controller.example.test:8443"));
        assert!(!pin.permits_url("http://controller.example.test:8443/"));
        assert!(pin.permits_url("https://CONTROLLER.example.test:8443/static/site.css"));
    }

    #[test]
    fn default_https_port_and_bracketed_ip_match_as_origins() {
        let pin = Pin::new("https://[2001:db8::1]", FP).unwrap();
        assert!(pin.permits_connect("[2001:0db8::1]:443"));
        assert!(!pin.permits_connect("[2001:db8::1]:444"));
        assert!(pin.permits_url("https://[2001:db8::1]:443/"));
    }

    #[test]
    fn only_connect_for_the_provisioned_authority_is_accepted() {
        let pin = Pin::new("https://controller.example.test:8443", FP).unwrap();
        let mut headers = [httparse::EMPTY_HEADER; 4];
        let mut request = httparse::Request::new(&mut headers);
        request
            .parse(b"CONNECT controller.example.test:8443 HTTP/1.1\r\nHost: controller.example.test:8443\r\n\r\n")
            .unwrap();
        assert_eq!(allowed_connect(&request, &pin), Ok(()));
        assert_eq!(
            allowed_connect(
                &request,
                &Pin::new("https://controller.example.test:8444", FP).unwrap()
            ),
            Err(FrontError::Forbidden)
        );
    }
}
