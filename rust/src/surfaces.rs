// SPDX-License-Identifier: AGPL-3.0-only

//! Durable command handling for authenticated web and Docker v2 surfaces.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::{Value, json};
use thiserror::Error;
use uuid::Uuid;

use crate::reader::protocol::MAX_SAFE_INTEGER;

const COMMAND_SECONDS: i64 = 90;
const RESULT_SECONDS: i64 = 120;

#[derive(Debug, Error)]
#[error("{code}")]
pub struct SurfaceError {
    pub code: &'static str,
    pub status: u16,
}

impl SurfaceError {
    pub fn new(code: &'static str, status: u16) -> Self {
        Self { code, status }
    }

    fn stale() -> Self {
        Self::new("stale_generation", 409)
    }
}

impl From<rusqlite::Error> for SurfaceError {
    fn from(_: rusqlite::Error) -> Self {
        Self::new("storage_unavailable", 503)
    }
}

pub fn capability(action: &str) -> Option<&'static str> {
    match action {
        "reload_content" => Some("content.reload"),
        "reload_player" => Some("player.reload"),
        _ => None,
    }
}

pub fn next_generation(current: i64) -> Result<i64, SurfaceError> {
    current
        .checked_add(1)
        .filter(|generation| *generation <= MAX_SAFE_INTEGER)
        .ok_or_else(SurfaceError::stale)
}

pub struct Surface<'a> {
    pub workspace_id: &'a str,
    pub id: &'a str,
    pub revision: i64,
    pub generation: i64,
    pub restore_pending: bool,
}

pub fn adopt_revision(
    db: &Connection,
    surface: &Surface<'_>,
    applied_revision: i64,
) -> Result<i64, SurfaceError> {
    if !surface.restore_pending {
        if applied_revision > surface.revision {
            return Err(SurfaceError::new("stale_revision", 409));
        }
        return Ok(surface.revision);
    }
    if applied_revision > MAX_SAFE_INTEGER / 2 {
        return Err(SurfaceError::new("stale_revision", 409));
    }
    let revision = applied_revision
        .max(surface.revision)
        .checked_add(1)
        .filter(|revision| *revision <= MAX_SAFE_INTEGER)
        .ok_or_else(|| SurfaceError::new("stale_revision", 409))?;
    db.execute(
        "UPDATE displays SET revision=?,restore_pending=0 WHERE id=? AND workspace_id=? AND restore_pending=1",
        params![revision, surface.id, surface.workspace_id],
    )?;
    Ok(revision)
}

pub struct CommandBinding<'a> {
    pub workspace_id: &'a str,
    pub surface_id: &'a str,
    pub output: &'a str,
    pub generation: i64,
    pub instance: &'a str,
    pub capabilities: &'a [String],
}

impl CommandBinding<'_> {
    fn can(&self, action: &str) -> bool {
        capability(action)
            .is_some_and(|need| self.capabilities.iter().any(|provided| provided == need))
    }
}

#[derive(Serialize)]
pub struct Command {
    pub surface_id: String,
    pub command_id: String,
    pub workspace_id: String,
    pub action: String,
    pub target_revision: i64,
    pub generation: i64,
    pub status: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub received_at: Option<i64>,
    pub result_at: Option<i64>,
    pub error: String,
    pub instance: String,
}

impl Command {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            surface_id: row.get("surface_id")?,
            command_id: row.get("command_id")?,
            workspace_id: row.get("workspace_id")?,
            action: row.get("action")?,
            target_revision: row.get("target_revision")?,
            generation: row.get("generation")?,
            status: row.get("status")?,
            created_at: row.get("created_at")?,
            expires_at: row.get("expires_at")?,
            received_at: row.get("received_at")?,
            result_at: row.get("result_at")?,
            error: row.get("error")?,
            instance: row.get("instance")?,
        })
    }

    pub fn message(&self, output: &str) -> Value {
        json!({
            "output": output, "generation": self.generation, "command_id": self.command_id,
            "action": self.action, "target_revision": self.target_revision, "expires_at": self.expires_at,
        })
    }
}

