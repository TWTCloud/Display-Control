// SPDX-License-Identifier: AGPL-3.0-only

//! Revoke credentials in a restored, offline database without initializing an instance.

use std::path::Path;

use rusqlite::{OpenFlags, Transaction, TransactionBehavior, params, types::Value};
use serde::Serialize;
use thiserror::Error;

use super::{DATABASE_NAME, backup, connect, schema, version};

const MAX_SAFE_INTEGER: i64 = (1_i64 << 53) - 1;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RestoreError {
    #[error("La version de la base ne correspond pas à cette version du contrôleur.")]
    IncompatibleSchema,
    #[error("Une génération ne peut pas être incrémentée sans dépasser la limite du protocole.")]
    DisplayGeneration,
    #[error("Une génération relais ne peut pas être incrémentée.")]
    RelayGeneration,
    #[error("La sauvegarde vérifiée a échoué ; la restauration n’a pas été invalidée.")]
    BackupFailed,
    #[error(
        "La base est absente, inaccessible ou incompatible ; aucune invalidation n’a été appliquée."
    )]
    Database,
}

impl From<rusqlite::Error> for RestoreError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Database
    }
}

#[derive(Debug, Serialize)]
pub struct RestoreReport {
    pub schema_version: i64,
    pub backup: String,
    pub invalidated: CredentialCounts,
    pub commands: CommandCounts,
    pub surfaces: usize,
    pub relay: RelayCounts,
}

#[derive(Debug, Serialize)]
pub struct CredentialCounts {
    pub auth_sessions: usize,
    pub auth_challenges: usize,
    pub api_tokens: usize,
    pub reader_sessions: usize,
    pub reader_session_secrets: usize,
    pub reader_tickets: usize,
    pub reader_pairings: usize,
    pub reader_pairing_requests: usize,
    pub email_tokens: usize,
    pub enrolment_tokens: usize,
    pub recovery_codes: usize,
}

#[derive(Debug, Serialize)]
pub struct CommandCounts {
    pub expired: usize,
    pub unknown: usize,
}

#[derive(Debug, Serialize)]
pub struct RelayCounts {
    pub resources: usize,
    pub assignments: usize,
}

/// Save the committed state, then invalidate credentials in one write transaction.
pub fn invalidate(directory: &Path, now: i64) -> Result<RestoreReport, RestoreError> {
    let path = directory.join(DATABASE_NAME);
    let mut db = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let schema_version = version(&tx)?;
    if !(8..=schema::LATEST).contains(&schema_version) {
        return Err(RestoreError::IncompatibleSchema);
    }
    if tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM displays WHERE typeof(generation)<>'integer' \
         OR generation<1 OR generation>=? LIMIT 1)",
        [MAX_SAFE_INTEGER],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(RestoreError::DisplayGeneration);
    }
    if tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM relay_resources WHERE typeof(generation)<>'integer' \
         OR generation<1 OR generation>=? LIMIT 1)",
        [MAX_SAFE_INTEGER],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(RestoreError::RelayGeneration);
    }

    // The writer holds the lock while a separate connection supplies the committed
    // snapshot. SQLite cannot back up the connection holding the write transaction.
    let backup_path = {
        let source = connect(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        backup::create(&source, &path, schema_version, now)
            .map_err(|_| RestoreError::BackupFailed)?
    };
    let backup = backup_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(RestoreError::BackupFailed)?
        .to_owned();

    schema::apply_restore_steps(&tx, schema_version, now)?;
    schema::renew_update_preference_epoch(&tx)?;

    let invalidated = CredentialCounts {
        auth_sessions: tx.execute("DELETE FROM auth_sessions", [])?,
        auth_challenges: tx.execute("DELETE FROM auth_challenges", [])?,
        api_tokens: tx.execute("DELETE FROM api_tokens", [])?,
        reader_sessions: tx.execute("DELETE FROM reader_sessions", [])?,
        reader_session_secrets: tx.execute("DELETE FROM reader_session_secrets", [])?,
        reader_tickets: tx.execute("DELETE FROM reader_tickets", [])?,
        reader_pairings: tx.execute("DELETE FROM reader_pairings", [])?,
        reader_pairing_requests: tx.execute("DELETE FROM reader_pairing_requests", [])?,
        email_tokens: tx.execute("DELETE FROM email_tokens", [])?,
        enrolment_tokens: tx.execute("DELETE FROM enrolment_tokens", [])?,
        recovery_codes: tx.execute("DELETE FROM recovery_codes", [])?,
    };
    let commands = CommandCounts {
        expired: tx.execute(
            "UPDATE commands SET status='expired',result_at=? WHERE status='pending'",
            [now],
        )?,
        unknown: tx.execute(
            "UPDATE commands SET status='unknown',result_at=? WHERE status='received'",
            [now],
        )?,
    };
    let surfaces = tx.execute(
        "UPDATE displays SET generation=generation+1,restore_pending=CASE \
         WHEN transport='web' OR (transport='remote' AND protocol_major=2) THEN 1 ELSE 0 END",
        [],
    )?;
    let relay = RelayCounts {
        resources: tx.execute(
            "UPDATE relay_resources SET enabled=0,generation=generation+1,updated_at=?",
            [now],
        )?,
        assignments: rotate_relay_nonces(&tx)?,
    };
    tx.commit()?;
    Ok(RestoreReport {
        schema_version: schema::LATEST,
        backup,
        invalidated,
        commands,
        surfaces,
        relay,
    })
}

