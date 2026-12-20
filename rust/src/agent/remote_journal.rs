// SPDX-License-Identifier: AGPL-3.0-only

//! Durable Docker v2 receipts, scoped by the authenticated surface and command UUID.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, ErrorKind};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use unicode_general_category::{GeneralCategory, get_general_category};
use uuid::Uuid;

use crate::reader::protocol::{CommandIdentity, MAX_SAFE_INTEGER};
use crate::remote::agent_link::{
    BoundOutput, RemoteCommand, RemoteCommandAction, RemoteCommandResult,
};

use super::state::atomic_json;

const FILE_NAME: &str = "remote-commands.json";
const VERSION: u8 = 1;
const COMMAND_LIMIT: usize = 256;
const RECEIPT_WINDOW: f64 = 93.0;
const RESULT_WINDOW: f64 = 120.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(super) enum JournalError {
    #[error("invalid remote command journal")]
    Invalid,
    #[error("remote command journal unavailable")]
    Storage,
    #[error("remote command identifier conflicts with a prior receipt")]
    Conflict,
}

#[derive(Clone, Copy)]
pub(super) struct CommandTarget {
    pub connected: bool,
    pub online: bool,
    pub revision: i64,
    pub power_on: bool,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    ReloadContent,
    ReloadPlayer,
}

