// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use indexmap::IndexMap;
use serde_json::{Value, json};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::sync::Notify;
use uuid::{Uuid, Variant, Version};

use super::protocol::{self, RelayMessage};

const MAX_ACTIVE: usize = 32;
const MAX_WAITING: usize = 32;
const MAX_LINK_ACTIVE: usize = 8;
const MAX_RESOURCE_ACTIVE: usize = 6;
const MAX_SCREEN_ACTIVE: usize = 4;
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const ADMISSION: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(15);
const TOMBSTONE_LIFETIME: Duration = Duration::from_secs(5);
const MAX_TOMBSTONES: usize = 500;
const UNKNOWN_LIFETIME: Duration = Duration::from_secs(10);
const MAX_UNKNOWN: usize = 100;
const MAX_SCREEN_BUCKETS: usize = 4096;
const MAX_PENDING_EFFECTS: usize = 128;
const MAC_MASK: u128 = (1 << 90) - 1;
const LOW_PAYLOAD_MASK: u128 = (1 << 62) - 1;

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("{code}")]
pub struct RelayFailure {
    pub code: &'static str,
    pub status: u16,
    pub retry_after: Option<u64>,
}

impl RelayFailure {
    pub const fn new(code: &'static str, status: u16) -> Self {
        Self {
            code,
            status,
            retry_after: None,
        }
    }

    const fn upstream(code: &'static str) -> Self {
        Self::new(code, 502)
    }

    const fn busy(status: u16) -> Self {
        Self {
            code: "busy",
            status,
            retry_after: Some(1),
        }
    }
}

/// A physical provider connection. Its transport queues writes without blocking the broker.
pub trait RelayLink: Send + Sync {
    fn instance(&self) -> &str;
    fn send(&self, kind: &str, fields: Value) -> bool;
    fn close(&self, reason: &'static str);
}

#[derive(Clone)]
pub struct RelayAuthorization {
    pub link: Arc<dyn RelayLink>,
    pub link_instance: String,
    pub workspace_id: String,
    pub consumer_id: String,
    pub resource_key: String,
    pub resource_id: String,
    pub digest: String,
    pub generation: i64,
    pub assignment_nonce: [u8; 32],
}

pub struct RelayRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub window: i64,
    pub timeout_ms: i64,
}

impl Default for RelayRequest {
    fn default() -> Self {
        Self {
            method: "GET".to_owned(),
            path: "/".to_owned(),
            headers: Vec::new(),
            window: 8,
            timeout_ms: 60_000,
        }
    }
}

pub struct ResponseHead {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: bool,
}

pub struct BodyChunk {
    pub seq: i64,
    pub data: Vec<u8>,
    pub last: bool,
}

pub struct RelayObservation {
    pub deadline: Option<Instant>,
    pub failed: bool,
    pub done: bool,
}

pub struct RelayCounts {
    pub active: usize,
    pub waiting: usize,
}

type LinkKey = usize;

fn link_key(link: &Arc<dyn RelayLink>) -> LinkKey {
    Arc::as_ptr(link).cast::<()>() as usize
}

fn counter_mac(key: &[u8; 32], counter: u32) -> u128 {
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC accepts a 32-byte key");
    mac.update(&counter.to_be_bytes());
    let tag = mac.finalize().into_bytes();
    let mut low = [0; 16];
    low.copy_from_slice(&tag[16..]);
    u128::from_be_bytes(low) & MAC_MASK
}

struct Tombstone {
    rid: Uuid,
    expires: Instant,
    remaining: usize,
}

struct LinkState {
    link: Weak<dyn RelayLink>,
    key: Option<[u8; 32]>,
    issued: u32,
    failed: bool,
    close_pending: Option<&'static str>,
    tombstones: VecDeque<Tombstone>,
    unknown: VecDeque<Instant>,
    requests: VecDeque<Instant>,
    effects: VecDeque<Effect>,
    dispatching: bool,
}

impl LinkState {
    fn new(link: &Arc<dyn RelayLink>) -> Self {
        Self {
            link: Arc::downgrade(link),
            key: None,
            issued: 0,
            failed: false,
            close_pending: None,
            tombstones: VecDeque::new(),
            unknown: VecDeque::new(),
            requests: VecDeque::new(),
            effects: VecDeque::new(),
            dispatching: false,
        }
    }