fn rotate_relay_nonces(tx: &Transaction<'_>) -> Result<usize, RestoreError> {
    // Materialize the keys before changing the table, as with the Python cursor.
    let assignments = {
        let mut select =
            tx.prepare("SELECT workspace_id,screen_id,resource_key FROM relay_assignments")?;
        let rows = select.query_map([], |row| {
            Ok((
                row.get::<_, Value>(0)?,
                row.get::<_, Value>(1)?,
                row.get::<_, Value>(2)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut update = tx.prepare(
        "UPDATE relay_assignments SET nonce=? WHERE workspace_id=? AND screen_id=? AND resource_key=?",
    )?;
    for (workspace, screen, resource) in &assignments {
        let mut nonce = [0_u8; 32];
        getrandom::fill(&mut nonce).map_err(|_| RestoreError::Database)?;
        update.execute(params![nonce.as_slice(), workspace, screen, resource])?;
    }
    Ok(assignments.len())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

    use rusqlite::Connection;
    use serde_json::json;
    use tempfile::{TempDir, tempdir};

    use super::*;

    const NOW: i64 = 1_700_000_000;

    fn backup_name() -> String {
        format!(
            "controller.sqlite3.v{}-20231114T221320Z.bak",
            schema::LATEST
        )
    }

    fn fixture(wal: bool) -> (TempDir, PathBuf, Connection) {
        let temporary = tempdir().unwrap();
        let directory = temporary.path().join("instance ?mode=ro#écart");
        fs::create_dir(&directory).unwrap();
        let database = directory.join(DATABASE_NAME);
        schema::migrate(&database, NOW).unwrap();
        let db = connect(&database, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        if wal {
            let mode: String = db
                .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
                .unwrap();
            assert_eq!(mode, "wal");
            db.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        }
        db.execute_batch(
            "INSERT INTO workspaces (id,created_at,lan_access) VALUES ('fixture',1,0);
             INSERT INTO users (id,email,password_hash,created_at,workspace_id)
                 VALUES ('operator','operator@example.invalid','synthetic',1,'fixture');
             INSERT INTO workspace_plans (workspace_id,max_screens,source,updated_at)
                 VALUES ('fixture',4,'manual',1);
             INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                 state,workspace_id,transport,protocol_major,generation,restore_pending)
                 VALUES ('web','','','web','Web','ticket-web','paired','fixture','web',2,3,0),
                        ('v2','','','v2','Remote v2','ticket-v2','paired','fixture','remote',2,4,0),
                        ('v1','','','v1','Remote v1','ticket-v1','paired','fixture','remote',NULL,5,1),
                        ('lan','','','lan','LAN','ticket-lan','paired','fixture','lan',NULL,6,1);
             INSERT INTO auth_sessions VALUES ('session','operator',1,9999);
             INSERT INTO auth_challenges VALUES ('challenge','operator',9999,0);
             INSERT INTO api_tokens (id,user_id,name,secret_hash,created_at)
                 VALUES ('api','operator','Fixture','api-secret',1);
             INSERT INTO reader_sessions (id,surface_id,workspace_id,created_at,refreshed_at,
                 expires_at,rotated_at,current_secret_hash,ip,browser_family)
                 VALUES ('reader','web','fixture',1,1,9999,1,'reader-secret','192.0.2.1','Chrome');
             INSERT INTO reader_session_secrets VALUES ('reader-secret','reader','web','fixture');
             INSERT INTO reader_tickets VALUES ('ticket','reader','web','fixture',3,1,9999);
             INSERT INTO reader_pairings VALUES ('pairing','web','fixture',1,9999,'192.0.2.1','Chrome');
             INSERT INTO reader_pairing_requests VALUES
                 ('anonymous','code','nonce',9999,1,1,9999,'192.0.2.1','Chrome');
             INSERT INTO reader_revocations VALUES ('revoked','web','fixture',1,9999);
             INSERT INTO email_tokens (id_hash,purpose,email,user_id,expires_at)
                 VALUES ('mail','recovery','operator@example.invalid','operator',9999);
             INSERT INTO enrolment_tokens (id_hash,expires_at,workspace_id)
                 VALUES ('enrolment',9999,'fixture');
             INSERT INTO recovery_codes (user_id,code_hmac) VALUES ('operator','recovery-code');
             INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,
                 generation,status,created_at,expires_at)
                 VALUES ('web','pending','fixture','reload_content',1,3,'pending',1,9999),
                        ('web','received','fixture','reload_content',1,3,'received',1,9999),
                        ('web','applied','fixture','reload_content',1,3,'applied',1,9999);
             INSERT INTO relay_resources (id,workspace_id,owner_id,resource_id,definition,
                 announced_digest,approved_digest,enabled,host_label,created_at,updated_at)
                 VALUES ('relay','fixture','v2','dashboard','{}',hex(zeroblob(32)),hex(zeroblob(32)),
                         1,'abcdefghijklmnop',1,2);
             INSERT INTO relay_assignments VALUES ('fixture','v1','relay',zeroblob(32),1),
                                                  ('fixture','v2','relay',zeroblob(32),1);",
        )
        .unwrap();
        (temporary, directory, db)
    }

    fn integer(db: &Connection, sql: &str) -> i64 {
        db.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn backup_contains_committed_wal_before_credentials_are_revoked() {
        let (_temporary, directory, db) = fixture(true);
        assert!(
            fs::metadata(directory.join(format!("{DATABASE_NAME}-wal")))
                .unwrap()
                .len()
                > 32
        );
        let epoch = |db: &Connection| -> String {
            db.query_row("SELECT epoch FROM update_preference_epoch", [], |row| {
                row.get(0)
            })
            .unwrap()
        };
        db.execute(
            "UPDATE displays SET update_channel='test', update_channel_revision=7,
                    screen_token_hash='synthetic-preserved' WHERE id='v2'",
            [],
        )
        .unwrap();
        let original_epoch = epoch(&db);
        let report = invalidate(&directory, NOW).unwrap();
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            json!({
                "schema_version": schema::LATEST, "backup": backup_name(),
                "invalidated": {
                    "auth_sessions": 1, "auth_challenges": 1, "api_tokens": 1, "reader_sessions": 1,
                    "reader_session_secrets": 1, "reader_tickets": 1, "reader_pairings": 1,
                    "reader_pairing_requests": 1, "email_tokens": 1, "enrolment_tokens": 1,
                    "recovery_codes": 1
                },
                "commands": {"expired": 1, "unknown": 1}, "surfaces": 4,
                "relay": {"resources": 1, "assignments": 2}
            }),
        );
        let backup_path = directory.join(&report.backup);
        assert_eq!(
            fs::metadata(&backup_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let backup = connect(&backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_original_rows(&backup);
        assert_eq!(epoch(&backup), original_epoch);
        assert_ne!(epoch(&db), original_epoch);
        let preference_in = |db: &Connection| -> (String, i64, String) {
            db.query_row(
                "SELECT update_channel, update_channel_revision, screen_token_hash FROM displays WHERE id='v2'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).unwrap()
        };
        assert_eq!(
            preference_in(&db),
            ("test".into(), 7, "synthetic-preserved".into())
        );
        assert_eq!(preference_in(&db), preference_in(&backup));

        assert_eq!(integer(&db, "SELECT count(*) FROM auth_sessions"), 0);
        assert_eq!(integer(&db, "SELECT count(*) FROM reader_sessions"), 0);
        assert_eq!(integer(&db, "SELECT count(*) FROM reader_revocations"), 1);
        assert_eq!(integer(&db, "SELECT count(*) FROM users"), 1);
        assert_eq!(
            integer(
                &db,
                "SELECT max_screens FROM workspace_plans WHERE workspace_id='fixture'"
            ),
            4
        );
        for (id, generation, pending) in [("web", 4, 1), ("v2", 5, 1), ("v1", 6, 0), ("lan", 7, 0)]
        {
            let state: (i64, i64) = db
                .query_row(
                    "SELECT generation,restore_pending FROM displays WHERE id=?",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(state, (generation, pending), "{id}");
        }
        for (id, status, result_at) in [
            ("pending", "expired", Some(NOW)),
            ("received", "unknown", Some(NOW)),
            ("applied", "applied", None),
        ] {
            let state: (String, Option<i64>) = db
                .query_row(
                    "SELECT status,result_at FROM commands WHERE command_id=?",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(state, (status.to_owned(), result_at), "{id}");
        }
        let resource: (i64, i64, i64) = db
            .query_row(
                "SELECT enabled,generation,updated_at FROM relay_resources",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(resource, (0, 2, NOW));
        assert_eq!(
            integer(
                &db,
                "SELECT count(*) FROM relay_assignments WHERE nonce<>zeroblob(32) AND length(nonce)=32"
            ),
            2,
        );
    }

    fn assert_original_rows(db: &Connection) {
        assert_eq!(integer(db, "SELECT count(*) FROM auth_sessions"), 1);
        assert_eq!(integer(db, "SELECT count(*) FROM reader_sessions"), 1);
        assert_eq!(
            integer(db, "SELECT count(*) FROM commands WHERE status='pending'"),
            1
        );
        assert_eq!(
            integer(db, "SELECT generation FROM displays WHERE id='web'"),
            3
        );
        assert_eq!(integer(db, "SELECT enabled FROM relay_resources"), 1);
        assert_eq!(integer(db, "SELECT generation FROM relay_resources"), 1);
        assert_eq!(
            integer(
                db,
                "SELECT count(*) FROM relay_assignments WHERE nonce=zeroblob(32)"
            ),
            2
        );
    }

    #[test]
    fn late_sql_failure_rolls_back_changes_and_keeps_the_verified_backup() {
        let (_temporary, directory, db) = fixture(false);
        db.execute_batch(
            "CREATE TRIGGER reject_later_rotation BEFORE UPDATE OF nonce ON relay_assignments
             WHEN EXISTS(SELECT 1 FROM relay_assignments WHERE nonce<>zeroblob(32))
             BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;",
        )
        .unwrap();
        assert_eq!(
            invalidate(&directory, NOW).unwrap_err(),
            RestoreError::Database
        );
        assert_original_rows(&db);
        let backup = connect(
            &directory.join(backup_name()),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_original_rows(&backup);
    }

    #[test]
    fn backup_collision_does_not_overwrite_or_invalidate() {
        let (_temporary, directory, db) = fixture(false);
        let backup = directory.join(backup_name());
        fs::write(&backup, b"existing synthetic backup").unwrap();
        assert_eq!(
            invalidate(&directory, NOW).unwrap_err(),
            RestoreError::BackupFailed
        );
        assert_eq!(
            fs::read(&backup).unwrap().as_slice(),
            b"existing synthetic backup"
        );
        assert_original_rows(&db);
    }

    #[test]
    fn invalid_version_and_unincrementable_generations_are_refused_before_backup() {
        let (_temporary, directory, db) = fixture(false);
        db.pragma_update(None, "user_version", 7).unwrap();
        assert_eq!(
            invalidate(&directory, NOW).unwrap_err(),
            RestoreError::IncompatibleSchema
        );
        assert_eq!(version(&db).unwrap(), 7);
        db.pragma_update(None, "user_version", schema::LATEST)
            .unwrap();
        db.execute(
            "UPDATE displays SET generation=? WHERE id='lan'",
            [MAX_SAFE_INTEGER],
        )
        .unwrap();
        assert_eq!(
            invalidate(&directory, NOW).unwrap_err(),
            RestoreError::DisplayGeneration
        );
        db.execute("UPDATE displays SET generation=6 WHERE id='lan'", [])
            .unwrap();
        db.execute(
            "UPDATE relay_resources SET generation=?",
            [MAX_SAFE_INTEGER],
        )
        .unwrap();
        assert_eq!(
            invalidate(&directory, NOW).unwrap_err(),
            RestoreError::RelayGeneration
        );
        assert!(!directory.join(backup_name()).exists());
        assert_eq!(
            integer(&db, "SELECT generation FROM relay_resources"),
            MAX_SAFE_INTEGER
        );
        assert_eq!(integer(&db, "SELECT count(*) FROM auth_sessions"), 1);
    }

    #[test]
    fn missing_database_does_not_create_files_or_directories() {
        let directory = tempdir().unwrap();
        let missing = directory.path().join("missing instance");
        for path in [directory.path(), missing.as_path()] {
            assert_eq!(invalidate(path, NOW).unwrap_err(), RestoreError::Database);
        }
        assert!(fs::read_dir(directory.path()).unwrap().next().is_none());
    }
}
