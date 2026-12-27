// SPDX-License-Identifier: AGPL-3.0-only

//! Durable state of authenticated remote outputs. Callers publish only after commit.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior, params,
};
use serde_json::{Value, json};
use thiserror::Error;
use uuid::Uuid;

use crate::controller::agent_http::normalize_http_url;
use crate::entitlements::{self, Settings};
use crate::reader::protocol as v2;
use crate::storage::{connect, displays::parse_update_epoch, sessions::token_hash};
use crate::surfaces::{self, CommandBinding, CommandReceipt, Surface, SurfaceError};
use crate::updates::{ScopedUpdatePreference, UPDATE_PREFERENCE_CAPABILITY};

use super::protocol::{
    Ack, AckStatus, ENROLMENT_TOKEN_SECONDS, Fields, MAX_ENROLMENT_TOKENS, MAX_OUTPUTS,
    valid_output,
};

pub const LAST_SEEN_WRITE_SECONDS: i64 = 5;
const REFRESH_RECEIPT_SECONDS: i64 = 90;
const MAX_ENROLMENT_TOKENS_PER_INSTANCE: i64 = 1000;
const DOCKER_CAPABILITIES: [&str; 5] = [
    "content.navigate",
    "content.reload",
    "display.power.on",
    "display.power.off",
    UPDATE_PREFERENCE_CAPABILITY,
];

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("{code}")]
pub struct StoreError {
    pub code: &'static str,
    pub status: u16,
}

impl StoreError {
    pub const fn new(code: &'static str, status: u16) -> Self {
        Self { code, status }
    }

    fn storage() -> Self {
        Self::new("entitlements_unavailable", 503)
    }

    fn unknown() -> Self {
        Self::new("unknown_display", 404)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(_: rusqlite::Error) -> Self {
        Self::storage()
    }
}

impl From<v2::ProtocolError> for StoreError {
    fn from(error: v2::ProtocolError) -> Self {
        Self::new(error.code, 400)
    }
}

impl From<SurfaceError> for StoreError {
    fn from(error: SurfaceError) -> Self {
        Self::new(error.code, error.status)
    }
}

#[derive(Clone)]
pub struct RemoteRow {
    pub id: String,
    pub workspace_id: String,
    pub output: String,
    pub label: String,
    pub agent_id: Option<String>,
    pub url: String,
    pub power: String,
    pub revision: i64,
    pub applied_revision: i64,
    pub generation: i64,
    pub protocol_major: Option<i64>,
    pub protocol_minor: Option<i64>,
    pub application_version: Option<String>,
    pub build_id: Option<String>,
    pub capabilities: Option<String>,
    pub render_status: String,
    pub last_error: String,
    pub last_seen: Option<i64>,
    pub restore_pending: bool,
    pub update_preference: ScopedUpdatePreference,
}

impl RemoteRow {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            workspace_id: row.get("workspace_id")?,
            output: row.get("display_id")?,
            label: row.get("label")?,
            agent_id: row.get("agent_id")?,
            url: row.get("url")?,
            power: row.get("power")?,
            revision: row.get("revision")?,
            applied_revision: row.get("applied_revision")?,
            generation: row.get("generation")?,
            protocol_major: row.get("protocol_major")?,
            protocol_minor: row.get("protocol_minor")?,
            application_version: row.get("application_version")?,
            build_id: row.get("build_id")?,
            capabilities: row.get("capabilities")?,
            render_status: row.get("render_status")?,
            last_error: row.get("last_error")?,
            last_seen: row.get("last_seen")?,
            restore_pending: row.get("restore_pending")?,
            update_preference: ScopedUpdatePreference {
                epoch: parse_update_epoch(row)?,
                channel: row.get("update_channel")?,
                revision: row.get("update_channel_revision")?,
            },
        })
    }

    pub fn state_v1(&self) -> Fields {
        Fields::from_iter([
            ("output".to_owned(), json!(self.output)),
            ("revision".to_owned(), json!(self.revision)),
            ("url".to_owned(), json!(self.url)),
            ("power".to_owned(), json!(self.power)),
        ])
    }

    pub fn surface(&self) -> Surface<'_> {
        Surface {
            workspace_id: &self.workspace_id,
            id: &self.id,
            revision: self.revision,
            generation: self.generation,
            restore_pending: self.restore_pending,
        }
    }

    fn command_binding<'a>(
        &'a self,
        instance: &'a str,
        capabilities: &'a [String],
    ) -> CommandBinding<'a> {
        CommandBinding {
            workspace_id: &self.workspace_id,
            surface_id: &self.id,
            output: &self.output,
            generation: self.generation,
            instance,
            capabilities,
        }
    }

    pub fn capabilities(&self) -> Result<Vec<String>, StoreError> {
        self.capabilities
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map(|value| value.unwrap_or_default())
            .map_err(|_| StoreError::storage())
    }

    pub fn preference_for(&self, capabilities: &[String]) -> Option<ScopedUpdatePreference> {
        (self.protocol_major == Some(2)
            && capabilities
                .iter()
                .any(|name| name == UPDATE_PREFERENCE_CAPABILITY))
        .then_some(self.update_preference)
    }

    pub fn state_v2(&self) -> Result<Fields, StoreError> {
        let content = if self.url.is_empty() {
            Value::Null
        } else {
            json!({"kind": "web_url", "url": self.url})
        };
        let mut state = Fields::from_iter([
            ("output".to_owned(), json!(self.output)),
            ("generation".to_owned(), json!(self.generation)),
            ("revision".to_owned(), json!(self.revision)),
            ("content".to_owned(), content),
        ]);
        let power_capability = format!("display.power.{}", self.power);
        let capabilities = self.capabilities()?;
        if capabilities.contains(&power_capability) {
            state.insert("power".to_owned(), json!(self.power));
        }
        if let Some(preference) = self.preference_for(&capabilities) {
            state.insert("surface_id".to_owned(), json!(self.id));
            state.insert("update_preference".to_owned(), json!(preference));
        }
        Ok(state)
    }
}

