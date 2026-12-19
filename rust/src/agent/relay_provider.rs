// SPDX-License-Identifier: AGPL-3.0-only

//! One bounded relay provider per agent. A socket owns only its attached session.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, timeout_at};

use crate::relay::config::RelayConfiguration;
use crate::relay::policy::{RelayError, Resource};
use crate::relay::protocol::{RELAY_ERROR_CODES, RelayMessage, RelayRequest, clamp_request_limits};
use crate::remote::agent_link::{
    AgentRelayProvider, AgentRelaySession, BackendError, RelayEmitter,
};

use super::state::parse_uuid;

mod fetch;

const MAX_JOBS: usize = 8;
const MAX_RESOURCE_JOBS: usize = 6;
const MAX_REQUESTS: usize = 100;
const MAX_TOMBSTONES: usize = 500;
const TOMBSTONE_LIFETIME: Duration = Duration::from_secs(5);
const MAX_UNKNOWN: usize = 100;
const UNKNOWN_LIFETIME: Duration = Duration::from_secs(10);
const TIMEOUT: RelayError = RelayError::new("target_timeout");

pub struct RelayProvider {
    shared: Arc<Shared>,
}

struct Shared {
    resources: HashMap<String, Arc<Resource>>,
    announcement: Value,
    registry: Mutex<Registry>,
}

#[derive(Default)]
struct Registry {
    sessions: HashMap<u64, Session>,
    next_session: u64,
    jobs: usize,
    resource_jobs: HashMap<String, usize>,
    stopped: bool,
}

struct Session {
    emitter: RelayEmitter,
    announced: bool,
    jobs: HashMap<String, JobControl>,
    tombstones: IndexMap<String, Instant>,
    requests: VecDeque<Instant>,
    unknown: VecDeque<Instant>,
}

struct JobControl {
    window: Window,
    notification: Arc<Notify>,
    cancel: watch::Sender<bool>,
    terminal: bool,
}

impl JobControl {
    fn active(&self) -> bool {
        !self.terminal && !*self.cancel.borrow()
    }
}

struct Window {
    available: i64,
    outstanding: i64,
    sequence: i64,
}

impl Window {
    fn reserve(&mut self) -> bool {
        if self.available == 0 {
            return false;
        }
        self.available -= 1;
        true
    }

    fn published(&mut self) {
        self.sequence += 1;
        self.outstanding += 1;
    }

    fn credit(&mut self, chunks: i64) -> bool {
        if !(1..=self.outstanding).contains(&chunks) {
            return false;
        }
        self.outstanding -= chunks;
        self.available += chunks;
        true
    }
}

impl RelayProvider {
    pub fn new(configuration: RelayConfiguration) -> Option<Self> {
        if !configuration.configured || !configuration.error.is_empty() {
            return None;
        }
        let resources = configuration
            .resources
            .into_iter()
            .map(|resource| (resource.id().to_owned(), Arc::new(resource)))
            .collect();
        let announcement = json!({
            "protocol_version": 2,
            "type": "relay.resources",
            "resources": configuration.announcements,
        });
        Some(Self {
            shared: Arc::new(Shared {
                resources,
                announcement,
                registry: Mutex::new(Registry::default()),
            }),
        })
    }
}

impl AgentRelayProvider for RelayProvider {
    fn attach(&self, emitter: RelayEmitter) -> Result<Box<dyn AgentRelaySession>, BackendError> {
        let runtime = Handle::try_current().map_err(|_| BackendError)?;
        let mut registry = self.shared.lock()?;
        if registry.stopped {
            return Err(BackendError);
        }
        let session = registry.next_session;
        registry.next_session = session.checked_add(1).ok_or(BackendError)?;
        registry.sessions.insert(
            session,
            Session {
                emitter,
                announced: false,
                jobs: HashMap::new(),
                tombstones: IndexMap::new(),
                requests: VecDeque::new(),
                unknown: VecDeque::new(),
            },
        );
        Ok(Box::new(Attached {
            shared: Arc::clone(&self.shared),
            id: session,
            runtime,
        }))
    }

