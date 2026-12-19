// SPDX-License-Identifier: AGPL-3.0-only

//! The WebSocket exchange after the reader route has authorized the upgrade.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
use serde_json::Value;
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout, timeout_at};

use crate::reader::hub::{Link, Outbox, ReaderHub};
use crate::reader::protocol::{self, ClientKind, ClientMessage, Fields, HELLO_TIMEOUT, HelloV2};
use crate::reader::service::Identity;
use crate::surfaces::SurfaceError;

use super::epoch_seconds;

const LIVENESS_INTERVAL: Duration = Duration::from_secs(1);
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
enum End {
    TransportClosed,
    HubClosed(&'static str),
    Protocol(&'static str),
    Internal,
}

impl End {
    fn failure(code: &'static str) -> Self {
        if protocol::ERROR_CODES.contains(&code) {
            Self::Protocol(code)
        } else {
            Self::Internal
        }
    }
}

pub(super) async fn serve(
    mut socket: WebSocket,
    hub: Arc<ReaderHub>,
    identity: Identity,
    cookie: String,
) {
    let (link, mut outbox) = Link::new();
    let connected = establish(&mut socket, hub, link, identity, cookie).await;
    let end = match &connected {
        Ok(connected) => exchange(&mut socket, connected, &mut outbox).await,
        Err(end) => *end,
    };
    finish(&mut socket, &mut outbox, end).await;
}

async fn establish(
    socket: &mut WebSocket,
    hub: Arc<ReaderHub>,
    link: Link,
    identity: Identity,
    cookie: String,
) -> Result<Connected, End> {
    let mut hello = read_hello(socket).await?;
    let ticket = std::mem::take(&mut hello.ticket);
    work(move || {
        // The credentials are confined to this handshake, before the hub gets a link.
        let confirmed = hub
            .service
            .consume_ticket(&cookie, &ticket, Some(identity.generation), epoch_seconds())
            .map_err(|error| End::failure(error.code()))?;
        drop(cookie);
        drop(ticket);
        if confirmed.session_id != identity.session_id
            || confirmed.surface_id != identity.surface_id
            || confirmed.workspace_id != identity.workspace_id
        {
            return Err(End::Protocol("invalid_ticket"));
        }

        let connected = Connected { hub, link };
        connected
            .hub
            .accept(connected.link.clone(), confirmed, hello, epoch_seconds())
            .map_err(|error| End::failure(error.code))?;
        Ok(connected)
    })
    .await
}

async fn read_hello(socket: &mut WebSocket) -> Result<HelloV2, End> {
    let deadline = Instant::now() + Duration::from_secs(HELLO_TIMEOUT);
    while Instant::now() < deadline {
        let received = timeout_at(deadline, socket.recv())
            .await
            .map_err(|_| End::Protocol("hello_timeout"))?;
        let Some(message) = decode(received)? else {
            continue;
        };
        let ClientMessage::Hello(hello) = message else {
            return Err(End::Protocol("invalid_message"));
        };
        if hello.client_kind != ClientKind::Web {
            return Err(End::Protocol("origin_refused"));
        }
        if hello.ticket.is_empty() {
            return Err(End::Protocol("invalid_ticket"));
        }
        return Ok(hello);
    }
    Err(End::Protocol("hello_timeout"))
}

async fn exchange(socket: &mut WebSocket, connected: &Connected, outbox: &mut Outbox) -> End {
    let mut liveness = interval_at(Instant::now() + LIVENESS_INTERVAL, LIVENESS_INTERVAL);
    liveness.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = outbox.closing.changed() => {
                return hub_close(outbox).unwrap_or(End::TransportClosed);
            }
            _ = liveness.tick() => {
                let active = connected.call(ReaderHub::check).await;
                if let Some(end) = hub_close(outbox) {
                    return end;
                }
                match active {
                    Ok(true) => {}
                    Ok(false) => return End::HubClosed(""),
                    Err(end) => return end,
                }
            }
            frame = outbox.frames.recv() => {
                let Some(frame) = frame else {
                    return End::TransportClosed;
                };
                if let Some(end) = hub_close(outbox) {
                    return end;
                }
                let written = tokio::select! {
                    biased;
                    // Dropping the transport avoids flushing a write interrupted by replacement.
                    _ = outbox.closing.changed() => return End::TransportClosed,
                    written = send(socket, Message::Text(frame.into())) => written,
                };
                if !written {
                    return End::TransportClosed;
                }
            }
            received = socket.recv() => {
                match decode(received) {
                    Ok(Some(message)) => {
                        let handled = connected
                            .call(move |hub, link, now| hub.handle(link, message, now))
                            .await;
                        if let Some(end) = hub_close(outbox) {
                            return end;
                        }
                        if let Err(end) = handled {
                            return end;
                        }
                    }
                    Ok(None) => {}
                    Err(end) => return end,
                }
            }
        }
    }
}

