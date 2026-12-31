// SPDX-License-Identifier: AGPL-3.0-only

//! Each numbered migration commits its DDL and user_version in one transaction.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};
use thiserror::Error;
use uuid::Uuid;

use super::{
    account_sessions, api_tokens, backup, connect, entitlement_schema, reader_schema, relay_schema,
    restore_schema, schedules, version,
};

pub const LATEST: i64 = 14;

type Step = fn(&Connection, i64) -> rusqlite::Result<()>;

const STEPS: [Step; LATEST as usize] = [
    base,
    workspaces,
    workspace_plans,
    account_email,
    reader_schema::migrate,
    entitlement_schema::migrate,
    restore_schema::migrate,
    relay_schema::migrate,
    federation,
    display_update_channels,
    api_tokens::migrate,
    account_sessions::migrate,
    schedules::migrate,
    schedules::migrate_power,
];

#[derive(Debug, Error)]
pub enum SchemaError {
    #[error(
        "the database schema (version {current}) is newer than this release (version {latest}): run a newer release or restore the copy taken before its migration"
    )]
    Newer { current: i64, latest: i64 },
    #[error("invalid database schema version ({0})")]
    InvalidVersion(i64),
    #[error("another process migrated the database at the same time")]
    ConcurrentMigration,
    #[error("{0}")]
    Backup(String),
    #[error("could not create the controller database: {0}")]
    CreateDatabase(#[source] io::Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

/// Open or migrate the controller database and return the verified pre-migration copy, if taken.
pub fn migrate(path: &Path, now: i64) -> Result<Option<PathBuf>, SchemaError> {
    // Let SQLite initialize a private file. Existing databases retain their permissions.
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(SchemaError::CreateDatabase(error)),
    }
    let mut db = connect(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let current = version(&db)?;
    if current > LATEST {
        return Err(SchemaError::Newer {
            current,
            latest: LATEST,
        });
    }
    if current < 0 {
        return Err(SchemaError::InvalidVersion(current));
    }
    if current == LATEST {
        return Ok(None);
    }

    let existing: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master)", [], |row| {
        row.get(0)
    })?;
    let copy = if existing {
        Some(
            backup::create(&db, path, current, now)
                .map_err(|error| SchemaError::Backup(error.to_string()))?,
        )
    } else {
        None
    };

    apply_steps(&mut db, current, &STEPS, now)?;
    Ok(copy)
}

