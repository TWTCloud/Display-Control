// SPDX-License-Identifier: AGPL-3.0-only

//! Bounded HTTP/1.1 transport for the isolated relay listener.

use std::collections::HashSet;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, rustls::ServerConfig};

use super::front::{RelayFront, transport_rejection, write_response};

const MAX_CONNECTIONS: usize = 96;
const READ_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REQUEST_LINE: usize = 4096;
const MAX_HEADER_BYTES: usize = 8192;
const MAX_HEADERS: usize = 40;
const MAX_INPUT_BYTES: usize = 65_536;

pub(super) struct Request {
    pub(super) method: String,
    pub(super) raw_target: String,
    pub(super) headers: Vec<(String, String)>,
    pub(super) body: Vec<u8>,
}

impl Request {
    pub(super) fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map_or("", |(_, value)| value)
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.headers
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case(name))
    }
}

struct RequestError(StatusCode);

fn header_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .map(|offset| offset + 4)
}

async fn read_request<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<Option<Request>, RequestError> {
    let bad = || RequestError(StatusCode::BAD_REQUEST);
    let mut buffer = Vec::with_capacity(MAX_HEADER_BYTES);
    let mut chunk = [0; 2048];
    let end = loop {
        if let Some(end) = header_end(&buffer) {
            break end;
        }
        let line = buffer.windows(2).position(|pair| pair == b"\r\n");
        if line.map_or(buffer.len() > MAX_REQUEST_LINE, |end| {
            end + 2 > MAX_REQUEST_LINE
        }) {
            return Err(RequestError(StatusCode::URI_TOO_LONG));
        }
        if line.is_some_and(|end| buffer.len() - end - 2 > MAX_HEADER_BYTES + 2) {
            return Err(RequestError(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE));
        }
        let count = stream.read(&mut chunk).await.map_err(|_| bad())?;
        if count == 0 {
            return if buffer.is_empty() {
                Ok(None)
            } else {
                Err(bad())
            };
        }
        buffer.extend_from_slice(&chunk[..count]);
    };
    let line_end = buffer
        .windows(2)
        .position(|pair| pair == b"\r\n")
        .ok_or_else(bad)?;
    if line_end + 2 > MAX_REQUEST_LINE {
        return Err(RequestError(StatusCode::URI_TOO_LONG));
    }
    if end - line_end - 4 > MAX_HEADER_BYTES {
        return Err(RequestError(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE));
    }
    let line = std::str::from_utf8(&buffer[..line_end]).map_err(|_| bad())?;
    let mut words = line.split(' ');
    let method = words
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(bad)?;
    let target = words
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(bad)?;
    if words.next() != Some("HTTP/1.1")
        || words.next().is_some()
        || !target.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
    {
        return Err(bad());
    }
    let mut slots = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut slots);
    match parsed.parse(&buffer[..end]) {
        Ok(httparse::Status::Complete(size)) if size == end => {}
        Err(httparse::Error::TooManyHeaders) => {
            return Err(RequestError(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE));
        }
        _ => return Err(bad()),
    }
    let mut request = Request {
        method: method.to_owned(),
        raw_target: target.to_owned(),
        headers: Vec::new(),
        body: Vec::new(),
    };
    let mut names = HashSet::new();
    for header in parsed.headers {
        if !names.insert(header.name.to_ascii_lowercase())
            || !header
                .value
                .iter()
                .all(|byte| *byte == b'\t' || (0x20..=0x7e).contains(byte))
        {
            return Err(bad());
        }
        let value = std::str::from_utf8(header.value).map_err(|_| bad())?;
        request
            .headers
            .push((header.name.to_owned(), value.to_owned()));
    }
    if request.has("transfer-encoding") || request.has("expect") {
        return Err(bad());
    }
    let length = if request.has("content-length") {
        let value = request.header("content-length");
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(bad());
        }
        let normalized = value.trim_start_matches('0');
        let length = if normalized.is_empty() {
            0
        } else {
            normalized
                .parse::<usize>()
                .map_err(|_| RequestError(StatusCode::PAYLOAD_TOO_LARGE))?
        };
        if length > MAX_INPUT_BYTES {
            return Err(RequestError(StatusCode::PAYLOAD_TOO_LARGE));
        }
        length
    } else {
        0
    };
    let already_read = length.min(buffer.len() - end);
    request.body.resize(length, 0);
    request.body[..already_read].copy_from_slice(&buffer[end..end + already_read]);
    stream
        .read_exact(&mut request.body[already_read..])
        .await
        .map_err(|_| bad())?;
    Ok(Some(request))
}

pub(super) async fn write_bytes<S: AsyncWrite + Unpin>(
    stream: &mut S,
    bytes: &[u8],
) -> io::Result<()> {
    timeout(WRITE_TIMEOUT, async {
        stream.write_all(bytes).await?;
        stream.flush().await
    })
    .await
    .map_err(io::Error::from)?
}

pub async fn serve(
    listener: TcpListener,
    tls: Arc<ServerConfig>,
    app: Arc<RelayFront>,
) -> io::Result<()> {
    let acceptor = TlsAcceptor::from(tls);
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        let incoming = tokio::select! {
            incoming = listener.accept() => Some(incoming?),
            _ = connections.join_next(), if !connections.is_empty() => None,
        };
        let Some((socket, peer)) = incoming else {
            continue;
        };
        let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
            continue;
        };
        let acceptor = acceptor.clone();
        let app = Arc::clone(&app);
        connections.spawn(async move {
            let _permit = permit;
            if let Ok(Ok(stream)) = timeout(READ_TIMEOUT, acceptor.accept(socket)).await {
                connection(stream, app, peer).await;
            }
        });
    }
}

pub(super) async fn connection<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    app: Arc<RelayFront>,
    peer: SocketAddr,
) {
    let started = tokio::time::Instant::now();
    let read = timeout(READ_TIMEOUT, read_request(&mut stream)).await;
    let (mut incoming, mut outgoing) = tokio::io::split(stream);
    let (method, response) = match read {
        Ok(Ok(Some(request))) => {
            let method = request.method.clone();
            let mut probe = [0; 1];
            let response = tokio::select! {
                response = app.dispatch(request, peer) => response,
                _ = incoming.read(&mut probe) => return,
            };
            (method, response)
        }
        Ok(Err(error)) => (String::new(), transport_rejection(error.0)),
        Ok(Ok(None)) | Err(_) => return,
    };
    let status = response.status();
    let _ = write_response(&mut outgoing, &method, response).await;
    let _ = timeout(WRITE_TIMEOUT, outgoing.shutdown()).await;
    let method = match method.as_str() {
        "GET" => "GET",
        "HEAD" => "HEAD",
        "POST" => "POST",
        _ => "OTHER",
    };
    eprintln!(
        "relay event=http method={method} status={} duration_ms={}",
        status.as_u16(),
        started.elapsed().as_millis()
    );
}
