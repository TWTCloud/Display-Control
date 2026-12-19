// SPDX-License-Identifier: AGPL-3.0-only

use std::env;
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use thiserror::Error;
use uuid::Uuid;

use crate::storage::{connect, schema, version};

pub const MAX_PERIOD_END: i64 = 253_402_300_799;
pub const PERIOD_ERROR: &str =
    "L'échéance doit être un entier epoch UTC entre 0 et 253402300799, ou vide.";
pub const ASCII_LIMIT_ERROR: &str = "La limite doit être un entier ASCII supérieur ou égal à zéro.";
const DEFAULT_GRACE_DAYS: u64 = 14;
const DAY_SECONDS: u64 = 86_400;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    AllowAll,
    Limits,
}

#[derive(Clone, Copy)]
pub struct Settings {
    pub mode: Mode,
    default_max_screens: Option<i64>,
    grace_days: u64,
}

impl Settings {
    pub fn from_environment() -> Result<Self, &'static str> {
        let mode = env::var("DISPLAY_ENTITLEMENTS").unwrap_or_default();
        let default = env::var("DISPLAY_DEFAULT_MAX_SCREENS").unwrap_or_default();
        let grace = env::var("DISPLAY_GRACE_DAYS").unwrap_or_default();
        let mode = match mode.trim() {
            "" | "allow_all" => Mode::AllowAll,
            "limits" => Mode::Limits,
            _ => return Err("DISPLAY_ENTITLEMENTS doit être allow_all ou limits."),
        };
        let grace_days = if grace.trim().is_empty() {
            DEFAULT_GRACE_DAYS
        } else {
            nonnegative_integer(grace.trim())
                .ok_or("DISPLAY_GRACE_DAYS doit être un entier ASCII supérieur ou égal à zéro.")?
        };
        let default_max_screens = match mode {
            Mode::AllowAll if default.trim().is_empty() => None,
            Mode::AllowAll => return Err("DISPLAY_DEFAULT_MAX_SCREENS demande DISPLAY_ENTITLEMENTS=limits."),
            Mode::Limits => Some(nonnegative_integer(default.trim()).ok_or(
                "DISPLAY_DEFAULT_MAX_SCREENS est requis avec limits et doit être un entier ASCII supérieur ou égal à zéro.",
            )?),
        };
        Ok(Self {
            mode,
            default_max_screens,
            grace_days,
        })
    }

    pub fn effective_limit(self, stored_limit: Option<i64>) -> Option<i64> {
        match self.mode {
            Mode::AllowAll => None,
            Mode::Limits => stored_limit,
        }
    }
}

pub fn nonnegative_integer<T: std::str::FromStr>(input: &str) -> Option<T> {
    if input.is_empty() || !input.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    input.parse().ok()
}

#[derive(Debug, Error)]
pub enum PlanError {
    #[error("La base du contrôleur est absente, inaccessible ou incompatible avec cette version.")]
    Database,
    #[error("Espace de travail inconnu.")]
    UnknownWorkspace,
    #[error("La limite doit être un entier positif ou nul, ou illimitée.")]
    Limit,
    #[error("{PERIOD_ERROR}")]
    Period,
    #[error(
        "La source doit contenir au plus 64 caractères ASCII alphanumériques, '.', '_' ou '-'."
    )]
    Source,
}

impl From<rusqlite::Error> for PlanError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Database
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanState {
    Unlimited,
    Active,
    Grace,
    Lapsed,
}

#[derive(Clone, Copy)]
pub struct Snapshot {
    pub limit: Option<i64>,
    pub used: i64,
    pub state: PlanState,
    pub period_end: Option<i64>,
}

pub struct Decision {
    pub allowed: bool,
    pub code: &'static str,
    pub limit: Option<i64>,
    pub used: Option<i64>,
}

pub(crate) fn require_latest(db: &Connection) -> Result<(), PlanError> {
    if version(db)? != schema::LATEST {
        return Err(PlanError::Database);
    }
    Ok(())
}

fn require_workspace(db: &Connection, workspace: &str) -> Result<(), PlanError> {
    require_latest(db)?;
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=?)",
        [workspace],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(PlanError::UnknownWorkspace);
    }
    Ok(())
}

pub(crate) fn current_time(now: i64) -> Result<i64, PlanError> {
    if !(0..=MAX_PERIOD_END).contains(&now) {
        return Err(PlanError::Period);
    }
    Ok(now)
}

#[derive(PartialEq, Eq)]
pub struct Plan {
    pub(crate) limit: Option<i64>,
    source: String,
    period_end: Option<i64>,
}

impl Plan {
    pub fn new(
        limit: Option<i64>,
        source: String,
        period_end: Option<i64>,
    ) -> Result<Self, PlanError> {
        validate_plan_values(limit, period_end)?;
        if source.len() > 64
            || !source
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            return Err(PlanError::Source);
        }
        Ok(Self {
            limit,
            source,
            period_end,
        })
    }
}

fn validate_plan_values(limit: Option<i64>, period_end: Option<i64>) -> Result<(), PlanError> {
    if limit.is_some_and(|limit| limit < 0) {
        return Err(PlanError::Limit);
    }
    if let Some(period_end) = period_end {
        current_time(period_end)?;
    }
    Ok(())
}