fn apply_steps(
    db: &mut Connection,
    current: i64,
    steps: &[Step],
    now: i64,
) -> Result<(), SchemaError> {
    for (index, step) in steps.iter().enumerate().skip(current as usize) {
        let previous = index as i64;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version(&tx)? != previous {
            return Err(SchemaError::ConcurrentMigration);
        }
        step(&tx, now)?;
        tx.pragma_update(None, "user_version", previous + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// Run pending steps under the writer lock held by offline restore.
pub(super) fn apply_restore_steps(
    tx: &Transaction<'_>,
    current: i64,
    now: i64,
) -> rusqlite::Result<()> {
    for (index, step) in STEPS.iter().enumerate().skip(current as usize) {
        step(tx, now)?;
        tx.pragma_update(None, "user_version", index as i64 + 1)?;
    }
    Ok(())
}

pub(super) fn add_display_columns(
    db: &Connection,
    columns_to_add: &[(&str, &str)],
) -> rusqlite::Result<()> {
    let columns = {
        let mut query = db.prepare("PRAGMA table_info(displays)")?;
        let rows = query.query_map([], |row| row.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<HashSet<_>>>()?
    };
    for &(name, definition) in columns_to_add {
        if !columns.contains(name) {
            db.execute_batch(&format!(
                "ALTER TABLE displays ADD COLUMN {name} {definition};"
            ))?;
        }
    }
    Ok(())
}

pub(super) fn guard_workspace_update(db: &Connection, table: &str) -> rusqlite::Result<()> {
    db.execute_batch(&format!(
        "CREATE TRIGGER {table}_workspace_update
            BEFORE UPDATE OF workspace_id ON {table}
            WHEN NEW.workspace_id IS NOT OLD.workspace_id
            BEGIN SELECT RAISE(ABORT, 'workspace_id never changes'); END;"
    ))
}

fn display_update_channels(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        "ALTER TABLE displays ADD COLUMN update_channel TEXT NOT NULL DEFAULT 'stable'
            CHECK(update_channel IN ('stable', 'test'));
         ALTER TABLE displays ADD COLUMN update_channel_revision INTEGER NOT NULL DEFAULT 0
            CHECK(typeof(update_channel_revision) = 'integer'
                AND update_channel_revision BETWEEN 0 AND 9007199254740991);
         CREATE TABLE update_preference_epoch (
            singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
            epoch TEXT NOT NULL CHECK(length(epoch) = 36)
         );",
    )?;
    db.execute(
        "INSERT INTO update_preference_epoch (singleton, epoch) VALUES (1, ?)",
        [uuid::Uuid::new_v4().to_string()],
    )?;
    Ok(())
}

pub(super) fn renew_update_preference_epoch(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE update_preference_epoch SET epoch = ? WHERE singleton = 1",
        [uuid::Uuid::new_v4().to_string()],
    )?;
    Ok(())
}

fn base(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        r"CREATE TABLE IF NOT EXISTS displays (
        id TEXT PRIMARY KEY, agent_url TEXT NOT NULL, agent_fingerprint TEXT NOT NULL,
        display_id TEXT NOT NULL, label TEXT NOT NULL, ticket TEXT NOT NULL UNIQUE,
        token BLOB, state TEXT NOT NULL, url TEXT NOT NULL DEFAULT '',
        power TEXT NOT NULL DEFAULT 'on', revision INTEGER NOT NULL DEFAULT 0,
        last_error TEXT NOT NULL DEFAULT '', success_views INTEGER NOT NULL DEFAULT 0);

CREATE TABLE IF NOT EXISTS users (
        id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL,
        totp_secret BLOB, totp_last_step INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL);

CREATE TABLE IF NOT EXISTS auth_sessions (
        id_hash TEXT PRIMARY KEY, account TEXT NOT NULL,
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);

CREATE TABLE IF NOT EXISTS auth_challenges (
        id_hash TEXT PRIMARY KEY, account TEXT NOT NULL, expires_at INTEGER NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0);",
    )?;

    // Both released layouts are version zero. Existing LAN displays retain their default.
    add_display_columns(
        db,
        &[
            ("transport", "TEXT NOT NULL DEFAULT 'lan'"),
            ("screen_token_hash", "TEXT"),
            ("agent_id", "TEXT"),
            ("last_seen", "INTEGER"),
        ],
    )?;
    db.execute_batch(
        r"CREATE TABLE IF NOT EXISTS enrolment_tokens (
        id_hash TEXT PRIMARY KEY, expires_at INTEGER NOT NULL, used_at INTEGER);",
    )
}

fn workspaces(db: &Connection, now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        r"CREATE TABLE workspaces (
        id TEXT PRIMARY KEY, created_at INTEGER NOT NULL,
        lan_access INTEGER NOT NULL DEFAULT 0);",
    )?;
    let origin = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO workspaces (id, created_at, lan_access) VALUES (?, ?, 1)",
        params![origin, now],
    )?;

    for table in ["displays", "enrolment_tokens", "users"] {
        db.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN workspace_id TEXT REFERENCES workspaces(id);"
        ))?;
        db.execute(
            &format!("UPDATE {table} SET workspace_id = ?"),
            [origin.as_str()],
        )?;
        db.execute_batch(&format!(
            "CREATE TRIGGER {table}_workspace_insert BEFORE INSERT ON {table}
            WHEN NEW.workspace_id IS NULL
            BEGIN SELECT RAISE(ABORT, 'workspace_id is required'); END;"
        ))?;
        guard_workspace_update(db, table)?;
    }

    // Existing accounts were managed through the operator's configuration.
    db.execute_batch(
        r"ALTER TABLE users ADD COLUMN config_managed INTEGER NOT NULL DEFAULT 0;

UPDATE users SET config_managed = 1;

CREATE INDEX displays_workspace ON displays (workspace_id);

CREATE UNIQUE INDEX users_workspace ON users (workspace_id);",
    )
}

