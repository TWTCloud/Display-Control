// SPDX-License-Identifier: AGPL-3.0-only

//! The Python agent's persistent document and its live display state.

use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use std::{fs, os::unix::fs::PermissionsExt};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tempfile::NamedTempFile;
use uuid::Uuid;

use super::lan::{CommandReceipt, PairingAttempt, ProbeHealth};

const STATE_FILE: &str = "agent.json";
const SAVED_RECEIPTS: usize = 100;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{code}")]
pub struct AgentError {
    code: &'static str,
    status: u16,
}

impl AgentError {
    pub const fn new(code: &'static str, status: u16) -> Self {
        Self { code, status }
    }

    pub const fn code(self) -> &'static str {
        self.code
    }

    pub const fn status(self) -> u16 {
        self.status
    }

    pub(super) const fn storage() -> Self {
        Self::new("agent_storage_error", 500)
    }
}

#[derive(Clone, Default)]
pub struct AgentAddresses {
    pub agent_url: String,
    pub agent_fingerprint: String,
    pub controller_url: String,
    pub public_url: String,
    pub remote_url: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Power {
    #[default]
    On,
    Off,
}

impl Power {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct DisplayStatus {
    pub connected: bool,
    pub paired: bool,
    pub power: Power,
    pub url: String,
    pub revision: i64,
    pub server_online: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct DisplayRecord {
    #[serde(flatten)]
    pub(super) status: DisplayStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) pairing_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) server_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) server_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) success_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) screen_token: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) remote: bool,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl DisplayRecord {
    pub(super) fn unpaired(connected: bool) -> Self {
        Self {
            status: DisplayStatus {
                connected,
                ..DisplayStatus::default()
            },
            ..Self::default()
        }
    }

    pub(super) fn current_url(&self) -> &str {
        if self.status.url.is_empty() {
            self.success_url.as_deref().unwrap_or_default()
        } else {
            &self.status.url
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

pub enum DisplayEffect {
    Pairing,
    Offline,
    Navigate(String),
    Refresh,
    Power(Power),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("display effect failed")]
pub struct EffectError;

/// Power reports the result of the native operation. The other effects notify
/// the graphical thread without waiting for it to inspect the shared state.
pub trait DisplayEffects: Send + Sync + 'static {
    fn apply(&self, output: &str, effect: DisplayEffect) -> Result<(), EffectError>;
}

pub struct DisplayPin {
    pub origin: String,
    pub fingerprint: String,
}

pub struct PairingSnapshot {
    pub output: String,
    pub code: String,
    pub expires_at: i64,
    pub addresses: AgentAddresses,
    pub remote_admin_origin: String,
}

#[derive(Clone)]
pub(super) struct PairingCode {
    pub(super) value: String,
    pub(super) expires_at: f64,
    pub(super) monotonic_expires_at: Option<Instant>,
    pub(super) remote: bool,
}

#[derive(Default)]
pub(super) struct AgentInner {
    pub(super) displays: IndexMap<String, DisplayRecord>,
    pub(super) commands: IndexMap<String, CommandReceipt>,
    pub(super) codes: HashMap<String, PairingCode>,
    pub(super) pairing_attempts: IndexMap<IpAddr, PairingAttempt>,
    pub(super) health: HashMap<String, ProbeHealth>,
    pub(super) remote_admin_origin: String,
    pub(super) link_seen: Option<Instant>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct AgentFile {
    agent_id: Option<String>,
    displays: Map<String, Value>,
    commands: Map<String, Value>,
}

pub struct AgentState {
    path: PathBuf,
    agent_id: String,
    addresses: AgentAddresses,
    effects: Arc<dyn DisplayEffects>,
    inner: Mutex<AgentInner>,
}

impl AgentState {
    pub fn open(
        directory: &Path,
        outputs: &[String],
        addresses: AgentAddresses,
        effects: Arc<dyn DisplayEffects>,
    ) -> Result<Self, AgentError> {
        fs::create_dir_all(directory).map_err(|_| AgentError::storage())?;
        let path = directory.join(STATE_FILE);
        let file: AgentFile = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| AgentError::storage())?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => AgentFile::default(),
            Err(_) => return Err(AgentError::storage()),
        };
        let agent_id = file
            .agent_id
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let state = Self {
            path,
            agent_id,
            addresses,
            effects,
            inner: Mutex::new(AgentInner {
                displays: decode_records(file.displays)?,
                commands: decode_records(file.commands)?,
                ..AgentInner::default()
            }),
        };
        state.update_outputs(outputs)?;
        Ok(state)
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn addresses(&self) -> &AgentAddresses {
        &self.addresses
    }

    pub fn statuses(&self) -> Result<IndexMap<String, DisplayStatus>, AgentError> {
        Ok(self
            .inner()?
            .displays
            .iter()
            .map(|(output, record)| (output.clone(), record.status.clone()))
            .collect())
    }

    pub fn display_pin(&self, output: &str) -> Result<Option<DisplayPin>, AgentError> {
        let inner = self.inner()?;
        Ok(inner
            .displays
            .get(output)
            .filter(|record| record.status.paired && !record.remote)
            .and_then(|record| {
                let origin = record.server_url.as_ref()?;
                let fingerprint = record.server_fingerprint.as_ref()?;
                Some(DisplayPin {
                    origin: origin.clone(),
                    fingerprint: fingerprint.clone(),
                })
            }))
    }

    pub fn update_outputs(&self, outputs: &[String]) -> Result<(), AgentError> {
        let mut inner = self.inner()?;
        let mut displays = inner.displays.clone();
        let mut codes = inner.codes.clone();
        for output in outputs {
            let record = displays
                .entry(output.clone())
                .or_insert_with(|| DisplayRecord::unpaired(true));
            record.status.connected = true;
            if record.status.paired {
                record.status.server_online = false;
            } else if self.addresses.remote_url.is_empty() {
                codes.insert(
                    output.clone(),
                    super::lan::new_pairing_code(epoch_seconds())?,
                );
            }
        }
        for (output, record) in &mut displays {
            if !outputs.contains(output) {
                record.status.connected = false;
            }
        }
        let file = self.stage_state(displays.iter(), &inner.commands, None)?;
        self.publish_state(file)?;
        inner.displays = displays;
        inner.codes = codes;
        Ok(())
    }

    pub(super) fn inner(&self) -> Result<MutexGuard<'_, AgentInner>, AgentError> {
        self.inner.lock().map_err(|_| AgentError::storage())
    }

    pub(super) fn apply_effect(
        &self,
        output: &str,
        effect: DisplayEffect,
    ) -> Result<(), AgentError> {
        self.effects
            .apply(output, effect)
            .map_err(|_| AgentError::new("display_command_failed", 503))
    }

    pub(super) fn replace_display(
        &self,
        inner: &mut AgentInner,
        output: &str,
        next: DisplayRecord,
    ) -> Result<(), AgentError> {
        self.commit_display(inner, output, next, None, |_| Ok(()))
    }

    pub(super) fn commit_display(
        &self,
        inner: &mut AgentInner,
        output: &str,
        next: DisplayRecord,
        receipt: Option<CommandReceipt>,
        apply: impl FnOnce(&DisplayRecord) -> Result<(), AgentError>,
    ) -> Result<(), AgentError> {
        if !inner.displays.contains_key(output) {
            return Err(AgentError::new("unknown_display", 404));
        }
        let displays = inner.displays.iter().map(|(name, record)| {
            let record = if name == output { &next } else { record };
            (name, record)
        });
        let file = self.stage_state(displays, &inner.commands, receipt.as_ref())?;
        apply(&next)?;
        self.publish_state(file)?;
        inner.displays.insert(output.to_owned(), next);
        if let Some(receipt) = receipt {
            inner.commands.insert(receipt.command_id.clone(), receipt);
        }
        Ok(())
    }

    fn stage_state<'a>(
        &self,
        displays: impl Iterator<Item = (&'a String, &'a DisplayRecord)>,
        commands: &IndexMap<String, CommandReceipt>,
        receipt: Option<&CommandReceipt>,
    ) -> Result<NamedTempFile, AgentError> {
        let retained = SAVED_RECEIPTS - usize::from(receipt.is_some());
        let commands = commands
            .iter()
            .skip(commands.len().saturating_sub(retained))
            .chain(receipt.map(|receipt| (&receipt.command_id, receipt)));
        let file = AgentFile {
            agent_id: Some(self.agent_id.clone()),
            displays: encode_records(displays)?,
            commands: encode_records(commands)?,
        };
        stage_json(&self.path, &file).map_err(|_| AgentError::storage())
    }

    fn publish_state(&self, file: NamedTempFile) -> Result<(), AgentError> {
        file.persist(&self.path)
            .map_err(|_| AgentError::storage())?;
        Ok(())
    }
}