    fn mint(&mut self) -> Result<Option<Uuid>, RelayFailure> {
        let Some(counter) = self.issued.checked_add(1) else {
            return Ok(None);
        };
        if self.key.is_none() {
            let mut key = [0; 32];
            getrandom::fill(&mut key).map_err(|_| RelayFailure::busy(503))?;
            self.key = Some(key);
        }
        let key = self.key.as_ref().expect("relay link key was initialized");
        self.issued = counter;
        // Preserve the established authenticated counter layout and UUID v4 bits.
        let payload = (counter_mac(key, counter) << 32) | u128::from(counter);
        let value = ((payload >> 74) << 80)
            | (4 << 76)
            | (((payload >> 62) & 4095) << 64)
            | (2 << 62)
            | (payload & LOW_PAYLOAD_MASK);
        Ok(Some(Uuid::from_u128(value)))
    }

    fn knew(&self, rid: Uuid) -> bool {
        if rid.get_version() != Some(Version::Random) || rid.get_variant() != Variant::RFC4122 {
            return false;
        }
        let Some(key) = self.key.as_ref() else {
            return false;
        };
        let value = rid.as_u128();
        let payload =
            ((value >> 80) << 74) | (((value >> 64) & 4095) << 62) | (value & LOW_PAYLOAD_MASK);
        let counter = (payload & u128::from(u32::MAX)) as u32;
        counter != 0
            && counter <= self.issued
            && bool::from(
                (payload >> 32)
                    .to_be_bytes()
                    .ct_eq(&counter_mac(key, counter).to_be_bytes()),
            )
    }

    fn unknown_rid(&mut self, rid: Uuid, now: Instant) -> bool {
        if let Some(tombstone) = self
            .tombstones
            .iter_mut()
            .find(|item| item.rid == rid && item.remaining > 0)
        {
            tombstone.remaining -= 1;
            return false;
        }
        if self.knew(rid) {
            return false;
        }
        discard_older(&mut self.unknown, now, UNKNOWN_LIFETIME);
        self.unknown.push_back(now);
        self.unknown.len() >= MAX_UNKNOWN
    }
}

fn discard_older(times: &mut VecDeque<Instant>, now: Instant, age: Duration) {
    while times
        .front()
        .is_some_and(|seen| now.saturating_duration_since(*seen) >= age)
    {
        times.pop_front();
    }
}

struct ReceiptState {
    rid: Uuid,
    head: OnceLock<Arc<ResponseHead>>,
    result: OnceLock<Option<RelayFailure>>,
    changed: Notify,
}

struct Flow {
    receipt: Arc<ReceiptState>,
    auth: RelayAuthorization,
    request: RelayRequest,
    deadline: Instant,
    active: bool,
    published: bool,
    head_claimed: bool,
    head_acked: bool,
    chunks: VecDeque<Arc<BodyChunk>>,
    in_flight: HashMap<i64, Arc<BodyChunk>>,
    sequence: i64,
    credits: usize,
    size: usize,
    last: bool,
    provider_progress: Instant,
    client_progress: Instant,
}

impl Flow {
    fn complete(&self) -> bool {
        self.head_acked && self.last && self.chunks.is_empty() && self.in_flight.is_empty()
    }

    fn timed_out(&self, now: Instant) -> Option<(RelayFailure, bool)> {
        if !self.active {
            return (now >= self.deadline).then_some((RelayFailure::busy(503), false));
        }
        let provider_waiting = !self.last && self.credits > 0;
        let client_waiting = self.receipt.head.get().is_some();
        let silent = |since| now.saturating_duration_since(since) >= SILENCE;
        (now >= self.deadline
            || (provider_waiting && silent(self.provider_progress))
            || (client_waiting && silent(self.client_progress)))
        .then_some((RelayFailure::new("target_timeout", 504), true))
    }
}

enum Effect {
    Request(Uuid, Value),
    Credit(Uuid),
    Cancel(Uuid),
}

#[derive(Default)]
struct State {
    links: IndexMap<LinkKey, LinkState>,
    flows: IndexMap<Uuid, Flow>,
    waiting: VecDeque<Uuid>,
    screens: HashMap<(String, String), (f64, Instant)>,
    stopped: bool,
}

impl State {
    fn link(&mut self, link: &Arc<dyn RelayLink>) -> &mut LinkState {
        self.links
            .entry(link_key(link))
            .or_insert_with(|| LinkState::new(link))
    }

    fn rate(&mut self, auth: &RelayAuthorization, now: Instant) -> bool {
        let key = (auth.workspace_id.clone(), auth.consumer_id.clone());
        if !self.screens.contains_key(&key) && self.screens.len() >= MAX_SCREEN_BUCKETS {
            return false;
        }
        let bucket = self.screens.entry(key.clone()).or_insert((120.0, now));
        bucket.0 =
            120.0_f64.min(bucket.0 + now.saturating_duration_since(bucket.1).as_secs_f64() * 30.0);
        bucket.1 = now;
        let available = bucket.0 >= 1.0;
        let link = self.link(&auth.link);
        discard_older(&mut link.requests, now, Duration::from_secs(1));
        if !available || link.requests.len() >= 100 {
            return false;
        }
        link.requests.push_back(now);
        self.screens.entry(key).and_modify(|bucket| bucket.0 -= 1.0);
        true
    }

