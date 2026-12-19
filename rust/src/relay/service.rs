// SPDX-License-Identifier: AGPL-3.0-only

//! Durable catalogue permissions coupled to a current authenticated provider.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

use crate::storage::connect;
use crate::storage::displays::Display;

use super::broker::{RelayAuthorization, RelayBroker, RelayLink};
use super::catalogue::{self, CatalogueError, ResourceAnnouncement, ResourceRecord};
use super::dashboard_ui::{OwnerStatus, RelaySection};
use super::policy::ControlPorts;

pub use super::catalogue::RelayAccess;

const ANNOUNCEMENT_WINDOW: Duration = Duration::from_secs(60);
const MAX_ANNOUNCEMENTS: usize = 6;

#[derive(Clone, Debug)]
pub struct Attachment {
    pub workspace_id: String,
    pub surface_id: String,
    pub output: String,
    pub generation: i64,
}

struct Provider {
    link: Arc<dyn RelayLink>,
    attachments: Vec<Attachment>,
    owner: Option<Attachment>,
    entries: HashMap<String, ResourceAnnouncement>,
    attempts: VecDeque<Instant>,
}

struct Registry {
    providers: HashMap<Uuid, Provider>,
    owners: HashMap<(String, String), Uuid>,
}

impl Registry {
    fn new() -> Self {
        Self {
            providers: HashMap::new(),
            owners: HashMap::new(),
        }
    }

    fn find(&self, workspace: &str, surface: &str) -> Option<&Provider> {
        let id = self
            .owners
            .get(&(workspace.to_owned(), surface.to_owned()))?;
        self.providers.get(id)
    }
}

pub struct Resolution {
    pub authorization: RelayAuthorization,
    pub announcement: ResourceAnnouncement,
}

#[derive(Debug, Error)]
#[error("{code}")]
pub struct ServiceError {
    pub code: &'static str,
    pub status: u16,
}

impl ServiceError {
    fn storage() -> Self {
        Self {
            code: "relay_storage_unavailable",
            status: 503,
        }
    }

    fn invalid() -> Self {
        Self {
            code: "invalid_message",
            status: 400,
        }
    }
}

impl From<rusqlite::Error> for ServiceError {
    fn from(_: rusqlite::Error) -> Self {
        Self::storage()
    }
}

impl From<CatalogueError> for ServiceError {
    fn from(error: CatalogueError) -> Self {
        Self {
            code: error.code,
            status: error.status,
        }
    }
}

pub struct RelayService {
    database: PathBuf,
    secret: [u8; 32],
    ports: ControlPorts,
    registry: Mutex<Registry>,
    pub broker: RelayBroker,
}