fn get(
    db: &Connection,
    workspace: &str,
    surface: &str,
    id: &str,
) -> Result<Option<Command>, SurfaceError> {
    Ok(db
        .query_row(
            "SELECT * FROM commands WHERE surface_id=? AND workspace_id=? AND command_id=?",
            params![surface, workspace, id],
            Command::from_row,
        )
        .optional()?)
}

pub fn sweep(
    db: &Connection,
    workspace: &str,
    surface: &str,
    revision: i64,
    now: i64,
) -> Result<(), SurfaceError> {
    db.execute(
        "UPDATE commands SET status='expired' WHERE surface_id=? AND workspace_id=?
         AND status='pending' AND (expires_at<=? OR target_revision<>?)",
        params![surface, workspace, now, revision],
    )?;
    db.execute(
        "UPDATE commands SET status='unknown',result_at=? WHERE surface_id=? AND workspace_id=?
         AND status='received' AND received_at<=?",
        params![now, surface, workspace, now.saturating_sub(RESULT_SECONDS)],
    )?;
    Ok(())
}

pub fn retire(
    db: &Connection,
    workspace: &str,
    surface: &str,
    now: i64,
) -> Result<(), SurfaceError> {
    db.execute(
        "UPDATE commands SET status=CASE status WHEN 'pending' THEN 'expired' ELSE 'unknown' END,
         result_at=? WHERE surface_id=? AND workspace_id=? AND status IN ('pending','received')",
        params![now, surface, workspace],
    )?;
    Ok(())
}

pub fn resume(
    db: &Connection,
    surface: &Surface<'_>,
    binding: &CommandBinding<'_>,
    now: i64,
) -> Result<Vec<Value>, SurfaceError> {
    let workspace = binding.workspace_id;
    let id = binding.surface_id;
    if surface.workspace_id != workspace || surface.id != id {
        return Err(SurfaceError::stale());
    }
    sweep(db, workspace, id, surface.revision, now)?;
    db.execute(
        "UPDATE commands SET status='expired' WHERE surface_id=? AND workspace_id=?
         AND status='pending' AND instance<>?",
        params![id, workspace, binding.instance],
    )?;
    db.execute(
        "UPDATE commands SET status='unknown',result_at=? WHERE surface_id=? AND workspace_id=?
         AND status='received' AND generation<>?",
        params![now, id, workspace, binding.generation],
    )?;
    db.execute(
        "UPDATE commands SET generation=? WHERE surface_id=? AND workspace_id=?
         AND status='pending' AND instance=?",
        params![binding.generation, id, workspace, binding.instance],
    )?;
    let mut statement = db.prepare(
        "SELECT * FROM commands WHERE surface_id=? AND workspace_id=? AND status='pending'
         AND instance=? ORDER BY created_at,command_id",
    )?;
    let pending =
        statement.query_map(params![id, workspace, binding.instance], Command::from_row)?;
    let commands = pending.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut messages = Vec::new();
    for command in commands {
        if binding.can(&command.action) {
            messages.push(command.message(binding.output));
        } else {
            db.execute(
                "UPDATE commands SET status='expired' WHERE surface_id=? AND workspace_id=? AND command_id=?",
                params![id, workspace, command.command_id],
            )?;
        }
    }
    Ok(messages)
}

pub struct CommandReceipt<'a> {
    pub output: &'a str,
    pub generation: i64,
    pub command_id: &'a str,
    pub result: Option<CommandResult<'a>>,
}

pub struct CommandResult<'a> {
    pub status: &'a str,
    pub error: &'a str,
}

