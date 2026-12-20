// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

const MAX_FRAME: usize = 1024 * 1024;
const MAX_QUEUED: usize = 64;
const TIMEOUT: Duration = Duration::from_secs(3);
const CLOSED: &str = "Le canal du navigateur Chromium est indisponible.";
const TIMEOUT_ERROR: &str = "Le navigateur Chromium n’a pas répondu à temps.";
const COMMAND_ERROR: &str = "Le navigateur Chromium a refusé la commande du kiosque.";

pub(super) type Response = Result<Value, String>;
pub(super) type Reply = Box<dyn FnOnce(Response) + Send>;

struct Inner {
    outgoing: SyncSender<Vec<u8>>,
    replies: Mutex<HashMap<u32, Reply>>,
    sequence: AtomicU32,
    closed: AtomicBool,
}

#[derive(Clone)]
pub(super) struct Pipe(Arc<Inner>);

impl Pipe {
    pub fn open(
        mut input: ChildStdin,
        output: ChildStdout,
        mut event: impl FnMut(&Self, Value) + Send + 'static,
    ) -> Result<Self, String> {
        let (outgoing, receiver) = mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED);
        let pipe = Self(Arc::new(Inner {
            outgoing,
            replies: Mutex::new(HashMap::new()),
            sequence: AtomicU32::new(1),
            closed: AtomicBool::new(false),
        }));

        let writer = Arc::downgrade(&pipe.0);
        thread::Builder::new()
            .name("kiosk-cdp-write".into())
            .spawn(move || {
                for message in receiver {
                    if input.write_all(&message).is_err() {
                        if let Some(writer) = writer.upgrade() {
                            Self(writer).close();
                        }
                        break;
                    }
                }
            })
            .map_err(|_| CLOSED.to_owned())?;

        let reader = pipe.clone();
        thread::Builder::new()
            .name("kiosk-cdp-read".into())
            .spawn(move || {
                let mut stream = BufReader::new(output);
                let mut frame = Vec::new();
                while let Some(message) = read_message(&mut stream, &mut frame) {
                    if let Some(id) = message["id"].as_u64() {
                        let reply = reader.0.replies.lock().ok().and_then(|mut replies| {
                            u32::try_from(id).ok().and_then(|id| replies.remove(&id))
                        });
                        if let Some(reply) = reply {
                            let response = message
                                .get("result")
                                .cloned()
                                .ok_or_else(|| COMMAND_ERROR.to_owned());
                            reply(response);
                        }
                    } else {
                        event(&reader, message);
                    }
                }
                reader.close();
            })
            .map_err(|_| CLOSED.to_owned())?;
        Ok(pipe)
    }

    pub fn is_closed(&self) -> bool {
        self.0.closed.load(Ordering::Acquire)
    }

    pub fn close(&self) {
        self.0.closed.store(true, Ordering::Release);
        // Dropping response senders wakes blocked callers. An event handler may
        // close the pipe while updating its page state, so do not run callbacks here.
        if let Ok(mut replies) = self.0.replies.lock() {
            replies.clear();
        }
    }

    pub fn send(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        reply: Option<Reply>,
    ) -> Result<u32, String> {
        let mut replies = self.0.replies.lock().map_err(|_| CLOSED.to_owned())?;
        if self.is_closed() || (reply.is_some() && replies.len() >= MAX_QUEUED) {
            return Err(CLOSED.to_owned());
        }
        let id = self.0.sequence.fetch_add(1, Ordering::Relaxed);
        let mut request = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            request["sessionId"] = json!(session);
        }
        let mut message = serde_json::to_vec(&request).map_err(|_| COMMAND_ERROR.to_owned())?;
        if message.len() >= MAX_FRAME {
            return Err(COMMAND_ERROR.to_owned());
        }
        message.push(0);
        if let Some(reply) = reply {
            replies.insert(id, reply);
        }
        if self.0.outgoing.try_send(message).is_err() {
            replies.remove(&id);
            return Err(CLOSED.to_owned());
        }
        Ok(id)
    }

    pub fn call(&self, session: Option<&str>, method: &str, params: Value) -> Response {
        let (sender, receiver) = mpsc::sync_channel(1);
        let id = self.send(
            session,
            method,
            params,
            Some(Box::new(move |result| {
                let _ = sender.send(result);
            })),
        )?;
        receiver.recv_timeout(TIMEOUT).unwrap_or_else(|error| {
            if let Ok(mut replies) = self.0.replies.lock() {
                replies.remove(&id);
            }
            Err(match error {
                mpsc::RecvTimeoutError::Disconnected => CLOSED,
                mpsc::RecvTimeoutError::Timeout => TIMEOUT_ERROR,
            }
            .to_owned())
        })
    }

    pub fn require(&self, session: Option<&str>, method: &str, params: Value) {
        let pipe = self.clone();
        let reply = Box::new(move |result: Response| {
            if result.is_err() {
                pipe.close();
            }
        });
        if self.send(session, method, params, Some(reply)).is_err() {
            self.close();
        }
    }
}

fn read_message(stream: &mut impl BufRead, frame: &mut Vec<u8>) -> Option<Value> {
    frame.clear();
    stream.take(MAX_FRAME as u64).read_until(0, frame).ok()?;
    if frame.pop() != Some(0) {
        return None;
    }
    serde_json::from_slice(frame).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_consecutive_nul_delimited_messages_and_rejects_truncation() {
        let mut stream = BufReader::new(&b"{\"id\":1}\0{\"id\":2}\0{\"id\":3}"[..]);
        let mut frame = Vec::new();
        assert_eq!(
            read_message(&mut stream, &mut frame),
            Some(json!({"id": 1}))
        );
        assert_eq!(
            read_message(&mut stream, &mut frame),
            Some(json!({"id": 2}))
        );
        assert_eq!(read_message(&mut stream, &mut frame), None);
    }
}