    fn fits(&self, auth: &RelayAuthorization) -> bool {
        let (mut active, mut link, mut resource, mut consumer) = (0, 0, 0, 0);
        for flow in self.flows.values().filter(|flow| flow.active) {
            let flow = &flow.auth;
            active += 1;
            link += usize::from(Arc::ptr_eq(&flow.link, &auth.link));
            if flow.workspace_id == auth.workspace_id {
                resource += usize::from(flow.resource_key == auth.resource_key);
                consumer += usize::from(flow.consumer_id == auth.consumer_id);
            }
        }
        active < MAX_ACTIVE
            && link < MAX_LINK_ACTIVE
            && resource < MAX_RESOURCE_ACTIVE
            && consumer < MAX_SCREEN_ACTIVE
    }

    fn enqueue(&mut self, link: &Arc<dyn RelayLink>, effect: Effect, now: Instant) {
        let state = self.link(link);
        if state.failed {
            return;
        }
        if state.effects.len() >= MAX_PENDING_EFFECTS {
            state.close_pending = Some("relay_write_failed");
            self.fail_link(link, "disconnected", now);
        } else {
            state.effects.push_back(effect);
        }
    }

    fn admit(&mut self, rid: Uuid, now: Instant) {
        let Some(flow) = self.flows.get_mut(&rid) else {
            return;
        };
        flow.active = true;
        flow.deadline = now + Duration::from_millis(flow.request.timeout_ms as u64);
        flow.credits = flow.request.window as usize;
        flow.provider_progress = now;
        let effect = Effect::Request(rid, request_fields(&flow.auth, &flow.request, rid));
        let link = Arc::clone(&flow.auth.link);
        self.enqueue(&link, effect, now);
    }

    fn finish(&mut self, rid: Uuid, error: Option<RelayFailure>, cancel: bool, now: Instant) {
        let Some(flow) = self.flows.shift_remove(&rid) else {
            return;
        };
        if !flow.active {
            self.waiting.retain(|entry| *entry != rid);
        }
        let _ = flow.receipt.result.set(error);
        flow.receipt.changed.notify_waiters();
        let link = &flow.auth.link;
        if cancel && flow.published {
            self.enqueue(link, Effect::Cancel(rid), now);
        }
        let state = self.link(link);
        state.tombstones.push_back(Tombstone {
            rid,
            expires: now + TOMBSTONE_LIFETIME,
            remaining: flow.request.window as usize,
        });
        if state.tombstones.len() > MAX_TOMBSTONES {
            state.tombstones.pop_front();
        }
    }

    fn admit_waiters(&mut self, now: Instant) {
        // A blocked resource must not hold up independent waiters.
        for rid in self.waiting.clone() {
            let Some(flow) = self.flows.get(&rid) else {
                continue;
            };
            if now >= flow.deadline {
                self.finish(rid, Some(RelayFailure::busy(503)), false, now);
            } else if self.fits(&flow.auth) {
                self.waiting.retain(|entry| *entry != rid);
                self.admit(rid, now);
            }
        }
    }

    fn sweep(&mut self, now: Instant) {
        let expired: Vec<_> = self
            .flows
            .iter()
            .filter_map(|(&rid, flow)| {
                flow.timed_out(now)
                    .map(|(failure, cancel)| (rid, failure, cancel))
            })
            .collect();
        for (rid, failure, cancel) in expired {
            self.finish(rid, Some(failure), cancel, now);
        }
        self.links.retain(|_, state| {
            state.tombstones.retain(|entry| now < entry.expires);
            state.link.strong_count() > 0
        });
        self.screens
            .retain(|_, (_, seen)| now.saturating_duration_since(*seen) < Duration::from_secs(4));
        self.admit_waiters(now);
    }

    fn requests_for(&self, link: &Arc<dyn RelayLink>) -> Vec<Uuid> {
        self.flows
            .iter()
            .filter_map(|(&rid, flow)| Arc::ptr_eq(&flow.auth.link, link).then_some(rid))
            .collect()
    }

