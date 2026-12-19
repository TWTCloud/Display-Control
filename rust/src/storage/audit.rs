// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use thiserror::Error;

use super::schema::LATEST;

const REQUIRED_COLUMNS: &[(&str, &[&str])] = &[
    ("workspaces", &["id"]),
    ("displays", &["id", "workspace_id"]),
    ("enrolment_tokens", &["id_hash", "workspace_id"]),
    ("users", &["id", "workspace_id"]),
];
const RELAY_COLUMNS: &[(&str, &[&str])] = &[
    ("relay_resources", &["id", "workspace_id", "owner_id"]),
    (
        "relay_assignments",
        &["workspace_id", "screen_id", "resource_key"],
    ),
];
const AUDITED_TABLES: [&str; 3] = ["displays", "enrolment_tokens", "users"];
const RELAY_CHECKS: [&str; 2] = [
    "SELECT 1 FROM relay_resources r
     LEFT JOIN displays d ON d.id=r.owner_id
     LEFT JOIN workspaces w ON w.id=r.workspace_id
     WHERE w.id IS NULL OR d.id IS NULL OR d.workspace_id IS NOT r.workspace_id
       OR d.transport IS NOT 'remote' LIMIT 1",
    "SELECT 1 FROM relay_assignments a
     LEFT JOIN relay_resources r ON r.id=a.resource_key
     LEFT JOIN displays d ON d.id=a.screen_id
     LEFT JOIN workspaces w ON w.id=a.workspace_id
     WHERE w.id IS NULL OR r.id IS NULL OR d.id IS NULL
       OR r.workspace_id IS NOT a.workspace_id OR d.workspace_id IS NOT a.workspace_id
       OR d.transport IS NOT 'remote' LIMIT 1",
];

#[derive(Debug, Error)]
#[error("audit_impossible")]
pub struct AuditError;

impl From<io::Error> for AuditError {
    fn from(_: io::Error) -> Self {
        Self
    }
}

impl From<rusqlite::Error> for AuditError {
    fn from(_: rusqlite::Error) -> Self {
        Self
    }
}

#[derive(Debug, Serialize)]
pub struct AuditReport {
    status: AuditStatus,
    tables: BTreeMap<&'static str, TableCounts>,
}