#[derive(Clone, Copy)]
pub enum EnrolmentRoute<'a> {
    Token(&'a str),
    Claim(&'a str),
}

#[derive(Clone, Copy)]
pub struct Enrolment<'a> {
    pub agent_id: &'a str,
    pub hostname: &'a str,
    pub outputs: &'a [String],
    pub attached_workspace: Option<&'a str>,
    pub route: EnrolmentRoute<'a>,
}

pub struct EnrolledScreen<T> {
    pub id: String,
    pub output: String,
    pub screen_token: String,
    pub success_url: String,
    pub prepared: T,
}

pub struct EnrolledBatch<T> {
    pub workspace_id: String,
    pub screens: Vec<EnrolledScreen<T>>,
    pub replaced: Vec<String>,
}

#[derive(Clone)]
pub struct RemoteStore {
    database: PathBuf,
    public_url: String,
    entitlements: Settings,
}

impl RemoteStore {
    pub fn new(database: PathBuf, public_url: String, entitlements: Settings) -> Self {
        Self {
            database,
            public_url: public_url.trim_end_matches('/').to_owned(),
            entitlements,
        }
    }

    fn read(&self) -> Result<Connection, StoreError> {
        Ok(connect(&self.database, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
    }

    pub fn quota(
        &self,
        workspace: &str,
        now: i64,
    ) -> Result<Option<entitlements::Snapshot>, StoreError> {
        if matches!(self.entitlements.mode, entitlements::Mode::AllowAll) {
            return Ok(None);
        }
        entitlements::read_snapshot(&self.read()?, workspace, self.entitlements, now)
            .map(Some)
            .map_err(|_| StoreError::storage())
    }

    pub fn write<T>(
        &self,
        action: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut db = connect(&self.database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = action(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn create_enrolment_token(&self, workspace: &str, now: i64) -> Result<String, StoreError> {
        let expires_at = now
            .checked_add(ENROLMENT_TOKEN_SECONDS)
            .ok_or_else(StoreError::storage)?;
        self.write(|tx| {
            tx.execute(
                "DELETE FROM enrolment_tokens WHERE expires_at<=? OR used_at IS NOT NULL",
                [now],
            )?;
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM enrolment_tokens WHERE workspace_id=?",
                [workspace],
                |row| row.get(0),
            )?;
            if count >= MAX_ENROLMENT_TOKENS {
                return Err(StoreError::new("too_many_enrolment_tokens", 429));
            }
            let total: i64 = tx.query_row("SELECT COUNT(*) FROM enrolment_tokens", [], |row| {
                row.get(0)
            })?;
            if total >= MAX_ENROLMENT_TOKENS_PER_INSTANCE {
                return Err(StoreError::new("enrolment_busy", 429));
            }
            let token = new_token::<32>()?;
            tx.execute(
                "INSERT INTO enrolment_tokens (id_hash, expires_at, workspace_id) VALUES (?,?,?)",
                params![token_hash(&token), expires_at, workspace],
            )?;
            Ok(token)
        })
    }

    pub fn authenticate(&self, token: &str, output: &str) -> Result<Option<RemoteRow>, StoreError> {
        authenticate_in(&self.read()?, token, output)
    }

    pub fn row(&self, workspace: &str, id: &str) -> Result<RemoteRow, StoreError> {
        row_in(&self.read()?, workspace, id)
    }

    /// Resolve and optionally consume a one-use enrolment token in the same reservation
    /// that admits the whole requested batch, replaces old outputs and prepares the links.
    /// The caller holds its live registry lock and removes any pending code after success.
    pub fn enrol<T>(
        &self,
        enrolment: Enrolment<'_>,
        now: i64,
        mut prepare: impl FnMut(&Transaction<'_>, RemoteRow) -> Result<T, StoreError>,
    ) -> Result<Option<EnrolledBatch<T>>, StoreError> {
        self.enrol_with_clock(enrolment, || now, |db, row, _| prepare(db, row))
    }

    pub fn enrol_with_clock<T>(
        &self,
        enrolment: Enrolment<'_>,
        mut clock: impl FnMut() -> i64,
        mut prepare: impl FnMut(&Transaction<'_>, RemoteRow, i64) -> Result<T, StoreError>,
    ) -> Result<Option<EnrolledBatch<T>>, StoreError> {
        validate_outputs(enrolment.outputs)?;
        self.write(|tx| {
            let checked_at = clock();
            let (workspace, token_digest) = match enrolment.route {
                EnrolmentRoute::Token(token) => {
                    let digest = token_hash(token);
                    let Some(workspace) = enrolled_workspace(tx, &digest, checked_at)? else {
                        return Ok(None);
                    };
                    if enrolment
                        .attached_workspace
                        .is_some_and(|id| id != workspace)
                    {
                        return Ok(None);
                    }
                    (workspace, Some(digest))
                }
                EnrolmentRoute::Claim(workspace) => {
                    if enrolment
                        .attached_workspace
                        .is_some_and(|id| id != workspace)
                    {
                        return Err(StoreError::new("invalid_enrolment_code", 403));
                    }
                    (workspace.to_owned(), None)
                }
            };
            let replacements = enrolment
                .outputs
                .iter()
                .map(|output| previous_outputs(tx, &workspace, enrolment.agent_id, output))
                .collect::<Result<Vec<_>, _>>()?;
            let replacing = replacements.iter().map(Vec::len).sum::<usize>();
            self.admit(
                tx,
                &workspace,
                enrolment.outputs.len(),
                replacing,
                enrolment.route,
                checked_at,
            )?;
            let now = clock();
            if let Some(digest) = token_digest {
                let used = tx.execute(
                    "UPDATE enrolment_tokens SET used_at=? WHERE workspace_id=? AND id_hash=?
                     AND used_at IS NULL AND expires_at>?",
                    params![now, workspace, digest, now],
                )?;
                if used != 1 {
                    return Ok(None);
                }
            }
            let mut screens = Vec::with_capacity(enrolment.outputs.len());
            for (output, old) in enrolment.outputs.iter().zip(&replacements) {
                for id in old {
                    delete_remote(tx, &workspace, id)?;
                }
                let (id, screen_token, ticket) =
                    create_output(tx, &workspace, &enrolment, output, now)?;
                let prepared = prepare(tx, row_in(tx, &workspace, &id)?, now)?;
                screens.push(EnrolledScreen {
                    id,
                    output: output.clone(),
                    screen_token,
                    prepared,
                    success_url: format!("{}/pairing/success/{ticket}", self.public_url),
                });
            }
            Ok(Some(EnrolledBatch {
                workspace_id: workspace,
                screens,
                replaced: replacements.into_iter().flatten().collect(),
            }))
        })
    }

    fn admit(
        &self,
        tx: &Transaction<'_>,
        workspace: &str,
        adding: usize,
        replacing: usize,
        route: EnrolmentRoute<'_>,
        now: i64,
    ) -> Result<(), StoreError> {
        let adding = u32::try_from(adding).map_err(|_| StoreError::storage())?;
        let replacing = u32::try_from(replacing).map_err(|_| StoreError::storage())?;
        // Historical rows carry UUID workspace IDs. Admission still permits unlimited
        // mode and non-growing replacements without consulting the plan.
        if matches!(self.entitlements.mode, entitlements::Mode::AllowAll) || adding <= replacing {
            return Ok(());
        }
        let workspace_id = Uuid::parse_str(workspace).map_err(|_| StoreError::storage())?;
        let decision = entitlements::decide_new_screens(
            tx,
            workspace_id,
            adding,
            replacing,
            self.entitlements,
            now,
        );
        if decision.allowed {
            return Ok(());
        }
        if decision.code == "entitlements_unavailable" {
            return Err(StoreError::storage());
        }
        let route = match route {
            EnrolmentRoute::Token(_) => "token",
            EnrolmentRoute::Claim(_) => "code",
        };
        eprintln!(
            "entitlement event=screen_denied reason={} workspace={workspace_id} limit={} used={} route={route}",
            decision.code,
            decision
                .limit
                .map_or_else(|| "none".to_owned(), |value| value.to_string()),
            decision
                .used
                .map_or_else(|| "none".to_owned(), |value| value.to_string()),
        );
        Err(StoreError::new(decision.code, 403))
    }

    pub fn touch(
        &self,
        workspace: &str,
        id: &str,
        generation: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE displays SET last_seen=? WHERE id=? AND workspace_id=? AND transport='remote' AND generation=?",
                params![now, id, workspace, generation],
            )? == 1)
        })
    }

    pub fn set_url(&self, workspace: &str, id: &str, value: &str) -> Result<RemoteRow, StoreError> {
        self.set_desired(workspace, id, "url", value)
    }

    /// Forget the chosen page: the display returns to the one it opened once paired.
    pub fn reset_url(&self, workspace: &str, id: &str) -> Result<RemoteRow, StoreError> {
        self.set_desired(workspace, id, "reset", "")
    }

    pub fn set_power(
        &self,
        workspace: &str,
        id: &str,
        value: &str,
    ) -> Result<RemoteRow, StoreError> {
        self.set_desired(workspace, id, "power", value)
    }

    fn set_desired(
        &self,
        workspace: &str,
        id: &str,
        action: &str,
        value: &str,
    ) -> Result<RemoteRow, StoreError> {
        self.write(|tx| {
            let mut row = row_in(tx, workspace, id)?;
            let is_v2 = row.protocol_major == Some(2);
            let capability = if matches!(action, "url" | "reset") {
                row.url = if action == "reset" {
                    String::new()
                } else {
                    normalize_http_url(value)
                        .map_err(|error| StoreError::new(error.code(), error.status()))?
                };
                "content.navigate"
            } else {
                let capability = match value {
                    "on" => "display.power.on",
                    "off" => "display.power.off",
                    _ if is_v2 => return Err(StoreError::new("unknown_action", 404)),
                    _ => return Err(StoreError::new("invalid_power", 422)),
                };
                row.power = value.to_owned();
                capability
            };
            row.revision = row
                .revision
                .checked_add(1)
                .ok_or(StoreError::new("stale_revision", 409))?;
            if is_v2 {
                if !row.capabilities()?.iter().any(|name| name == capability) {
                    return Err(StoreError::new("capability_missing", 409));
                }
                row.render_status = "unknown".to_owned();
                v2::encode_value("state", row.state_v2()?)?;
            }
            tx.execute(
                "UPDATE displays SET url=?,power=?,revision=?,last_error='',render_status=?
                 WHERE id=? AND workspace_id=? AND transport='remote'",
                params![
                    row.url,
                    row.power,
                    row.revision,
                    row.render_status,
                    id,
                    workspace
                ],
            )?;
            if is_v2 {
                sweep_commands(tx, &row, wall_clock()?)?;
            }
            row.last_error.clear();
            Ok(row)
        })
    }

    /// Create a correlatable v1 refresh receipt. The hub checks the live link and
    /// sends the refresh on it after this reservation commits.
    pub fn refresh_v1(
        &self,
        workspace: &str,
        id: &str,
        generation: i64,
        link_instance: &str,
        now: i64,
    ) -> Result<String, StoreError> {
        self.write(|tx| {
            let row = row_in(tx, workspace, id)?;
            if row.power != "on" {
                return Err(StoreError::new("display_off", 409));
            }
            if row.generation != generation || row.protocol_major != Some(1) {
                return Err(StoreError::new("display_offline", 409));
            }
            let command_id = Uuid::new_v4().to_string();
            let expires_at = now.checked_add(REFRESH_RECEIPT_SECONDS).ok_or_else(StoreError::storage)?;
            tx.execute(
                "INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,
                 generation,instance,status,created_at,expires_at) VALUES (?,?,?,'refresh',?,?,?,'unknown',?,?)",
                params![id, command_id, workspace, row.revision, generation, link_instance, now, expires_at],
            )?;
            Ok(command_id)
        })
    }

    /// Called only for an output on the hub's current authenticated physical link.
    pub fn record_v1_ack(
        &self,
        binding: &RemoteRow,
        link_instance: &str,
        pushed: Option<i64>,
        ack: &Ack,
        now: i64,
    ) -> Result<(), StoreError> {
        if ack.output != binding.output
            || (ack.command_id.is_none() && pushed.is_none_or(|rev| ack.revision > rev))
        {
            return Ok(());
        }
        self.write(|tx| {
            let Some(row) = maybe_row(tx, &binding.workspace_id, &binding.id)? else {
                return Ok(());
            };
            if row.output != binding.output
                || row.generation != binding.generation
                || row.protocol_major != Some(1)
            {
                return Ok(());
            }
            if let Some(command_id) = &ack.command_id {
                // A legacy refresh receipt attests to that command alone.
                tx.execute(
                    "UPDATE commands SET status=?,error=?,result_at=?
                     WHERE surface_id=? AND command_id=? AND workspace_id=? AND action='refresh'
                     AND instance=? AND generation=? AND status='unknown' AND expires_at>?",
                    params![
                        ack.status.as_str(),
                        ack.error,
                        now,
                        row.id,
                        command_id,
                        row.workspace_id,
                        link_instance,
                        row.generation,
                        now
                    ],
                )?;
            } else if ack.status == AckStatus::Applied {
                tx.execute(
                    "UPDATE displays SET applied_revision=MAX(applied_revision,?),
                     last_error=CASE WHEN revision=? THEN '' ELSE last_error END
                     WHERE id=? AND workspace_id=? AND transport='remote'",
                    params![ack.revision, ack.revision, row.id, row.workspace_id],
                )?;
            } else {
                tx.execute(
                    "UPDATE displays SET last_error=? WHERE id=? AND workspace_id=?
                     AND transport='remote' AND revision=?",
                    params![ack.error, row.id, row.workspace_id, ack.revision],
                )?;
            }
            Ok(())
        })
    }

    pub fn record_v2_ack(
        &self,
        binding: &RemoteRow,
        pushed: Option<i64>,
        ack: &v2::StateAck,
        now: i64,
    ) -> Result<(), StoreError> {
        self.write(|tx| {
            let row = current_v2(tx, binding)?;
            if ack.output != row.output || ack.generation != row.generation {
                return Err(StoreError::new("stale_generation", 409));
            }
            sweep_commands(tx, &row, now)?;
            if ack.revision > pushed.unwrap_or(-1).min(row.revision) {
                return Err(StoreError::new("stale_revision", 409));
            }
            if ack.revision < row.revision {
                return Ok(());
            }
            let render = ack.render.unwrap_or(v2::RenderStatus::Unknown);
            if render == v2::RenderStatus::ReadyCooperative
                && !row.capabilities()?.iter().any(|name| name == "render.cooperative-report")
            {
                return Err(StoreError::new("capability_missing", 409));
            }
            let error = ack.error.as_deref().unwrap_or_default();
            if ack.status == AckStatus::Applied {
                tx.execute(
                    "UPDATE displays SET applied_revision=MAX(applied_revision,?),render_status=?,last_error=?
                     WHERE id=? AND workspace_id=? AND transport='remote'",
                    params![ack.revision, render.as_str(), error, row.id, row.workspace_id],
                )?;
            } else {
                tx.execute(
                    "UPDATE displays SET render_status=?,last_error=?
                     WHERE id=? AND workspace_id=? AND transport='remote' AND revision=?",
                    params![render.as_str(), error, row.id, row.workspace_id, ack.revision],
                )?;
            }
            Ok(())
        })
    }

    pub fn create_v2_command(
        &self,
        workspace: &str,
        id: &str,
        request: V2CommandRequest<'_>,
        now: i64,
    ) -> Result<(surfaces::Command, bool), StoreError> {
        self.write(|tx| {
            let row = row_in(tx, workspace, id)?;
            if row.protocol_major != Some(2) {
                return Err(StoreError::new("stale_generation", 409));
            }
            let capabilities = row.capabilities()?;
            let action = if request.action == "refresh" {
                "reload_content"
            } else {
                request.action
            };
            Ok(surfaces::create(
                tx,
                &row.surface(),
                surfaces::CommandRequest {
                    action,
                    value: request.value,
                    command_id: request.command_id,
                    expected_revision: request.expected_revision,
                    capabilities: &capabilities,
                },
                || {
                    let lease = request
                        .live
                        .ok_or_else(|| SurfaceError::new("display_offline", 409))?;
                    if row.power != "on" {
                        return Err(SurfaceError::new("display_off", 409));
                    }
                    if lease.output != row.output || lease.generation != row.generation {
                        return Err(SurfaceError::new("stale_generation", 409));
                    }
                    Ok(row.command_binding(lease.instance, &capabilities))
                },
                now,
            )?)
        })
    }

    pub fn receive_v2_command(
        &self,
        binding: &RemoteRow,
        instance: &str,
        receipt: CommandReceipt<'_>,
        now: i64,
    ) -> Result<Option<Value>, StoreError> {
        self.write(|tx| {
            let row = current_v2(tx, binding)?;
            if receipt.output != row.output || receipt.generation != row.generation {
                return Err(StoreError::new("stale_generation", 409));
            }
            let capabilities = row.capabilities()?;
            sweep_commands(tx, &row, now)?;
            match surfaces::receive(
                tx,
                &row.command_binding(instance, &capabilities),
                receipt,
                now,
            ) {
                // A command refusal still commits the expiry sweep, as on the Python link.
                Err(error) if matches!(error.code, "stale_generation" | "storage_unavailable") => {
                    Err(error.into())
                }
                result => Ok(result),
            }
        })?
        .map_err(StoreError::from)
    }

    pub fn last_refresh(
        &self,
        workspace: &str,
        id: &str,
    ) -> Result<Option<RefreshResult>, StoreError> {
        self.last_refresh_at(workspace, id, wall_clock()?)
    }

    pub fn last_refresh_at(
        &self,
        workspace: &str,
        id: &str,
        now: i64,
    ) -> Result<Option<RefreshResult>, StoreError> {
        self.write(|tx| {
            let row = row_in(tx, workspace, id)?;
            let action = if row.protocol_major == Some(2) {
                sweep_commands(tx, &row, now)?;
                "reload_content"
            } else {
                "refresh"
            };
            Ok(tx.query_row(
                "SELECT command_id,status,error,created_at,result_at,target_revision FROM commands
             WHERE surface_id=? AND workspace_id=? AND action=? ORDER BY rowid DESC LIMIT 1",
                params![id, workspace, action],
                |row| {
                    Ok(RefreshResult {
                        command_id: row.get(0)?,
                        status: row.get(1)?,
                        error: row.get(2)?,
                        created_at: row.get(3)?,
                        result_at: row.get(4)?,
                        target_revision: row.get(5)?,
                    })
                },
            )
            .optional()?)
        })
    }

    /// The hub invalidates the removed output's live bindings after this commits.
    pub fn revoke(&self, workspace: &str, id: &str) -> Result<RemoteRow, StoreError> {
        self.write(|tx| {
            let row = row_in(tx, workspace, id)?;
            delete_remote(tx, workspace, id)?;
            Ok(row)
        })
    }
}

pub struct RefreshResult {
    pub command_id: String,
    pub status: String,
    pub error: String,
    pub created_at: i64,
    pub result_at: Option<i64>,
    pub target_revision: i64,
}

pub struct V2Lease<'a> {
    pub output: &'a str,
    pub generation: i64,
    pub instance: &'a str,
}