    fn fail_link(&mut self, link: &Arc<dyn RelayLink>, code: &'static str, now: Instant) {
        let state = self.link(link);
        state.failed = true;
        state.effects.clear();
        for rid in self.requests_for(link) {
            self.finish(rid, Some(RelayFailure::upstream(code)), false, now);
        }
    }
}

fn request_fields(auth: &RelayAuthorization, request: &RelayRequest, rid: Uuid) -> Value {
    json!({
        "rid": rid.to_string(), "resource": auth.resource_id, "method": request.method,
        "path": request.path, "headers": request.headers, "body": false,
        "window": request.window, "timeout_ms": request.timeout_ms,
    })
}

fn validated_request(
    auth: &RelayAuthorization,
    mut request: RelayRequest,
) -> Result<RelayRequest, RelayFailure> {
    let bad = RelayFailure::new("bad_request", 400);
    (request.window, request.timeout_ms) =
        protocol::clamp_request_limits(request.window, request.timeout_ms).map_err(|_| bad)?;
    let mut frame = request_fields(auth, &request, Uuid::nil());
    frame["protocol_version"] = json!(2);
    frame["type"] = json!("relay.request");
    if !matches!(
        protocol::validate_frame(&frame),
        Ok(RelayMessage::Request(_))
    ) {
        return Err(bad);
    }
    Ok(request)
}

type AuthorizationCheck = dyn Fn(&RelayAuthorization) -> Result<bool, RelayFailure> + Send + Sync;

struct BrokerInner {
    current: Box<AuthorizationCheck>,
    clock: Box<dyn Fn() -> Instant + Send + Sync>,
    state: Mutex<State>,
}

#[derive(Clone)]
pub struct RelayBroker(Arc<BrokerInner>);

impl RelayBroker {
    pub fn new(current: impl Fn(&RelayAuthorization) -> bool + Send + Sync + 'static) -> Self {
        Self::with_clock(current, Instant::now)
    }

