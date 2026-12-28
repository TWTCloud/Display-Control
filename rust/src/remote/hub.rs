// SPDX-License-Identifier: AGPL-3.0-only

//! The controller's authenticated outbound-agent bindings for v1 and Docker v2.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::Transaction;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::auth::rate_limit::source_text;
use crate::reader::{
    protocol as v2,
    service::{Place, ReaderService, place_to_give_back},
};
use crate::relay::{
    broker::RelayLink,
    protocol::{BROKER_CAPABILITY, PROVIDE_CAPABILITY},
    service::{Attachment, RelayService},
};
use crate::surfaces::{CommandReceipt, CommandResult};

use super::protocol::{self, Fields};
use super::store::{
    self, Enrolment, EnrolmentRoute, RemoteRow, RemoteStore, StoreError, V2Attachment,
    V2CommandRequest, V2Lease,
};

const OUTBOX_CAPACITY: usize = 64;

pub struct Link {
    id: Uuid,
    instance: String,
    frames: mpsc::Sender<String>,
    closing: watch::Sender<Option<&'static str>>,
    refused: AtomicUsize,
}

pub struct Outbox {
    pub frames: mpsc::Receiver<String>,
    pub closing: watch::Receiver<Option<&'static str>>,
}

impl Link {
    pub fn new() -> (Arc<Self>, Outbox) {
        let id = Uuid::new_v4();
        let (frames, receiver) = mpsc::channel(OUTBOX_CAPACITY);
        let (closing, close_events) = watch::channel(None);
        (
            Arc::new(Self {
                id,
                instance: id.to_string(),
                frames,
                closing,
                refused: AtomicUsize::new(0),
            }),
            Outbox {
                frames: receiver,
                closing: close_events,
            },
        )
    }

    fn offer(&self, frame: String) -> bool {
        if self.closing.borrow().is_some() {
            return false;
        }
        if self.frames.try_send(frame).is_err() {
            self.close("outbox_full");
            return false;
        }
        true
    }

    pub fn close(&self, reason: &'static str) {
        self.closing.send_if_modified(|value| {
            if value.is_some() {
                return false;
            }
            *value = Some(reason);
            true
        });
    }

    fn is_open(&self) -> bool {
        self.closing.borrow().is_none()
    }

    pub fn refused(&self) -> usize {
        self.refused.load(Ordering::Relaxed)
    }

    fn record_refusal(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
    }

    pub fn send_error(&self, version: Version, code: &'static str) {
        let _ = self.send_frame(version, "error", json!({"code":code}));
    }

    fn send_frame(&self, version: Version, kind: &str, value: Value) -> Result<(), StoreError> {
        let fields = fields(value)?;
        let encoded = match version {
            Version::One => {
                protocol::encode(kind, fields).map_err(|error| StoreError::new(error.code, 400))?
            }
            Version::Two => v2::encode(kind, fields)?,
        };
        if !self.offer(encoded) {
            return Err(StoreError::new("disconnected", 409));
        }
        Ok(())
    }
}

impl RelayLink for Link {
    fn instance(&self) -> &str {
        &self.instance
    }

    fn send(&self, kind: &str, value: Value) -> bool {
        let Ok(payload) = fields(value) else {
            return false;
        };
        let mut frame = Fields::from_iter([
            ("protocol_version".into(), json!(2)),
            ("type".into(), json!(kind)),
        ]);
        frame.extend(payload);
        serde_json::to_string(&frame)
            .is_ok_and(|message| message.len() <= v2::MAX_FRAME_BYTES && self.offer(message))
    }

    fn close(&self, reason: &'static str) {
        Self::close(self, reason);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Version {
    One,
    Two,
}

struct Live {
    link: Arc<Link>,
    agent_id: String,
    hostname: String,
    ip: String,
    profile: Option<v2::HelloV2>,
    seen: Instant,
    bindings: BTreeMap<String, Binding>,
    relay_key: Option<Uuid>,
    enrolment_retry: Option<(String, Vec<String>)>,
    blocked_codes: Vec<String>,
}

struct Binding {
    row: RemoteRow,
    pushed: i64,
    pending: Vec<Value>,
}

struct Prepared {
    row: RemoteRow,
    pending: Vec<Value>,
}

impl Live {
    fn version(&self) -> Version {
        if self.profile.is_some() {
            Version::Two
        } else {
            Version::One
        }
    }

    fn active(&self, now: Instant) -> bool {
        self.link.is_open()
            && now.saturating_duration_since(self.seen)
                < Duration::from_secs(protocol::OFFLINE_AFTER_SECONDS)
    }

    fn workspace(&self) -> Option<&str> {
        self.bindings
            .values()
            .next()
            .map(|binding| binding.row.workspace_id.as_str())
    }

    fn client_instance(&self) -> &str {
        self.profile
            .as_ref()
            .map_or(&self.link.instance, |hello| &hello.instance)
    }

    fn prepare(
        &self,
        transaction: &Transaction<'_>,
        row: RemoteRow,
        now: i64,
    ) -> Result<Prepared, StoreError> {
        if let Some(hello) = &self.profile {
            let surface = hello
                .surfaces
                .iter()
                .find(|surface| surface.output == row.output)
                .ok_or_else(|| StoreError::new("stale_generation", 400))?;
            let prepared =
                store::prepare_v2(transaction, row, V2Attachment { hello, surface }, now)?;
            Ok(Prepared {
                row: prepared.row,
                pending: prepared.pending,
            })
        } else {
            Ok(Prepared {
                row: store::prepare_v1(transaction, row, now)?,
                pending: Vec::new(),
            })
        }
    }

    fn emit(&self, kind: &str, value: Value) -> Result<(), StoreError> {
        self.link.send_frame(self.version(), kind, value)
    }
}

#[derive(Clone)]
pub struct Pending {
    link: Uuid,
    pub output: String,
    pub hostname: String,
    pub ip: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Default)]
struct Registry {
    links: HashMap<Uuid, Live>,
    by_surface: HashMap<String, Uuid>,
    pending: HashMap<String, Pending>,
}

pub struct RemoteHub {
    pub store: RemoteStore,
    pub public_url: String,
    relay: Option<Arc<RelayService>>,
    registry: Mutex<Registry>,
    codes: Mutex<HashMap<String, i64>>,
    reader: OnceLock<Arc<ReaderService>>,
}

impl RemoteHub {
    pub fn new(store: RemoteStore, public_url: String, relay: Option<Arc<RelayService>>) -> Self {
        Self {
            store,
            public_url,
            relay,
            registry: Mutex::default(),
            codes: Mutex::default(),
            reader: OnceLock::new(),
        }
    }