pub struct V2CommandRequest<'a> {
    pub action: &'a str,
    pub value: Option<&'a str>,
    pub command_id: Option<&'a str>,
    pub expected_revision: Option<i64>,
    pub live: Option<V2Lease<'a>>,
}

pub fn authenticate_in(
    db: &Connection,
    token: &str,
    output: &str,
) -> Result<Option<RemoteRow>, StoreError> {
    if token.is_empty() {
        return Ok(None);
    }
    Ok(db.query_row(
        "SELECT displays.*, epoch AS update_epoch FROM displays JOIN update_preference_epoch ON singleton=1
         WHERE transport='remote' AND screen_token_hash=? AND display_id=?",
        params![token_hash(token), output], RemoteRow::from_row,
    ).optional()?)
}

fn maybe_row(db: &Connection, workspace: &str, id: &str) -> Result<Option<RemoteRow>, StoreError> {
    Ok(db
        .query_row(
            "SELECT displays.*, epoch AS update_epoch FROM displays JOIN update_preference_epoch ON singleton=1
             WHERE id=? AND workspace_id=? AND transport='remote'",
            params![id, workspace],
            RemoteRow::from_row,
        )
        .optional()?)
}

pub fn row_in(db: &Connection, workspace: &str, id: &str) -> Result<RemoteRow, StoreError> {
    maybe_row(db, workspace, id)?.ok_or_else(StoreError::unknown)
}

