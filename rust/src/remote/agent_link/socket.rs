// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_tungstenite::tungstenite::{
    Message,
    protocol::{CloseFrame, frame::coding::CloseCode},
};

use super::LinkError;
use crate::remote::connector::RemoteSocket;

const MAX_QUEUED_FRAMES: usize = 128;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const FINISH_TIMEOUT: Duration = Duration::from_secs(6);
const HEARTBEAT: Duration = Duration::from_secs(crate::reader::protocol::HEARTBEAT_SECONDS);
const SILENCE: Duration = Duration::from_secs(crate::reader::protocol::LINK_SILENCE_SECONDS);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Legacy,
    Current,
}

#[derive(Clone, Copy)]
pub(super) enum Step {
    Continue,
    Welcome,
    HeartbeatAck,
    Restart,
    Downgrade,
}

pub(super) struct Outcome {
    pub useful: bool,
    pub downgrade_at: Option<Instant>,
}

#[derive(Clone, Copy)]
pub(super) enum CloseReason {
    Normal,
    Protocol,
    RelayViolation,
    Transport,
}

impl CloseReason {
    fn close_frame(self) -> Option<CloseFrame> {
        match self {
            Self::Normal => Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            }),
            Self::Protocol => Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "protocol_error".into(),
            }),
            Self::RelayViolation => Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "relay_flow_violation".into(),
            }),
            Self::Transport => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Outbound {
    frames: mpsc::Sender<String>,
    close: watch::Sender<Option<CloseReason>>,
}

impl Outbound {
    pub fn send(&self, frame: String) -> Result<(), LinkError> {
        if self.close.borrow().is_some() {
            return Err(LinkError::Writer);
        }
        match self.frames.try_send(frame) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.close(CloseReason::Transport);
                Err(LinkError::Writer)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(LinkError::Writer),
        }
    }

    pub fn close(&self, reason: CloseReason) {
        self.close.send_if_modified(|closing| {
            if closing.is_some() {
                return false;
            }
            *closing = Some(reason);
            true
        });
    }
}

struct WriterFinished(Outbound);

impl Drop for WriterFinished {
    fn drop(&mut self) {
        self.0.close(CloseReason::Transport);
    }
}

pub(super) struct Session {
    inbound: SplitStream<RemoteSocket>,
    outbound: Outbound,
    closing: watch::Receiver<Option<CloseReason>>,
    writer: JoinHandle<()>,
}

impl Session {
    pub fn new(socket: RemoteSocket) -> Self {
        let (sink, inbound) = socket.split();
        let (frames, queued) = mpsc::channel(MAX_QUEUED_FRAMES);
        let (close, closing) = watch::channel(None);
        let outbound = Outbound { frames, close };
        let finished = WriterFinished(outbound.clone());
        let writer_closing = closing.clone();
        let writer = tokio::spawn(async move {
            let _finished = finished;
            write_frames(sink, queued, writer_closing).await;
        });
        Self {
            inbound,
            outbound,
            closing,
            writer,
        }
    }

    pub async fn run(
        &mut self,
        mode: Mode,
        hello: String,
        heartbeat: &str,
        stop: &mut watch::Receiver<bool>,
        mut handle: impl FnMut(&str, Instant, &Outbound) -> Result<Step, LinkError>,
    ) -> Result<Outcome, LinkError> {
        if stopping(stop) {
            return Ok(Outcome {
                useful: false,
                downgrade_at: None,
            });
        }
        let started = Instant::now();
        self.outbound.send(hello)?;
        let mut next_heartbeat = started + HEARTBEAT;
        let mut last_frame = started;
        let mut welcomed = false;
        let mut acknowledged = false;
        let mut downgrade_at = None;

        loop {
            tokio::select! {
                biased;
                () = stopped(stop) => break,
                _ = self.closing.changed() => break,
                () = sleep_until(last_frame + SILENCE), if mode == Mode::Current => break,
                () = sleep_until(next_heartbeat) => {
                    let now = Instant::now();
                    self.outbound.send(heartbeat.to_owned())?;
                    if mode == Mode::Legacy && now.duration_since(last_frame) > SILENCE {
                        break;
                    }
                    next_heartbeat = now + HEARTBEAT;
                }
                received = self.inbound.next() => {
                    match received {
                        Some(Ok(Message::Text(raw))) => {
                            last_frame = Instant::now();
                            match handle(raw.as_str(), last_frame, &self.outbound)? {
                                Step::Continue => {}
                                Step::Welcome => welcomed = true,
                                Step::HeartbeatAck => acknowledged = true,
                                Step::Restart => break,
                                Step::Downgrade => {
                                    downgrade_at = Some(last_frame);
                                    break;
                                }
                            }
                        }
                        Some(Ok(Message::Binary(_))) => return Err(LinkError::Protocol),
                        Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    }
                }
            }
        }

        Ok(Outcome {
            useful: welcomed && (acknowledged || started.elapsed() >= HEARTBEAT),
            downgrade_at,
        })
    }

    pub async fn finish(&mut self, reason: CloseReason, release: Option<String>) {
        if let Some(release) = release {
            let _ = self.outbound.send(release);
        }
        self.outbound.close(reason);
        if timeout(FINISH_TIMEOUT, &mut self.writer).await.is_err() {
            self.writer.abort();
            let _ = (&mut self.writer).await;
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.writer.abort();
    }
}

pub(super) fn stopping(stop: &watch::Receiver<bool>) -> bool {
    *stop.borrow() || stop.has_changed().is_err()
}

pub(super) async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopping| *stopping).await;
}

#[cfg(test)]
pub(super) fn test_outbound() -> (Outbound, mpsc::Receiver<String>) {
    let (frames, queued) = mpsc::channel(MAX_QUEUED_FRAMES);
    let (close, _) = watch::channel(None);
    (Outbound { frames, close }, queued)
}

async fn write_frames(
    mut sink: SplitSink<RemoteSocket, Message>,
    mut queued: mpsc::Receiver<String>,
    mut close: watch::Receiver<Option<CloseReason>>,
) {
    loop {
        let closing = *close.borrow();
        if let Some(reason) = closing {
            queued.close();
            if matches!(reason, CloseReason::Normal | CloseReason::Protocol) {
                while let Some(frame) = queued.recv().await {
                    if !send_frame(&mut sink, frame).await {
                        return;
                    }
                }
            }
            if let Some(frame) = reason.close_frame() {
                let _ = timeout(WRITE_TIMEOUT, sink.send(Message::Close(Some(frame)))).await;
            }
            return;
        }

        tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            frame = queued.recv() => {
                let Some(frame) = frame else {
                    return;
                };
                if !send_frame(&mut sink, frame).await {
                    return;
                }
            }
        }
    }
}

async fn send_frame(sink: &mut SplitSink<RemoteSocket, Message>, text: String) -> bool {
    matches!(
        timeout(WRITE_TIMEOUT, sink.send(Message::Text(text.into()))).await,
        Ok(Ok(()))
    )
}