    pub fn register_reader(&self, reader: Arc<ReaderService>) {
        let _ = self.reader.set(reader);
    }

    pub fn code_in_use(&self, code: &str, now: i64) -> bool {
        self.codes.lock().map_or(true, |codes| {
            codes.get(code).is_some_and(|expires| *expires > now)
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Registry>, StoreError> {
        self.registry
            .lock()
            .map_err(|_| StoreError::new("entitlements_unavailable", 503))
    }

    pub fn accept_v1(
        &self,
        link: Arc<Link>,
        ip: String,
        hello: protocol::Hello,
        now: i64,
    ) -> Result<usize, StoreError> {
        self.accept(link, ip, hello, None, now)
    }

    pub fn accept_v2(
        &self,
        link: Arc<Link>,
        ip: String,
        mut hello: v2::HelloV2,
        now: i64,
    ) -> Result<usize, StoreError> {
        if hello.client_kind != v2::ClientKind::Docker {
            return Err(StoreError::new("origin_refused", 403));
        }
        if hello
            .surfaces
            .iter()
            .any(|surface| surface.screen_token.is_empty() && surface.applied_revision != 0)
        {
            return Err(StoreError::new("stale_revision", 409));
        }
        let legacy = protocol::Hello {
            agent_id: hello.agent_id.clone(),
            hostname: hello.hostname.clone(),
            enrolment_token: std::mem::take(&mut hello.enrolment_token),
            outputs: hello
                .surfaces
                .iter()
                .map(|surface| surface.output.clone())
                .collect(),
            screen_tokens: hello
                .surfaces
                .iter_mut()
                .filter(|surface| !surface.screen_token.is_empty())
                .map(|surface| {
                    (
                        surface.output.clone(),
                        std::mem::take(&mut surface.screen_token),
                    )
                })
                .collect(),
        };
        self.accept(link, ip, legacy, Some(hello), now)
    }

    fn accept(
        &self,
        link: Arc<Link>,
        ip: String,
        hello: protocol::Hello,
        profile: Option<v2::HelloV2>,
        now: i64,
    ) -> Result<usize, StoreError> {
        let mut registry = self.lock()?;
        let mut live = Live {
            link,
            agent_id: hello.agent_id,
            hostname: hello.hostname,
            ip,
            profile,
            seen: Instant::now(),
            bindings: BTreeMap::new(),
            relay_key: None,
            enrolment_retry: None,
            blocked_codes: Vec::new(),
        };
        let mut refused = 0usize;
        if live.version() == Version::One {
            live.emit("welcome", json!({"v":protocol::PROTOCOL_VERSION,"heartbeat_seconds":protocol::HEARTBEAT_SECONDS}))?;
        }
        let (ready, rejected, waiting) = self.store.write(|transaction| {
            let mut ready = Vec::new();
            let mut rejected = Vec::new();
            let mut waiting = Vec::new();
            let mut workspace = None::<String>;
            for output in hello.outputs {
                let Some(token) = hello
                    .screen_tokens
                    .get(&output)
                    .filter(|token| !token.is_empty())
                else {
                    waiting.push(output);
                    continue;
                };
                let candidate = store::authenticate_in(transaction, token, &output)?;
                if let Some(row) = candidate
                    && workspace
                        .as_deref()
                        .is_none_or(|workspace| workspace == row.workspace_id)
                {
                    workspace = Some(row.workspace_id.clone());
                    ready.push(live.prepare(transaction, row, now)?);
                } else {
                    rejected.push(output);
                }
            }
            Ok((ready, rejected, waiting))
        })?;
        let result = (|| {
            for prepared in ready {
                self.attach(&mut registry, &mut live, prepared)?;
            }
            for output in rejected {
                refused += 1;
                live.link.record_refusal();
                live.emit("revoked", json!({"output":output}))?;
            }
            if !waiting.is_empty() {
                refused += self.wait_or_enrol(
                    &mut registry,
                    &mut live,
                    waiting,
                    hello.enrolment_token,
                    now,
                )?;
            }
            self.publish(&mut live, now)
        })();
        if let Err(error) = result {
            self.unlink(&mut registry, &live);
            return Err(error);
        }
        registry.links.insert(live.link.id, live);
        Ok(refused)
    }

    fn attach(
        &self,
        registry: &mut Registry,
        live: &mut Live,
        prepared: Prepared,
    ) -> Result<(), StoreError> {
        let row = prepared.row;
        let previous = registry.by_surface.insert(row.id.clone(), live.link.id);
        if let Some(previous) = previous.filter(|previous| *previous != live.link.id) {
            self.retire(registry, previous, "replaced");
        }
        let pushed = row.revision;
        let state = (live.version() == Version::One).then(|| row.state_v1());
        live.bindings.insert(
            row.output.clone(),
            Binding {
                row,
                pushed,
                pending: prepared.pending,
            },
        );
        if let Some(state) = state {
            live.emit("state", Value::Object(state))?;
        }
        Ok(())
    }

    fn retire(&self, registry: &mut Registry, id: Uuid, reason: &'static str) {
        let Some(link) = registry.links.remove(&id) else {
            return;
        };
        self.unlink(registry, &link);
        link.link.close(reason);
    }

    fn unlink(&self, registry: &mut Registry, link: &Live) {
        let id = link.link.id;
        for binding in link.bindings.values() {
            if registry.by_surface.get(&binding.row.id) == Some(&id) {
                registry.by_surface.remove(&binding.row.id);
            }
        }
        registry.pending.retain(|_, pending| pending.link != id);
        if let Ok(mut codes) = self.codes.lock() {
            codes.retain(|code, _| registry.pending.contains_key(code));
        }
        if let (Some(relay), Some(key)) = (&self.relay, link.relay_key) {
            let _ = relay.detach(key);
        }
    }

    fn wait_or_enrol(
        &self,
        registry: &mut Registry,
        live: &mut Live,
        outputs: Vec<String>,
        token: String,
        now: i64,
    ) -> Result<usize, StoreError> {
        let mut refused = 0;
        if !token.is_empty() {
            match self.enrol(registry, live, &outputs, EnrolmentRoute::Token(&token), now) {
                Ok(Some(_)) => return Ok(0),
                Ok(None) => {
                    refused = 1;
                    live.link.record_refusal();
                    live.emit("error", json!({"code":"enrolment_token_invalid"}))?;
                }
                Err(error) => {
                    live.emit("error", json!({"code":error.code}))?;
                    if !live.bindings.is_empty() {
                        live.enrolment_retry = Some((token, outputs));
                    }
                    return Ok(0);
                }
            }
        }
        for output in outputs {
            self.open_request(registry, live, output, now, false)?;
        }
        Ok(refused)
    }

    fn open_request(
        &self,
        registry: &mut Registry,
        live: &mut Live,
        output: String,
        now: i64,
        quiet: bool,
    ) -> Result<(), StoreError> {
        let places: Vec<_> = registry
            .pending
            .iter()
            .filter(|(_, pending)| pending.expires_at > now)
            .map(|(code, pending)| Place {
                ip: pending.ip.clone(),
                waiting: Some(code.clone()),
                created_at: pending.created_at,
            })
            .collect();
        let source = source_text(&live.ip);
        let held = places
            .iter()
            .filter(|place| source_text(&place.ip) == source)
            .count();
        let full = places.len() >= protocol::MAX_PENDING;
        let leaving = place_to_give_back(&places, &live.ip).filter(|_| full);
        if held >= protocol::MAX_PENDING_PER_IP || (full && leaving.is_none()) {
            if quiet || (live.version() == Version::Two && !live.bindings.is_empty()) {
                if !live.blocked_codes.contains(&output) {
                    live.blocked_codes.push(output);
                }
                if !quiet {
                    live.emit("error", json!({"code":"too_many_pending"}))?;
                }
                return Ok(());
            }
            return Err(StoreError::new("too_many_pending", 429));
        }
        let expires_at =
            now.saturating_add(i64::try_from(protocol::PENDING_SECONDS).unwrap_or(600));
        let code = self.reserve_code(now, expires_at)?;
        let pending = Pending {
            link: live.link.id,
            output: output.clone(),
            hostname: live.hostname.clone(),
            ip: live.ip.clone(),
            created_at: now,
            expires_at,
        };
        let mut message = json!({"output":output,"code":code,"expires_at":expires_at});
        if live.version() == Version::Two {
            message["admin_origin"] = json!(self.public_url);
            message["server_time"] = json!(now);
        }
        if let Err(error) = live.emit("code", message) {
            self.release_code(&code);
            return Err(error);
        }
        live.blocked_codes.retain(|blocked| blocked != &output);
        registry.pending.insert(code, pending);
        if let Some(leaving) = leaving {
            self.withdraw(registry, leaving);
        }
        Ok(())
    }

    /// Take back a code: its screen stops showing it, then asks for another one.
    fn withdraw(&self, registry: &mut Registry, code: &str) {
        let Some(pending) = registry.pending.remove(code) else {
            return;
        };
        self.release_code(code);
        let Some(live) = registry.links.get_mut(&pending.link) else {
            return;
        };
        // Published agents have no message for this. They hide a code whose date is past,
        // and compare it with their own clock when `server_time` is absent.
        let _ = live.emit(
            "code",
            json!({"output":pending.output,"code":code,"expires_at":1}),
        );
        let still_used = !live.bindings.is_empty()
            || registry
                .pending
                .values()
                .any(|other| other.link == pending.link);
        if still_used {
            live.blocked_codes.push(pending.output);
        } else {
            // Waiting connections stay bounded by the queue: the agent comes back by itself.
            live.link.send_error(live.version(), "too_many_pending");
            self.retire(registry, pending.link, "protocol_error");
        }
    }

    fn reserve_code(&self, now: i64, expires_at: i64) -> Result<String, StoreError> {
        // Reader requests use this same SQLite writer transaction before recording a code.
        self.store.write(|db| {
            let mut codes = self
                .codes
                .lock()
                .map_err(|_| StoreError::new("enrolment_busy", 503))?;
            codes.retain(|_, expiry| *expiry > now);
            for _ in 0..100 {
                let code =
                    protocol::generate_code().map_err(|error| StoreError::new(error.code, 503))?;
                if codes.contains_key(&code)
                    || self
                        .reader
                        .get()
                        .map(|reader| reader.code_in_database(db, &code))
                        .transpose()?
                        .unwrap_or(false)
                {
                    continue;
                }
                codes.insert(code.clone(), expires_at);
                return Ok(code);
            }
            Err(StoreError::new("enrolment_busy", 503))
        })
    }

    fn release_code(&self, code: &str) {
        if let Ok(mut codes) = self.codes.lock() {
            codes.remove(code);
        }
    }

    fn enrol(
        &self,
        registry: &mut Registry,
        live: &mut Live,
        outputs: &[String],
        route: EnrolmentRoute<'_>,
        now: i64,
    ) -> Result<Option<Vec<RemoteRow>>, StoreError> {
        let enrollment = Enrolment {
            agent_id: &live.agent_id,
            hostname: &live.hostname,
            outputs,
            attached_workspace: live.workspace(),
            route,
        };
        let clock = || {
            if matches!(route, EnrolmentRoute::Token(_)) {
                epoch_seconds()
            } else {
                now
            }
        };
        let batch = self
            .store
            .enrol_with_clock(enrollment, clock, |transaction, row, at| {
                live.prepare(transaction, row, at)
            })?;
        let Some(batch) = batch else { return Ok(None) };
        for id in batch.replaced {
            if let Some(previous) = registry.by_surface.remove(&id)
                && previous != live.link.id
            {
                self.retire(registry, previous, "replaced");
            }
            live.bindings.retain(|_, binding| binding.row.id != id);
        }
        let frames: Vec<_> = batch.screens.iter().map(|screen| {
            json!({"output":screen.output,"screen_token":screen.screen_token,"success_url":screen.success_url})
        }).collect();
        live.emit("enrolled", json!({"screens":frames}))?;
        let mut rows = Vec::with_capacity(batch.screens.len());
        for screen in batch.screens {
            rows.push(screen.prepared.row.clone());
            self.attach(registry, live, screen.prepared)?;
        }
        Ok(Some(rows))
    }

    fn publish(&self, live: &mut Live, now: i64) -> Result<(), StoreError> {
        if live.version() == Version::One || live.bindings.is_empty() {
            return Ok(());
        }
        if let Some(relay) = &self.relay
            && let Some(profile) = &live.profile
            && profile
                .connection_capabilities
                .iter()
                .any(|capability| capability == PROVIDE_CAPABILITY)
            && live.relay_key.is_none()
        {
            let attachments = live
                .bindings
                .values()
                .map(|binding| Attachment {
                    workspace_id: binding.row.workspace_id.clone(),
                    surface_id: binding.row.id.clone(),
                    output: binding.row.output.clone(),
                    generation: binding.row.generation,
                })
                .collect();
            let link: Arc<dyn RelayLink> = live.link.clone();
            live.relay_key = Some(
                relay
                    .attach(link, attachments)
                    .map_err(|error| StoreError::new(error.code, error.status))?,
            );
        }
        let mut announced = Vec::with_capacity(live.bindings.len());
        let mut states = Vec::with_capacity(live.bindings.len());
        for binding in live.bindings.values() {
            let row = &binding.row;
            let capabilities = row.capabilities()?;
            let mut surface = json!({"output":row.output,"surface_id":row.id,
                "generation":row.generation,"capabilities":capabilities});
            if let Some(preference) = row.preference_for(&capabilities) {
                surface["update_preference"] = json!(preference);
            }
            announced.push(surface);
            states.push(Value::Object(row.state_v2()?));
        }
        let capabilities = if self.relay.is_some() {
            vec![BROKER_CAPABILITY]
        } else {
            Vec::new()
        };
        live.emit(
            "welcome",
            json!({
                "protocol_minor":0,"server_time":now,"heartbeat_seconds":v2::HEARTBEAT_SECONDS,
                "silence_seconds":v2::OFFLINE_AFTER_SECONDS,"admin_origin":self.public_url,
                "capabilities":capabilities,"surfaces":announced,
            }),
        )?;
        live.emit("snapshot", json!({"surfaces":states}))?;
        let link = Arc::clone(&live.link);
        for binding in live.bindings.values_mut() {
            binding.pushed = binding.row.revision;
            for command in std::mem::take(&mut binding.pending) {
                link.send_frame(Version::Two, "command", command)?;
            }
        }
        Ok(())
    }

    pub fn find_request(&self, code: &str, now: i64) -> Option<Pending> {
        let registry = self.lock().ok()?;
        current_pending(&registry, code, None, now).map(|(_, pending)| pending.clone())
    }

    pub fn claimable(&self, workspace: &str, code: &str, now: i64) -> Option<Pending> {
        let registry = self.lock().ok()?;
        current_pending(&registry, code, Some(workspace), now).map(|(_, pending)| pending.clone())
    }

    pub fn claim(&self, workspace: &str, code: &str, now: i64) -> Result<RemoteRow, StoreError> {
        let mut registry = self.lock()?;
        let (code, pending) = current_pending(&registry, code, Some(workspace), now)
            .map(|(code, pending)| (code, pending.clone()))
            .ok_or_else(invalid_code)?;
        let mut live = registry
            .links
            .remove(&pending.link)
            .ok_or_else(invalid_code)?;
        let result = self.enrol(
            &mut registry,
            &mut live,
            &[pending.output],
            EnrolmentRoute::Claim(workspace),
            now,
        );
        let result = match result {
            Ok(Some(mut screens)) => {
                registry.pending.remove(&code);
                self.release_code(&code);
                self.publish(&mut live, now)
                    .and_then(|()| screens.pop().ok_or_else(invalid_code))
            }
            Ok(None) => Err(invalid_code()),
            Err(error) => Err(error),
        };
        registry.links.insert(pending.link, live);
        result
    }

    pub fn check(&self, link: &Link) -> bool {
        self.lock().is_ok_and(|registry| {
            registry.links.get(&link.id).is_some_and(|live| {
                live.active(Instant::now())
                    && (!live.bindings.is_empty()
                        || registry
                            .pending
                            .values()
                            .any(|pending| pending.link == link.id))
            })
        })
    }

    pub fn disconnected(&self, link: &Link) {
        if let Ok(mut registry) = self.lock() {
            self.retire(&mut registry, link.id, "");
        }
    }

    pub fn online(&self, id: &str) -> bool {
        self.lock().is_ok_and(|registry| {
            registry
                .by_surface
                .get(id)
                .and_then(|id| registry.links.get(id))
                .is_some_and(|live| live.active(Instant::now()))
        })
    }

    fn heartbeat(&self, link: &Link, now: i64) -> Result<(), StoreError> {
        let mut registry = self.lock()?;
        let mut live = registry.links.remove(&link.id).ok_or_else(stale)?;
        let result = self.heartbeat_locked(&mut registry, &mut live, now);
        registry.links.insert(link.id, live);
        result
    }

    fn heartbeat_locked(
        &self,
        registry: &mut Registry,
        live: &mut Live,
        now: i64,
    ) -> Result<(), StoreError> {
        live.seen = Instant::now();
        for binding in live.bindings.values_mut() {
            let row = &mut binding.row;
            if row
                .last_seen
                .is_none_or(|last| now.saturating_sub(last) >= store::LAST_SEEN_WRITE_SECONDS)
                && self
                    .store
                    .touch(&row.workspace_id, &row.id, row.generation, now)?
            {
                row.last_seen = Some(now);
            }
        }
        let expired: Vec<_> = registry
            .pending
            .iter()
            .filter(|(_, pending)| pending.link == live.link.id && pending.expires_at <= now)
            .map(|(code, pending)| (code.clone(), pending.output.clone()))
            .collect();
        for (code, output) in expired {
            registry.pending.remove(&code);
            self.open_request(registry, live, output, now, false)?;
        }

        if let Some((token, outputs)) = live.enrolment_retry.take()
            && !live.bindings.is_empty()
        {
            match self.enrol(registry, live, &outputs, EnrolmentRoute::Token(&token), now) {
                Ok(Some(_)) => self.publish(live, now)?,
                Ok(None) => live.emit("error", json!({"code":"enrolment_token_invalid"}))?,
                Err(_) => live.enrolment_retry = Some((token, outputs)),
            }
        }
        for output in std::mem::take(&mut live.blocked_codes) {
            if !live.bindings.contains_key(&output) {
                self.open_request(registry, live, output, now, true)?;
            }
        }
        let ack = if live.version() == Version::Two {
            json!({"server_time":now})
        } else {
            json!({})
        };
        live.emit("heartbeat_ack", ack)
    }

    pub fn handle_v1(
        &self,
        link: &Link,
        message: protocol::AgentMessage,
        now: i64,
    ) -> Result<(), StoreError> {
        match message {
            protocol::AgentMessage::Heartbeat => self.heartbeat(link, now),
            protocol::AgentMessage::Hello(_) => Err(StoreError::new("invalid_message", 400)),
            protocol::AgentMessage::Ack(ack) => {
                let mut registry = self.lock()?;
                let live = registry.links.get_mut(&link.id).ok_or_else(stale)?;
                if let Some(binding) = live.bindings.get(&ack.output) {
                    self.store.record_v1_ack(
                        &binding.row,
                        live.client_instance(),
                        Some(binding.pushed),
                        &ack,
                        now,
                    )?;
                    live.seen = Instant::now();
                }
                Ok(())
            }
        }
    }

    pub fn handle_v2(
        &self,
        link: &Link,
        message: v2::ClientMessage,
        now: i64,
    ) -> Result<(), StoreError> {
        match message {
            v2::ClientMessage::Heartbeat => self.heartbeat(link, now),
            v2::ClientMessage::Release => {
                let mut registry = self.lock()?;
                self.retire(&mut registry, link.id, "released");
                Ok(())
            }
            v2::ClientMessage::Hello(_) => Err(StoreError::new("invalid_message", 400)),
            v2::ClientMessage::StateAck(ack) => {
                let mut registry = self.lock()?;
                let live = registry.links.get_mut(&link.id).ok_or_else(stale)?;
                let binding = live.bindings.get(&ack.output).ok_or_else(stale)?;
                self.store
                    .record_v2_ack(&binding.row, Some(binding.pushed), &ack, now)?;
                live.seen = Instant::now();
                Ok(())
            }
            v2::ClientMessage::CommandReceived(identity) => {
                self.receive_command(link, identity, None, now)
            }
            v2::ClientMessage::CommandResult(result) => {
                let proof = CommandResult {
                    status: result.status.as_str(),
                    error: result.error.as_deref().unwrap_or_default(),
                };
                self.receive_command(link, result.identity, Some(proof), now)
            }
        }
    }

    fn receive_command(
        &self,
        link: &Link,
        identity: v2::CommandIdentity,
        result: Option<CommandResult<'_>>,
        now: i64,
    ) -> Result<(), StoreError> {
        let mut registry = self.lock()?;
        let live = registry.links.get_mut(&link.id).ok_or_else(stale)?;
        let binding = live.bindings.get(&identity.output).ok_or_else(stale)?;
        let receipt = CommandReceipt {
            output: &identity.output,
            generation: identity.generation,
            command_id: &identity.command_id,
            result,
        };
        let grant =
            self.store
                .receive_v2_command(&binding.row, live.client_instance(), receipt, now)?;
        live.seen = Instant::now();
        if let Some(grant) = grant {
            live.emit("execute_grant", grant)?;
        }
        Ok(())
    }

    pub fn relay_message(&self, link: &Link, raw: &str, now: i64) -> Result<(), StoreError> {
        let invalid = || StoreError::new("relay_flow_violation", 400);
        let relay = self.relay.as_ref().ok_or_else(invalid)?;
        let value = v2::parse_frame(raw)?;
        let mut registry = self.lock()?;
        let live = registry
            .links
            .get_mut(&link.id)
            .filter(|live| live.active(Instant::now()))
            .ok_or_else(invalid)?;
        let provider = live.relay_key.ok_or_else(invalid)?;
        live.seen = Instant::now();
        let link: Arc<dyn RelayLink> = live.link.clone();
        drop(registry);
        match value.get("type").and_then(Value::as_str) {
            Some("relay.resources") => {
                crate::relay::protocol::validate_frame(&value).map_err(|_| invalid())?;
                let resources = value.get("resources").ok_or_else(invalid)?;
                if !relay
                    .announce(provider, resources, now)
                    .map_err(|error| StoreError::new(error.code, error.status))?
                {
                    return Err(invalid());
                }
            }
            Some("relay.response" | "relay.data" | "relay.error" | "relay.cancel") => {
                relay.broker.receive(&link, &value)
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }

    pub fn command(
        &self,
        workspace: &str,
        id: &str,
        action: &str,
        value: &str,
        now: i64,
    ) -> Result<Value, StoreError> {
        let mut registry = self.lock()?;
        if matches!(action, "refresh" | "reload_content") {
            let row = self.store.row(workspace, id)?;
            return self.refresh(&registry, &row, action, value, now);
        }
        let row = match action {
            "url" => self.store.set_url(workspace, id, value)?,
            "reset" => self.store.reset_url(workspace, id)?,
            "power" => self.store.set_power(workspace, id, value)?,
            _ => return Err(StoreError::new("unknown_action", 404)),
        };
        let sent = Self::push(&mut registry, &row)?;
        Ok(json!({"status":if sent {"sent"} else {"queued"},"revision":row.revision}))
    }

    fn refresh(
        &self,
        registry: &Registry,
        row: &RemoteRow,
        action: &str,
        value: &str,
        now: i64,
    ) -> Result<Value, StoreError> {
        let live = registry
            .by_surface
            .get(&row.id)
            .and_then(|id| registry.links.get(id))
            .filter(|live| {
                live.active(Instant::now())
                    && live.bindings.get(&row.output).is_some_and(|binding| {
                        binding.row.id == row.id && binding.row.generation == row.generation
                    })
            });
        if row.protocol_major == Some(2) {
            let current = live.map(|live| V2Lease {
                output: &row.output,
                generation: row.generation,
                instance: live.client_instance(),
            });
            let (command, created) = self.store.create_v2_command(
                &row.workspace_id,
                &row.id,
                V2CommandRequest {
                    action,
                    value: Some(value),
                    command_id: None,
                    expected_revision: None,
                    live: current,
                },
                now,
            )?;
            if created && let Some(live) = live {
                let _ = live.emit("command", command.message(&row.output));
            }
            return serde_json::to_value(command)
                .map_err(|_| StoreError::new("invalid_message", 400));
        }
        if row.power != "on" {
            return Err(StoreError::new("display_off", 409));
        }
        let live = live.ok_or_else(|| StoreError::new("display_offline", 409))?;
        let command = self.store.refresh_v1(
            &row.workspace_id,
            &row.id,
            row.generation,
            live.client_instance(),
            now,
        )?;
        let _ = live.emit(
            "command",
            json!({"output":row.output,"command_id":command,"action":"refresh"}),
        );
        Ok(json!({"status":"sent"}))
    }

    pub fn push_committed(&self, workspace: &str, id: &str) -> Result<bool, StoreError> {
        let mut registry = self.lock()?;
        let row = self.store.row(workspace, id)?;
        Self::push(&mut registry, &row)
    }

    /// Send only a committed preference for the current negotiated v2 binding.
    pub fn update_preference_changed(&self, workspace: &str, id: &str) -> Result<(), StoreError> {
        let mut registry = self.lock()?;
        let Some(live) = registry
            .by_surface
            .get(id)
            .and_then(|link| registry.links.get(link))
            .filter(|live| live.version() == Version::Two && live.active(Instant::now()))
        else {
            return Ok(());
        };
        let row = self.store.row(workspace, id)?;
        let Some(binding) = live.bindings.get(&row.output).filter(|binding| {
            binding.row.id == id
                && binding.row.workspace_id == workspace
                && binding.row.generation == row.generation
        }) else {
            return Ok(());
        };
        if let Some(preference) = row.preference_for(&row.capabilities()?)
            && preference.revision > binding.row.update_preference.revision
        {
            Self::push(&mut registry, &row)?;
        }
        Ok(())
    }

    fn push(registry: &mut Registry, row: &RemoteRow) -> Result<bool, StoreError> {
        let Some(live) = registry
            .by_surface
            .get(&row.id)
            .and_then(|id| registry.links.get_mut(id))
        else {
            return Ok(false);
        };
        let version = live.version();
        if !live.active(Instant::now()) {
            return Ok(false);
        }
        let Some(binding) = live
            .bindings
            .get_mut(&row.output)
            .filter(|binding| binding.row.generation == row.generation)
        else {
            return Ok(false);
        };
        let state = match version {
            Version::One => row.state_v1(),
            Version::Two => row.state_v2()?,
        };
        let sent = live
            .link
            .send_frame(version, "state", Value::Object(state))
            .is_ok();
        if sent {
            binding.pushed = row.revision;
            binding.row = row.clone();
        }
        Ok(sent)
    }

    pub fn revoke(&self, workspace: &str, id: &str) -> Result<(), StoreError> {
        let mut registry = self.lock()?;
        let row = self.store.revoke(workspace, id)?;
        self.notify_removed(&mut registry, workspace, id, &row.output);
        Ok(())
    }

    pub fn account_display_removed(&self, workspace: &str, id: &str, output: &str) {
        if let Ok(mut registry) = self.lock() {
            self.notify_removed(&mut registry, workspace, id, output);
        }
    }

    fn notify_removed(&self, registry: &mut Registry, workspace: &str, id: &str, output: &str) {
        if let Some(relay) = &self.relay {
            relay.broker.invalidate(workspace, None, Some(id));
        }
        let Some(link_id) = registry.by_surface.get(id).copied() else {
            return;
        };
        let Some(live) = registry.links.get_mut(&link_id) else {
            return;
        };
        if !live
            .bindings
            .get(output)
            .is_some_and(|binding| binding.row.workspace_id == workspace && binding.row.id == id)
        {
            return;
        }
        registry.by_surface.remove(id);
        live.bindings.remove(output);
        if let (Some(relay), Some(key)) = (&self.relay, live.relay_key.take()) {
            let _ = relay.detach(key);
        }
        let _ = live.emit("revoked", json!({"output":output}));
    }
}

fn fields(value: Value) -> Result<Fields, StoreError> {
    match value {
        Value::Object(fields) => Ok(fields),
        _ => Err(StoreError::new("invalid_message", 400)),
    }
}

fn invalid_code() -> StoreError {
    StoreError::new("invalid_enrolment_code", 403)
}

fn stale() -> StoreError {
    StoreError::new("stale_generation", 409)
}

fn current_pending<'a>(
    registry: &'a Registry,
    code: &str,
    workspace: Option<&str>,
    now: i64,
) -> Option<(String, &'a Pending)> {
    let code = protocol::normalize_code(code);
    let pending = registry
        .pending
        .get(&code)
        .filter(|pending| pending.expires_at > now)?;
    let live = registry.links.get(&pending.link)?;
    if !live.active(Instant::now())
        || workspace
            .is_some_and(|workspace| live.workspace().is_some_and(|bound| bound != workspace))
    {
        return None;
    }
    Some((code, pending))
}

fn epoch_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use rusqlite::OpenFlags;

    use super::*;
    use crate::entitlements::{Mode, Settings};
    use crate::storage::displays::{DisplayStore, UpdateChannel};
    use crate::storage::{DATABASE_NAME, connect, schema};
    use crate::updates::UPDATE_PREFERENCE_CAPABILITY;

    const OUTPUT: &str = "HDMI-1";
    const OTHER_OUTPUT: &str = "HDMI-2";

    struct Queue {
        directory: tempfile::TempDir,
        hub: RemoteHub,
        now: i64,
    }

    struct Agent {
        link: Arc<Link>,
        outbox: Outbox,
    }

    impl Queue {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join(DATABASE_NAME);
            let now = epoch_seconds();
            schema::migrate(&path, now).unwrap();
            let origin = "https://controller.example.test";
            let mut settings = Settings::from_environment().unwrap();
            settings.mode = Mode::AllowAll;
            let store = RemoteStore::new(path, origin.to_owned(), settings);
            let hub = RemoteHub::new(store, origin.to_owned(), None);
            Self {
                directory,
                hub,
                now,
            }
        }

        fn hello(&self, ip: &str, hello: protocol::Hello, now: i64) -> Result<Agent, &'static str> {
            let (link, outbox) = Link::new();
            self.hub
                .accept_v1(Arc::clone(&link), ip.to_owned(), hello, now)
                .map_err(|error| error.code)?;
            Ok(Agent { link, outbox })
        }

        /// One more second than the previous request, so that their order is known.
        fn ask(&mut self, ip: &str) -> Result<Agent, &'static str> {
            self.now += 1;
            self.hello(ip, waiting(&[OUTPUT]), self.now)
        }

        fn ask_times(&mut self, ip: &str, count: usize) -> Vec<Agent> {
            (0..count).map(|_| self.ask(ip).unwrap()).collect()
        }

        fn valid(&self, code: &str) -> bool {
            self.hub.find_request(code, self.now).is_some()
        }

        fn waiting(&self) -> usize {
            self.hub.lock().unwrap().pending.len()
        }

        fn enrolment_token(&self) -> String {
            let path = self.directory.path().join(DATABASE_NAME);
            let workspace: String = connect(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap()
                .query_row("SELECT id FROM workspaces WHERE lan_access=1", [], |row| {
                    row.get(0)
                })
                .unwrap();
            self.hub
                .store
                .create_enrolment_token(&workspace, self.now)
                .unwrap()
        }

        fn heartbeat(&self, agent: &Agent) {
            self.hub
                .handle_v1(&agent.link, protocol::AgentMessage::Heartbeat, self.now)
                .unwrap();
        }
    }

    impl Agent {
        fn frames(&mut self) -> Vec<Value> {
            std::iter::from_fn(|| self.outbox.frames.try_recv().ok())
                .map(|raw| serde_json::from_str(&raw).unwrap())
                .collect()
        }

        fn code(&mut self) -> String {
            let frames = self.frames();
            let code = frames
                .iter()
                .rfind(|frame| frame["type"] == "code")
                .unwrap();
            code["code"].as_str().unwrap().to_owned()
        }
    }

    fn waiting(outputs: &[&str]) -> protocol::Hello {
        protocol::Hello {
            agent_id: Uuid::new_v4().to_string(),
            hostname: "fixture".into(),
            outputs: outputs.iter().map(|output| (*output).to_owned()).collect(),
            screen_tokens: Default::default(),
            enrolment_token: String::new(),
        }
    }

    /// The agent compares this date with its own clock: whatever that clock says, it is past.
    fn expired(output: &str, code: &str) -> Value {
        json!({"type":"code","output":output,"code":code,"expires_at":1})
    }

    #[test]
    fn one_ipv6_network_shares_its_waiting_codes() {
        let mut queue = Queue::new();
        for host in 1..=5 {
            assert!(queue.ask(&format!("2001:db8:0:1::{host}")).is_ok());
        }
        assert_eq!(queue.ask("2001:db8:0:1::6").err(), Some("too_many_pending"));
        assert!(queue.ask("2001:db8:0:2::1").is_ok());
    }

    #[test]
    fn a_full_queue_still_gives_a_code_to_another_network() {
        let mut queue = Queue::new();
        let _first: Vec<_> = (1..=4)
            .flat_map(|site| queue.ask_times(&format!("192.0.2.{site}"), 5))
            .collect();
        assert_eq!(queue.waiting(), protocol::MAX_PENDING);

        let code = queue.ask("198.51.100.1").unwrap().code();

        assert!(queue.valid(&code));
        assert!(queue.hub.code_in_use(&code, queue.now));
        assert_eq!(queue.waiting(), protocol::MAX_PENDING);
    }

    #[test]
    fn the_most_present_network_gives_back_its_oldest_code() {
        let mut queue = Queue::new();
        let mut others = queue.ask_times("192.0.2.1", 5);
        // Two /64 of one /48: each holds less than the neighbours, together they hold more.
        let mut crowded = queue.ask_times("2001:db8:a:1::1", 4);
        crowded.extend(queue.ask_times("2001:db8:a:2::1", 4));
        others.extend(queue.ask_times("198.51.100.1", 5));
        others.extend(queue.ask_times("203.0.113.1", 2));
        let codes =
            |agents: &mut [Agent]| -> Vec<String> { agents.iter_mut().map(Agent::code).collect() };
        let (others, crowded) = (codes(&mut others), codes(&mut crowded));

        assert!(queue.ask("2001:db8:b::1").is_ok());

        assert!(!queue.valid(&crowded[0]));
        assert!(crowded[1..].iter().all(|code| queue.valid(code)));
        assert!(others.iter().all(|code| queue.valid(code)));
    }

    #[test]
    fn a_network_keeps_its_only_code() {
        let mut queue = Queue::new();
        for site in 1..=20 {
            assert!(queue.ask(&format!("192.0.2.{site}")).is_ok());
        }
        assert_eq!(queue.ask("198.51.100.1").err(), Some("too_many_pending"));
        assert_eq!(queue.waiting(), protocol::MAX_PENDING);
    }

    #[test]
    fn a_replaced_screen_drops_its_code_and_gets_a_new_one() {
        let mut queue = Queue::new();
        let mut agents: Vec<_> = (1..=4)
            .flat_map(|site| queue.ask_times(&format!("192.0.2.{site}"), 5))
            .collect();
        let old = agents[0].code();

        assert!(queue.ask("198.51.100.1").is_ok());

        assert_eq!(
            agents[0].frames(),
            [
                expired(OUTPUT, &old),
                json!({"type":"error","code":"too_many_pending"})
            ]
        );
        assert_eq!(*agents[0].outbox.closing.borrow(), Some("protocol_error"));
        assert_eq!(queue.ask("192.0.2.1").err(), Some("too_many_pending"));

        queue.hub.disconnected(&agents[19].link);
        let new = queue.ask("192.0.2.1").unwrap().code();
        assert_ne!(new, old);
        assert!(queue.valid(&new));
        assert!(!queue.valid(&old));
    }

    #[test]
    fn a_replaced_screen_never_disconnects_the_other_screens_of_its_agent() {
        let mut queue = Queue::new();
        let mut first = waiting(&[OUTPUT]);
        first.enrolment_token = queue.enrolment_token();
        let mut agent = queue.hello("192.0.2.1", first, queue.now).unwrap();
        let enrolled = agent
            .frames()
            .into_iter()
            .find(|frame| frame["type"] == "enrolled")
            .unwrap();
        queue.hub.disconnected(&agent.link);

        let mut both = waiting(&[OUTPUT, OTHER_OUTPUT]);
        both.screen_tokens.insert(
            OUTPUT.into(),
            enrolled["screens"][0]["screen_token"]
                .as_str()
                .unwrap()
                .into(),
        );
        let mut agent = queue.hello("192.0.2.1", both, queue.now).unwrap();
        let old = agent.code();
        let _same = queue.ask_times("192.0.2.1", 4);
        let others: Vec<_> = (2..=4)
            .flat_map(|site| queue.ask_times(&format!("192.0.2.{site}"), 5))
            .collect();

        assert!(queue.ask("198.51.100.1").is_ok());
        assert_eq!(agent.frames(), [expired(OTHER_OUTPUT, &old)]);
        queue.heartbeat(&agent);
        assert_eq!(agent.frames(), [json!({"type":"heartbeat_ack"})]);
        assert!(agent.link.is_open());

        queue.hub.disconnected(&others[0].link);
        queue.heartbeat(&agent);
        let new = agent.code();
        assert_ne!(new, old);
        assert!(queue.valid(&new));
    }

    #[test]
    fn a_replaced_code_leaves_the_other_code_of_its_agent() {
        let mut queue = Queue::new();
        let mut agent = queue
            .hello("192.0.2.1", waiting(&[OUTPUT, OTHER_OUTPUT]), queue.now)
            .unwrap();
        let codes: Vec<String> = agent
            .frames()
            .iter()
            .filter_map(|frame| frame["code"].as_str().map(str::to_owned))
            .collect();
        let _same = queue.ask_times("192.0.2.1", 3);
        let _others: Vec<_> = (2..=4)
            .flat_map(|site| queue.ask_times(&format!("192.0.2.{site}"), 5))
            .collect();

        assert!(queue.ask("198.51.100.1").is_ok());

        assert_eq!(codes.iter().filter(|code| queue.valid(code)).count(), 1);
        assert_eq!(agent.frames().len(), 1);
        queue.heartbeat(&agent);
        assert!(agent.link.is_open());
    }

    #[test]
    fn a_channel_change_reaches_only_an_agent_with_the_negotiated_capability() {
        for negotiated in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join(DATABASE_NAME);
            let now = epoch_seconds();
            schema::migrate(&path, now).unwrap();
            let db = connect(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let workspace: String = db
                .query_row("SELECT id FROM workspaces WHERE lan_access=1", [], |row| {
                    row.get(0)
                })
                .unwrap();
            drop(db);
            let mut settings = Settings::from_environment().unwrap();
            settings.mode = Mode::AllowAll;
            let origin = "https://controller.example.test";
            let store = RemoteStore::new(path.clone(), origin.to_owned(), settings);
            let displays = DisplayStore::new(path);
            let fixture = serde_json::from_str(include_str!(
                "../../../tests/fixtures/reader/valid/hello_docker_enrolment_token.json"
            ))
            .unwrap();
            let mut hello = v2::parse_hello(&fixture).unwrap();
            hello.enrolment_token = store.create_enrolment_token(&workspace, now).unwrap();
            if negotiated {
                hello.surfaces[0]
                    .capabilities
                    .push(UPDATE_PREFERENCE_CAPABILITY.into());
            }

            let hub = RemoteHub::new(store, origin.to_owned(), None);
            let (link, mut outbox) = Link::new();
            hub.accept_v2(link, "192.0.2.1".into(), hello, now).unwrap();
            let mut receive = || -> Value {
                let raw = outbox.frames.try_recv().unwrap();
                v2::decode(&raw, v2::CONTROLLER_MESSAGES).unwrap()
            };
            assert_eq!(receive()["type"], "enrolled");
            let welcome = receive();
            assert_eq!(welcome["type"], "welcome");
            let snapshot = receive();
            assert_eq!(snapshot["type"], "snapshot");
            let surface = &welcome["surfaces"][0];
            let state = &snapshot["surfaces"][0];
            let id = surface["surface_id"].as_str().unwrap();
            if negotiated {
                let stable = &surface["update_preference"];
                assert_eq!(stable["channel"], "stable");
                assert_eq!(stable["revision"], 0);
                assert!(
                    stable["epoch"]
                        .as_str()
                        .unwrap()
                        .parse::<uuid::Uuid>()
                        .is_ok()
                );
                assert_eq!(&state["update_preference"], stable);
            } else {
                assert!(surface.get("update_preference").is_none());
                assert!(state.get("update_preference").is_none());
            }

            displays
                .set_update_channel(&workspace, id, UpdateChannel::Test)
                .unwrap();
            hub.update_preference_changed(&workspace, id).unwrap();
            if negotiated {
                let changed = receive();
                assert_eq!(changed["type"], "state");
                assert_eq!(changed["surface_id"], id);
                assert_eq!(changed["revision"], state["revision"]);
                assert_eq!(
                    changed["update_preference"],
                    json!({"epoch":state["update_preference"]["epoch"],"channel":"test","revision":1})
                );
                hub.update_preference_changed(&workspace, id).unwrap();
            }
            assert!(outbox.frames.try_recv().is_err());
        }
    }
}