fn current_v2(db: &Connection, binding: &RemoteRow) -> Result<RemoteRow, StoreError> {
    let row = maybe_row(db, &binding.workspace_id, &binding.id)?
        .ok_or(StoreError::new("revoked", 403))?;
    if row.output != binding.output
        || row.generation != binding.generation
        || row.protocol_major != Some(2)
    {
        return Err(StoreError::new("stale_generation", 409));
    }
    Ok(row)
}

fn wall_clock() -> Result<i64, StoreError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .ok_or_else(StoreError::storage)
}

fn new_token<const N: usize>() -> Result<String, StoreError> {
    let mut random = [0; N];
    getrandom::fill(&mut random).map_err(|_| StoreError::storage())?;
    Ok(URL_SAFE_NO_PAD.encode(random))
}

fn validate_outputs(outputs: &[String]) -> Result<(), StoreError> {
    let unique: BTreeSet<_> = outputs.iter().collect();
    if outputs.is_empty()
        || outputs.len() > MAX_OUTPUTS
        || unique.len() != outputs.len()
        || !outputs.iter().all(|output| valid_output(output))
    {
        return Err(StoreError::new("invalid_message", 400));
    }
    Ok(())
}

fn enrolled_workspace(
    db: &Connection,
    digest: &str,
    now: i64,
) -> Result<Option<String>, StoreError> {
    Ok(db.query_row(
        "SELECT workspace_id FROM enrolment_tokens WHERE id_hash=? AND used_at IS NULL AND expires_at>?",
        params![digest, now], |row| row.get(0),
    ).optional()?)
}