    pub fn new_fallible<E: 'static>(
        current: impl Fn(&RelayAuthorization) -> Result<bool, E> + Send + Sync + 'static,
    ) -> Self {
        Self::with_check(
            move |authorization| current(authorization).map_err(|_| RelayFailure::busy(503)),
            Instant::now,
        )
    }

    pub fn with_clock(
        current: impl Fn(&RelayAuthorization) -> bool + Send + Sync + 'static,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
    ) -> Self {
        Self::with_check(move |authorization| Ok(current(authorization)), clock)
    }

    fn with_check(
        current: impl Fn(&RelayAuthorization) -> Result<bool, RelayFailure> + Send + Sync + 'static,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(BrokerInner {
            current: Box::new(current),
            clock: Box::new(clock),
            state: Mutex::default(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().expect("relay broker lock poisoned")
    }

    fn now(&self) -> Instant {
        (self.0.clock)()
    }

    fn authorize(&self, auth: &RelayAuthorization) -> Result<(), RelayFailure> {
        if auth.link_instance == auth.link.instance() && (self.0.current)(auth)? {
            Ok(())
        } else {
            Err(RelayFailure::new("revoked", 403))
        }
    }

    pub fn open(
        &self,
        auth: RelayAuthorization,
        request: RelayRequest,
    ) -> Result<RelayStream, RelayFailure> {
        let result = self.open_flow(auth, request);
        self.flush();
        result
    }

    fn open_flow(
        &self,
        auth: RelayAuthorization,
        request: RelayRequest,
    ) -> Result<RelayStream, RelayFailure> {
        self.authorize(&auth)?;
        let request = validated_request(&auth, request)?;
        let now = self.now();
        let mut state = self.lock();
        state.sweep(now);
        if state.stopped {
            return Err(RelayFailure::new("shutdown", 503));
        }
        if state.link(&auth.link).failed {
            return Err(RelayFailure::upstream("disconnected"));
        }
        if !state.rate(&auth, now) {
            return Err(RelayFailure::busy(429));
        }
        let fits = state.fits(&auth);
        if !fits && state.waiting.len() >= MAX_WAITING {
            return Err(RelayFailure::busy(503));
        }
        let Some(rid) = state.link(&auth.link).mint()? else {
            state.link(&auth.link).close_pending = Some("relay_rid_exhausted");
            state.fail_link(&auth.link, "disconnected", now);
            state.admit_waiters(now);
            return Err(RelayFailure::upstream("disconnected"));
        };
        let receipt = Arc::new(ReceiptState {
            rid,
            head: OnceLock::new(),
            result: OnceLock::new(),
            changed: Notify::new(),
        });
        state.flows.insert(
            rid,
            Flow {
                receipt: Arc::clone(&receipt),
                auth,
                request,
                deadline: now + ADMISSION,
                active: false,
                published: false,
                head_claimed: false,
                head_acked: false,
                chunks: VecDeque::new(),
                in_flight: HashMap::new(),
                sequence: 0,
                credits: 0,
                size: 0,
                last: false,
                provider_progress: now,
                client_progress: now,
            },
        );
        if fits {
            state.admit(rid, now);
        } else {
            state.waiting.push_back(rid);
        }
        Ok(RelayStream {
            broker: self.clone(),
            receipt,
        })
    }

    /// Validate and deliver one provider frame for this physical connection.
    pub fn receive(&self, link: &Arc<dyn RelayLink>, frame: &Value) {
        if let Some((rid, reply)) = decoded_reply(frame) {
            let now = self.now();
            let mut state = self.lock();
            state.sweep(now);
            if !state.link(link).failed {
                let violation = if let Some(flow) = state.flows.get_mut(&rid) {
                    if !Arc::ptr_eq(&flow.auth.link, link) || !flow.active || !flow.published {
                        true
                    } else if let Reply::Failed(code) = reply {
                        state.finish(rid, Some(RelayFailure::upstream(code)), false, now);
                        false
                    } else {
                        !accept_reply(flow, reply, now)
                    }
                } else {
                    state.link(link).unknown_rid(rid, now)
                };
                if violation {
                    state.link(link).close_pending = Some("relay_flow_violation");
                    state.fail_link(link, "flow_violation", now);
                }
                state.admit_waiters(now);
            }
        } else {
            let now = self.now();
            let mut state = self.lock();
            state.link(link).close_pending = Some("protocol_error");
            state.fail_link(link, "flow_violation", now);
            state.admit_waiters(now);
        }
        self.flush();
    }

    pub fn sweep(&self) {
        self.lock().sweep(self.now());
        self.flush();
    }

    pub fn link_closed(&self, link: &Arc<dyn RelayLink>) {
        let now = self.now();
        {
            let mut state = self.lock();
            for rid in state.requests_for(link) {
                state.finish(
                    rid,
                    Some(RelayFailure::upstream("disconnected")),
                    false,
                    now,
                );
            }
            state.link(link).effects.clear();
            state.admit_waiters(now);
        }
        self.flush();
    }

    pub fn invalidate(
        &self,
        workspace_id: &str,
        resource_key: Option<&str>,
        consumer_id: Option<&str>,
    ) {
        self.invalidate_deferred(workspace_id, resource_key, consumer_id);
        self.flush_pending();
    }

    /// Retire the affected flows while the service still serializes its assignment
    /// change. Dispatch after leaving the registry lock by calling flush_pending.
    pub fn invalidate_deferred(
        &self,
        workspace_id: &str,
        resource_key: Option<&str>,
        consumer_id: Option<&str>,
    ) {
        self.retire(workspace_id, resource_key, consumer_id, None);
    }

    pub fn invalidate_on_link(
        &self,
        workspace_id: &str,
        resource_key: Option<&str>,
        consumer_id: Option<&str>,
        link: Option<&Arc<dyn RelayLink>>,
    ) {
        self.retire(workspace_id, resource_key, consumer_id, link);
        self.flush_pending();
    }

    pub fn flush_pending(&self) {
        self.flush();
    }

    fn retire(
        &self,
        workspace_id: &str,
        resource_key: Option<&str>,
        consumer_id: Option<&str>,
        link: Option<&Arc<dyn RelayLink>>,
    ) {
        let now = self.now();
        let mut state = self.lock();
        let ids: Vec<_> = state
            .flows
            .iter()
            .filter_map(|(&rid, flow)| {
                let auth = &flow.auth;
                (auth.workspace_id == workspace_id
                    && resource_key.is_none_or(|key| key == auth.resource_key)
                    && consumer_id.is_none_or(|id| id == auth.consumer_id)
                    && link.is_none_or(|link| Arc::ptr_eq(link, &auth.link)))
                .then_some(rid)
            })
            .collect();
        for rid in ids {
            state.finish(rid, Some(RelayFailure::new("revoked", 403)), true, now);
        }
        state.admit_waiters(now);
    }

    pub fn shutdown(&self) {
        let now = self.now();
        {
            let mut state = self.lock();
            state.stopped = true;
            let ids: Vec<_> = state.flows.keys().copied().collect();
            for rid in ids {
                state.finish(rid, Some(RelayFailure::new("shutdown", 503)), true, now);
            }
        }
        self.flush();
    }

    pub fn counts(&self) -> RelayCounts {
        let state = self.lock();
        RelayCounts {
            active: state.flows.values().filter(|flow| flow.active).count(),
            waiting: state.waiting.len(),
        }
    }

    fn flush(&self) {
        let keys: Vec<_> = self.lock().links.keys().copied().collect();
        for key in keys {
            let (link, close, dispatch) = {
                let mut state = self.lock();
                let Some(entry) = state.links.get_mut(&key) else {
                    continue;
                };
                let Some(link) = entry.link.upgrade() else {
                    continue;
                };
                let dispatch = !entry.dispatching && !entry.effects.is_empty();
                if dispatch {
                    entry.dispatching = true;
                }
                (link, entry.close_pending.take(), dispatch)
            };
            if let Some(reason) = close {
                link.close(reason);
            }
            if dispatch {
                self.dispatch(key, &link);
            }
        }
    }

    fn dispatch(&self, key: LinkKey, link: &Arc<dyn RelayLink>) {
        loop {
            let (effect, close) = {
                let mut state = self.lock();
                let Some(entry) = state.links.get_mut(&key) else {
                    return;
                };
                let next = entry.effects.pop_front();
                if next.is_none() {
                    // Clearing the dispatcher is atomic with checking its queue.
                    entry.dispatching = false;
                }
                (next, entry.close_pending.take())
            };
            if let Some(reason) = close {
                link.close(reason);
            }
            let Some(effect) = effect else {
                return;
            };
            let Some((kind, fields)) = self.dispatch_fields(effect) else {
                continue;
            };
            if !link.send(kind, fields) {
                let now = self.now();
                {
                    let mut state = self.lock();
                    state.fail_link(link, "disconnected", now);
                    state.admit_waiters(now);
                    if let Some(entry) = state.links.get_mut(&key) {
                        entry.dispatching = false;
                    }
                }
                link.close("relay_write_failed");
                self.flush();
                return;
            }
        }
    }

    fn dispatch_fields(&self, effect: Effect) -> Option<(&'static str, Value)> {
        match effect {
            Effect::Cancel(rid) => Some(("relay.cancel", json!({"rid": rid.to_string()}))),
            Effect::Request(rid, fields) => {
                let auth = self.lock().flows.get(&rid)?.auth.clone();
                // The registry can retire a link while holding its own lock, so it
                // is consulted only between broker critical sections.
                let authorized = self.authorize(&auth);
                let mut state = self.lock();
                if let Err(failure) = authorized {
                    let now = self.now();
                    state.finish(rid, Some(failure), false, now);
                    state.admit_waiters(now);
                    return None;
                }
                state.flows.get_mut(&rid)?.published = true;
                Some(("relay.request", fields))
            }
            Effect::Credit(rid) => {
                let mut state = self.lock();
                let flow = state.flows.get_mut(&rid)?;
                if flow.credits == 0 {
                    flow.provider_progress = self.now();
                }
                flow.credits += 1;
                Some(("relay.credit", json!({"rid": rid.to_string(), "chunks": 1})))
            }
        }
    }
}

