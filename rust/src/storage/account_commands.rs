// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use thiserror::Error;
use uuid::Uuid;

use crate::auth::password::hash_password;

use super::accounts::{normalize_email, password_problem, valid_email};
use super::{DATABASE_NAME, api_tokens, connect, schema, version};

const READER_REVOCATION_SECONDS: i64 = 30 * 86_400;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AccountCommandError {
    #[error("La base du contrôleur est absente, inaccessible ou incompatible avec cette version.")]
    Database,
    #[error("Adresse e-mail invalide.")]
    InvalidEmail,
    #[error("{0}")]
    InvalidPassword(&'static str),
    #[error("Le mot de passe n'a pas pu être réinitialisé.")]
    PasswordHash,
    #[error(
        "Ce compte est géré par la configuration ; modifiez le mot de passe dans sa configuration."
    )]
    ManagedPassword,
    #[error("Ce compte est géré par la configuration ; retirez-le de sa configuration.")]
    ManagedDeletion,
    #[error("La suppression exige une transaction déjà ouverte.")]
    TransactionRequired,
    #[error("Identifiant ou date de suppression invalide.")]
    InvalidDeletion,
}

impl From<rusqlite::Error> for AccountCommandError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Database
    }
}

pub type DisplaySnapshot = BTreeMap<String, Value>;

#[derive(Default)]
pub struct DeletionResult {
    pub deleted: bool,
    pub workspace_id: Option<String>,
    pub displays: Vec<DisplaySnapshot>,
    pub replacement_origin_id: Option<String>,
}