pub fn receive(
    db: &Connection,
    binding: &CommandBinding<'_>,
    receipt: CommandReceipt<'_>,
    now: i64,
) -> Result<Option<Value>, SurfaceError> {
    if receipt.output != binding.output || receipt.generation != binding.generation {
        return Err(SurfaceError::stale());
    }
    let workspace = binding.workspace_id;
    let surface = binding.surface_id;
    let id = receipt.command_id;
    let command = get(db, workspace, surface, id)?
        .ok_or_else(|| SurfaceError::new("command_unknown", 404))?;
    if command.generation != binding.generation || command.instance != binding.instance {
        return Err(SurfaceError::stale());
    }
    if !binding.can(&command.action) {
        return Err(SurfaceError::new("capability_missing", 409));
    }
    match (receipt.result, command.status.as_str()) {
        (None, "pending") => {
            db.execute(
                "UPDATE commands SET status='received',received_at=? WHERE surface_id=?
                 AND workspace_id=? AND command_id=? AND status='pending'",
                params![now, surface, workspace, id],
            )?;
            Ok(Some(
                json!({ "output": binding.output, "generation": binding.generation, "command_id": id }),
            ))
        }
        (Some(result), "received") => {
            db.execute(
                "UPDATE commands SET status=?,result_at=?,error=? WHERE surface_id=?
                 AND workspace_id=? AND command_id=? AND status='received'",
                params![result.status, now, result.error, surface, workspace, id],
            )?;
            Ok(None)
        }
        (None, "expired") => Err(SurfaceError::new("command_conflict", 409)),
        (Some(result), status) if result.status != status || result.error != command.error => {
            Err(SurfaceError::new("command_conflict", 409))
        }
        _ => Ok(None),
    }
}

pub struct CommandRequest<'a> {
    pub action: &'a str,
    pub value: Option<&'a str>,
    pub command_id: Option<&'a str>,
    pub expected_revision: Option<i64>,
    pub capabilities: &'a [String],
}

pub fn create<'a>(
    db: &Connection,
    surface: &Surface<'_>,
    request: CommandRequest<'_>,
    resolve_binding: impl FnOnce() -> Result<CommandBinding<'a>, SurfaceError>,
    now: i64,
) -> Result<(Command, bool), SurfaceError> {
    let invalid = || SurfaceError::new("invalid_message", 422);
    if request.value.is_some_and(|value| !value.is_empty())
        || request
            .expected_revision
            .is_some_and(|revision| !(0..=MAX_SAFE_INTEGER).contains(&revision))
    {
        return Err(invalid());
    }
    let id = match request.command_id {
        Some(id) => Uuid::parse_str(id).map_err(|_| invalid())?,
        None => Uuid::new_v4(),
    }
    .to_string();
    let workspace = surface.workspace_id;
    let surface_id = surface.id;
    let revision = request.expected_revision.unwrap_or(surface.revision);
    sweep(db, workspace, surface_id, surface.revision, now)?;
    if let Some(existing) = get(db, workspace, surface_id, &id)? {
        if existing.action != request.action || existing.target_revision != revision {
            return Err(SurfaceError::new("command_conflict", 409));
        }
        return Ok((existing, false));
    }
    let required =
        capability(request.action).ok_or_else(|| SurfaceError::new("capability_missing", 409))?;
    if !request
        .capabilities
        .iter()
        .any(|provided| provided == required)
    {
        return Err(SurfaceError::new("capability_missing", 409));
    }
    if revision != surface.revision {
        return Err(SurfaceError::new("stale_revision", 409));
    }
    let binding = resolve_binding()?;
    if binding.workspace_id != workspace
        || binding.surface_id != surface_id
        || binding.generation != surface.generation
    {
        return Err(SurfaceError::stale());
    }
    if !binding.can(request.action) {
        return Err(SurfaceError::new("capability_missing", 409));
    }
    db.execute(
        "INSERT INTO commands(surface_id,command_id,workspace_id,action,target_revision,generation,status,created_at,expires_at,instance)
         VALUES(?,?,?,?,?,?,'pending',?,?,?)",
        params![surface_id, id, workspace, request.action, revision, binding.generation, now,
            now.saturating_add(COMMAND_SECONDS), binding.instance],
    )?;
    let command = get(db, workspace, surface_id, &id)?
        .ok_or_else(|| SurfaceError::new("storage_unavailable", 503))?;
    Ok((command, true))
}