enum Reply {
    Head(ResponseHead),
    Chunk(BodyChunk),
    Failed(&'static str),
}

fn decoded_reply(frame: &Value) -> Option<(Uuid, Reply)> {
    let (rid, reply) = match protocol::validate_frame(frame).ok()? {
        RelayMessage::Response(head) => (
            head.rid,
            Reply::Head(ResponseHead {
                status: head.status,
                headers: head.headers,
                body: head.body,
            }),
        ),
        RelayMessage::Data(chunk) => (
            chunk.rid,
            Reply::Chunk(BodyChunk {
                seq: chunk.seq,
                data: chunk.data,
                last: chunk.last,
            }),
        ),
        RelayMessage::Error { rid, code } => (rid, Reply::Failed(code)),
        RelayMessage::Cancel { rid } => (rid, Reply::Failed("cancelled")),
        _ => return None,
    };
    Some((protocol::parse_uuid(&rid)?, reply))
}

fn accept_reply(flow: &mut Flow, reply: Reply, now: Instant) -> bool {
    match reply {
        Reply::Head(head) => {
            if flow.receipt.head.get().is_some() || (flow.request.method == "HEAD" && head.body) {
                return false;
            }
            flow.last = !head.body;
            let _ = flow.receipt.head.set(Arc::new(head));
            flow.provider_progress = now;
            flow.client_progress = now;
        }
        Reply::Chunk(chunk) => {
            if flow.receipt.head.get().is_none()
                || flow.last
                || chunk.seq != flow.sequence
                || flow.credits == 0
                || flow.size.saturating_add(chunk.data.len()) > MAX_RESPONSE_BYTES
            {
                return false;
            }
            flow.size += chunk.data.len();
            flow.sequence += 1;
            flow.credits -= 1;
            flow.last = chunk.last;
            if !chunk.data.is_empty() {
                flow.provider_progress = now;
            }
            flow.chunks.push_back(Arc::new(chunk));
        }
        Reply::Failed(_) => return false,
    }
    flow.receipt.changed.notify_waiters();
    true
}

pub struct RelayStream {
    broker: RelayBroker,
    receipt: Arc<ReceiptState>,
}

impl RelayStream {
    pub fn rid(&self) -> Uuid {
        self.receipt.rid
    }