fn workspace_plans(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        r"CREATE TABLE workspace_plans (
        workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id),
        max_screens INTEGER CHECK (max_screens IS NULL OR
            (typeof(max_screens) = 'integer' AND max_screens >= 0)),
        source TEXT NOT NULL DEFAULT '' CHECK (length(source) <= 64),
        updated_at INTEGER NOT NULL);",
    )
}

fn account_email(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        r"CREATE TABLE email_tokens (
        id_hash TEXT PRIMARY KEY, purpose TEXT NOT NULL CHECK(purpose IN ('signup', 'recovery')),
        email TEXT NOT NULL, password_hash TEXT, user_id TEXT,
        expires_at INTEGER NOT NULL, used_at INTEGER);

CREATE INDEX email_tokens_email ON email_tokens(email, purpose);

CREATE TABLE recovery_codes (
        user_id TEXT NOT NULL REFERENCES users(id), code_hmac TEXT NOT NULL,
        used_at INTEGER, PRIMARY KEY(user_id, code_hmac));",
    )
}

fn federation(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE user_identities (
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            issuer TEXT NOT NULL, subject TEXT NOT NULL, created_at INTEGER NOT NULL,
            PRIMARY KEY (issuer, subject)
        );
        CREATE INDEX user_identities_user ON user_identities(user_id);
        CREATE TABLE auth_external_sessions (
            id_hash TEXT PRIMARY KEY NOT NULL REFERENCES auth_sessions(id_hash) ON DELETE CASCADE,
            provider TEXT NOT NULL, issuer TEXT NOT NULL, subject TEXT NOT NULL,
            confirmed_at INTEGER
        );
        CREATE TRIGGER user_identities_on_delete AFTER DELETE ON users
        BEGIN DELETE FROM user_identities WHERE user_id = OLD.id; END;
        CREATE TRIGGER auth_external_sessions_on_delete AFTER DELETE ON auth_sessions
        BEGIN DELETE FROM auth_external_sessions WHERE id_hash = OLD.id_hash; END;",
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use rusqlite::types::FromSql;
    use tempfile::tempdir;

    use super::*;

    const NOW: i64 = 86_400;

    fn open(path: &Path) -> Connection {
        connect(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )
        .unwrap()
    }

    fn scalar<T: FromSql>(db: &Connection, sql: &str) -> T {
        db.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn new_database_gets_one_origin_and_reopening_is_a_no_op() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("controller.sqlite3");

        assert_eq!(migrate(&path, NOW).unwrap(), None);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let db = open(&path);
        assert_eq!(version(&db).unwrap(), LATEST);
        assert_eq!(scalar::<i64>(&db, "SELECT count(*) FROM workspaces"), 1);
        assert_eq!(scalar::<i64>(&db, "SELECT lan_access FROM workspaces"), 1);
        assert_eq!(scalar::<i64>(&db, "SELECT created_at FROM workspaces"), NOW);
        drop(db);

        let before = fs::read(&path).unwrap();
        assert_eq!(migrate(&path, NOW + 1).unwrap(), None);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn both_version_zero_layouts_keep_their_rows_and_a_private_original() {
        for has_remote in [false, true] {
            let directory = tempdir().unwrap();
            let path = directory.path().join("controller.sqlite3");
            let db = open(&path);
            db.execute_batch(include_str!("schema_v0_lan.sql")).unwrap();
            db.execute_batch(
                r"INSERT INTO displays
                    (id,agent_url,agent_fingerprint,display_id,label,ticket,token,state,url,power,revision)
                    VALUES ('lan','https://192.0.2.11:8781','','VGA-1','Salon','ticket-lan',
                        X'7365616c6564','paired','https://example.test/','off',3);
                INSERT INTO users (id,email,password_hash,created_at)
                    VALUES ('user','owner@example.test','synthetic',1);
                INSERT INTO auth_sessions VALUES ('session','user',1,999);",
            )
            .unwrap();
            if has_remote {
                db.execute_batch(
                    r"ALTER TABLE displays ADD COLUMN transport TEXT NOT NULL DEFAULT 'lan';
                    ALTER TABLE displays ADD COLUMN screen_token_hash TEXT;
                    ALTER TABLE displays ADD COLUMN agent_id TEXT;
                    ALTER TABLE displays ADD COLUMN last_seen INTEGER;
                    CREATE TABLE enrolment_tokens (
                        id_hash TEXT PRIMARY KEY, expires_at INTEGER NOT NULL, used_at INTEGER);
                    INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                        state,transport,screen_token_hash,agent_id,last_seen)
                        VALUES ('remote','','','HDMI-1','Cuisine','ticket-remote','paired',
                            'remote','synthetic-hash','agent',5);
                    INSERT INTO enrolment_tokens VALUES ('enrolment',999,NULL);",
                )
                .unwrap();
            }
            drop(db);

            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
            let backup_path = migrate(&path, NOW).unwrap().unwrap();
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o640
            );
            assert_eq!(
                backup_path.file_name().unwrap(),
                "controller.sqlite3.v0-19700102T000000Z.bak"
            );
            let mode = fs::metadata(&backup_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let original = connect(&backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            assert_eq!(version(&original).unwrap(), 0);
            assert_eq!(
                scalar::<i64>(
                    &original,
                    "SELECT count(*) FROM pragma_table_info('displays') WHERE name='workspace_id'",
                ),
                0
            );

            let db = open(&path);
            assert_eq!(version(&db).unwrap(), LATEST);
            assert_eq!(
                scalar::<i64>(
                    &db,
                    "SELECT count(*) FROM displays WHERE id='lan' AND label='Salon'
                        AND url='https://example.test/' AND power='off'
                        AND token=X'7365616c6564' AND transport='lan' AND revision=3
                        AND generation=1 AND restore_pending=0
                        AND workspace_id=(SELECT id FROM workspaces WHERE lan_access=1)",
                ),
                1
            );
            assert_eq!(
                scalar::<i64>(
                    &db,
                    "SELECT count(*) FROM users WHERE id='user' AND config_managed=1
                        AND email='owner@example.test' AND password_hash='synthetic'
                        AND workspace_id=(SELECT id FROM workspaces WHERE lan_access=1)",
                ),
                1
            );
            assert_eq!(
                scalar::<String>(&db, "SELECT account FROM auth_sessions"),
                "user"
            );
            assert_eq!(
                scalar::<i64>(
                    &db,
                    "SELECT count(*) FROM displays WHERE id='remote' AND transport='remote'
                        AND screen_token_hash='synthetic-hash' AND agent_id='agent' AND last_seen=5
                        AND workspace_id=(SELECT id FROM workspaces WHERE lan_access=1)",
                ),
                i64::from(has_remote)
            );
            assert_eq!(
                scalar::<i64>(
                    &db,
                    "SELECT count(*) FROM enrolment_tokens WHERE id_hash='enrolment'
                        AND workspace_id=(SELECT id FROM workspaces WHERE lan_access=1)",
                ),
                i64::from(has_remote)
            );
            assert!(
                db.execute("UPDATE displays SET workspace_id = NULL WHERE id='lan'", [])
                    .is_err()
            );
        }
    }

    #[test]
    fn failed_relay_step_rolls_back_ddl_and_retries_from_version_seven() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("controller.sqlite3");
        let mut db = open(&path);
        apply_steps(&mut db, 0, &STEPS[..7], NOW).unwrap();
        db.execute_batch(
            "CREATE TABLE relay_assignments (stub TEXT);
             INSERT INTO auth_sessions VALUES ('session','user',1,999);",
        )
        .unwrap();
        drop(db);

        assert!(matches!(migrate(&path, NOW), Err(SchemaError::Sqlite(_))));
        let db = open(&path);
        assert_eq!(version(&db).unwrap(), 7);
        assert_eq!(
            scalar::<i64>(
                &db,
                "SELECT count(*) FROM sqlite_master WHERE name='relay_resources'",
            ),
            0
        );
        assert_eq!(scalar::<i64>(&db, "SELECT count(*) FROM auth_sessions"), 1);
        db.execute_batch("DROP TABLE relay_assignments;").unwrap();
        drop(db);

        let backup_path = migrate(&path, NOW + 1).unwrap().unwrap();
        let original = connect(&backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(version(&original).unwrap(), 7);
        let db = open(&path);
        assert_eq!(version(&db).unwrap(), LATEST);
        assert_eq!(
            scalar::<i64>(&db, "SELECT count(*) FROM relay_resources"),
            0
        );
        assert_eq!(
            scalar::<i64>(&db, "SELECT count(*) FROM relay_assignments"),
            0
        );
        assert_eq!(scalar::<i64>(&db, "SELECT count(*) FROM auth_sessions"), 1);
    }

    #[test]
    fn existing_display_defaults_to_stable_without_changing_its_revision() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("controller.sqlite3");
        let mut db = open(&path);
        apply_steps(&mut db, 0, &STEPS[..9], NOW).unwrap();
        db.execute_batch(
            "INSERT INTO displays
                (id,agent_url,agent_fingerprint,display_id,label,ticket,state,revision,workspace_id)
             SELECT 'fixture','','','HDMI-1','Display','fixture-ticket','paired',7,id
             FROM workspaces WHERE lan_access=1;",
        )
        .unwrap();
        drop(db);

        assert!(migrate(&path, NOW).unwrap().is_some());
        let db = open(&path);
        assert_eq!(version(&db).unwrap(), LATEST);
        assert_eq!(
            scalar::<String>(
                &db,
                "SELECT update_channel FROM displays WHERE id='fixture'"
            ),
            "stable",
        );
        assert_eq!(
            scalar::<i64>(
                &db,
                "SELECT update_channel_revision FROM displays WHERE id='fixture'"
            ),
            0,
        );
        assert_eq!(
            scalar::<i64>(&db, "SELECT revision FROM displays WHERE id='fixture'"),
            7,
        );
        assert!(
            db.execute(
                "UPDATE displays SET update_channel='unknown' WHERE id='fixture'",
                []
            )
            .is_err(),
        );
    }

    #[test]
    fn existing_displays_keep_their_page_and_start_without_a_schedule() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("controller.sqlite3");
        let mut db = open(&path);
        apply_steps(&mut db, 0, &STEPS[..12], NOW).unwrap();
        db.execute_batch(
            "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,state,
                url,power,revision,workspace_id)
             SELECT 'fixture','','','HDMI-1','Display','fixture-ticket','paired',
                'https://menu.example.test/','off',7,id FROM workspaces WHERE lan_access=1;",
        )
        .unwrap();
        drop(db);

        let copy = migrate(&path, NOW).unwrap().unwrap();
        assert_eq!(version(&open(&copy)).unwrap(), 12);
        let db = open(&path);
        assert_eq!(version(&db).unwrap(), LATEST);
        assert_eq!(
            scalar::<i64>(
                &db,
                "SELECT count(*) FROM displays WHERE id='fixture' AND power='off' AND revision=7
                    AND url='https://menu.example.test/'",
            ),
            1
        );
        for table in ["saved_pages", "schedule_slots", "display_programs"] {
            let rows: i64 = scalar(&db, &format!("SELECT count(*) FROM {table}"));
            assert_eq!(rows, 0, "{table}");
        }
        assert_eq!(
            scalar::<Option<String>>(&db, "SELECT timezone FROM workspaces"),
            None
        );
    }

    #[test]
    fn a_schedule_never_mixes_two_workspaces_and_keeps_the_pages_it_uses() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("controller.sqlite3");
        migrate(&path, NOW).unwrap();
        let db = open(&path);
        db.execute_batch(
            "INSERT INTO workspaces (id, created_at) VALUES ('here', 1), ('elsewhere', 1);
             INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,state,
                workspace_id,transport)
             VALUES ('hall','','','hall','Hall','hall','paired','here','remote'),
                ('shop','','','shop','Shop','shop','paired','elsewhere','remote');
             INSERT INTO saved_pages VALUES
                ('lunch','here','Lunch','https://a.test/','sage'),
                ('other','elsewhere','Other','https://b.test/','sage');
             INSERT INTO schedule_slots VALUES
                ('slot','here','hall',1,'2027-01-01',NULL,1,2,'page');
             INSERT INTO schedule_slot_pages VALUES ('slot',0,'lunch',NULL);
             INSERT INTO display_programs (display_id,workspace_id,usual_page_id)
                VALUES ('hall','here','lunch');",
        )
        .unwrap();
        for refused in [
            "INSERT INTO schedule_slots VALUES ('s','here','shop',1,'2027-01-01',NULL,1,2,'page')",
            "INSERT INTO schedule_refreshes VALUES ('r','here','shop',1,'2027-01-01',NULL,1)",
            "INSERT INTO display_programs (display_id,workspace_id) VALUES ('shop','here')",
            "INSERT INTO display_programs (display_id,workspace_id,usual_page_id)
                VALUES ('shop','elsewhere','lunch')",
            "UPDATE display_programs SET usual_page_id='other'",
            "INSERT INTO schedule_slot_pages VALUES ('slot',1,'other',NULL)",
            "UPDATE schedule_slot_pages SET page_id='other'",
            "UPDATE schedule_slots SET display_id='shop'",
            "DELETE FROM saved_pages WHERE id='lunch'",
        ] {
            assert!(db.execute(refused, []).is_err(), "{refused}");
        }
        db.execute_batch(
            "UPDATE display_programs SET usual_page_id=NULL;
             DELETE FROM schedule_slots;
             DELETE FROM saved_pages WHERE id='lunch';",
        )
        .unwrap();
    }

    #[test]
    fn existing_backup_blocks_migration_and_is_not_replaced() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("controller.sqlite3");
        let db = open(&path);
        db.execute_batch(include_str!("schema_v0_lan.sql")).unwrap();
        drop(db);
        let before = fs::read(&path).unwrap();
        let occupied = directory
            .path()
            .join("controller.sqlite3.v0-19700102T000000Z.bak");
        fs::write(&occupied, b"existing copy").unwrap();

        assert!(matches!(migrate(&path, NOW), Err(SchemaError::Backup(_))));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read(occupied).unwrap().as_slice(), b"existing copy");
    }

    #[test]
    fn stale_version_is_refused_after_acquiring_the_write_lock() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("controller.sqlite3");
        let mut db = open(&path);
        apply_steps(&mut db, 0, &STEPS[..1], NOW).unwrap();

        let stale = apply_steps(&mut db, 0, &STEPS, NOW);
        assert!(matches!(stale, Err(SchemaError::ConcurrentMigration)));
        assert_eq!(version(&db).unwrap(), 1);
        assert_eq!(
            scalar::<i64>(
                &db,
                "SELECT count(*) FROM sqlite_master WHERE name='workspaces'",
            ),
            0
        );
    }

    #[test]
    fn future_schema_is_refused_without_writing_a_copy() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("controller.sqlite3");
        let db = open(&path);
        db.execute_batch("CREATE TABLE sentinel (value INTEGER);")
            .unwrap();
        db.pragma_update(None, "user_version", LATEST + 1).unwrap();
        drop(db);

        let before = fs::read(&path).unwrap();
        let error = migrate(&path, NOW).unwrap_err();
        assert!(matches!(
            error,
            SchemaError::Newer { current, latest }
                if current == LATEST + 1 && latest == LATEST
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
