// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{OpenOptions, remove_file};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use thiserror::Error;

use super::{connect, version};

#[derive(Debug, Error)]
pub enum BackupError {
    #[error("cannot write the copy taken before migrating: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot write the copy taken before migrating: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("cannot write the copy taken before migrating: invalid file name or time")]
    InvalidDestination,
    #[error("cannot write the copy taken before migrating: database busy")]
    Busy,
    #[error("the copy taken before migrating is not usable: {0}")]
    Invalid(&'static str),
}

pub(super) fn create(
    source: &Connection,
    path: &Path,
    schema_version: i64,
    now: i64,
) -> Result<PathBuf, BackupError> {
    let timestamp =
        DateTime::<Utc>::from_timestamp(now, 0).ok_or(BackupError::InvalidDestination)?;
    let stamp = timestamp.format("%Y%m%dT%H%M%SZ");
    let mut name = path
        .file_name()
        .ok_or(BackupError::InvalidDestination)?
        .to_os_string();
    name.push(format!(".v{schema_version}-{stamp}.bak"));
    let target = path.with_file_name(name);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&target)?;

    match copy_verified(source, &target, schema_version) {
        Ok(()) => Ok(target),
        Err(error) => {
            let _ = remove_file(&target);
            Err(error)
        }
    }
}

fn copy_verified(
    source: &Connection,
    target: &Path,
    schema_version: i64,
) -> Result<(), BackupError> {
    let mut copy = connect(target, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    {
        let backup = Backup::new(source, &mut copy)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !matches!(backup.step(-1)?, StepResult::Done) {
            if Instant::now() >= deadline {
                return Err(BackupError::Busy);
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    let integrity = copy
        .prepare("PRAGMA integrity_check")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if integrity != ["ok"] {
        return Err(BackupError::Invalid("integrity_check failed"));
    }
    if version(&copy)? != schema_version {
        return Err(BackupError::Invalid("schema version differs"));
    }
    if schema(&copy)? != schema(source)? {
        return Err(BackupError::Invalid("schema differs"));
    }
    Ok(())
}

type SchemaEntry = (String, String, Option<String>);

fn schema(connection: &Connection) -> rusqlite::Result<Vec<SchemaEntry>> {
    connection
        .prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn backup_is_private_and_never_replaces_an_existing_backup() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("controller ?#%.sqlite3");
        let source = connect(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )
        .unwrap();
        source
            .execute_batch("CREATE TABLE fixture (value TEXT); INSERT INTO fixture VALUES ('screen'); PRAGMA user_version=1;")
            .unwrap();

        let target = create(&source, &path, 1, 1_700_000_000).unwrap();
        assert_eq!(
            target.file_name().unwrap(),
            "controller ?#%.sqlite3.v1-20231114T221320Z.bak"
        );
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let original = fs::read(&target).unwrap();
        assert!(create(&source, &path, 1, 1_700_000_000).is_err());
        assert_eq!(fs::read(&target).unwrap(), original);

        let backup = connect(&target, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let value: String = backup
            .query_row("SELECT value FROM fixture", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "screen");
    }
}