    fn shutdown(&self) {
        if let Ok(mut registry) = self.shared.lock() {
            registry.stopped = true;
            for (_, session) in registry.sessions.drain() {
                session.close(false);
            }
        }
    }
}

impl Drop for RelayProvider {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Shared {
    fn lock(&self) -> Result<MutexGuard<'_, Registry>, BackendError> {
        self.registry.lock().map_err(|_| BackendError)
    }
}

enum Admission {
    Accepted,
    Busy,
    Repeated,
    Finished,
}

impl Session {
    fn prune(&mut self, now: Instant) {
        while self
            .tombstones
            .first()
            .is_some_and(|(_, seen)| now.duration_since(*seen) >= TOMBSTONE_LIFETIME)
        {
            self.tombstones.shift_remove_index(0);
        }
        self.requests
            .retain(|seen| now.duration_since(*seen) < Duration::from_secs(1));
        self.unknown
            .retain(|seen| now.duration_since(*seen) < UNKNOWN_LIFETIME);
    }

    fn remember(&mut self, rid: &str, now: Instant) {
        self.tombstones.shift_remove(rid);
        self.tombstones.insert(rid.to_owned(), now);
        if self.tombstones.len() > MAX_TOMBSTONES {
            self.tombstones.shift_remove_index(0);
        }
    }

    fn begin(&mut self, rid: &str, now: Instant) -> Admission {
        self.prune(now);
        if self.tombstones.contains_key(rid) {
            return Admission::Finished;
        }
        if let Some(existing) = self.jobs.get(rid) {
            return if existing.terminal {
                Admission::Finished
            } else {
                Admission::Repeated
            };
        }
        if self.requests.len() >= MAX_REQUESTS {
            return Admission::Busy;
        }
        self.requests.push_back(now);
        Admission::Accepted
    }

    fn close(self, violation: bool) {
        for job in self.jobs.values() {
            job.cancel.send_replace(true);
        }
        if violation {
            self.emitter.flow_violation();
        }
    }
}

impl Registry {
    fn close_session(&mut self, id: u64, violation: bool) {
        if let Some(session) = self.sessions.remove(&id) {
            session.close(violation);
        }
    }

    fn failure(&mut self, id: u64, rid: &str, code: &'static str) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.remember(rid, Instant::now());
            if !session.emitter.send(error_frame(rid, code)) {
                self.close_session(id, true);
            }
        }
    }

    fn job_mut(&mut self, id: u64, rid: &str) -> Option<&mut JobControl> {
        self.sessions
            .get_mut(&id)?
            .jobs
            .get_mut(rid)
            .filter(|job| job.active())
    }
}

struct Attached {
    shared: Arc<Shared>,
    id: u64,
    runtime: Handle,
}

impl AgentRelaySession for Attached {
    fn announce(&mut self) -> Result<(), BackendError> {
        let mut registry = self.shared.lock()?;
        let Some(session) = registry.sessions.get_mut(&self.id) else {
            return Ok(());
        };
        if !session.announced {
            session.announced = true;
            if !session.emitter.send(self.shared.announcement.clone()) {
                registry.close_session(self.id, true);
            }
        }
        Ok(())
    }

    fn handle(&mut self, message: RelayMessage) -> Result<(), BackendError> {
        match message {
            RelayMessage::Request(request) => self.request(request),
            RelayMessage::Credit { rid, chunks } => self.control(&rid, Some(chunks)),
            RelayMessage::Cancel { rid } => self.control(&rid, None),
            _ => {
                self.shared.lock()?.close_session(self.id, true);
                Ok(())
            }
        }
    }

    fn refuse(&mut self, rid: &str) -> Result<(), BackendError> {
        let mut registry = self.shared.lock()?;
        if parse_uuid(rid).is_none() {
            registry.close_session(self.id, true);
            return Ok(());
        }
        let Some(session) = registry.sessions.get_mut(&self.id) else {
            return Ok(());
        };
        match session.begin(rid, Instant::now()) {
            Admission::Accepted => registry.failure(self.id, rid, "bad_request"),
            Admission::Busy => registry.failure(self.id, rid, "busy"),
            Admission::Repeated => registry.close_session(self.id, true),
            Admission::Finished => {}
        }
        Ok(())
    }