fn previous_outputs(
    db: &Connection,
    workspace: &str,
    agent_id: &str,
    output: &str,
) -> Result<Vec<String>, StoreError> {
    let mut query = db.prepare(
        "SELECT id FROM displays WHERE transport='remote' AND agent_id=? AND display_id=? AND workspace_id=?",
    )?;
    Ok(query
        .query_map(params![agent_id, output, workspace], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn delete_remote(tx: &Transaction<'_>, workspace: &str, id: &str) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key IN
         (SELECT id FROM relay_resources WHERE workspace_id=? AND owner_id=?)",
        params![workspace, workspace, id],
    )?;
    tx.execute(
        "DELETE FROM relay_resources WHERE workspace_id=? AND owner_id=?",
        params![workspace, id],
    )?;
    tx.execute(
        "DELETE FROM relay_assignments WHERE workspace_id=? AND screen_id=?",
        params![workspace, id],
    )?;
    tx.execute(
        "DELETE FROM commands WHERE surface_id=? AND workspace_id=?",
        params![id, workspace],
    )?;
    tx.execute(
        "DELETE FROM displays WHERE id=? AND workspace_id=? AND transport='remote'",
        params![id, workspace],
    )?;
    Ok(())
}

fn create_output(
    tx: &Transaction<'_>,
    workspace: &str,
    enrolment: &Enrolment<'_>,
    output: &str,
    now: i64,
) -> Result<(String, String, String), StoreError> {
    let id = Uuid::new_v4().to_string();
    let token = new_token::<40>()?;
    let ticket = new_token::<32>()?;
    let hostname = if enrolment.hostname.is_empty() {
        "écran distant"
    } else {
        enrolment.hostname
    };
    let label: String = format!("{hostname} · {output}").chars().take(100).collect();
    tx.execute(
        "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,token,
          state,transport,screen_token_hash,agent_id,last_seen,workspace_id)
         VALUES (?,'','',?,?,?,NULL,'paired','remote',?,?,?,?)",
        params![
            id,
            output,
            label,
            ticket,
            token_hash(&token),
            enrolment.agent_id,
            now,
            workspace
        ],
    )?;
    Ok((id, token, ticket))
}

/// Prepare the newly authenticated v1 binding within its batch transaction.
pub fn prepare_v1(
    db: &Transaction<'_>,
    mut row: RemoteRow,
    now: i64,
) -> Result<RemoteRow, StoreError> {
    row.generation = surfaces::next_generation(row.generation)?;
    db.execute(
        "UPDATE displays SET generation=?,protocol_major=1,protocol_minor=NULL,
         application_version=NULL,build_id=NULL,capabilities=NULL,render_status='unknown',last_seen=?
         WHERE id=? AND workspace_id=? AND transport='remote'",
        params![row.generation, now, row.id, row.workspace_id],
    )?;
    surfaces::retire(db, &row.workspace_id, &row.id, now)?;
    row.protocol_major = Some(1);
    row.protocol_minor = None;
    row.application_version = None;
    row.build_id = None;
    row.capabilities = None;
    row.render_status = "unknown".to_owned();
    row.last_seen = Some(now);
    Ok(row)
}

pub struct V2Attachment<'a> {
    pub hello: &'a v2::HelloV2,
    pub surface: &'a v2::SurfaceAnnouncement,
}