impl From<RemoteCommandAction> for Action {
    fn from(action: RemoteCommandAction) -> Self {
        match action {
            RemoteCommandAction::ReloadContent => Self::ReloadContent,
            RemoteCommandAction::ReloadPlayer => Self::ReloadPlayer,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Received,
    Executing,
    Applied,
    Failed,
}

#[derive(Clone, Deserialize, Serialize)]
struct Entry {
    command_id: String,
    surface_id: String,
    output: String,
    generation: i64,
    action: Action,
    target_revision: i64,
    expires_at: Number,
    received_at: Number,
    phase: Phase,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl Entry {
    fn receipt(
        binding: &BoundOutput,
        command: &RemoteCommand,
        server_now: f64,
    ) -> Result<Self, JournalError> {
        let entry = Self {
            command_id: parse_uuid(&command.identity.command_id)
                .ok_or(JournalError::Invalid)?
                .to_string(),
            surface_id: parse_uuid(&binding.surface_id)
                .ok_or(JournalError::Invalid)?
                .to_string(),
            output: command.identity.output.clone(),
            generation: command.identity.generation,
            action: command.action.into(),
            target_revision: command.target_revision,
            expires_at: Number::from_f64(command.expires_at).ok_or(JournalError::Invalid)?,
            received_at: Number::from_f64(server_now).ok_or(JournalError::Invalid)?,
            phase: Phase::Received,
            extra: BTreeMap::new(),
        };
        if !entry.valid() {
            return Err(JournalError::Invalid);
        }
        Ok(entry)
    }

    fn valid(&self) -> bool {
        valid_output(&self.output)
            && (1..=MAX_SAFE_INTEGER).contains(&self.generation)
            && (0..=MAX_SAFE_INTEGER).contains(&self.target_revision)
            && self.expires_at.as_f64().is_some_and(valid_timestamp)
            && self.received_at.as_f64().is_some_and(valid_timestamp)
    }

    fn key(&self) -> Option<String> {
        Some(journal_key(
            parse_uuid(&self.surface_id)?,
            parse_uuid(&self.command_id)?,
        ))
    }

    fn same_command(&self, other: &Self) -> bool {
        self.command_id == other.command_id
            && self.surface_id == other.surface_id
            && self.output == other.output
            && self.generation == other.generation
            && self.action == other.action
            && self.target_revision == other.target_revision
            && self.expires_at.as_f64() == other.expires_at.as_f64()
    }

    fn keep_until(&self) -> f64 {
        let expires_at = self.expires_at.as_f64().unwrap_or_default();
        let received_at = self.received_at.as_f64().unwrap_or_default();
        expires_at.max(received_at + RESULT_WINDOW)
    }

    fn problem(
        &self,
        binding: &BoundOutput,
        target: Option<CommandTarget>,
    ) -> Option<&'static str> {
        let Some(target) = target else {
            return Some("unknown_display");
        };
        if !target.connected {
            return Some("display_disconnected");
        }
        if !target.online {
            return Some("display_offline");
        }
        if self.action != Action::ReloadContent || !binding.capabilities.contains("content.reload")
        {
            return Some("capability_missing");
        }
        if target.revision != self.target_revision {
            return Some("stale_revision");
        }
        if !target.power_on {
            return Some("display_off");
        }
        None
    }
}

#[derive(Deserialize, Serialize)]
struct JournalFile {
    version: u8,
    commands: BTreeMap<String, Entry>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl Default for JournalFile {
    fn default() -> Self {
        Self {
            version: VERSION,
            commands: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

pub(super) struct RemoteJournal {
    directory: PathBuf,
    file: JournalFile,
    pending: BTreeMap<String, f64>,
}

impl RemoteJournal {
    pub fn open(directory: &Path) -> Result<Self, JournalError> {
        let path = directory.join(FILE_NAME);
        let file = load(&path)?;
        if file.version != VERSION
            || file.commands.len() > COMMAND_LIMIT
            || file
                .commands
                .iter()
                .any(|(key, entry)| !entry.valid() || entry.key().as_ref() != Some(key))
        {
            return Err(JournalError::Invalid);
        }
        Ok(Self {
            directory: directory.to_owned(),
            file,
            pending: BTreeMap::new(),
        })
    }

    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    pub fn record(
        &mut self,
        binding: &BoundOutput,
        command: &RemoteCommand,
        server_now: f64,
        target: Option<CommandTarget>,
    ) -> Result<bool, JournalError> {
        if binding.output != command.identity.output
            || binding.generation != command.identity.generation
            || !valid_timestamp(server_now)
        {
            return Ok(false);
        }
        let entry = Entry::receipt(binding, command, server_now)?;
        let key = entry.key().ok_or(JournalError::Invalid)?;
        if let Some(previous) = self.file.commands.get(&key) {
            return if previous.same_command(&entry) {
                Ok(false)
            } else {
                Err(JournalError::Conflict)
            };
        }
        let remaining = command.expires_at - server_now;
        if !(0.0 < remaining && remaining <= RECEIPT_WINDOW)
            || entry.problem(binding, target).is_some()
        {
            return Ok(false);
        }

        let mut next = self.file.commands.clone();
        next.retain(|_, entry| entry.keep_until() > server_now);
        if next.len() >= COMMAND_LIMIT {
            return Ok(false);
        }
        next.insert(key.clone(), entry);
        self.install(next)?;
        self.pending
            .retain(|key, deadline| *deadline > server_now && self.file.commands.contains_key(key));
        self.pending.insert(key, server_now + RESULT_WINDOW);
        Ok(true)
    }

    pub fn grant(
        &mut self,
        binding: &BoundOutput,
        identity: &CommandIdentity,
        server_now: f64,
        target: Option<CommandTarget>,
        refresh: impl FnOnce() -> Option<&'static str>,
    ) -> Result<Option<RemoteCommandResult>, JournalError> {
        if binding.output != identity.output || binding.generation != identity.generation {
            return Ok(None);
        }
        let (Some(surface_id), Some(command_id)) = (
            parse_uuid(&binding.surface_id),
            parse_uuid(&identity.command_id),
        ) else {
            return Ok(None);
        };
        let key = journal_key(surface_id, command_id);
        let (Some(entry), Some(deadline)) = (self.file.commands.get(&key), self.pending.get(&key))
        else {
            return Ok(None);
        };
        if entry.phase != Phase::Received
            || entry.output != identity.output
            || entry.generation != identity.generation
        {
            return Ok(None);
        }
        if !valid_timestamp(server_now) || server_now >= *deadline {
            self.pending.remove(&key);
            return Ok(None);
        }

        if let Some(error) = entry.problem(binding, target) {
            self.transition(&key, Phase::Failed)?;
            self.pending.remove(&key);
            return Ok(Some(RemoteCommandResult::Failed(error)));
        }

        self.transition(&key, Phase::Executing)?;
        self.pending.remove(&key);
        let result = if let Some(error) = refresh() {
            self.transition(&key, Phase::Failed)?;
            RemoteCommandResult::Failed(error)
        } else {
            self.transition(&key, Phase::Applied)?;
            RemoteCommandResult::Applied
        };
        Ok(Some(result))
    }

    fn transition(&mut self, key: &str, phase: Phase) -> Result<(), JournalError> {
        let mut next = self.file.commands.clone();
        next.get_mut(key).ok_or(JournalError::Invalid)?.phase = phase;
        self.install(next)
    }

    fn install(&mut self, commands: BTreeMap<String, Entry>) -> Result<(), JournalError> {
        let directory = File::open(&self.directory).map_err(|_| JournalError::Storage)?;
        let proposed = JournalFile {
            version: VERSION,
            commands,
            extra: self.file.extra.clone(),
        };
        atomic_json(&self.directory.join(FILE_NAME), &proposed)
            .map_err(|_| JournalError::Storage)?;
        // The rename is visible. Keep the published phase in memory even if the barrier
        // fails. Callers authorize an effect only after both file and directory are synced.
        self.file = proposed;
        directory.sync_all().map_err(|_| JournalError::Storage)
    }
}

fn load(path: &Path) -> Result<JournalFile, JournalError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            let file = File::open(path).map_err(|_| JournalError::Storage)?;
            serde_json::from_reader(BufReader::new(file)).map_err(|_| JournalError::Invalid)
        }
        Ok(_) => Err(JournalError::Invalid),
        Err(error) if error.kind() == ErrorKind::NotFound => match fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(JournalFile::default()),
            _ => Err(JournalError::Storage),
        },
        Err(_) => Err(JournalError::Storage),
    }
}

fn journal_key(surface_id: Uuid, command_id: Uuid) -> String {
    format!("{surface_id}/{command_id}")
}

fn parse_uuid(value: &str) -> Option<Uuid> {
    if let Ok(uuid) = Uuid::parse_str(value) {
        return Some(uuid);
    }
    let unwrapped = value.replace("urn:", "").replace("uuid:", "");
    let compact = unwrapped.trim_matches(['{', '}']).replace('-', "");
    (compact.len() == 32)
        .then(|| Uuid::parse_str(&compact).ok())
        .flatten()
}

fn valid_timestamp(value: f64) -> bool {
    (0.0..=MAX_SAFE_INTEGER as f64).contains(&value)
}

fn valid_output(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= 100
        && value.chars().all(|character| {
            character == ' '
                || !matches!(
                    get_general_category(character),
                    GeneralCategory::Control
                        | GeneralCategory::Format
                        | GeneralCategory::PrivateUse
                        | GeneralCategory::Unassigned
                        | GeneralCategory::LineSeparator
                        | GeneralCategory::ParagraphSeparator
                        | GeneralCategory::SpaceSeparator
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const COMMAND: &str = "1b896e88-4fc7-40e8-ab5a-c37560623042";
    const SURFACE: &str = "9e757933-f175-4142-9ec7-a729bf8e4c28";
    const OUTPUT: &str = "HDMI-1";
    const START: f64 = 1000.0;

    fn binding() -> BoundOutput {
        BoundOutput {
            output: OUTPUT.into(),
            surface_id: SURFACE.into(),
            generation: 3,
            capabilities: BTreeSet::from(["content.reload".to_owned()]),
        }
    }

    fn command(command_id: &str, expires_at: f64) -> RemoteCommand {
        RemoteCommand {
            identity: CommandIdentity {
                output: OUTPUT.into(),
                generation: 3,
                command_id: command_id.to_owned(),
            },
            action: RemoteCommandAction::ReloadContent,
            target_revision: 0,
            expires_at,
        }
    }

    fn eligible() -> Option<CommandTarget> {
        Some(CommandTarget {
            connected: true,
            online: true,
            revision: 0,
            power_on: true,
        })
    }

    fn stored_phase(path: &Path) -> String {
        let document: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        document["commands"][format!("{SURFACE}/{COMMAND}")]["phase"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn legacy_journal_remembers_python_receipts_without_restoring_grants() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        fs::write(
            &path,
            format!(
                r#"{{"version":1,"commands":{{"{SURFACE}/{COMMAND}":{{
                    "command_id":"{COMMAND}","surface_id":"{SURFACE}","output":"HDMI-1",
                    "generation":3,"action":"reload_content","target_revision":0,
                    "expires_at":1090,"received_at":1000.25,"phase":"received"
                }}}}}}"#,
            ),
        )
        .unwrap();

        let mut journal = RemoteJournal::open(directory.path()).unwrap();
        let binding = binding();
        let command = command(COMMAND, 1090.0);
        assert!(
            !journal
                .record(&binding, &command, START + 1.0, eligible())
                .unwrap()
        );
        assert!(
            journal
                .grant(&binding, &command.identity, START + 1.0, eligible(), || {
                    panic!("loading a Python receipt must never authorize an effect")
                })
                .unwrap()
                .is_none()
        );
        let conflict = RemoteCommand {
            target_revision: 1,
            ..command
        };
        assert_eq!(
            journal.record(&binding, &conflict, START + 1.0, eligible()),
            Err(JournalError::Conflict)
        );
        assert_eq!(stored_phase(&path), "received");
    }

