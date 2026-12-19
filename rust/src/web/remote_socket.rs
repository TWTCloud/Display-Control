// SPDX-License-Identifier: AGPL-3.0-only

//! The post-upgrade transport for LAN-independent agents and Docker clients.

use std::future::{Future, poll_fn};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, close_code};
use serde::Deserialize;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep, timeout, timeout_at};

use crate::auth::rate_limit::AttemptLimiter;
use crate::reader::protocol as v2;
use crate::relay::protocol::RELAY_AGENT_MESSAGES;
use crate::remote::hub::{Link, Outbox, RemoteHub, Version};
use crate::remote::protocol as v1;
use crate::remote::store::StoreError;

use super::epoch_seconds;

const LIVENESS_INTERVAL: Duration = Duration::from_secs(1);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum End {
    TransportClosed,
    Complete,
    Protocol(&'static str),
    Internal,
}

enum Hello {
    One(v1::Hello),
    Two(v2::HelloV2),
}

pub(super) async fn serve(
    mut socket: WebSocket,
    hub: Arc<RemoteHub>,
    limiter: Arc<AttemptLimiter>,
    ip: String,
    version: Version,
) {
    let (link, mut outbox) = Link::new();
    let admission = establish(&mut socket, hub, Arc::clone(&link), limiter, ip, version).await;
    let end = match &admission {
        Ok(admission) => match admission.failure {
            Some(end) => end,
            None => exchange(&mut socket, &admission.connection, &mut outbox, version).await,
        },
        Err(end) => *end,
    };
    start_close(&link, &outbox, version, end);
    drop(admission);
    if !matches!(end, End::TransportClosed) {
        finish(&mut socket, &mut outbox).await;
    }
}

struct Admission {
    connection: Connected,
    failure: Option<End>,
}

async fn establish(
    socket: &mut WebSocket,
    hub: Arc<RemoteHub>,
    link: Arc<Link>,
    limiter: Arc<AttemptLimiter>,
    ip: String,
    version: Version,
) -> Result<Admission, End> {
    let hello = read_hello(socket, version).await?;
    // Keep the connection guard alive even when admission fails after queuing frames.
    blocking(move || {
        let connection = Connected { hub, link };
        let now = epoch_seconds();
        let admitted = match hello {
            Hello::One(hello) => {
                connection
                    .hub
                    .accept_v1(Arc::clone(&connection.link), ip.clone(), hello, now)
            }
            Hello::Two(hello) => {
                connection
                    .hub
                    .accept_v2(Arc::clone(&connection.link), ip.clone(), hello, now)
            }
        };
        let refused = admitted
            .as_ref()
            .map_or_else(|_| connection.link.refused(), |count| *count);
        for _ in 0..refused {
            limiter.record_failure(&ip, None);
        }
        let failure = match admitted {
            Ok(_) if connection.hub.check(&connection.link) => None,
            Ok(_) => Some(End::Protocol("nothing_to_serve")),
            Err(error) => Some(End::Protocol(error.code)),
        };
        Admission {
            connection,
            failure,
        }
    })
    .await
}

async fn read_hello(socket: &mut WebSocket, version: Version) -> Result<Hello, End> {
    let seconds = match version {
        Version::One => v1::HELLO_TIMEOUT,
        Version::Two => v2::HELLO_TIMEOUT,
    };
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        let received = timeout_at(deadline, socket.recv())
            .await
            .map_err(|_| End::Protocol("hello_timeout"))?;
        let Some(text) = text_frame(received)? else {
            continue;
        };
        return match version {
            Version::One => match v1::decode_agent(text.as_str()) {
                Ok(v1::AgentMessage::Hello(hello)) => Ok(Hello::One(hello)),
                Ok(_) => Err(End::Protocol("invalid_message")),
                Err(error) => Err(End::Protocol(error.code)),
            },
            Version::Two => match v2::decode_client(text.as_str()) {
                Ok(v2::ClientMessage::Hello(hello)) => {
                    if hello.client_kind == v2::ClientKind::Docker {
                        Ok(Hello::Two(hello))
                    } else {
                        Err(End::Protocol("origin_refused"))
                    }
                }
                Ok(_) => Err(End::Protocol("invalid_message")),
                Err(error) => Err(End::Protocol(error.code)),
            },
        };
    }
    Err(End::Protocol("hello_timeout"))
}

async fn exchange(
    socket: &mut WebSocket,
    connection: &Connected,
    outbox: &mut Outbox,
    version: Version,
) -> End {
    let mut liveness = interval_at(Instant::now() + LIVENESS_INTERVAL, LIVENESS_INTERVAL);
    liveness.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let idle = sleep(Duration::from_secs(v1::OFFLINE_AFTER_SECONDS));
    tokio::pin!(idle);
    loop {
        tokio::select! {
            biased;
            _ = outbox.closing.changed() => return End::Complete,
            _ = &mut idle, if version == Version::One => return End::Complete,
            _ = liveness.tick(), if version == Version::Two => {
                let active = connection.call(RemoteHub::check).await;
                match active {
                    Ok(true) => {}
                    Ok(false) => return End::Complete,
                    Err(end) => return end,
                }
            }
            next = outbox.frames.recv() => {
                let Some(frame) = next else {
                    return End::TransportClosed;
                };
                if let Err(end) = write_frame(socket, outbox, frame).await {
                    return end;
                }
            }
            received = socket.recv() => {
                let text = match text_frame(received) {
                    Ok(Some(text)) => text,
                    Ok(None) => continue,
                    Err(end) => return end,
                };
                let result = connection
                    .call(move |hub, link| handle(hub, link, version, text.as_str()))
                    .await;
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => return End::Protocol(error.code),
                    Err(end) => return end,
                }
                if version == Version::One {
                    idle.as_mut()
                        .reset(Instant::now() + Duration::from_secs(v1::OFFLINE_AFTER_SECONDS));
                }
            }
        }
    }
}