pub struct PreparedV2 {
    pub row: RemoteRow,
    pub pending: Vec<Value>,
}

/// Prepare Docker v2 metadata and retained commands on the caller's transaction.
pub fn prepare_v2(
    db: &Transaction<'_>,
    mut row: RemoteRow,
    attachment: V2Attachment<'_>,
    now: i64,
) -> Result<PreparedV2, StoreError> {
    let V2Attachment { hello, surface } = attachment;
    if hello.client_kind != v2::ClientKind::Docker || row.output != surface.output {
        return Err(StoreError::new("stale_generation", 400));
    }
    let reported = surface.applied_revision;
    if !(0..=v2::MAX_SAFE_INTEGER).contains(&reported) {
        return Err(StoreError::new("stale_revision", 400));
    }
    row.revision = surfaces::adopt_revision(db, &row.surface(), reported)?;
    row.restore_pending = false;
    row.generation = surfaces::next_generation(row.generation)?;
    let capabilities: Vec<_> = DOCKER_CAPABILITIES
        .iter()
        .copied()
        .filter(|name| {
            surface
                .capabilities
                .iter()
                .any(|declared| *name == declared.as_str())
        })
        .map(str::to_owned)
        .collect();
    row.capabilities =
        Some(serde_json::to_string(&capabilities).map_err(|_| StoreError::storage())?);
    row.protocol_major = Some(2);
    row.protocol_minor = Some(hello.protocol_minor);
    row.application_version = Some(hello.application_version.clone());
    row.build_id = Some(hello.build_id.clone());
    row.last_seen = Some(now);
    row.applied_revision = row.applied_revision.max(reported);
    row.render_status = "unknown".to_owned();
    v2::encode_value("state", row.state_v2()?)?;
    db.execute(
        "UPDATE displays SET generation=?,protocol_major=2,protocol_minor=?,
         application_version=?,build_id=?,capabilities=?,last_seen=?,
         applied_revision=?,render_status='unknown' WHERE id=? AND workspace_id=? AND transport='remote'",
        params![row.generation, hello.protocol_minor,
            hello.application_version, hello.build_id, row.capabilities, now, row.applied_revision, row.id, row.workspace_id],
    )?;
    let pending = surfaces::resume(
        db,
        &row.surface(),
        &row.command_binding(&hello.instance, &capabilities),
        now,
    )?;
    Ok(PreparedV2 { row, pending })
}

