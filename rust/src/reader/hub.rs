// SPDX-License-Identifier: AGPL-3.0-only

//! One authenticated web lease per surface across WebSocket and HTTPS.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};
use url::Url;
use uuid::Uuid;

use crate::storage::connect;
use crate::surfaces::{
    self, CommandBinding, CommandReceipt, CommandRequest, CommandResult, Surface, SurfaceError,
};

use super::protocol::{
    self, ClientKind, ClientMessage, HEARTBEAT_SECONDS, HelloV2, MAX_FRAME_BYTES, MAX_SAFE_INTEGER,
    MAX_URL_BYTES, OFFLINE_AFTER_SECONDS,
};
use super::service::{Identity, ReaderService};

const WEB_CAPABILITIES: [&str; 4] = [
    "content.navigate",
    "content.reload",
    "player.reload",
    "render.cooperative-report",
];
const MAX_SYNC_MESSAGES: usize = 64;

type Key = (String, String);

#[derive(Clone)]
pub struct Link {
    id: Uuid,
    outgoing: mpsc::Sender<String>,
    closed: watch::Sender<Option<&'static str>>,
}

pub struct Outbox {
    pub frames: mpsc::Receiver<String>,
    pub closing: watch::Receiver<Option<&'static str>>,
}

impl Link {
    pub fn new() -> (Self, Outbox) {
        let (outgoing, frames) = mpsc::channel(64);
        let (closed, closing) = watch::channel(None);
        (
            Self {
                id: Uuid::new_v4(),
                outgoing,
                closed,
            },
            Outbox { frames, closing },
        )
    }

    fn send(&self, frame: String) {
        if self.closed.borrow().is_none() && self.outgoing.try_send(frame).is_err() {
            self.close("outbox_full");
        }
    }

    fn close(&self, reason: &'static str) {
        self.closed.send_if_modified(|current| {
            if current.is_some() {
                return false;
            }
            *current = Some(reason);
            true
        });
    }
}

#[derive(Clone)]
struct Lease {
    identity: Identity,
    instance: String,
    generation: i64,
    capabilities: Vec<String>,
    link: Option<Link>,
    is_https: bool,
    seen: Instant,
    pushed_revision: i64,
    connected: bool,
}

impl Lease {
    fn active(&self, at: Instant) -> bool {
        self.connected
            && at.saturating_duration_since(self.seen) < Duration::from_secs(OFFLINE_AFTER_SECONDS)
    }

    fn binding(&self) -> CommandBinding<'_> {
        CommandBinding {
            workspace_id: &self.identity.workspace_id,
            surface_id: &self.identity.surface_id,
            output: "web",
            generation: self.generation,
            instance: &self.instance,
            capabilities: &self.capabilities,
        }
    }
}

#[derive(Default)]
struct Registry {
    leases: HashMap<Key, Lease>,
    links: HashMap<Uuid, Key>,
}

impl Registry {
    fn publish(&mut self, key: Key, lease: Lease, now: Instant) {
        let new_link = lease.link.as_ref().map(|link| link.id);
        if let Some(old) = self.leases.insert(key.clone(), lease)
            && let Some(link) = old.link.as_ref()
            && Some(link.id) != new_link
        {
            self.links.remove(&link.id);
            link.close(if old.active(now) {
                "replaced"
            } else {
                "silence_timeout"
            });
        }
        if let Some(link) = new_link {
            self.links.insert(link, key);
        }
    }

    fn disconnect(&mut self, id: Uuid) {
        if let Some(key) = self.links.remove(&id)
            && let Some(lease) = self.leases.get_mut(&key)
            && lease.link.as_ref().is_some_and(|link| link.id == id)
        {
            lease.link = None;
            lease.connected = false;
        }
    }
}

struct RowState {
    id: String,
    workspace: String,
    url: String,
    revision: i64,
    generation: i64,
    restore_pending: bool,
    capabilities: Option<String>,
    last_seen: Option<i64>,
    applied_revision: i64,
    render_status: String,
}