fn decode_records<T: serde::de::DeserializeOwned>(
    records: Map<String, Value>,
) -> Result<IndexMap<String, T>, AgentError> {
    records
        .into_iter()
        .map(|(key, value)| {
            serde_json::from_value(value)
                .map(|record| (key, record))
                .map_err(|_| AgentError::storage())
        })
        .collect()
}

fn encode_records<'a, T: Serialize + 'a>(
    records: impl Iterator<Item = (&'a String, &'a T)>,
) -> Result<Map<String, Value>, AgentError> {
    records
        .map(|(key, record)| {
            serde_json::to_value(record)
                .map(|value| (key.clone(), value))
                .map_err(|_| AgentError::storage())
        })
        .collect()
}

pub(super) fn atomic_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    stage_json(path, value)?
        .persist(path)
        .map_err(|error| error.error)?;
    Ok(())
}

fn stage_json(path: &Path, value: &impl Serialize) -> io::Result<NamedTempFile> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "agent file has no parent"))?;
    let mut temporary = NamedTempFile::new_in(directory)?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer_pretty(&mut temporary, value).map_err(io::Error::other)?;
    temporary.as_file().sync_all()?;
    Ok(temporary)
}

pub(super) fn epoch_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |time| time.as_secs_f64())
}

/// Accept the same UUID spellings as the Python agent while preserving the original LAN key.
pub(super) fn parse_uuid(value: &str) -> Option<Uuid> {
    Uuid::parse_str(value).ok().or_else(|| {
        let unwrapped = value.replace("urn:", "").replace("uuid:", "");
        let compact = unwrapped.trim_matches(['{', '}']).replace('-', "");
        if compact.len() != 32 {
            return None;
        }
        Uuid::parse_str(&compact).ok()
    })
}