impl RelayService {
    pub fn new(database: PathBuf, secret: [u8; 32], ports: ControlPorts) -> Arc<Self> {
        Arc::new_cyclic(|this: &std::sync::Weak<Self>| {
            let service = this.clone();
            let broker = RelayBroker::new_fallible(move |authorization| {
                service
                    .upgrade()
                    .ok_or_else(ServiceError::storage)?
                    .is_current(authorization)
            });
            Self {
                database,
                secret,
                ports,
                registry: Mutex::new(Registry::new()),
                broker,
            }
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Registry>, ServiceError> {
        self.registry.lock().map_err(|_| ServiceError::storage())
    }

    fn read(&self) -> Result<Connection, ServiceError> {
        Ok(connect(&self.database, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
    }

    fn write<T>(
        &self,
        work: impl FnOnce(&Transaction<'_>) -> Result<T, ServiceError>,
    ) -> Result<T, ServiceError> {
        let mut database = connect(&self.database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = work(&transaction)?;
        transaction.commit()?;
        Ok(result)
    }

    /// Register the negotiated v2 attachment set supplied by the controller's authenticated link.
    pub fn attach(
        &self,
        link: Arc<dyn RelayLink>,
        attachments: Vec<Attachment>,
    ) -> Result<Uuid, ServiceError> {
        let mut registry = self.lock()?;
        let database = self.read()?;
        let verified = verified_attachments(&database, &attachments)?;
        if verified.len() != attachments.len() {
            return Err(ServiceError::invalid());
        }
        let id = Uuid::new_v4();
        registry.providers.insert(
            id,
            Provider {
                link,
                attachments,
                owner: None,
                entries: HashMap::new(),
                attempts: VecDeque::new(),
            },
        );
        Ok(id)
    }

    pub fn detach(&self, id: Uuid) -> Result<(), ServiceError> {
        let mut registry = self.lock()?;
        let provider = registry.providers.remove(&id);
        if let Some(owner) = provider
            .as_ref()
            .and_then(|provider| provider.owner.as_ref())
        {
            let key = (owner.workspace_id.clone(), owner.surface_id.clone());
            if registry.owners.get(&key) == Some(&id) {
                registry.owners.remove(&key);
            }
        }
        drop(registry);
        if let Some(provider) = provider {
            self.broker.link_closed(&provider.link);
        }
        Ok(())
    }

    pub fn announce(&self, id: Uuid, value: &Value, now: i64) -> Result<bool, ServiceError> {
        let entries =
            catalogue::parse_catalogue(value, &self.ports).map_err(|_| ServiceError::invalid())?;
        let mut registry = self.lock()?;
        let provider = registry
            .providers
            .get_mut(&id)
            .ok_or_else(ServiceError::invalid)?;
        let observed = Instant::now();
        provider
            .attempts
            .retain(|instant| observed.saturating_duration_since(*instant) < ANNOUNCEMENT_WINDOW);
        if provider.attempts.len() >= MAX_ANNOUNCEMENTS {
            return Err(ServiceError::invalid());
        }
        provider.attempts.push_back(observed);
        let result = self.write(|transaction| {
            let available = verified_attachments(transaction, &provider.attachments)?;
            let owner = choose_owner(transaction, provider.owner.as_ref(), available)?;
            if let Some(owner) = owner {
                let changed = catalogue::reconcile(
                    transaction,
                    &owner.workspace_id,
                    &owner.surface_id,
                    &entries,
                    now,
                )?;
                Ok(Some((owner.clone(), changed)))
            } else {
                Ok(None)
            }
        })?;
        let Some((owner, changed)) = result else {
            return Ok(false);
        };
        provider.owner = Some(owner.clone());
        provider.entries = entries
            .into_iter()
            .map(|announcement| (announcement.id.clone(), announcement))
            .collect();
        let key = (owner.workspace_id.clone(), owner.surface_id.clone());
        let previous = registry
            .owners
            .insert(key, id)
            .filter(|previous| *previous != id)
            .and_then(|previous| {
                registry
                    .providers
                    .get(&previous)
                    .map(|provider| Arc::clone(&provider.link))
            });
        for resource in changed {
            self.broker
                .invalidate_deferred(&owner.workspace_id, Some(&resource), None);
        }
        drop(registry);
        if let Some(previous) = previous {
            self.broker.link_closed(&previous);
        }
        self.broker.flush_pending();
        Ok(true)
    }

    pub fn resource(&self, workspace: &str, key: &str) -> Result<ResourceRecord, ServiceError> {
        let database = self.read()?;
        Ok(catalogue::resource(&database, workspace, key)?)
    }

    pub fn resources(&self, workspace: &str) -> Result<Vec<ResourceRecord>, ServiceError> {
        let database = self.read()?;
        Ok(catalogue::resources(&database, workspace)?)
    }

    pub fn assignments(&self, workspace: &str) -> Result<Vec<(String, String)>, ServiceError> {
        let database = self.read()?;
        Ok(catalogue::assignments(&database, workspace)?)
    }

    pub fn dashboard(
        &self,
        workspace: &str,
        displays: &[Display],
    ) -> Result<RelaySection, ServiceError> {
        let registry = self.lock()?;
        let mut database = self.read()?;
        let transaction = database.transaction()?;
        let resources = catalogue::resources(&transaction, workspace)?;
        let assignments = catalogue::assignments(&transaction, workspace)?;
        let mut owners = HashMap::new();
        for resource in &resources {
            if owners.contains_key(&resource.owner_id) {
                continue;
            }
            let online = if let Some(owner) = registry
                .find(workspace, &resource.owner_id)
                .and_then(|provider| provider.owner.as_ref())
            {
                attachment_current(&transaction, owner)?
            } else {
                false
            };
            owners.insert(
                resource.owner_id.clone(),
                if online {
                    OwnerStatus::Ready
                } else {
                    OwnerStatus::Offline
                },
            );
        }
        Ok(RelaySection::from_snapshot(
            &resources,
            &assignments,
            displays,
            &owners,
        ))
    }

    pub fn enable(
        &self,
        workspace: &str,
        key: &str,
        digest: &str,
        now: i64,
    ) -> Result<(), ServiceError> {
        let _registry = self.lock()?;
        self.write(|transaction| Ok(catalogue::enable(transaction, workspace, key, digest, now)?))
    }

    pub fn disable(&self, workspace: &str, key: &str, now: i64) -> Result<(), ServiceError> {
        let registry = self.lock()?;
        let changed =
            self.write(|transaction| Ok(catalogue::disable(transaction, workspace, key, now)?))?;
        if changed {
            self.broker.invalidate_deferred(workspace, Some(key), None);
        }
        drop(registry);
        self.broker.flush_pending();
        Ok(())
    }

    pub fn assign(
        &self,
        workspace: &str,
        key: &str,
        screen: &str,
        now: i64,
    ) -> Result<String, ServiceError> {
        let registry = self.lock()?;
        let token = self.write(|transaction| {
            Ok(catalogue::assign(
                transaction,
                &self.secret,
                workspace,
                key,
                screen,
                now,
            )?)
        })?;
        self.broker
            .invalidate_deferred(workspace, Some(key), Some(screen));
        drop(registry);
        self.broker.flush_pending();
        Ok(token)
    }

    /// Persist the grant and desired navigation in the same transaction.
    pub fn assign_navigation(
        &self,
        workspace: &str,
        key: &str,
        screen: &str,
        domain: &str,
        now: i64,
    ) -> Result<(), ServiceError> {
        let registry = self.lock()?;
        let changed = self.write(|transaction| {
            let resource = catalogue::resource(transaction, workspace, key)?;
            if !catalogue::valid_host_label(&resource.host_label) {
                return Err(ServiceError { code: "relay_unavailable", status: 503 });
            }
            let token = catalogue::assign(transaction, &self.secret, workspace, key, screen, now)?;
            let url = format!("https://{}.{domain}/_relay/enter#{token}", resource.host_label);
            let result = transaction.execute(
                "UPDATE displays SET url=?, revision=revision+1, render_status='unknown', last_error=''
                 WHERE workspace_id=? AND id=? AND transport='remote' AND revision<?",
                params![url, workspace, screen, crate::reader::protocol::MAX_SAFE_INTEGER],
            );
            if matches!(result, Ok(1)) {
                Ok(true)
            } else {
                catalogue::unassign(transaction, workspace, key, screen)?;
                Ok(false)
            }
        })?;
        self.broker
            .invalidate_deferred(workspace, Some(key), Some(screen));
        drop(registry);
        self.broker.flush_pending();
        if changed {
            Ok(())
        } else {
            Err(ServiceError {
                code: "relay_navigation_failed",
                status: 503,
            })
        }
    }

    pub fn unassign(&self, workspace: &str, key: &str, screen: &str) -> Result<(), ServiceError> {
        let registry = self.lock()?;
        self.write(|transaction| Ok(catalogue::unassign(transaction, workspace, key, screen)?))?;
        self.broker
            .invalidate_deferred(workspace, Some(key), Some(screen));
        drop(registry);
        self.broker.flush_pending();
        Ok(())
    }

    pub fn verify(
        &self,
        label: &str,
        capability: &str,
    ) -> Result<Option<(RelayAccess, Resolution)>, ServiceError> {
        let registry = self.lock()?;
        let mut database = self.read()?;
        let transaction = database.transaction()?;
        let Some(access) =
            catalogue::verify_assignment(&transaction, &self.secret, label, capability)?
        else {
            return Ok(None);
        };
        Ok(self
            .lookup(&registry, &transaction, &access, Some(label))?
            .map(|resolution| (access, resolution)))
    }

    pub fn resolve(
        &self,
        access: &RelayAccess,
        label: &str,
    ) -> Result<Option<Resolution>, ServiceError> {
        let registry = self.lock()?;
        let mut database = self.read()?;
        let transaction = database.transaction()?;
        self.lookup(&registry, &transaction, access, Some(label))
    }

    fn is_current(&self, authorization: &RelayAuthorization) -> Result<bool, ServiceError> {
        let registry = self.lock()?;
        let mut database = self.read()?;
        let transaction = database.transaction()?;
        let access = RelayAccess {
            workspace_id: authorization.workspace_id.clone(),
            consumer_id: authorization.consumer_id.clone(),
            resource_key: authorization.resource_key.clone(),
            generation: authorization.generation,
            nonce: authorization.assignment_nonce,
        };
        Ok(self
            .lookup(&registry, &transaction, &access, None)?
            .is_some_and(|resolved| {
                let current = resolved.authorization;
                Arc::ptr_eq(&current.link, &authorization.link)
                    && current.link_instance == authorization.link_instance
                    && current.digest == authorization.digest
                    && current.resource_id == authorization.resource_id
            }))
    }

    fn lookup(
        &self,
        registry: &Registry,
        database: &Connection,
        access: &RelayAccess,
        label: Option<&str>,
    ) -> Result<Option<Resolution>, ServiceError> {
        let Some(resource) = catalogue::current_assignment(database, access, label)? else {
            return Ok(None);
        };
        let Some(provider) = registry.find(&access.workspace_id, &resource.owner_id) else {
            return Ok(None);
        };
        let (Some(owner), Some(entry)) =
            (&provider.owner, provider.entries.get(&resource.resource_id))
        else {
            return Ok(None);
        };
        if owner.workspace_id != access.workspace_id
            || owner.surface_id != resource.owner_id
            || entry.digest != resource.announced_digest
            || !attachment_current(database, owner)?
        {
            return Ok(None);
        }
        Ok(Some(Resolution {
            authorization: RelayAuthorization {
                link: Arc::clone(&provider.link),
                link_instance: provider.link.instance().to_owned(),
                workspace_id: access.workspace_id.clone(),
                consumer_id: access.consumer_id.clone(),
                resource_key: resource.id,
                resource_id: resource.resource_id,
                digest: resource.announced_digest,
                generation: access.generation,
                assignment_nonce: access.nonce,
            },
            announcement: entry.clone(),
        }))
    }
}

fn attachment_current(db: &Connection, attachment: &Attachment) -> Result<bool, ServiceError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM displays WHERE id=? AND workspace_id=? AND transport='remote'
         AND protocol_major=2 AND generation=? AND display_id=? AND restore_pending=0)",
        params![
            attachment.surface_id,
            attachment.workspace_id,
            attachment.generation,
            attachment.output
        ],
        |row| row.get(0),
    )?)
}

fn verified_attachments<'a>(
    db: &Connection,
    proposed: &'a [Attachment],
) -> Result<Vec<&'a Attachment>, ServiceError> {
    let workspace = proposed
        .first()
        .map(|one| one.workspace_id.as_str())
        .ok_or_else(ServiceError::invalid)?;
    let mut verified = Vec::new();
    for candidate in proposed {
        if candidate.workspace_id != workspace {
            return Err(ServiceError::invalid());
        }
        if attachment_current(db, candidate)? {
            verified.push(candidate);
        }
    }
    if verified.is_empty() {
        return Err(ServiceError::invalid());
    }
    Ok(verified)
}

fn choose_owner<'a>(
    db: &Connection,
    old: Option<&Attachment>,
    verified: Vec<&'a Attachment>,
) -> Result<Option<&'a Attachment>, ServiceError> {
    if let Some(old) = old {
        return Ok(verified
            .into_iter()
            .find(|candidate| candidate.surface_id == old.surface_id));
    }
    let mut prior = None;
    for candidate in &verified {
        if catalogue::has_resources(db, &candidate.workspace_id, &candidate.surface_id)? {
            if prior.is_some() {
                return Ok(None);
            }
            prior = Some(*candidate);
        }
    }
    Ok(prior.or_else(|| {
        verified
            .into_iter()
            .min_by(|left, right| left.output.as_bytes().cmp(right.output.as_bytes()))
    }))
}