pub(crate) fn read_plan(db: &Connection, workspace: &str) -> Result<Option<Plan>, PlanError> {
    Ok(db
        .query_row(
            "SELECT max_screens, source, period_end FROM workspace_plans WHERE workspace_id=?",
            [workspace],
            |row| {
                Ok(Plan {
                    limit: row.get(0)?,
                    source: row.get(1)?,
                    period_end: row.get(2)?,
                })
            },
        )
        .optional()?)
}

pub(crate) fn snapshot_with_usage(
    plan: Option<&Plan>,
    used: i64,
    settings: Settings,
    now: i64,
) -> Result<Snapshot, PlanError> {
    let limit = plan.map_or(settings.default_max_screens, |plan| plan.limit);
    let period_end = plan.and_then(|plan| plan.period_end);
    validate_plan_values(limit, period_end)?;
    let mut snapshot = Snapshot {
        limit,
        used,
        period_end,
        state: if limit.is_some() {
            PlanState::Active
        } else {
            PlanState::Unlimited
        },
    };
    if let Some(end) = period_end {
        let now = current_time(now)?;
        let grace = settings.grace_days.saturating_mul(DAY_SECONDS);
        if now >= end && now.abs_diff(end) >= grace {
            snapshot.state = PlanState::Lapsed;
            snapshot.limit = settings.default_max_screens;
        } else if now >= end {
            snapshot.state = PlanState::Grace;
        }
    }
    Ok(snapshot)
}

pub(crate) fn screen_counts(db: &Connection, workspace: &str) -> Result<(i64, i64), PlanError> {
    Ok(db.query_row(
        "SELECT COUNT(CASE WHEN transport='remote' THEN 1 END),
                COUNT(CASE WHEN transport='web' THEN 1 END)
         FROM displays WHERE workspace_id=? AND transport IN ('remote','web')",
        [workspace],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

pub(crate) fn read_snapshot(
    db: &Connection,
    workspace: &str,
    settings: Settings,
    now: i64,
) -> Result<Snapshot, PlanError> {
    require_workspace(db, workspace)?;
    let plan = read_plan(db, workspace)?;
    let (remote, web) = screen_counts(db, workspace)?;
    snapshot_with_usage(plan.as_ref(), remote + web, settings, now)
}

/// Evaluate an admission on the caller's write transaction.
pub fn decide_new_screens(
    db: &Connection,
    workspace: Uuid,
    adding: u32,
    replacing: u32,
    settings: Settings,
    now: i64,
) -> Decision {
    if matches!(settings.mode, Mode::AllowAll) || adding <= replacing {
        return Decision {
            allowed: true,
            code: "",
            limit: None,
            used: None,
        };
    }
    let workspace = workspace.to_string();
    let Ok(snapshot) = read_snapshot(db, &workspace, settings, now) else {
        eprintln!("entitlement event=entitlements_error workspace={workspace} error=PlanError");
        return Decision {
            allowed: false,
            code: "entitlements_unavailable",
            limit: None,
            used: None,
        };
    };
    let used_after = snapshot.used.saturating_add(i64::from(adding - replacing));
    let allowed = snapshot.limit.is_none_or(|limit| used_after <= limit);
    let code = if allowed {
        ""
    } else if snapshot.state == PlanState::Lapsed {
        "subscription_lapsed"
    } else {
        "screen_limit_reached"
    };
    Decision {
        allowed,
        code,
        limit: snapshot.limit,
        used: Some(snapshot.used),
    }
}

pub fn set_plan(
    path: &Path,
    workspace: Uuid,
    plan: &Plan,
    settings: Settings,
    now: i64,
) -> Result<Snapshot, PlanError> {
    let now = current_time(now)?;
    let workspace = workspace.to_string();
    let mut db = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_workspace(&transaction, &workspace)?;
    if read_plan(&transaction, &workspace)?.as_ref() != Some(plan) {
        transaction.execute(
            "INSERT INTO workspace_plans(workspace_id,max_screens,source,updated_at,period_end)
             VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(workspace_id) DO UPDATE SET max_screens=excluded.max_screens,
                 source=excluded.source,updated_at=excluded.updated_at,period_end=excluded.period_end",
            params![workspace, plan.limit, plan.source, now, plan.period_end],
        )?;
    }
    let result = read_snapshot(&transaction, &workspace, settings, now)?;
    transaction.commit()?;
    let limit = plan
        .limit
        .map_or_else(|| "unlimited".to_owned(), |value| value.to_string());
    let period = plan
        .period_end
        .map_or_else(|| "none".to_owned(), |value| value.to_string());
    let over = u8::from(result.limit.is_some_and(|limit| result.used > limit));
    eprintln!(
        "entitlement event=plan_set workspace={workspace} max_screens={limit} period_end={period} source={} used={} over={over}",
        plan.source, result.used,
    );
    Ok(result)
}

pub fn show_plan(
    path: &Path,
    workspace: Uuid,
    settings: Settings,
    now: i64,
) -> Result<Snapshot, PlanError> {
    let mut db = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.pragma_update(None, "query_only", true)?;
    let transaction = db.transaction()?;
    read_snapshot(&transaction, &workspace.to_string(), settings, now)
}
