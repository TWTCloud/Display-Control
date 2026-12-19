// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use rusqlite::OpenFlags;
use serde::Serialize;
use thiserror::Error;
use uuid::Uuid;

use crate::entitlements::{self, Mode, PlanState, Settings};
use crate::storage::connect;

#[derive(Debug, Error)]
#[error("Le rapport est indisponible : base absente, inaccessible ou incompatible.")]
pub struct UsageError;

#[derive(Serialize)]
pub struct Report {
    generated_at: i64,
    mode: Mode,
    workspaces: Vec<WorkspaceUsage>,
}

#[derive(Serialize)]
struct WorkspaceUsage {
    workspace_id: String,
    remote_screens: i64,
    web_screens: i64,
    used: i64,
    plan_present: bool,
    stored_max_screens: Option<i64>,
    effective_max_screens: Option<i64>,
    state: PlanState,
    period_end: Option<i64>,
    over_limit: bool,
}

pub fn report(
    path: &Path,
    settings: Settings,
    timestamp: impl FnOnce() -> i64,
) -> Result<Report, UsageError> {
    let mut db = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| UsageError)?;
    db.pragma_update(None, "query_only", true)
        .map_err(|_| UsageError)?;
    let transaction = db.transaction().map_err(|_| UsageError)?;
    entitlements::require_latest(&transaction).map_err(|_| UsageError)?;
    let mut statement = transaction
        .prepare("SELECT id FROM workspaces ORDER BY id")
        .map_err(|_| UsageError)?;
    let ordered_ids: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .and_then(Iterator::collect)
        .map_err(|_| UsageError)?;
    let now = entitlements::current_time(timestamp()).map_err(|_| UsageError)?;
    let mut workspaces = Vec::with_capacity(ordered_ids.len());
    for workspace in ordered_ids {
        let canonical = Uuid::parse_str(&workspace).map_err(|_| UsageError)?;
        if canonical.to_string() != workspace {
            return Err(UsageError);
        }
        let plan = entitlements::read_plan(&transaction, &workspace).map_err(|_| UsageError)?;
        let (remote, web) =
            entitlements::screen_counts(&transaction, &workspace).map_err(|_| UsageError)?;
        let snapshot =
            entitlements::snapshot_with_usage(plan.as_ref(), remote + web, settings, now)
                .map_err(|_| UsageError)?;
        let effective = settings.effective_limit(snapshot.limit);
        workspaces.push(WorkspaceUsage {
            workspace_id: workspace,
            remote_screens: remote,
            web_screens: web,
            used: remote + web,
            plan_present: plan.is_some(),
            stored_max_screens: plan.and_then(|plan| plan.limit),
            effective_max_screens: effective,
            state: snapshot.state,
            period_end: snapshot.period_end,
            over_limit: effective.is_some_and(|limit| remote + web > limit),
        });
    }
    Ok(Report {
        generated_at: now,
        mode: settings.mode,
        workspaces,
    })
}