pub fn sweep_commands(db: &Connection, row: &RemoteRow, now: i64) -> Result<(), StoreError> {
    surfaces::sweep(db, &row.workspace_id, &row.id, row.revision, now)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{DATABASE_NAME, schema};

    const NOW: i64 = 1_700_000_000;
    const AGENT: &str = "7e1fdd22-1af4-4b83-b7ee-cc9ab7094df0";

    fn fixture_store() -> (tempfile::TempDir, RemoteStore, String) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, NOW).unwrap();
        let mut settings = Settings::from_environment().unwrap();
        settings.mode = entitlements::Mode::AllowAll;
        let store = RemoteStore::new(
            path,
            "https://controller.example.invalid".to_owned(),
            settings,
        );
        let workspace: String = store
            .read()
            .unwrap()
            .query_row("SELECT id FROM workspaces WHERE lan_access=1", [], |row| {
                row.get(0)
            })
            .unwrap();
        (directory, store, workspace)
    }

    #[test]
    fn rolls_back_a_replacement_batch_and_its_enrolment_token_together() {
        let (_directory, store, workspace) = fixture_store();
        let outputs = ["HDMI-1".to_owned(), "HDMI-2".to_owned()];
        let claim = Enrolment {
            agent_id: AGENT,
            hostname: "Fixture",
            outputs: &outputs,
            attached_workspace: None,
            route: EnrolmentRoute::Claim(&workspace),
        };
        let original = store
            .enrol(claim, NOW, |tx, row| prepare_v1(tx, row, NOW))
            .unwrap()
            .unwrap();
        assert_eq!(original.screens.len(), 2);

        let token = store.create_enrolment_token(&workspace, NOW).unwrap();
        let request = Enrolment {
            route: EnrolmentRoute::Token(&token),
            ..claim
        };
        let wrong_workspace = Enrolment {
            attached_workspace: Some("different-workspace"),
            ..request
        };
        assert!(
            store
                .enrol(wrong_workspace, NOW, |tx, row| prepare_v1(tx, row, NOW))
                .unwrap()
                .is_none()
        );
        let failure = store.enrol(request, NOW, |tx, row| {
            if row.output == "HDMI-2" {
                return Err(StoreError::new("stale_generation", 400));
            }
            prepare_v1(tx, row, NOW)
        });
        assert_eq!(failure.err().unwrap().code, "stale_generation");
        for screen in &original.screens {
            let current = store
                .authenticate(&screen.screen_token, &screen.output)
                .unwrap()
                .unwrap();
            assert_eq!(current.id, screen.id);
        }

        let replaced = store
            .enrol(request, NOW + 1, |tx, row| prepare_v1(tx, row, NOW + 1))
            .unwrap()
            .unwrap();
        assert_eq!(replaced.screens.len(), 2);
        assert_eq!(replaced.replaced.len(), 2);
        assert!(
            store
                .enrol(request, NOW + 2, |tx, row| prepare_v1(tx, row, NOW + 2))
                .unwrap()
                .is_none()
        );
        for (old, new) in original.screens.iter().zip(replaced.screens.iter()) {
            assert!(
                store
                    .authenticate(&old.screen_token, &old.output)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                store
                    .authenticate(&new.screen_token, &new.output)
                    .unwrap()
                    .unwrap()
                    .id,
                new.id
            );
        }
    }

    #[test]
    fn docker_refresh_correlates_one_grant_to_its_current_binding() {
        let (_directory, store, workspace) = fixture_store();
        let fixture = serde_json::from_str(include_str!(
            "../../../tests/fixtures/reader/valid/hello_docker_enrolment_token.json"
        ))
        .unwrap();
        let hello = v2::parse_hello(&fixture).unwrap();
        let surface = &hello.surfaces[0];
        let outputs = [surface.output.clone()];
        let mut batch = store
            .enrol(
                Enrolment {
                    agent_id: &hello.agent_id,
                    hostname: &hello.hostname,
                    outputs: &outputs,
                    attached_workspace: None,
                    route: EnrolmentRoute::Claim(&workspace),
                },
                NOW,
                |tx, row| {
                    prepare_v2(
                        tx,
                        row,
                        V2Attachment {
                            hello: &hello,
                            surface,
                        },
                        NOW,
                    )
                },
            )
            .unwrap()
            .unwrap();
        let row = batch.screens.pop().unwrap().prepared.row;
        let (command, created) = store
            .create_v2_command(
                &workspace,
                &row.id,
                V2CommandRequest {
                    action: "refresh",
                    value: None,
                    command_id: None,
                    expected_revision: Some(row.revision),
                    live: Some(V2Lease {
                        output: &row.output,
                        generation: row.generation,
                        instance: &hello.instance,
                    }),
                },
                NOW,
            )
            .unwrap();
        assert!(created);
        assert_eq!(command.action, "reload_content");
        let receipt = || CommandReceipt {
            output: &row.output,
            generation: row.generation,
            command_id: &command.command_id,
            result: None,
        };
        let grant = store
            .receive_v2_command(&row, &hello.instance, receipt(), NOW + 1)
            .unwrap()
            .unwrap();
        assert_eq!(grant["command_id"], command.command_id);
        assert!(
            store
                .receive_v2_command(&row, &hello.instance, receipt(), NOW + 2)
                .unwrap()
                .is_none()
        );
        let result = CommandReceipt {
            result: Some(surfaces::CommandResult {
                status: "applied",
                error: "",
            }),
            ..receipt()
        };
        assert!(
            store
                .receive_v2_command(&row, &hello.instance, result, NOW + 3)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .last_refresh_at(&workspace, &row.id, NOW + 4)
                .unwrap()
                .unwrap()
                .status,
            "applied"
        );
    }
}