fn decode(received: Option<Result<Message, axum::Error>>) -> Result<Option<ClientMessage>, End> {
    match received {
        Some(Ok(Message::Text(text))) => protocol::decode_client(text.as_str())
            .map(Some)
            .map_err(|error| End::failure(error.code)),
        Some(Ok(Message::Binary(_))) => Err(End::Protocol("invalid_message")),
        Some(Ok(Message::Ping(_) | Message::Pong(_))) => Ok(None),
        Some(Ok(Message::Close(_)) | Err(_)) | None => Err(End::TransportClosed),
    }
}

fn hub_close(outbox: &Outbox) -> Option<End> {
    (*outbox.closing.borrow()).map(End::HubClosed)
}

async fn finish(socket: &mut WebSocket, outbox: &mut Outbox, end: End) {
    if matches!(end, End::TransportClosed) {
        return;
    }
    let (code, reason, last_frame) = match hub_close(outbox).unwrap_or(end) {
        End::HubClosed(reason) => (close_code::NORMAL, reason, final_notice(outbox, reason)),
        End::Protocol(error) => {
            let fields: Fields = [("code".to_owned(), error.into())].into_iter().collect();
            let frame = protocol::encode("error", fields).ok();
            (close_code::POLICY, "protocol_error", frame)
        }
        End::Internal => (close_code::ERROR, "internal_error", None),
        End::TransportClosed => return,
    };
    if let Some(frame) = last_frame
        && !send(socket, Message::Text(frame.into())).await
    {
        return;
    }
    let _ = send(
        socket,
        Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })),
    )
    .await;
}

/// A retired link may have a final status notice behind frames from its old lease.
fn final_notice(outbox: &mut Outbox, reason: &str) -> Option<String> {
    if !matches!(reason, "revoked" | "session_expired") {
        return None;
    }
    for _ in 0..outbox.frames.len() {
        let frame = outbox.frames.try_recv().ok()?;
        let terminal = serde_json::from_str::<Value>(&frame).is_ok_and(|value| {
            let kind = value.get("type").and_then(Value::as_str);
            let code = value.get("code").and_then(Value::as_str);
            (kind == Some("revoked") && reason == "revoked")
                || (kind == Some("error") && code == Some(reason))
        });
        if terminal {
            return Some(frame);
        }
    }
    None
}

async fn send(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        timeout(WRITE_TIMEOUT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

async fn work<T: Send + 'static>(
    blocking: impl FnOnce() -> Result<T, End> + Send + 'static,
) -> Result<T, End> {
    tokio::task::spawn_blocking(blocking)
        .await
        .map_err(|_| End::Internal)?
}

struct Connected {
    hub: Arc<ReaderHub>,
    link: Link,
}

impl Connected {
    async fn call<T: Send + 'static>(
        &self,
        action: impl FnOnce(&ReaderHub, &Link, i64) -> Result<T, SurfaceError> + Send + 'static,
    ) -> Result<T, End> {
        let hub = Arc::clone(&self.hub);
        let link = self.link.clone();
        work(move || action(&hub, &link, epoch_seconds()).map_err(|error| End::failure(error.code)))
            .await
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let hub = Arc::clone(&self.hub);
            let link = self.link.clone();
            drop(runtime.spawn_blocking(move || hub.disconnected(&link)));
        } else {
            self.hub.disconnected(&self.link);
        }
    }
}