    pub async fn wait_head(&self) -> Result<Arc<ResponseHead>, RelayFailure> {
        loop {
            let notification = self.receipt.changed.notified();
            tokio::pin!(notification);
            notification.as_mut().enable();
            self.broker.sweep();
            {
                let mut state = self.broker.lock();
                if let Some(Some(error)) = self.receipt.result.get() {
                    return Err(*error);
                }
                if let Some(head) = self.receipt.head.get() {
                    if let Some(flow) = state.flows.get_mut(&self.rid()) {
                        flow.head_claimed = true;
                    }
                    return Ok(Arc::clone(head));
                }
            }
            let _ = tokio::time::timeout(Duration::from_millis(250), notification).await;
        }
    }

    pub async fn next_chunk(&self) -> Result<Option<Arc<BodyChunk>>, RelayFailure> {
        loop {
            let notification = self.receipt.changed.notified();
            tokio::pin!(notification);
            notification.as_mut().enable();
            self.broker.sweep();
            {
                let mut state = self.broker.lock();
                if let Some(result) = self.receipt.result.get() {
                    return result.map_or(Ok(None), Err);
                }
                let flow = state
                    .flows
                    .get_mut(&self.rid())
                    .ok_or(RelayFailure::upstream("disconnected"))?;
                if !flow.head_acked {
                    return Err(RelayFailure::new("relay_head_not_acknowledged", 500));
                }
                if let Some(chunk) = flow.chunks.pop_front() {
                    flow.in_flight.insert(chunk.seq, Arc::clone(&chunk));
                    return Ok(Some(chunk));
                }
            }
            let _ = tokio::time::timeout(Duration::from_millis(250), notification).await;
        }
    }

    pub fn acknowledge_head(&self, receipt: &Arc<ResponseHead>) -> bool {
        self.acknowledge(|flow, now| {
            if flow.head_claimed
                && !flow.head_acked
                && flow
                    .receipt
                    .head
                    .get()
                    .is_some_and(|head| Arc::ptr_eq(head, receipt))
            {
                flow.head_acked = true;
                flow.client_progress = now;
                Some(false)
            } else {
                None
            }
        })
    }

    pub fn acknowledge_chunk(&self, receipt: &Arc<BodyChunk>) -> bool {
        self.acknowledge(|flow, now| {
            if !flow
                .in_flight
                .get(&receipt.seq)
                .is_some_and(|chunk| Arc::ptr_eq(chunk, receipt))
            {
                return None;
            }
            flow.in_flight.remove(&receipt.seq);
            if !receipt.data.is_empty() {
                flow.client_progress = now;
            }
            Some(!flow.last)
        })
    }

    fn acknowledge(&self, accept: impl FnOnce(&mut Flow, Instant) -> Option<bool>) -> bool {
        let now = self.broker.now();
        let accepted = {
            let mut state = self.broker.lock();
            state.sweep(now);
            if let Some(flow) = state.flows.get_mut(&self.rid())
                && let Some(credit) = accept(flow, now)
            {
                let complete = flow.complete();
                if credit {
                    let link = Arc::clone(&flow.auth.link);
                    state.enqueue(&link, Effect::Credit(self.rid()), now);
                }
                if complete {
                    state.finish(self.rid(), None, false, now);
                    state.admit_waiters(now);
                }
                true
            } else {
                false
            }
        };
        self.broker.flush();
        accepted
    }

    pub fn observe(&self) -> RelayObservation {
        let state = self.broker.lock();
        let outcome = self.receipt.result.get();
        RelayObservation {
            deadline: state
                .flows
                .get(&self.rid())
                .filter(|flow| flow.active)
                .map(|flow| flow.deadline),
            failed: outcome.is_some_and(Option::is_some),
            done: outcome.is_some(),
        }
    }

    pub fn reject_provider(&self) {
        let now = self.broker.now();
        {
            let mut state = self.broker.lock();
            let Some(flow) = state.flows.get(&self.rid()).filter(|flow| flow.active) else {
                return;
            };
            let link = Arc::clone(&flow.auth.link);
            state.link(&link).close_pending = Some("relay_flow_violation");
            state.fail_link(&link, "flow_violation", now);
            state.admit_waiters(now);
        }
        self.broker.flush();
    }