    #[test]
    fn executing_is_durable_before_the_effect_and_the_result_window_outlives_the_receipt_ttl() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        let mut journal = RemoteJournal::open(directory.path()).unwrap();
        let binding = binding();
        let command = command(COMMAND, START + 1.0);
        assert!(
            journal
                .record(&binding, &command, START, eligible())
                .unwrap()
        );
        assert_eq!(stored_phase(&path), "received");
        assert!(matches!(
            journal.grant(&binding, &command.identity, START + 2.0, eligible(), || {
                assert_eq!(stored_phase(&path), "executing");
                None
            }),
            Ok(Some(RemoteCommandResult::Applied))
        ));
        assert_eq!(stored_phase(&path), "applied");
        assert!(
            journal
                .grant(&binding, &command.identity, START + 3.0, eligible(), || {
                    panic!("an applied grant must never refresh twice")
                })
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn write_failures_leave_the_grant_unexecuted_or_nonreplayable() {
        let directory = tempfile::tempdir().unwrap();
        let mut journal = RemoteJournal::open(directory.path()).unwrap();
        let path = directory.path().join(FILE_NAME);
        let parked = directory.path().join("fixture-journal.json");
        let binding = binding();
        let command = command(COMMAND, START + 90.0);
        assert!(
            journal
                .record(&binding, &command, START, eligible())
                .unwrap()
        );

        fs::rename(&path, &parked).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(matches!(
            journal.grant(&binding, &command.identity, START + 1.0, eligible(), || {
                panic!("an executing phase that could not be published must never refresh")
            }),
            Err(JournalError::Storage)
        ));
        fs::remove_dir(&path).unwrap();
        fs::rename(&parked, &path).unwrap();
        assert_eq!(stored_phase(&path), "received");

        assert!(matches!(
            journal.grant(&binding, &command.identity, START + 2.0, eligible(), || {
                assert_eq!(stored_phase(&path), "executing");
                fs::rename(&path, &parked).unwrap();
                fs::create_dir(&path).unwrap();
                None
            }),
            Err(JournalError::Storage)
        ));
        fs::remove_dir(&path).unwrap();
        fs::rename(&parked, &path).unwrap();
        assert_eq!(stored_phase(&path), "executing");
        let mut restarted = RemoteJournal::open(directory.path()).unwrap();
        for journal in [&mut journal, &mut restarted] {
            assert!(
                journal
                    .grant(&binding, &command.identity, START + 3.0, eligible(), || {
                        panic!("the effect before a failed result write must not be replayed")
                    })
                    .unwrap()
                    .is_none()
            );
            assert!(
                !journal
                    .record(&binding, &command, START + 3.0, eligible())
                    .unwrap()
            );
        }
    }

    #[test]
    fn corrupt_journal_is_preserved_and_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        let corrupt = br#"{"version":1,"commands":"missing"}"#;
        fs::write(&path, corrupt).unwrap();
        assert!(matches!(
            RemoteJournal::open(directory.path()),
            Err(JournalError::Invalid)
        ));
        assert_eq!(fs::read(&path).unwrap(), corrupt);
    }
}
