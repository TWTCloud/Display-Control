// SPDX-License-Identifier: AGPL-3.0-only

//! Enforce the target's raw response-head and inactivity budgets before HTTP fields are parsed.

use std::future::Future as _;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Sleep, sleep};

use crate::relay::headers::{MAX_HEADER_BYTES, MAX_HEADERS, valid_header_name};

use super::SILENCE;

#[derive(Debug, thiserror::Error)]
#[error("target response head exceeds its budget")]
pub(super) struct HeadTooLarge;

#[derive(Default)]
struct Head {
    bytes: usize,
    fields: usize,
    status: Option<u16>,
    line: Vec<u8>,
    done: bool,
}

impl Head {
    fn inspect(&mut self, data: &[u8]) -> io::Result<()> {
        for &byte in data {
            if self.done {
                break;
            }
            self.bytes += 1;
            if self.bytes > MAX_HEADER_BYTES {
                return Err(io::Error::other(HeadTooLarge));
            }
            self.line.push(byte);
            if byte == b'\n' {
                self.end_line()?;
                self.line.clear();
            }
        }
        Ok(())
    }

    fn end_line(&mut self) -> io::Result<()> {
        let line = self.line.strip_suffix(b"\r\n").ok_or_else(malformed)?;
        if line.contains(&b'\r') {
            return Err(malformed());
        }
        if let Some(status) = self.status {
            if line.is_empty() {
                self.done = status != 100;
                self.status = None;
            } else {
                self.fields += 1;
                if self.fields > MAX_HEADERS {
                    return Err(io::Error::other(HeadTooLarge));
                }
                let colon = line
                    .iter()
                    .position(|byte| *byte == b':')
                    .ok_or_else(malformed)?;
                let name = std::str::from_utf8(&line[..colon]).map_err(|_| malformed())?;
                if !valid_header_name(name) {
                    return Err(malformed());
                }
            }
        } else {
            let mut response = httparse::Response::new(&mut []);
            response.parse(&self.line).map_err(|_| malformed())?;
            self.status = Some(
                response
                    .code
                    .filter(|status| *status == 100 || (200..=599).contains(status))
                    .ok_or_else(malformed)?,
            );
        }
        Ok(())
    }
}

fn malformed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid target response head")
}

pub(super) struct GuardedIo<S> {
    inner: S,
    head: Head,
    read_idle: Option<Pin<Box<Sleep>>>,
    write_idle: Option<Pin<Box<Sleep>>>,
}

impl<S> GuardedIo<S> {
    pub(super) fn new(inner: S) -> Self {
        Self {
            inner,
            head: Head::default(),
            read_idle: None,
            write_idle: None,
        }
    }
}

fn poll_idle<T>(
    limit: &mut Option<Pin<Box<Sleep>>>,
    result: Poll<io::Result<T>>,
    cx: &mut Context<'_>,
) -> Poll<io::Result<T>> {
    if result.is_ready() {
        *limit = None;
        return result;
    }
    if limit
        .get_or_insert_with(|| Box::pin(sleep(SILENCE)))
        .as_mut()
        .poll(cx)
        .is_ready()
    {
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    } else {
        Poll::Pending
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for GuardedIo<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let result = Pin::new(&mut this.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = result {
            this.head.inspect(&buf.filled()[before..])?;
        }
        poll_idle(&mut this.read_idle, result, cx)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for GuardedIo<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_write(cx, data);
        poll_idle(&mut this.write_idle, result, cx)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_flush(cx);
        poll_idle(&mut this.write_idle, result, cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_shutdown(cx);
        poll_idle(&mut this.write_idle, result, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_octets_are_outside_the_response_head_budget() {
        let mut head = Head::default();
        head.inspect(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type:")
            .unwrap();
        head.inspect(b" text/plain\r\n\r\nbody\n").unwrap();
        assert!(head.done);
        assert_eq!(head.fields, 1);
        head.inspect(&vec![b'a'; MAX_HEADER_BYTES]).unwrap();
        assert!(head.bytes < MAX_HEADER_BYTES);
    }
}