impl RowState {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            workspace: row.get("workspace_id")?,
            url: row.get("url")?,
            revision: row.get("revision")?,
            generation: row.get("generation")?,
            restore_pending: row.get("restore_pending")?,
            capabilities: row.get("capabilities")?,
            last_seen: row.get("last_seen")?,
            applied_revision: row.get("applied_revision")?,
            render_status: row.get("render_status")?,
        })
    }

    fn content(&self) -> Value {
        if self.url.is_empty() {
            Value::Null
        } else {
            json!({ "kind": "web_url", "url": self.url })
        }
    }

    fn state(&self, generation: i64) -> Value {
        json!({"output":"web","generation":generation,"revision":self.revision,"content":self.content()})
    }

    fn surface(&self) -> Surface<'_> {
        Surface {
            workspace_id: &self.workspace,
            id: &self.id,
            revision: self.revision,
            generation: self.generation,
            restore_pending: self.restore_pending,
        }
    }

    fn capabilities(&self) -> Result<Option<Vec<String>>, SurfaceError> {
        self.capabilities
            .as_ref()
            .map(|caps| serde_json::from_str(caps))
            .transpose()
            .map_err(|_| SurfaceError::new("storage_unavailable", 503))
    }
}

pub struct ReaderHub {
    pub service: Arc<ReaderService>,
    database: PathBuf,
    reader_origin: String,
    admin_origin: String,
    registry: Mutex<Registry>,
}

pub struct SyncBatch {
    instance: String,
    applied_revision: i64,
    generation: Option<i64>,
    messages: Vec<ClientMessage>,
}

impl SyncBatch {
    pub fn from_json(value: &Value) -> Result<Self, SurfaceError> {
        let invalid = || SurfaceError::new("invalid_message", 422);
        let instance = value
            .get("instance")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        if !Uuid::parse_str(instance).is_ok_and(|id| id.to_string().eq_ignore_ascii_case(instance))
        {
            return Err(invalid());
        }
        let applied_revision = value
            .get("applied_revision")
            .and_then(Value::as_i64)
            .filter(|value| (0..=MAX_SAFE_INTEGER).contains(value))
            .ok_or_else(invalid)?;
        let generation = match value.get("generation") {
            Some(Value::Null) | None => None,
            Some(value) => Some(
                value
                    .as_i64()
                    .filter(|value| (1..=MAX_SAFE_INTEGER).contains(value))
                    .ok_or_else(invalid)?,
            ),
        };
        let messages = match value.get("messages") {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(values)) => values.as_slice(),
            _ => return Err(invalid()),
        };
        let too_large = || SurfaceError::new("message_too_large", 413);
        if messages.len() > MAX_SYNC_MESSAGES {
            return Err(too_large());
        }
        let mut size = 0usize;
        let mut parsed = Vec::with_capacity(messages.len());
        for value in messages {
            let message = protocol::decode_client_value(value)
                .map_err(|error| SurfaceError::new(error.code, 400))?;
            if matches!(message, ClientMessage::Hello(_)) {
                return Err(invalid());
            }
            size = size.saturating_add(protocol::sync_message_size(value).map_err(|_| invalid())?);
            if size > MAX_FRAME_BYTES {
                return Err(too_large());
            }
            parsed.push(message);
        }
        Ok(Self {
            instance: instance.to_owned(),
            applied_revision,
            generation,
            messages: parsed,
        })
    }
}

#[derive(Serialize)]
pub struct Observation {
    pub presence: &'static str,
    pub applied_revision: i64,
    pub render_status: String,
    pub generation: i64,
    pub capabilities: Vec<String>,
    pub last_seen: Option<i64>,
    pub revision: i64,
}

pub struct UserAction<'a> {
    pub action: &'a str,
    pub value: Option<&'a str>,
    pub command_id: Option<&'a str>,
    pub expected_revision: Option<i64>,
}

