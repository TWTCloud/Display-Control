// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::Connection;

use super::schema::{add_display_columns, guard_workspace_update};

pub(super) fn migrate(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    add_display_columns(
        db,
        &[
            ("protocol_major", "INTEGER"),
            ("protocol_minor", "INTEGER"),
            ("application_version", "TEXT"),
            ("build_id", "TEXT"),
            ("capabilities", "TEXT"),
            ("generation", "INTEGER NOT NULL DEFAULT 1"),
            ("render_status", "TEXT NOT NULL DEFAULT 'unknown'"),
            ("applied_revision", "INTEGER NOT NULL DEFAULT 0"),
        ],
    )?;

    // Anonymous pairing requests have no workspace and grant no surface access.
    db.execute_batch(
        r"CREATE TABLE reader_pairing_requests (
        id_hash TEXT PRIMARY KEY, code_hash TEXT NOT NULL UNIQUE,
        code_nonce TEXT NOT NULL, code_expires_at INTEGER NOT NULL,
        created_at INTEGER NOT NULL, refreshed_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL, ip TEXT NOT NULL, browser_family TEXT NOT NULL);

CREATE TABLE reader_pairings (
        id_hash TEXT PRIMARY KEY, surface_id TEXT NOT NULL UNIQUE,
        workspace_id TEXT NOT NULL, created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL, ip TEXT NOT NULL, browser_family TEXT NOT NULL);

CREATE TABLE reader_sessions (
        id TEXT PRIMARY KEY, surface_id TEXT NOT NULL UNIQUE, workspace_id TEXT NOT NULL,
        created_at INTEGER NOT NULL, refreshed_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL, rotated_at INTEGER NOT NULL,
        current_secret_hash TEXT NOT NULL UNIQUE, previous_secret_hash TEXT,
        previous_until INTEGER, previous_confirmed INTEGER NOT NULL DEFAULT 0,
        ip TEXT NOT NULL, browser_family TEXT NOT NULL);

CREATE TABLE reader_session_secrets (
        id_hash TEXT PRIMARY KEY, session_id TEXT NOT NULL,
        surface_id TEXT NOT NULL, workspace_id TEXT NOT NULL);

CREATE TABLE reader_revocations (
        id_hash TEXT PRIMARY KEY, surface_id TEXT NOT NULL, workspace_id TEXT NOT NULL,
        revoked_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);

CREATE TABLE reader_tickets (
        id_hash TEXT PRIMARY KEY, session_id TEXT NOT NULL, surface_id TEXT NOT NULL,
        workspace_id TEXT NOT NULL, generation INTEGER NOT NULL,
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);

CREATE TABLE commands (
        surface_id TEXT NOT NULL, command_id TEXT NOT NULL, workspace_id TEXT NOT NULL,
        action TEXT NOT NULL, target_revision INTEGER NOT NULL, generation INTEGER NOT NULL,
        instance TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL CHECK (status IN
            ('pending','received','applied','failed','expired','unknown')),
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
        received_at INTEGER, result_at INTEGER, error TEXT NOT NULL DEFAULT '',
        PRIMARY KEY (surface_id, command_id));",
    )?;
    for table in [
        "reader_pairings",
        "reader_sessions",
        "reader_session_secrets",
        "reader_revocations",
        "reader_tickets",
        "commands",
    ] {
        db.execute_batch(&format!(
            "CREATE INDEX {table}_workspace ON {table} (workspace_id);"
        ))?;
        guard_workspace_update(db, table)?;
    }
    db.execute_batch(
        r"CREATE INDEX reader_pairing_expiry ON reader_pairing_requests (expires_at);

CREATE INDEX reader_pairing_ip ON reader_pairing_requests (ip, expires_at);

CREATE INDEX reader_session_secret_session ON reader_session_secrets (session_id);

CREATE INDEX reader_tickets_session ON reader_tickets (session_id);",
    )
}