fn text_frame(received: Option<Result<Message, axum::Error>>) -> Result<Option<Utf8Bytes>, End> {
    match received {
        Some(Ok(Message::Text(text))) => Ok(Some(text)),
        Some(Ok(Message::Binary(_))) => Err(End::Protocol("invalid_message")),
        Some(Ok(Message::Ping(_) | Message::Pong(_))) => Ok(None),
        Some(Ok(Message::Close(_)) | Err(_)) | None => Err(End::TransportClosed),
    }
}

fn handle(hub: &RemoteHub, link: &Link, version: Version, raw: &str) -> Result<(), StoreError> {
    let now = epoch_seconds();
    match version {
        Version::One => {
            let message =
                v1::decode_agent(raw).map_err(|error| StoreError::new(error.code, 400))?;
            hub.handle_v1(link, message, now)
        }
        Version::Two => match v2::decode_client(raw) {
            Ok(message) => hub.handle_v2(link, message, now),
            Err(error) if error.code == "invalid_message" && relay_candidate(raw) => {
                hub.relay_message(link, raw, now)
            }
            Err(error) => Err(StoreError::new(error.code, 422)),
        },
    }
}

#[derive(Deserialize)]
struct MessageTag {
    #[serde(rename = "type")]
    kind: String,
}

fn relay_candidate(raw: &str) -> bool {
    // Classification only. The hub validates the original text and the negotiated profile.
    serde_json::from_str::<MessageTag>(raw)
        .is_ok_and(|tag| RELAY_AGENT_MESSAGES.contains(&tag.kind.as_str()))
}

fn start_close(link: &Link, outbox: &Outbox, version: Version, end: End) {
    if close_reason(outbox).is_some() {
        return;
    }
    let reason = match end {
        End::Complete | End::TransportClosed => "",
        End::Protocol("relay_flow_violation") => "relay_flow_violation",
        End::Protocol("relay_write_failed") => "relay_write_failed",
        End::Protocol(code) => {
            link.send_error(version, code);
            "protocol_error"
        }
        End::Internal => "internal_error",
    };
    link.close(reason);
}

fn close_reason(outbox: &Outbox) -> Option<&'static str> {
    *outbox.closing.borrow()
}

fn discard(reason: &str) -> bool {
    matches!(reason, "replaced" | "relay_flow_violation")
}

fn abort(reason: &str) -> bool {
    matches!(
        reason,
        "outbox_full" | "relay_write_failed" | "write_failed"
    )
}

async fn write_frame(
    socket: &mut WebSocket,
    outbox: &mut Outbox,
    frame: String,
) -> Result<(), End> {
    if let Some(reason) = close_reason(outbox) {
        if abort(reason) {
            return Err(End::TransportClosed);
        }
        if discard(reason) {
            return Err(End::Complete);
        }
    }
    let mut started = false;
    let write = timeout(WRITE_TIMEOUT, socket.send(Message::Text(frame.into())));
    tokio::pin!(write);
    let result = tokio::select! {
        biased;
        _ = outbox.closing.changed() => None,
        result = poll_fn(|context| {
            started = true;
            write.as_mut().poll(context)
        }) => Some(result),
    };
    if let Some(result) = result {
        return written(result);
    }
    if let Some(reason) = close_reason(outbox) {
        if abort(reason) || (reason == "replaced" && started) {
            // Dropping the transport avoids flushing a partial frame after replacement.
            return Err(End::TransportClosed);
        }
        if discard(reason) && !started {
            return Err(End::Complete);
        }
    }
    written(write.await)
}

async fn finish(socket: &mut WebSocket, outbox: &mut Outbox) {
    let reason = close_reason(outbox).unwrap_or("");
    if abort(reason) {
        return;
    }
    let deadline = Instant::now() + WRITE_TIMEOUT;
    if !discard(reason) {
        // Admission notices precede its terminal error, with one budget for the tail.
        while let Ok(frame) = outbox.frames.try_recv() {
            if written(timeout_at(deadline, socket.send(Message::Text(frame.into()))).await)
                .is_err()
            {
                return;
            }
        }
    }
    let code = match reason {
        "protocol_error" | "relay_flow_violation" => close_code::POLICY,
        "internal_error" => close_code::ERROR,
        _ => close_code::NORMAL,
    };
    let response = Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }));
    let _ = timeout_at(deadline, socket.send(response)).await;
}

fn written(
    result: Result<Result<(), axum::Error>, tokio::time::error::Elapsed>,
) -> Result<(), End> {
    match result {
        Ok(Ok(())) => Ok(()),
        _ => Err(End::TransportClosed),
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, End> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| End::Internal)
}

struct Connected {
    hub: Arc<RemoteHub>,
    link: Arc<Link>,
}

impl Connected {
    async fn call<T: Send + 'static>(
        &self,
        action: impl FnOnce(&RemoteHub, &Link) -> T + Send + 'static,
    ) -> Result<T, End> {
        let hub = Arc::clone(&self.hub);
        let link = Arc::clone(&self.link);
        blocking(move || action(&hub, &link)).await
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let hub = Arc::clone(&self.hub);
            let link = Arc::clone(&self.link);
            drop(runtime.spawn_blocking(move || hub.disconnected(&link)));
        } else {
            self.hub.disconnected(&self.link);
        }
    }
}