    fn cancel_all(&mut self) {
        if let Ok(mut registry) = self.shared.lock() {
            registry.close_session(self.id, false);
        }
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

impl Attached {
    fn request(&self, request: RelayRequest) -> Result<(), BackendError> {
        let mut registry = self.shared.lock()?;
        let rid = &request.rid;
        if parse_uuid(rid).is_none() {
            registry.close_session(self.id, true);
            return Ok(());
        }
        let Some(session) = registry.sessions.get_mut(&self.id) else {
            return Ok(());
        };
        let now = Instant::now();
        match session.begin(rid, now) {
            Admission::Accepted => {}
            Admission::Busy => {
                registry.failure(self.id, rid, "busy");
                return Ok(());
            }
            Admission::Repeated => {
                registry.close_session(self.id, true);
                return Ok(());
            }
            Admission::Finished => return Ok(()),
        }

        let Some(resource) = self.shared.resources.get(&request.resource) else {
            registry.failure(self.id, rid, "unknown_resource");
            return Ok(());
        };
        let outgoing = match fetch::prepare(resource, &request) {
            Ok(outgoing) => outgoing,
            Err(error) => {
                registry.failure(self.id, rid, error.code);
                return Ok(());
            }
        };
        let Ok((window, timeout_ms)) = clamp_request_limits(request.window, request.timeout_ms)
        else {
            registry.failure(self.id, rid, "bad_request");
            return Ok(());
        };
        let active = registry
            .resource_jobs
            .get(resource.id())
            .copied()
            .unwrap_or(0);
        if registry.jobs >= MAX_JOBS || active >= MAX_RESOURCE_JOBS {
            registry.failure(self.id, rid, "busy");
            return Ok(());
        }

        let notification = Arc::new(Notify::new());
        let (cancel, stop) = watch::channel(false);
        let session = registry.sessions.get_mut(&self.id).ok_or(BackendError)?;
        session.jobs.insert(
            rid.clone(),
            JobControl {
                window: Window {
                    available: window,
                    outstanding: 0,
                    sequence: 0,
                },
                notification: Arc::clone(&notification),
                cancel,
                terminal: false,
            },
        );
        registry.jobs += 1;
        registry
            .resource_jobs
            .insert(resource.id().to_owned(), active + 1);
        drop(registry);

        let job = Job {
            shared: Arc::clone(&self.shared),
            session: self.id,
            rid: request.rid,
            resource: Arc::clone(resource),
            deadline: now + Duration::from_millis(timeout_ms as u64),
            notification,
        };
        self.runtime.spawn(job.run(outgoing, stop));
        Ok(())
    }

    fn control(&self, rid: &str, credit: Option<i64>) -> Result<(), BackendError> {
        let mut registry = self.shared.lock()?;
        let Some(session) = registry.sessions.get_mut(&self.id) else {
            return Ok(());
        };
        let now = Instant::now();
        session.prune(now);
        let violation = if let Some(job) = session.jobs.get_mut(rid) {
            if !job.active() {
                return Ok(());
            }
            if let Some(chunks) = credit {
                if job.window.credit(chunks) {
                    job.notification.notify_one();
                    false
                } else {
                    true
                }
            } else {
                job.cancel.send_replace(true);
                false
            }
        } else if session.tombstones.contains_key(rid) {
            false
        } else if session.unknown.len() >= MAX_UNKNOWN {
            true
        } else {
            session.unknown.push_back(now);
            false
        };
        if violation {
            registry.close_session(self.id, true);
        }
        Ok(())
    }
}

struct Job {
    shared: Arc<Shared>,
    session: u64,
    rid: String,
    resource: Arc<Resource>,
    deadline: Instant,
    notification: Arc<Notify>,
}

impl Job {
    async fn run(self, request: fetch::Request, mut stop: watch::Receiver<bool>) {
        let result = tokio::select! {
            biased;
            _ = async { let _ = stop.wait_for(|cancelled| *cancelled).await; } => return,
            result = self.stream(request) => result,
        };
        if let Err(error) = result {
            let code = if RELAY_ERROR_CODES.contains(&error.code) {
                error.code
            } else {
                "target_unreachable"
            };
            self.publish(error_frame(&self.rid, code), true);
        }
    }

    async fn stream(&self, request: fetch::Request) -> Result<(), RelayError> {
        let mut response = fetch::open(&self.resource, request, self.deadline).await?;
        self.check_deadline()?;
        if !self.publish(
            json!({
                "protocol_version": 2,
                "type": "relay.response",
                "rid": self.rid,
                "status": response.status,
                "headers": response.headers,
                "body": response.has_body,
            }),
            !response.has_body,
        ) || !response.has_body
        {
            return Ok(());
        }
        while self.reserve_credit().await? {
            // EOF consumes a credit of its own. There is no body read ahead of a reservation.
            let chunk = response.next_chunk(self.deadline).await?;
            self.check_deadline()?;
            let last = chunk.is_none();
            let encoded = STANDARD.encode(chunk.unwrap_or_default());
            if !self.publish_chunk(encoded, last) || last {
                break;
            }
        }
        Ok(())
    }

    fn check_deadline(&self) -> Result<(), RelayError> {
        if Instant::now() >= self.deadline {
            Err(TIMEOUT)
        } else {
            Ok(())
        }
    }

    async fn reserve_credit(&self) -> Result<bool, RelayError> {
        let until = self.deadline.min(Instant::now() + fetch::SILENCE);
        loop {
            self.check_deadline()?;
            let notification = self.notification.notified();
            {
                let Ok(mut registry) = self.shared.lock() else {
                    return Ok(false);
                };
                let Some(job) = registry.job_mut(self.session, &self.rid) else {
                    return Ok(false);
                };
                if job.window.reserve() {
                    return Ok(true);
                }
            }
            timeout_at(until, notification).await.map_err(|_| TIMEOUT)?;
        }
    }

    fn publish(&self, frame: Value, terminal: bool) -> bool {
        let Ok(mut registry) = self.shared.lock() else {
            return false;
        };
        let Some(session) = registry.sessions.get_mut(&self.session) else {
            return false;
        };
        let Some(job) = session.jobs.get_mut(&self.rid).filter(|job| job.active()) else {
            return false;
        };
        if session.emitter.send(frame) {
            job.terminal = terminal;
            true
        } else {
            registry.close_session(self.session, true);
            false
        }
    }

    fn publish_chunk(&self, encoded: String, last: bool) -> bool {
        let Ok(mut registry) = self.shared.lock() else {
            return false;
        };
        let Some(session) = registry.sessions.get_mut(&self.session) else {
            return false;
        };
        let Some(job) = session.jobs.get_mut(&self.rid).filter(|job| job.active()) else {
            return false;
        };
        if session.emitter.send(json!({
            "protocol_version": 2,
            "type": "relay.data",
            "rid": self.rid,
            "seq": job.window.sequence,
            "data": encoded,
            "last": last,
        })) {
            // Enqueuing the bytes and making their credit returnable are atomic under the lock.
            job.window.published();
            job.terminal = last;
            true
        } else {
            registry.close_session(self.session, true);
            false
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.shared.lock() {
            if let Some(session) = registry.sessions.get_mut(&self.session) {
                session.jobs.remove(&self.rid);
                session.remember(&self.rid, Instant::now());
            }
            registry.jobs -= 1;
            if let Some(count) = registry.resource_jobs.get_mut(self.resource.id()) {
                *count -= 1;
                if *count == 0 {
                    registry.resource_jobs.remove(self.resource.id());
                }
            }
        }
    }
}

fn error_frame(rid: &str, code: &'static str) -> Value {
    json!({"protocol_version": 2, "type": "relay.error", "rid": rid, "code": code})
}

#[cfg(test)]
mod tests {
    use super::Window;

    #[test]
    fn a_reserved_chunk_does_not_count_as_published() {
        let mut window = Window {
            available: 2,
            outstanding: 0,
            sequence: 0,
        };
        assert!(window.reserve());
        assert!(window.reserve());
        assert!(!window.reserve());
        assert!(!window.credit(1));
        window.published();
        assert!(window.credit(1));
        assert_eq!(window.sequence, 1);
        assert!(window.reserve());
        assert!(!window.reserve());
    }
}