impl ReaderHub {
    pub fn new(
        service: Arc<ReaderService>,
        database: PathBuf,
        reader_origin: String,
        admin_origin: String,
    ) -> Self {
        Self {
            service,
            database,
            reader_origin,
            admin_origin,
            registry: Mutex::default(),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, Registry>, SurfaceError> {
        self.registry
            .lock()
            .map_err(|_| SurfaceError::new("storage_unavailable", 503))
    }

    fn connection(&self) -> Result<Connection, SurfaceError> {
        Ok(connect(&self.database, OpenFlags::SQLITE_OPEN_READ_WRITE)?)
    }

    fn welcome(&self, row: &RowState, lease: &Lease, now: i64) -> Value {
        json!({
            "protocol_minor": 0, "server_time": now, "heartbeat_seconds": HEARTBEAT_SECONDS,
            "silence_seconds": OFFLINE_AFTER_SECONDS, "admin_origin": self.admin_origin,
            "surfaces": [{
                "output": "web", "surface_id": row.id, "generation": lease.generation,
                "capabilities": lease.capabilities,
            }],
        })
    }

    pub fn accept(
        &self,
        link: Link,
        identity: Identity,
        hello: HelloV2,
        now: i64,
    ) -> Result<i64, SurfaceError> {
        if hello.client_kind != ClientKind::Web {
            return Err(SurfaceError::new("origin_refused", 403));
        }
        let [surface] = hello.surfaces.as_slice() else {
            return Err(SurfaceError::new("invalid_message", 422));
        };
        if surface.output != "web" {
            return Err(SurfaceError::new("invalid_message", 422));
        }
        if surface
            .capabilities
            .iter()
            .any(|value| value.starts_with("display.power."))
        {
            return Err(SurfaceError::new("capability_missing", 409));
        }
        let mut registry = self.lock()?;
        let mut database = self.connection()?;
        let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut row = identity_row(&transaction, &identity, now)?;
        let key = lease_key(&identity);
        let seen = Instant::now();
        reject_other_instance(registry.leases.get(&key), &hello.instance, seen)?;
        let generation = surfaces::next_generation(row.generation)?;
        row.revision =
            surfaces::adopt_revision(&transaction, &row.surface(), surface.applied_revision)?;
        let capabilities = WEB_CAPABILITIES
            .iter()
            .filter(|capability| {
                surface
                    .capabilities
                    .iter()
                    .any(|value| value == **capability)
            })
            .map(|capability| (*capability).to_owned())
            .collect();
        let lease = Lease {
            identity,
            instance: hello.instance,
            generation,
            capabilities,
            link: Some(link.clone()),
            is_https: false,
            seen,
            pushed_revision: row.revision,
            connected: true,
        };
        transaction.execute(
            "UPDATE displays SET generation=?,protocol_major=2,protocol_minor=?,application_version=?,
             build_id=?,capabilities=?,last_seen=?,applied_revision=?,render_status='unknown'
             WHERE id=? AND workspace_id=?",
            params![generation, hello.protocol_minor, hello.application_version, hello.build_id,
                json_capabilities(&lease.capabilities)?, now, surface.applied_revision, row.id, row.workspace],
        )?;
        let mut frames = vec![
            frame("welcome", self.welcome(&row, &lease, now))?,
            frame("snapshot", json!({ "surfaces": [row.state(generation)] }))?,
        ];
        frames.extend(resume_ws(&transaction, &row, &lease, now)?);
        transaction.commit()?;
        registry.publish(key, lease, seen);
        for frame in frames {
            link.send(frame);
        }
        Ok(generation)
    }

    pub fn disconnected(&self, link: &Link) {
        if let Ok(mut registry) = self.lock() {
            registry.disconnect(link.id);
        }
    }

    pub fn check(&self, link: &Link, now: i64) -> Result<bool, SurfaceError> {
        let mut registry = self.lock()?;
        let Some(lease) = current_lease(&registry, link).cloned() else {
            return Ok(false);
        };
        let mut database = self.connection()?;
        let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = identity_row(&transaction, &lease.identity, now);
        match row {
            Ok(row) => {
                surfaces::sweep(&transaction, &row.workspace, &row.id, row.revision, now)?;
                let active = lease.active(Instant::now()) && row.generation == lease.generation;
                transaction.commit()?;
                if !active {
                    registry.disconnect(link.id);
                    link.close("silence_timeout");
                }
                Ok(active)
            }
            Err(error) if matches!(error.code, "revoked" | "session_expired") => {
                surfaces::retire(
                    &transaction,
                    &lease.identity.workspace_id,
                    &lease.identity.surface_id,
                    now,
                )?;
                let failure = frame("error", json!({"code":error.code}))?;
                transaction.commit()?;
                link.send(failure);
                registry.disconnect(link.id);
                link.close(error.code);
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub fn handle(
        &self,
        link: &Link,
        message: ClientMessage,
        now: i64,
    ) -> Result<(), SurfaceError> {
        let mut registry = self.lock()?;
        let key = registry
            .links
            .get(&link.id)
            .cloned()
            .ok_or_else(stale_generation)?;
        let mut lease = registry
            .leases
            .get(&key)
            .cloned()
            .ok_or_else(stale_generation)?;
        let mut database = self.connection()?;
        let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = match identity_row(&transaction, &lease.identity, now) {
            Ok(row) => row,
            Err(error) if matches!(error.code, "revoked" | "session_expired") => {
                surfaces::retire(&transaction, &key.0, &key.1, now)?;
                let failure = frame("error", json!({"code":error.code}))?;
                transaction.commit()?;
                link.send(failure);
                registry.disconnect(link.id);
                link.close(error.code);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        surfaces::sweep(&transaction, &row.workspace, &row.id, row.revision, now)?;
        let seen = Instant::now();
        let outcome = apply_message(&transaction, &row, &mut lease, message, seen, now);
        let result = outcome.and_then(|outcome| {
            outcome
                .map(|(kind, fields)| frame(kind, fields))
                .transpose()
        });
        transaction.commit()?;
        let response = result?;
        if !lease.connected {
            registry.disconnect(link.id);
            link.close("released");
            lease.link = None;
        }
        registry.publish(key, lease, seen);
        if let Some(response) = response {
            link.send(response);
        }
        Ok(())
    }

    pub fn snapshot(&self, workspace: &str, surface: &str) -> Result<Value, SurfaceError> {
        let _registry = self.lock()?;
        let database = connect(&self.database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let row = scoped_row(&database, workspace, surface)?;
        payload("snapshot", json!({"surfaces":[row.state(row.generation)]}))
    }

    pub fn revoke(&self, workspace: &str, surface: &str, now: i64) -> Result<bool, SurfaceError> {
        let removed = self
            .service
            .revoke(workspace, surface, now)
            .map_err(|error| SurfaceError::new(error.code(), error.status()))?;
        self.notify_revocation(workspace, surface)?;
        Ok(removed)
    }

    pub fn notify_revocation(&self, workspace: &str, surface: &str) -> Result<(), SurfaceError> {
        let mut registry = self.lock()?;
        if let Some(lease) = registry
            .leases
            .remove(&(workspace.to_owned(), surface.to_owned()))
            && let Some(link) = lease.link
        {
            registry.links.remove(&link.id);
            link.send(frame("revoked", json!({"output":"web"}))?);
            link.close("revoked");
        }
        Ok(())
    }

    pub fn sync(
        &self,
        identity: Identity,
        batch: SyncBatch,
        now: i64,
    ) -> Result<Value, SurfaceError> {
        let mut registry = self.lock()?;
        let mut database = self.connection()?;
        let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut row = identity_row(&transaction, &identity, now)?;
        let key = lease_key(&identity);
        let seen = Instant::now();
        let old = registry.leases.get(&key);
        reject_other_instance(old, &batch.instance, seen)?;
        if batch
            .generation
            .is_some_and(|generation| generation != row.generation)
        {
            return Err(stale_generation());
        }
        let existing =
            old.filter(|old| old.is_https && old.active(seen) && old.generation == row.generation);
        let ceiling = existing.map_or(row.revision, |lease| {
            lease.pushed_revision.min(row.revision)
        });
        if !row.restore_pending && batch.applied_revision > ceiling {
            return Err(SurfaceError::new("stale_revision", 409));
        }
        row.revision =
            surfaces::adopt_revision(&transaction, &row.surface(), batch.applied_revision)?;
        surfaces::sweep(&transaction, &row.workspace, &row.id, row.revision, now)?;
        let mut replies = Vec::new();
        let mut lease = if let Some(existing) = existing {
            existing.clone()
        } else {
            let lease = Lease {
                identity,
                instance: batch.instance,
                generation: surfaces::next_generation(row.generation)?,
                capabilities: row.capabilities()?.unwrap_or_else(|| {
                    WEB_CAPABILITIES[..3]
                        .iter()
                        .map(|value| (*value).to_owned())
                        .collect()
                }),
                link: None,
                is_https: true,
                seen,
                pushed_revision: row.revision,
                connected: true,
            };
            transaction.execute(
                "UPDATE displays SET generation=?,protocol_major=2,protocol_minor=0,capabilities=?,
                 render_status='unknown' WHERE id=? AND workspace_id=?",
                params![
                    lease.generation,
                    json_capabilities(&lease.capabilities)?,
                    row.id,
                    row.workspace
                ],
            )?;
            row.generation = lease.generation;
            replies.push(payload("welcome", self.welcome(&row, &lease, now))?);
            lease
        };
        lease.seen = seen;
        transaction.execute(
            "UPDATE displays SET last_seen=?,applied_revision=? WHERE id=? AND workspace_id=?",
            params![now, batch.applied_revision, row.id, row.workspace],
        )?;
        for message in batch.messages {
            if let Some((kind, value)) =
                apply_message(&transaction, &row, &mut lease, message, seen, now)?
            {
                replies.push(payload(kind, value)?);
            }
        }
        lease.pushed_revision = row.revision;
        let snapshot = payload(
            "snapshot",
            json!({"surfaces":[row.state(lease.generation)]}),
        )?;
        if lease.connected {
            for command in surfaces::resume(&transaction, &row.surface(), &lease.binding(), now)? {
                replies.push(payload("command", command)?);
            }
        }
        replies.push(payload("heartbeat_ack", json!({"server_time":now}))?);
        transaction.commit()?;
        registry.publish(key, lease, seen);
        Ok(json!({ "snapshot": snapshot, "messages": replies }))
    }

    pub fn observation(
        &self,
        workspace: &str,
        surface: &str,
        now: i64,
    ) -> Result<Observation, SurfaceError> {
        let key = (workspace.to_owned(), surface.to_owned());
        let mut registry = self.lock()?;
        let mut database = self.connection()?;
        let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = scoped_row(&transaction, workspace, surface)?;
        let seen = Instant::now();
        let mut presence = "offline";
        let mut removed = None;
        if let Some(lease) = registry.leases.get(&key) {
            match identity_row(&transaction, &lease.identity, now) {
                Ok(_) if lease.active(seen) => presence = "online",
                Ok(_) if lease.is_https && lease.connected => {
                    let elapsed = seen.saturating_duration_since(lease.seen).as_secs();
                    if (60..120).contains(&elapsed) {
                        presence = "stale";
                    }
                }
                Ok(_) => {}
                Err(error) if matches!(error.code, "revoked" | "session_expired") => {
                    surfaces::retire(&transaction, workspace, surface, now)?;
                    removed = Some((lease.link.clone(), error.code));
                }
                Err(error) => return Err(error),
            }
        }
        let result = Observation {
            presence,
            applied_revision: row.applied_revision,
            capabilities: row.capabilities()?.unwrap_or_default(),
            render_status: row.render_status,
            generation: row.generation,
            last_seen: row.last_seen,
            revision: row.revision,
        };
        transaction.commit()?;
        if let Some((link, code)) = removed {
            registry.leases.remove(&key);
            if let Some(link) = link {
                registry.links.remove(&link.id);
                link.send(frame("error", json!({"code":code}))?);
                link.close(code);
            }
        }
        Ok(result)
    }

    pub fn command(
        &self,
        workspace: &str,
        surface: &str,
        input: UserAction<'_>,
        now: i64,
    ) -> Result<Value, SurfaceError> {
        if input
            .expected_revision
            .is_some_and(|revision| !(0..=MAX_SAFE_INTEGER).contains(&revision))
        {
            return Err(SurfaceError::new("invalid_message", 422));
        }
        let mut registry = self.lock()?;
        let mut database = self.connection()?;
        let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut row = scoped_row(&transaction, workspace, surface)?;
        let capabilities = row.capabilities()?.unwrap_or_default();
        let action = if input.action == "refresh" {
            "reload_content"
        } else {
            input.action
        };
        let key = (workspace.to_owned(), surface.to_owned());
        let seen = Instant::now();
        let lease = registry.leases.get_mut(&key);
        if surfaces::capability(action).is_some() {
            let binding = || {
                let lease = lease
                    .as_ref()
                    .filter(|lease| lease.active(seen))
                    .ok_or_else(|| SurfaceError::new("display_offline", 409))?;
                identity_row(&transaction, &lease.identity, now)?;
                Ok(lease.binding())
            };
            let (command, created) = surfaces::create(
                &transaction,
                &row.surface(),
                CommandRequest {
                    action,
                    value: input.value,
                    command_id: input.command_id,
                    expected_revision: input.expected_revision,
                    capabilities: &capabilities,
                },
                binding,
                now,
            )?;
            let frame = created
                .then(|| frame("command", command.message("web")))
                .transpose()?;
            let value = serde_json::to_value(command)
                .map_err(|_| SurfaceError::new("invalid_message", 422))?;
            transaction.commit()?;
            if let Some((link, frame)) = lease.and_then(|lease| lease.link.as_ref()).zip(frame) {
                link.send(frame);
            }
            return Ok(value);
        }
        if !matches!(action, "url" | "reset")
            || !capabilities
                .iter()
                .any(|capability| capability == "content.navigate")
        {
            return Err(SurfaceError::new("capability_missing", 409));
        }
        if input
            .expected_revision
            .is_some_and(|revision| revision != row.revision)
        {
            return Err(SurfaceError::new("stale_revision", 409));
        }
        row.url = if action == "reset" {
            String::new()
        } else {
            let url = input.value.unwrap_or_default();
            self.check_page(url)?;
            url.to_owned()
        };
        row.revision = row
            .revision
            .checked_add(1)
            .filter(|revision| *revision <= MAX_SAFE_INTEGER)
            .ok_or_else(|| SurfaceError::new("stale_revision", 409))?;
        let state = frame("state", row.state(row.generation))?;
        transaction.execute(
            "UPDATE displays SET url=?,revision=?,last_error='',render_status='unknown'
             WHERE id=? AND workspace_id=?",
            params![row.url, row.revision, row.id, row.workspace],
        )?;
        surfaces::sweep(&transaction, workspace, surface, row.revision, now)?;
        transaction.commit()?;
        if let Some(lease) = lease.filter(|lease| lease.active(seen) && lease.link.is_some())
            && let Some(link) = &lease.link
        {
            lease.pushed_revision = row.revision;
            link.send(state);
        }
        Ok(json!({ "status":"pending", "revision":row.revision, "url":row.url }))
    }

    /// Whether a browser may show this page.
    pub fn check_page(&self, url: &str) -> Result<(), SurfaceError> {
        normalize_web_url(url, &[&self.reader_origin, &self.admin_origin]).map(|_| ())
    }
}

type Reply = Option<(&'static str, Value)>;

fn stale_generation() -> SurfaceError {
    SurfaceError::new("stale_generation", 409)
}

fn ensure_binding(lease: &Lease, output: &str, generation: i64) -> Result<(), SurfaceError> {
    if output != "web" || generation != lease.generation {
        return Err(stale_generation());
    }
    Ok(())
}

fn apply_message(
    db: &Connection,
    row: &RowState,
    lease: &mut Lease,
    message: ClientMessage,
    seen: Instant,
    now: i64,
) -> Result<Reply, SurfaceError> {
    if !lease.active(seen) || row.generation != lease.generation {
        return Err(stale_generation());
    }
    let response = match message {
        ClientMessage::Hello(_) => return Err(SurfaceError::new("invalid_message", 422)),
        ClientMessage::Heartbeat => Some(("heartbeat_ack", json!({"server_time":now}))),
        ClientMessage::Release => {
            lease.connected = false;
            None
        }
        ClientMessage::StateAck(ack) => {
            ensure_binding(lease, &ack.output, ack.generation)?;
            if ack.revision > lease.pushed_revision.min(row.revision) {
                return Err(SurfaceError::new("stale_revision", 409));
            }
            if ack.revision == row.revision {
                let render = ack
                    .render
                    .as_ref()
                    .map_or("unknown", |status| status.as_str());
                if render == "ready_cooperative"
                    && !lease
                        .capabilities
                        .iter()
                        .any(|cap| cap == "render.cooperative-report")
                {
                    return Err(SurfaceError::new("capability_missing", 409));
                }
                let applied = (ack.status.as_str() == "applied").then_some(ack.revision);
                db.execute(
                    "UPDATE displays SET applied_revision=MAX(applied_revision,COALESCE(?,applied_revision)),
                     render_status=?,last_error=? WHERE id=? AND workspace_id=?",
                    params![applied, render, ack.error.as_deref().unwrap_or_default(), row.id, row.workspace],
                )?;
            }
            None
        }
        ClientMessage::CommandReceived(identity) => surfaces::receive(
            db,
            &lease.binding(),
            CommandReceipt {
                output: &identity.output,
                generation: identity.generation,
                command_id: &identity.command_id,
                result: None,
            },
            now,
        )?
        .map(|value| ("execute_grant", value)),
        ClientMessage::CommandResult(result) => surfaces::receive(
            db,
            &lease.binding(),
            CommandReceipt {
                output: &result.identity.output,
                generation: result.identity.generation,
                command_id: &result.identity.command_id,
                result: Some(CommandResult {
                    status: result.status.as_str(),
                    error: result.error.as_deref().unwrap_or_default(),
                }),
            },
            now,
        )?
        .map(|value| ("execute_grant", value)),
    };
    db.execute(
        "UPDATE displays SET last_seen=? WHERE id=? AND workspace_id=?",
        params![now, row.id, row.workspace],
    )?;
    lease.seen = seen;
    Ok(response)
}

fn lease_key(identity: &Identity) -> Key {
    (identity.workspace_id.clone(), identity.surface_id.clone())
}

fn current_lease<'a>(registry: &'a Registry, link: &Link) -> Option<&'a Lease> {
    registry
        .links
        .get(&link.id)
        .and_then(|key| registry.leases.get(key))
}

fn reject_other_instance(
    old: Option<&Lease>,
    instance: &str,
    now: Instant,
) -> Result<(), SurfaceError> {
    if old.is_some_and(|lease| lease.active(now) && lease.instance != instance) {
        return Err(SurfaceError::new("already_open", 409));
    }
    Ok(())
}

fn scoped_row(db: &Connection, workspace: &str, id: &str) -> Result<RowState, SurfaceError> {
    db.query_row(
        "SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='web'",
        params![id, workspace],
        RowState::read,
    )
    .optional()?
    .ok_or_else(|| SurfaceError::new("unknown_display", 404))
}

fn identity_row(db: &Connection, identity: &Identity, now: i64) -> Result<RowState, SurfaceError> {
    let (row, expires) = db
        .query_row(
            "SELECT d.*,s.expires_at AS session_expires_at FROM displays d JOIN reader_sessions s
         ON s.surface_id=d.id AND s.workspace_id=d.workspace_id
         WHERE d.id=? AND d.workspace_id=? AND d.transport='web' AND s.id=?",
            params![
                identity.surface_id,
                identity.workspace_id,
                identity.session_id
            ],
            |row| {
                Ok((
                    RowState::read(row)?,
                    row.get::<_, i64>("session_expires_at")?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| SurfaceError::new("revoked", 403))?;
    if expires <= now {
        return Err(SurfaceError::new("session_expired", 401));
    }
    Ok(row)
}

fn fields(value: Value) -> Result<Map<String, Value>, SurfaceError> {
    match value {
        Value::Object(fields) => Ok(fields),
        _ => Err(SurfaceError::new("invalid_message", 422)),
    }
}

fn frame(kind: &str, payload: Value) -> Result<String, SurfaceError> {
    protocol::encode(kind, fields(payload)?).map_err(|error| SurfaceError::new(error.code, 422))
}

fn payload(kind: &str, fields_value: Value) -> Result<Value, SurfaceError> {
    protocol::encode_value(kind, fields(fields_value)?)
        .map_err(|error| SurfaceError::new(error.code, 422))
}

fn json_capabilities(capabilities: &[String]) -> Result<String, SurfaceError> {
    serde_json::to_string(capabilities).map_err(|_| SurfaceError::new("invalid_message", 422))
}

fn resume_ws(
    db: &Connection,
    row: &RowState,
    lease: &Lease,
    now: i64,
) -> Result<Vec<String>, SurfaceError> {
    surfaces::resume(db, &row.surface(), &lease.binding(), now)?
        .into_iter()
        .map(|message| frame("command", message))
        .collect()
}

pub fn normalize_web_url<'a>(
    value: &'a str,
    forbidden_origins: &[&str],
) -> Result<&'a str, SurfaceError> {
    let invalid = || SurfaceError::new("invalid_url", 422);
    if value.is_empty()
        || value != value.trim()
        || value.len() > MAX_URL_BYTES
        || value.contains('\\')
        || value.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err(invalid());
    }
    let Some((scheme, remainder)) = value.split_once(':') else {
        return Err(SurfaceError::new("https_url_required", 422));
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(SurfaceError::new("https_url_required", 422));
    }
    let authority = remainder
        .strip_prefix("//")
        .ok_or_else(invalid)?
        .split(['/', '?', '#'])
        .next()
        .ok_or_else(invalid)?;
    if authority.contains('@') {
        return Err(SurfaceError::new("url_credentials_forbidden", 422));
    }
    if authority.is_empty() || authority.contains('%') || authority.chars().any(char::is_whitespace)
    {
        return Err(invalid());
    }
    let url = Url::parse(value).map_err(|_| invalid())?;
    let host = url.host_str().ok_or_else(invalid)?;
    let raw_host = if authority.starts_with('[') {
        authority
            .strip_prefix('[')
            .and_then(|host| host.split_once(']'))
            .map(|(host, _)| host)
            .ok_or_else(invalid)?
    } else {
        authority.split(':').next().ok_or_else(invalid)?
    };
    if url.port() == Some(0) || raw_host.is_empty() {
        return Err(invalid());
    }
    let normalized_host = raw_host.trim_end_matches('.').to_ascii_lowercase();
    if let Ok(address) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if normalized_host != address.to_string() {
            return Err(invalid());
        }
    } else {
        let last_label = normalized_host.rsplit('.').next().ok_or_else(invalid)?;
        if last_label.is_empty()
            || last_label.chars().all(char::is_numeric)
            || last_label.starts_with("0x")
        {
            return Err(invalid());
        }
    }
    if forbidden_origins
        .iter()
        .flat_map(|origin| Url::parse(origin))
        .any(|origin| {
            origin.host_str().is_some_and(|origin_host| {
                origin_host.trim_end_matches('.') == host.trim_end_matches('.')
            }) && origin.port_or_known_default() == url.port_or_known_default()
                && origin.scheme() == url.scheme()
        })
    {
        return Err(SurfaceError::new("url_forbidden_origin", 422));
    }
    Ok(value)
}