    pub fn close(&self) {
        let now = self.broker.now();
        {
            let mut state = self.broker.lock();
            state.finish(
                self.rid(),
                Some(RelayFailure::new("cancelled", 499)),
                true,
                now,
            );
            state.admit_waiters(now);
        }
        self.broker.flush();
    }
}

impl Drop for RelayStream {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    use super::*;

    #[derive(Default)]
    struct FixtureLink {
        effects: Mutex<Vec<String>>,
    }

    impl RelayLink for FixtureLink {
        fn instance(&self) -> &str {
            "fixture"
        }

        fn send(&self, kind: &str, _: Value) -> bool {
            self.effects.lock().unwrap().push(kind.to_owned());
            true
        }

        fn close(&self, reason: &'static str) {
            self.effects.lock().unwrap().push(reason.to_owned());
        }
    }

    fn authorization(link: Arc<dyn RelayLink>) -> RelayAuthorization {
        RelayAuthorization {
            link,
            link_instance: "fixture".to_owned(),
            workspace_id: "fixture-workspace".to_owned(),
            consumer_id: "fixture-screen".to_owned(),
            resource_key: "fixture-key".to_owned(),
            resource_id: "fixture".to_owned(),
            digest: "a".repeat(64),
            generation: 1,
            assignment_nonce: [0; 32],
        }
    }

    #[tokio::test]
    async fn returns_credit_only_after_acknowledging_the_body_write() {
        let fixture = Arc::new(FixtureLink::default());
        let link: Arc<dyn RelayLink> = fixture.clone();
        let broker = RelayBroker::new(|_| true);
        let stream = broker
            .open(
                authorization(Arc::clone(&link)),
                RelayRequest {
                    window: 1,
                    ..RelayRequest::default()
                },
            )
            .unwrap();
        let rid = stream.rid().to_string();
        assert_eq!(*fixture.effects.lock().unwrap(), ["relay.request"]);
        broker.receive(
            &link,
            &json!({
                "type": "relay.response", "protocol_version": 2, "rid": rid, "status": 200,
                "headers": [], "body": true,
            }),
        );
        let head = stream.wait_head().await.unwrap();
        assert_eq!(head.status, 200);
        assert!(stream.acknowledge_head(&head));
        assert!(!stream.acknowledge_head(&head));

        let receive = |seq, last| {
            broker.receive(
                &link,
                &json!({
                    "type": "relay.data", "protocol_version": 2, "rid": rid, "seq": seq,
                    "data": STANDARD.encode("fixture"), "last": last,
                }),
            )
        };
        receive(0, false);
        let chunk = stream.next_chunk().await.unwrap().unwrap();
        assert_eq!(chunk.data, b"fixture");
        assert_eq!(*fixture.effects.lock().unwrap(), ["relay.request"]);
        assert!(stream.acknowledge_chunk(&chunk));
        assert!(!stream.acknowledge_chunk(&chunk));
        assert_eq!(
            *fixture.effects.lock().unwrap(),
            ["relay.request", "relay.credit"]
        );
        receive(1, true);
        let last = stream.next_chunk().await.unwrap().unwrap();
        assert!(last.last);
        assert!(stream.acknowledge_chunk(&last));
        assert!(stream.next_chunk().await.unwrap().is_none());
        assert_eq!(broker.counts().active, 0);
    }

    #[tokio::test]
    async fn retire_under_registry_lock_then_dispatch_cancellation() {
        let fixture = Arc::new(FixtureLink::default());
        let registry = Arc::new(Mutex::new(true));
        let broker = RelayBroker::new({
            let registry = Arc::clone(&registry);
            move |_| *registry.lock().unwrap()
        });
        let stream = broker
            .open(authorization(fixture.clone()), RelayRequest::default())
            .unwrap();
        {
            let mut live = registry.lock().unwrap();
            *live = false;
            broker.invalidate_deferred(
                "fixture-workspace",
                Some("fixture-key"),
                Some("fixture-screen"),
            );
            assert!(stream.observe().failed);
            assert_eq!(*fixture.effects.lock().unwrap(), ["relay.request"]);
        }
        broker.flush_pending();
        assert_eq!(
            *fixture.effects.lock().unwrap(),
            ["relay.request", "relay.cancel"]
        );
        assert!(
            matches!(stream.wait_head().await, Err(error) if error.code == "revoked" && error.status == 403)
        );
    }
}