impl AuditReport {
    pub fn exit_code(&self) -> i32 {
        match self.status {
            AuditStatus::Healthy => 0,
            AuditStatus::Anomalies => 1,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum AuditStatus {
    Healthy,
    Anomalies,
}

#[derive(Debug, Serialize)]
struct TableCounts {
    rows: i64,
    null_workspace_id: i64,
}

/// Read the workspace counts and relay relationships of a frozen SQLite copy.
pub fn audit(path: &Path) -> Result<AuditReport, AuditError> {
    let path = checked_copy(path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(1))?;
    db.pragma_update(None, "query_only", true)?;
    let transaction = db.transaction()?;

    let version = super::version(&transaction)?;
    if !(2..=LATEST).contains(&version) {
        return Err(AuditError);
    }
    require_tables(&transaction, REQUIRED_COLUMNS)?;
    if version >= 8 {
        require_tables(&transaction, RELAY_COLUMNS)?;
    }

    let mut tables = BTreeMap::new();
    for name in AUDITED_TABLES {
        let sql = format!("SELECT COUNT(*), COALESCE(SUM(workspace_id IS NULL), 0) FROM {name}");
        let counts = transaction.query_row(&sql, [], |row| {
            Ok(TableCounts {
                rows: row.get(0)?,
                null_workspace_id: row.get(1)?,
            })
        })?;
        tables.insert(name, counts);
    }

    let relay_anomalies = version >= 8 && has_relay_anomalies(&transaction)?;
    let status = if relay_anomalies || tables.values().any(|counts| counts.null_workspace_id > 0) {
        AuditStatus::Anomalies
    } else {
        AuditStatus::Healthy
    };
    Ok(AuditReport { status, tables })
}

fn checked_copy(path: &Path) -> Result<PathBuf, AuditError> {
    let path = path.canonicalize()?;
    if !path.metadata()?.is_file() {
        return Err(AuditError);
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        match fs::symlink_metadata(sidecar_path(&path, suffix)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(AuditError),
        }
    }

    // Opening a WAL database in read-only mode can create sidecars.
    let mut header = [0; 20];
    fs::File::open(&path)?.read_exact(&mut header)?;
    if !header.starts_with(b"SQLite format 3\0") || header[18..20] != [1, 1] {
        return Err(AuditError);
    }
    Ok(path)
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

fn require_tables(db: &Connection, required_tables: &[(&str, &[&str])]) -> Result<(), AuditError> {
    let mut exists = db
        .prepare("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)")?;
    let mut columns = db.prepare("SELECT name FROM pragma_table_info(?1)")?;
    for &(name, required) in required_tables {
        if !exists.query_row([name], |row| row.get::<_, bool>(0))? {
            return Err(AuditError);
        }
        let present = columns
            .query_map([name], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        if required.iter().any(|column| !present.contains(*column)) {
            return Err(AuditError);
        }
    }
    Ok(())
}

fn has_relay_anomalies(db: &Connection) -> rusqlite::Result<bool> {
    for sql in RELAY_CHECKS {
        if db.query_row(sql, [], |_| Ok(())).optional()?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    fn fixture(path: &Path, version: i64) -> Connection {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE workspaces (id TEXT PRIMARY KEY);
             CREATE TABLE displays (id TEXT PRIMARY KEY, workspace_id TEXT);
             CREATE TABLE enrolment_tokens (id_hash TEXT PRIMARY KEY, workspace_id TEXT);
             CREATE TABLE users (id TEXT PRIMARY KEY, workspace_id TEXT);
             INSERT INTO workspaces VALUES ('fixture-workspace'), ('fixture-other');
             INSERT INTO displays VALUES ('fixture-screen', 'fixture-workspace');
             INSERT INTO enrolment_tokens VALUES ('fixture-enrolment', 'fixture-workspace');
             INSERT INTO users VALUES ('fixture-user', 'fixture-workspace');",
        )
        .unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        db
    }

    fn relay_fixture(path: &Path, version: i64) -> Connection {
        let db = fixture(path, version);
        db.execute_batch(
            "ALTER TABLE displays ADD COLUMN transport TEXT;
             UPDATE displays SET transport = 'remote';
             INSERT INTO displays VALUES ('fixture-consumer', 'fixture-workspace', 'remote');
             CREATE TABLE relay_resources (id TEXT, workspace_id TEXT, owner_id TEXT);
             INSERT INTO relay_resources VALUES ('fixture-resource', 'fixture-workspace', 'fixture-screen');
             CREATE TABLE relay_assignments (workspace_id TEXT, screen_id TEXT, resource_key TEXT);
             INSERT INTO relay_assignments VALUES ('fixture-workspace', 'fixture-consumer', 'fixture-resource');",
        )
        .unwrap();
        db
    }

    #[test]
    fn counts_null_workspaces_in_historical_copies_with_literal_filenames() {
        let directory = tempdir().unwrap();
        for version in 2..=7 {
            let path = directory
                .path()
                .join(format!("v{version} ?mode=rw&cache=shared#% café.sqlite3"));
            let db = fixture(&path, version);
            db.execute("UPDATE users SET workspace_id = NULL", [])
                .unwrap();
            drop(db);

            let original = fs::read(&path).unwrap();
            let report = audit(&path).unwrap();
            assert_eq!(report.exit_code(), 1);
            assert_eq!(
                serde_json::to_value(report).unwrap(),
                json!({
                    "status": "anomalies",
                    "tables": {
                        "displays": {"rows": 1, "null_workspace_id": 0},
                        "enrolment_tokens": {"rows": 1, "null_workspace_id": 0},
                        "users": {"rows": 1, "null_workspace_id": 1},
                    },
                })
            );
            assert_eq!(fs::read(path).unwrap(), original);
        }
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 6);
    }

    #[test]
    fn checks_relay_relationships_even_without_schema_triggers() {
        let directory = tempdir().unwrap();
        for (index, (mutation, exit_code)) in [
            ("", 0),
            ("UPDATE relay_resources SET owner_id = 'missing'", 1),
            (
                "UPDATE displays SET workspace_id = 'fixture-other' WHERE id = 'fixture-screen'",
                1,
            ),
            ("UPDATE relay_assignments SET resource_key = 'missing'", 1),
            (
                "UPDATE displays SET transport = 'lan' WHERE id = 'fixture-consumer'",
                1,
            ),
            ("DELETE FROM workspaces", 1),
        ]
        .into_iter()
        .enumerate()
        {
            let path = directory.path().join(format!("relay-{index}.sqlite3"));
            let db = relay_fixture(&path, LATEST);
            db.execute_batch(mutation).unwrap();
            drop(db);

            let original = fs::read(&path).unwrap();
            let report = audit(&path).unwrap();
            assert_eq!(report.exit_code(), exit_code);
            let expected_status = if exit_code == 0 {
                "healthy"
            } else {
                "anomalies"
            };
            assert_eq!(
                serde_json::to_value(report).unwrap(),
                json!({
                    "status": expected_status,
                    "tables": {
                        "displays": {"rows": 2, "null_workspace_id": 0},
                        "enrolment_tokens": {"rows": 1, "null_workspace_id": 0},
                        "users": {"rows": 1, "null_workspace_id": 0},
                    },
                })
            );
            assert_eq!(fs::read(path).unwrap(), original);
        }
    }

    #[test]
    fn refuses_unsupported_and_incomplete_schemas_including_views() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("copy.sqlite3");
        let db = fixture(&path, 7);
        drop(db);
        assert_eq!(audit(&path).unwrap().exit_code(), 0);

        for version in [0, 1, 8, LATEST, LATEST + 1] {
            let db = Connection::open(&path).unwrap();
            db.pragma_update(None, "user_version", version).unwrap();
            drop(db);
            assert_eq!(audit(&path).unwrap_err().to_string(), "audit_impossible");
        }

        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 7).unwrap();
        db.execute_batch(
            "DROP TABLE displays;
             CREATE VIEW displays AS SELECT 'fixture-screen' AS id, NULL AS workspace_id;",
        )
        .unwrap();
        drop(db);
        assert!(audit(&path).is_err());

        let db = Connection::open(&path).unwrap();
        db.execute_batch("DROP VIEW displays; CREATE TABLE displays (id TEXT PRIMARY KEY);")
            .unwrap();
        drop(db);
        assert!(audit(&path).is_err());
    }

    #[test]
    fn refuses_a_wal_header_without_creating_sidecars() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("copy.sqlite3");
        let db = fixture(&path, 7);
        let mode: String = db
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        drop(db);

        let original = fs::read(&path).unwrap();
        assert_eq!(original[18..20], [2, 2]);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
        assert!(audit(&path).is_err());
        assert_eq!(fs::read(path).unwrap(), original);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_dangling_sidecars_next_to_the_canonical_target() {
        use std::os::unix::fs::symlink;

        let directory = tempdir().unwrap();
        let target = directory.path().join("copy.sqlite3");
        drop(fixture(&target, 7));
        let alias = directory.path().join("alias.sqlite3");
        symlink(&target, &alias).unwrap();
        assert_eq!(audit(&alias).unwrap().exit_code(), 0);

        let missing = directory.path().join("missing");
        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar = sidecar_path(&target, suffix);
            symlink(&missing, &sidecar).unwrap();
            assert!(audit(&alias).is_err());
            assert_eq!(fs::read_link(&sidecar).unwrap(), missing);
            fs::remove_file(sidecar).unwrap();
        }
        assert_eq!(fs::read_link(alias).unwrap(), target);
    }
}