/// Replace a local password and retire the account's pending and active logins.
pub fn reset_password(
    directory: &Path,
    email: &str,
    password: &str,
) -> Result<bool, AccountCommandError> {
    let email = checked_email(email)?;
    if let Some(problem) = password_problem(password, password) {
        return Err(AccountCommandError::InvalidPassword(problem));
    }
    // Password derivation finishes before acquiring SQLite's writer lock.
    let hashed = hash_password(password).map_err(|_| AccountCommandError::PasswordHash)?;
    let mut db = open_existing(&directory.join(DATABASE_NAME))?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_current_schema(&tx)?;
    let user = tx
        .query_row(
            "SELECT id, config_managed FROM users WHERE email = ?",
            [&email],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()?;
    let Some((account, managed)) = user else {
        return Ok(false);
    };
    if managed {
        return Err(AccountCommandError::ManagedPassword);
    }

    tx.execute(
        "UPDATE users SET password_hash = ? WHERE id = ?",
        params![hashed, account],
    )?;
    tx.execute("DELETE FROM auth_sessions WHERE account = ?", [&account])?;
    tx.execute("DELETE FROM auth_challenges WHERE account = ?", [&account])?;
    api_tokens::revoke_all(&tx, &account)?;
    tx.execute(
        "DELETE FROM email_tokens WHERE user_id = ? AND purpose = ?",
        params![account, "recovery"],
    )?;
    tx.commit()?;
    Ok(true)
}

/// Perform the local operator's TOTP reset on an existing account.
pub fn reset_totp(directory: &Path, email: &str) -> Result<bool, AccountCommandError> {
    let path = directory.join(DATABASE_NAME);
    if !path
        .try_exists()
        .map_err(|_| AccountCommandError::Database)?
    {
        return Ok(false);
    }
    let db = open_existing(&path)?;
    let changed = db.execute(
        "UPDATE users SET totp_secret=NULL, totp_last_step=0 WHERE email=?",
        [normalize_email(email)],
    )?;
    Ok(changed == 1)
}

/// Delete a resolved account inside the caller's transaction.
///
/// The returned screen snapshots can be used to close connections after commit.
pub fn delete_account_rows(
    db: &Connection,
    user_id: &str,
    now: i64,
) -> Result<DeletionResult, AccountCommandError> {
    if db.is_autocommit() {
        return Err(AccountCommandError::TransactionRequired);
    }
    if user_id.is_empty() || !(0..=i64::MAX - READER_REVOCATION_SECONDS).contains(&now) {
        return Err(AccountCommandError::InvalidDeletion);
    }
    require_current_schema(db)?;
    let user = db
        .query_row(
            "SELECT email, workspace_id, config_managed FROM users WHERE id = ?",
            [user_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((email, workspace_id, managed)) = user else {
        return Ok(DeletionResult::default());
    };
    if managed {
        return Err(AccountCommandError::ManagedDeletion);
    }
    let origin = db
        .query_row(
            "SELECT lan_access FROM workspaces WHERE id = ?",
            [&workspace_id],
            |row| row.get::<_, bool>(0),
        )
        .optional()?
        .ok_or(AccountCommandError::Database)?;
    let displays = display_snapshots(db, &workspace_id)?;

    // A caller can handle a failure and still commit its earlier writes.
    db.execute_batch("SAVEPOINT account_delete")?;
    let mutation = delete_owned_rows(db, user_id, &email, &workspace_id, origin, now).and_then(
        |replacement_origin_id| {
            db.execute_batch("RELEASE SAVEPOINT account_delete")?;
            Ok(replacement_origin_id)
        },
    );
    if mutation.is_err() {
        db.execute_batch("ROLLBACK TO SAVEPOINT account_delete; RELEASE SAVEPOINT account_delete")?;
    }
    let replacement_origin_id = mutation?;
    Ok(DeletionResult {
        deleted: true,
        workspace_id: Some(workspace_id),
        displays,
        replacement_origin_id,
    })
}

/// Delete an account by e-mail in a new transaction on the existing database.
pub fn delete_account(
    directory: &Path,
    email: &str,
    now: i64,
) -> Result<bool, AccountCommandError> {
    let email = checked_email(email)?;
    let mut db = open_existing(&directory.join(DATABASE_NAME))?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_current_schema(&tx)?;
    let user = tx
        .query_row("SELECT id FROM users WHERE email = ?", [&email], |row| {
            row.get::<_, String>(0)
        })
        .optional()?;
    let Some(user_id) = user else {
        return Ok(false);
    };
    let result = delete_account_rows(&tx, &user_id, now)?;
    tx.commit()?;
    Ok(result.deleted)
}

fn checked_email(email: &str) -> Result<String, AccountCommandError> {
    let email = normalize_email(email);
    if !valid_email(&email) {
        return Err(AccountCommandError::InvalidEmail);
    }
    Ok(email)
}

fn open_existing(path: &Path) -> rusqlite::Result<Connection> {
    connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
}

fn require_current_schema(db: &Connection) -> Result<(), AccountCommandError> {
    if version(db)? != schema::LATEST {
        return Err(AccountCommandError::Database);
    }
    Ok(())
}

fn display_snapshots(
    db: &Connection,
    workspace_id: &str,
) -> rusqlite::Result<Vec<DisplaySnapshot>> {
    let mut query = db.prepare("SELECT * FROM displays WHERE workspace_id = ? ORDER BY id")?;
    let columns: Vec<String> = query.column_names().map(str::to_owned).collect();
    let snapshots = query.query_map([workspace_id], |row| {
        columns
            .iter()
            .enumerate()
            .map(|(index, column)| Ok((column.clone(), row.get::<_, Value>(index)?)))
            .collect::<rusqlite::Result<DisplaySnapshot>>()
    })?;
    snapshots.collect()
}

fn revoke_reader_secrets(db: &Connection, workspace_id: &str, now: i64) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM reader_revocations WHERE workspace_id = ? AND expires_at <= ?",
        params![workspace_id, now],
    )?;
    let secrets = {
        let mut query = db.prepare(
            "SELECT id_hash, surface_id FROM reader_session_secrets WHERE workspace_id = ?",
        )?;
        let rows = query.query_map([workspace_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let expires_at = now + READER_REVOCATION_SECONDS;
    for (secret_hash, surface_id) in secrets {
        db.execute(
            "INSERT OR IGNORE INTO reader_revocations
             (id_hash,surface_id,workspace_id,revoked_at,expires_at) VALUES (?,?,?,?,?)",
            params![secret_hash, surface_id, workspace_id, now, expires_at],
        )?;
        // A pre-existing same-hash tombstone can belong to another workspace.
        db.execute(
            "UPDATE reader_revocations SET revoked_at = ?, expires_at = ?
             WHERE id_hash = ? AND surface_id = ? AND workspace_id = ?",
            params![now, expires_at, secret_hash, surface_id, workspace_id],
        )?;
    }
    Ok(())
}

fn delete_owned_rows(
    db: &Connection,
    user_id: &str,
    email: &str,
    workspace_id: &str,
    origin: bool,
    now: i64,
) -> rusqlite::Result<Option<String>> {
    revoke_reader_secrets(db, workspace_id, now)?;
    for sql in [
        "DELETE FROM reader_pairings WHERE workspace_id = ?",
        "DELETE FROM reader_tickets WHERE workspace_id = ?",
        "DELETE FROM reader_session_secrets WHERE workspace_id = ?",
        "DELETE FROM reader_sessions WHERE workspace_id = ?",
        "DELETE FROM commands WHERE workspace_id = ?",
        "DELETE FROM enrolment_tokens WHERE workspace_id = ?",
        "DELETE FROM workspace_plans WHERE workspace_id = ?",
        "DELETE FROM relay_assignments WHERE workspace_id = ?",
        "DELETE FROM relay_resources WHERE workspace_id = ?",
        "DELETE FROM displays WHERE workspace_id = ?",
    ] {
        db.execute(sql, [workspace_id])?;
    }
    db.execute("DELETE FROM auth_sessions WHERE account = ?", [user_id])?;
    db.execute("DELETE FROM auth_challenges WHERE account = ?", [user_id])?;
    db.execute("DELETE FROM recovery_codes WHERE user_id = ?", [user_id])?;
    db.execute(
        "DELETE FROM email_tokens WHERE user_id = ? OR email = ?",
        params![user_id, email],
    )?;
    db.execute(
        "DELETE FROM users WHERE id = ? AND workspace_id = ?",
        params![user_id, workspace_id],
    )?;
    db.execute("DELETE FROM workspaces WHERE id = ?", [workspace_id])?;

    if origin {
        let replacement = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO workspaces (id, created_at, lan_access) VALUES (?, ?, 1)",
            params![replacement, now],
        )?;
        Ok(Some(replacement))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::{TempDir, tempdir};

    use crate::auth::password::verify_password;

    use super::*;

    const NOW: i64 = 2_000_000_000;
    const OLD_HASH: &str = "synthetic-old-hash";
    const NEW_PASSWORD: &str = "synthetic-replacement-password";
    const EMAIL_A: &str = "account-a@example.test";
    const EMAIL_B: &str = "account-b@example.test";
    const WORKSPACE_B: &str = "fixture-workspace-b";

    struct Fixture {
        directory: TempDir,
        path: std::path::PathBuf,
        origin: String,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempdir().unwrap();
            let path = directory.path().join(DATABASE_NAME);
            schema::migrate(&path, NOW).unwrap();
            let db = open_existing(&path).unwrap();
            let origin: String = db
                .query_row(
                    "SELECT id FROM workspaces WHERE lan_access = 1",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            db.execute(
                "INSERT INTO workspaces (id,created_at,lan_access) VALUES (?,1,0)",
                [WORKSPACE_B],
            )
            .unwrap();
            for (id, email, workspace) in [
                ("account-a", EMAIL_A, origin.as_str()),
                ("account-b", EMAIL_B, WORKSPACE_B),
            ] {
                db.execute(
                    "INSERT INTO users (id,email,password_hash,totp_secret,totp_last_step,created_at,workspace_id)
                     VALUES (?,?,?,X'ABCD',77,1,?)",
                    params![id, email, OLD_HASH, workspace],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO auth_sessions VALUES (?,?,1,9)",
                    params![id, id],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO auth_challenges VALUES (?,?,9,0)",
                    params![id, id],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO email_tokens VALUES (?,'recovery',?,NULL,?,9,NULL)",
                    params![id, email, id],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO recovery_codes VALUES (?,'fixture-code',NULL)",
                    [id],
                )
                .unwrap();
                api_tokens::create(&db, id, "fixture", None, NOW).unwrap();
            }
            db.execute(
                "INSERT INTO email_tokens VALUES ('signup-a','signup',?,NULL,NULL,9,NULL)",
                [EMAIL_A],
            )
            .unwrap();
            Self {
                directory,
                path,
                origin,
            }
        }

        fn connection(&self) -> Connection {
            open_existing(&self.path).unwrap()
        }

        fn seed_displays(&self, db: &Connection) {
            for (suffix, workspace, host_label) in [
                ("a", self.origin.as_str(), "aaaaaaaaaaaaaaaa"),
                ("b", WORKSPACE_B, "bbbbbbbbbbbbbbbb"),
            ] {
                let display = format!("display-{suffix}");
                let resource_id = format!("resource-{suffix}");
                db.execute(
                    "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                                           token,state,transport,workspace_id)
                     VALUES (?,'https://agent.example.test','fixture-pin',?,'Fixture',?,
                             X'6162','paired','remote',?)",
                    params![display, display, display, workspace],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO relay_resources (id,workspace_id,owner_id,resource_id,definition,
                                                 announced_digest,host_label,created_at,updated_at)
                     VALUES (?,?,?,'fixture','{}',?,?,1,1)",
                    params![resource_id, workspace, display, "a".repeat(64), host_label],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO relay_assignments VALUES (?,?,?,zeroblob(32),1)",
                    params![workspace, display, resource_id],
                )
                .unwrap();
            }
            db.execute(
                "INSERT INTO reader_pairing_requests
                 VALUES ('anonymous','fixture-code','fixture-nonce',9,1,1,9,'192.0.2.1','Fixture')",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO reader_session_secrets VALUES
                 ('current-a','reader-a','display-a',?),
                 ('shared-hash','reader-a','display-a',?)",
                params![self.origin, self.origin],
            )
            .unwrap();
            db.execute(
                "INSERT INTO reader_revocations VALUES
                 ('expired-a','display-a',?,1,?),
                 ('shared-hash','display-b',?,2,?)",
                params![self.origin, NOW, WORKSPACE_B, NOW + 1],
            )
            .unwrap();
        }
    }

    fn strings(db: &Connection, sql: &str) -> Vec<String> {
        let mut query = db.prepare(sql).unwrap();
        let rows = query.query_map([], |row| row.get::<_, String>(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }

    #[test]
    fn resets_password_and_revokes_only_the_target_password_logins() {
        let fixture = Fixture::new();
        assert!(
            reset_password(
                fixture.directory.path(),
                "  ACCOUNT-A@EXAMPLE.TEST ",
                NEW_PASSWORD,
            )
            .unwrap()
        );
        let db = fixture.connection();
        let credentials: (String, Vec<u8>, i64) = db
            .query_row(
                "SELECT password_hash,totp_secret,totp_last_step FROM users WHERE id='account-a'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(verify_password(&credentials.0, NEW_PASSWORD));
        assert_eq!((credentials.1, credentials.2), (vec![0xab, 0xcd], 77));
        assert_eq!(
            strings(&db, "SELECT password_hash FROM users WHERE id='account-b'"),
            [OLD_HASH],
        );
        assert_eq!(
            strings(&db, "SELECT account FROM auth_sessions"),
            ["account-b"]
        );
        assert_eq!(
            strings(&db, "SELECT account FROM auth_challenges"),
            ["account-b"]
        );
        assert_eq!(
            strings(&db, "SELECT user_id FROM api_tokens"),
            ["account-b"]
        );
        assert_eq!(
            strings(&db, "SELECT id_hash FROM email_tokens ORDER BY id_hash"),
            ["account-b", "signup-a"],
        );
        assert_eq!(
            strings(&db, "SELECT user_id FROM recovery_codes ORDER BY user_id"),
            ["account-a", "account-b"],
        );
    }

    #[test]
    fn operator_totp_reset_preserves_login_state_and_supports_the_older_schema() {
        let fixture = Fixture::new();
        let db = fixture.connection();
        db.pragma_update(None, "user_version", schema::LATEST - 1)
            .unwrap();
        assert!(reset_totp(fixture.directory.path(), "  ACCOUNT-A@EXAMPLE.TEST  ").unwrap());
        assert!(!reset_totp(fixture.directory.path(), "unknown@example.test").unwrap());
        let reset: (Option<Vec<u8>>, i64) = db
            .query_row(
                "SELECT totp_secret,totp_last_step FROM users WHERE id='account-a'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(reset, (None, 0));
        assert_eq!(
            strings(&db, "SELECT account FROM auth_sessions ORDER BY account"),
            ["account-a", "account-b"],
        );
        assert_eq!(
            strings(&db, "SELECT user_id FROM recovery_codes ORDER BY user_id"),
            ["account-a", "account-b"],
        );
        assert_eq!(
            delete_account(fixture.directory.path(), EMAIL_A, NOW),
            Err(AccountCommandError::Database),
        );
    }

    #[test]
    fn deleting_origin_keeps_foreign_rows_and_retires_its_reader_secrets() {
        let fixture = Fixture::new();
        let mut db = fixture.connection();
        fixture.seed_displays(&db);
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let result = delete_account_rows(&tx, "account-a", NOW).unwrap();
        assert!(result.deleted);
        assert_eq!(
            result.workspace_id.as_deref(),
            Some(fixture.origin.as_str())
        );
        assert_eq!(result.displays.len(), 1);
        let display = &result.displays[0];
        assert_eq!(display["id"], Value::Text("display-a".to_owned()));
        assert_eq!(display["token"], Value::Blob(b"ab".to_vec()));
        assert_eq!(display["restore_pending"], Value::Integer(0));
        let replacement = result.replacement_origin_id.unwrap();
        assert_ne!(replacement, fixture.origin);
        assert!(Uuid::parse_str(&replacement).is_ok());
        tx.commit().unwrap();

        assert_eq!(
            strings(&db, "SELECT id FROM workspaces WHERE lan_access=1"),
            [replacement],
        );
        assert_eq!(strings(&db, "SELECT id FROM users"), ["account-b"]);
        assert_eq!(strings(&db, "SELECT id FROM displays"), ["display-b"]);
        assert_eq!(
            strings(&db, "SELECT id FROM relay_resources"),
            ["resource-b"]
        );
        assert_eq!(
            strings(&db, "SELECT screen_id FROM relay_assignments"),
            ["display-b"]
        );
        assert_eq!(
            strings(&db, "SELECT id_hash FROM reader_pairing_requests"),
            ["anonymous"]
        );
        assert!(strings(&db, "SELECT id_hash FROM reader_session_secrets").is_empty());
        assert_eq!(
            strings(
                &db,
                "SELECT id_hash FROM reader_revocations ORDER BY id_hash"
            ),
            ["current-a", "shared-hash"],
        );
        let expiry: i64 = db
            .query_row(
                "SELECT expires_at FROM reader_revocations WHERE id_hash='current-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(expiry, NOW + READER_REVOCATION_SECONDS);
        let foreign_tombstone: (String, String, i64, i64) = db
            .query_row(
                "SELECT workspace_id,surface_id,revoked_at,expires_at
                 FROM reader_revocations WHERE id_hash='shared-hash'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            foreign_tombstone,
            (WORKSPACE_B.to_owned(), "display-b".to_owned(), 2, NOW + 1),
        );
        assert!(!delete_account(fixture.directory.path(), EMAIL_A, NOW).unwrap());
    }

    #[test]
    fn failed_deletion_preserves_the_outer_transaction_and_restores_owned_rows() {
        let fixture = Fixture::new();
        let mut db = fixture.connection();
        fixture.seed_displays(&db);
        db.execute_batch(
            "CREATE TRIGGER fixture_abort_owner_delete BEFORE DELETE ON workspaces
             WHEN OLD.lan_access=1 BEGIN SELECT RAISE(ABORT, 'fixture diagnostic'); END;",
        )
        .unwrap();
        assert_eq!(
            delete_account_rows(&db, "account-a", NOW).err(),
            Some(AccountCommandError::TransactionRequired),
        );

        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        tx.execute(
            "UPDATE workspaces SET created_at=5 WHERE id=?",
            [WORKSPACE_B],
        )
        .unwrap();
        assert_eq!(
            delete_account_rows(&tx, "account-a", NOW).err(),
            Some(AccountCommandError::Database),
        );
        assert!(!tx.is_autocommit());
        tx.commit().unwrap();

        assert_eq!(
            strings(&db, "SELECT id FROM users ORDER BY id"),
            ["account-a", "account-b"]
        );
        assert_eq!(
            strings(&db, "SELECT id FROM displays ORDER BY id"),
            ["display-a", "display-b"]
        );
        assert_eq!(
            strings(
                &db,
                "SELECT resource_key FROM relay_assignments ORDER BY resource_key"
            ),
            ["resource-a", "resource-b"],
        );
        assert_eq!(
            strings(
                &db,
                "SELECT id_hash FROM reader_revocations ORDER BY id_hash"
            ),
            ["expired-a", "shared-hash"],
        );
        let created_at: i64 = db
            .query_row(
                "SELECT created_at FROM workspaces WHERE id=?",
                [WORKSPACE_B],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(created_at, 5);
    }

    #[test]
    fn operator_commands_keep_a_missing_database_absent() {
        let directory = tempdir().unwrap();
        let absent = directory.path().join("absent");
        assert!(!reset_totp(&absent, EMAIL_A).unwrap());
        assert_eq!(
            reset_password(&absent, EMAIL_A, NEW_PASSWORD),
            Err(AccountCommandError::Database),
        );
        assert_eq!(
            delete_account(&absent, EMAIL_A, NOW),
            Err(AccountCommandError::Database),
        );
        assert!(!absent.exists());
    }
}
