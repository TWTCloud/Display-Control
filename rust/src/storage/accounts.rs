// SPDX-License-Identifier: AGPL-3.0-only

//! Account and workspace storage shared by the controller and local commands.

use std::path::PathBuf;

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior, params,
};
use thiserror::Error;
use uuid::Uuid;

use crate::auth::password::{hash_password, verify_password};

use super::{api_tokens, connect, schema, version};

pub const MIN_EMAIL_MODE_PASSWORD: usize = 12;

const SHORT_PASSWORD: &str = "Le mot de passe doit comporter au moins 12 caractères.";
const PASSWORD_MISMATCH: &str = "Les deux mots de passe ne correspondent pas.";

#[derive(Debug, Error)]
pub enum AccountError {
    #[error("Adresse e-mail invalide.")]
    InvalidEmail,
    #[error("{}", SHORT_PASSWORD)]
    ShortPassword,
    #[error("DISPLAY_ADMIN_EMAIL must be a single e-mail address")]
    ConfiguredEmail,
    #[error("DISPLAY_ADMIN_PASSWORD must have at least 12 characters with DISPLAY_ADMIN_EMAIL")]
    ConfiguredPassword,
    #[error("L’adresse configurée appartient déjà à un autre espace.")]
    OtherWorkspace,
    #[error("no controller database: start the controller once")]
    MissingDatabase,
    #[error(
        "the controller database is not at the version of this release: start the controller once to migrate it"
    )]
    IncompatibleSchema,
    #[error("La base du contrôleur est absente, inaccessible ou incompatible avec cette version.")]
    Database,
    #[error("Le mot de passe n’a pas pu être enregistré.")]
    Password,
}

impl From<rusqlite::Error> for AccountError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Database
    }
}

/// Stored account record. The second-factor blob remains sealed by the controller.
pub struct Account {
    pub id: String,
    pub email: String,
    pub password_hash: String,
    pub totp_secret: Option<Vec<u8>>,
    pub totp_last_step: i64,
    pub created_at: i64,
    pub workspace_id: Option<String>,
    pub config_managed: bool,
}

impl Account {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            email: row.get("email")?,
            password_hash: row.get("password_hash")?,
            totp_secret: row.get("totp_secret")?,
            totp_last_step: row.get("totp_last_step")?,
            created_at: row.get("created_at")?,
            workspace_id: row.get("workspace_id")?,
            config_managed: row.get("config_managed")?,
        })
    }
}

/// Committed configuration changes. Use the caller's account log key for addresses.
pub struct AdminSync {
    pub account_id: String,
    pub created: bool,
    pub removed_emails: Vec<String>,
}

#[derive(Clone)]
pub struct Accounts {
    path: PathBuf,
}

impl Accounts {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// The local command only opens a database already initialized by the controller.
    pub fn create_account(
        &self,
        email: &str,
        password: &str,
        now: i64,
    ) -> Result<Option<String>, AccountError> {
        self.create(email, password, now, Creation::Local)
    }

    /// Only one submission may claim an uninitialized controller.
    pub fn create_first_user(
        &self,
        email: &str,
        password: &str,
        now: i64,
    ) -> Result<Option<String>, AccountError> {
        self.create(email, password, now, Creation::First)
    }

    /// Public registration always receives a new workspace without LAN access.
    pub fn signup_user(
        &self,
        email: &str,
        password: &str,
        now: i64,
    ) -> Result<Option<String>, AccountError> {
        self.create(email, password, now, Creation::Signup)
    }

    pub fn sync_admin(
        &self,
        email: &str,
        password: &str,
        now: i64,
    ) -> Result<AdminSync, AccountError> {
        let email = normalize_email(email);
        validate_admin_account(&email, password)?;
        self.write(|db| {
            let existing = db
                .query_row(
                    "SELECT id, password_hash, workspace_id FROM users WHERE email = ?",
                    [email.as_str()],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .optional()?;
            let origin = find_origin(db)?;
            if existing
                .as_ref()
                .is_some_and(|(_, _, workspace)| workspace.as_deref() != Some(origin.as_str()))
            {
                return Err(AccountError::OtherWorkspace);
            }

            let removed_emails = {
                let mut statement =
                    db.prepare("SELECT email FROM users WHERE config_managed = 1 AND email != ?")?;
                let rows = statement.query_map([email.as_str()], |row| row.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            // Deleting the former configured login frees its workspace for adoption.
            db.execute(
                "DELETE FROM users WHERE config_managed = 1 AND email != ?",
                [email.as_str()],
            )?;
            let created = existing.is_none();
            let account_id = if let Some((id, previous_hash, _)) = existing {
                db.execute(
                    "UPDATE users SET config_managed = 1 WHERE id = ?",
                    [id.as_str()],
                )?;
                if !verify_password(&previous_hash, password) {
                    let encoded = hash_password(password).map_err(|_| AccountError::Password)?;
                    db.execute(
                        "UPDATE users SET password_hash = ? WHERE id = ?",
                        params![encoded, id],
                    )?;
                    db.execute("DELETE FROM auth_sessions WHERE account = ?", [id.as_str()])?;
                    db.execute(
                        "DELETE FROM auth_challenges WHERE account = ?",
                        [id.as_str()],
                    )?;
                    api_tokens::revoke_all(db, &id)?;
                }
                id
            } else {
                let encoded = hash_password(password).map_err(|_| AccountError::Password)?;
                insert_account(db, &email, &encoded, now, true, true)?
            };
            Ok(AdminSync {
                account_id,
                created,
                removed_emails,
            })
        })
    }

    pub fn user_count(&self) -> Result<i64, AccountError> {
        Ok(self
            .read()?
            .query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))?)
    }

    pub fn only_user_id(&self) -> Result<Option<String>, AccountError> {
        Ok(self
            .read()?
            .query_row("SELECT id FROM users LIMIT 1", [], |row| row.get(0))
            .optional()?)
    }

    pub fn user_by_email(&self, email: &str) -> Result<Option<Account>, AccountError> {
        find_email(&self.read()?, &normalize_email(email))
    }

    pub fn user(&self, ident: &str) -> Result<Option<Account>, AccountError> {
        Ok(self
            .read()?
            .query_row(
                "SELECT * FROM users WHERE id = ?",
                [ident],
                Account::from_row,
            )
            .optional()?)
    }

    pub fn remaining_recovery_codes(&self, account_id: &str) -> Result<i64, AccountError> {
        Ok(self.read()?.query_row(
            "SELECT COUNT(*) FROM recovery_codes WHERE user_id = ? AND used_at IS NULL",
            [account_id],
            |row| row.get(0),
        )?)
    }

    pub fn origin_workspace(&self) -> Result<String, AccountError> {
        find_origin(&self.read()?)
    }

    pub fn account_workspace(&self, ident: &str) -> Result<Option<String>, AccountError> {
        let workspace = self
            .read()?
            .query_row(
                "SELECT workspace_id FROM users WHERE id = ?",
                [ident],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        Ok(workspace.flatten())
    }

    pub fn lan_access(&self, workspace_id: &str) -> Result<bool, AccountError> {
        let access = self
            .read()?
            .query_row(
                "SELECT lan_access FROM workspaces WHERE id = ?",
                [workspace_id],
                |row| row.get::<_, bool>(0),
            )
            .optional()?;
        Ok(access.unwrap_or(false))
    }

    fn create(
        &self,
        email: &str,
        password: &str,
        now: i64,
        creation: Creation,
    ) -> Result<Option<String>, AccountError> {
        let email = normalize_email(email);
        if !valid_email(&email) {
            return Err(AccountError::InvalidEmail);
        }
        if password.chars().count() < MIN_EMAIL_MODE_PASSWORD {
            return Err(AccountError::ShortPassword);
        }
        if creation == Creation::Local {
            if !self.path.try_exists().map_err(|_| AccountError::Database)? {
                return Err(AccountError::MissingDatabase);
            }
            // The local command checks the schema before deriving a password hash.
            drop(self.read()?);
        }
        let encoded = hash_password(password).map_err(|_| AccountError::Password)?;
        self.write(|db| {
            let occupied: bool = if creation == Creation::First {
                db.query_row("SELECT EXISTS(SELECT 1 FROM users)", [], |row| row.get(0))?
            } else {
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM users WHERE email = ?)",
                    [email.as_str()],
                    |row| row.get(0),
                )?
            };
            if occupied {
                return Ok(None);
            }
            Ok(Some(insert_account(
                db,
                &email,
                &encoded,
                now,
                false,
                creation != Creation::Signup,
            )?))
        })
    }

    fn read(&self) -> Result<Connection, AccountError> {
        let db = connect(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        require_latest(&db)?;
        Ok(db)
    }

    fn write<T>(
        &self,
        operation: impl FnOnce(&Transaction<'_>) -> Result<T, AccountError>,
    ) -> Result<T, AccountError> {
        let mut db = connect(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_latest(&tx)?;
        let result = operation(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Creation {
    First,
    Local,
    Signup,
}

pub fn normalize_email(email: &str) -> String {
    email.trim_matches(email_whitespace).to_lowercase()
}

pub fn valid_email(email: &str) -> bool {
    email.contains('@') && email.chars().count() <= 254 && !email.chars().any(email_whitespace)
}

pub fn password_problem(password: &str, confirmation: &str) -> Option<&'static str> {
    if password.chars().count() < MIN_EMAIL_MODE_PASSWORD {
        Some(SHORT_PASSWORD)
    } else if password != confirmation {
        Some(PASSWORD_MISMATCH)
    } else {
        None
    }
}

pub fn validate_admin_account(email: &str, password: &str) -> Result<(), AccountError> {
    if !valid_email(email) {
        return Err(AccountError::ConfiguredEmail);
    }
    if password.chars().count() < MIN_EMAIL_MODE_PASSWORD {
        return Err(AccountError::ConfiguredPassword);
    }
    Ok(())
}

fn email_whitespace(character: char) -> bool {
    // Match the Unicode whitespace used by Python's strip() and isspace().
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

fn require_latest(db: &Connection) -> Result<(), AccountError> {
    if version(db)? != schema::LATEST {
        return Err(AccountError::IncompatibleSchema);
    }
    Ok(())
}

fn find_email(db: &Connection, email: &str) -> Result<Option<Account>, AccountError> {
    Ok(db
        .query_row(
            "SELECT * FROM users WHERE email = ?",
            [email],
            Account::from_row,
        )
        .optional()?)
}

fn find_origin(db: &Connection) -> Result<String, AccountError> {
    Ok(db.query_row(
        "SELECT id FROM workspaces WHERE lan_access = 1",
        [],
        |row| row.get(0),
    )?)
}

/// Insert normalized, validated credentials in the caller's write transaction.
pub(crate) fn insert_account(
    db: &Transaction<'_>,
    email: &str,
    encoded: &str,
    now: i64,
    config_managed: bool,
    adopt_ownerless: bool,
) -> rusqlite::Result<String> {
    let ident = Uuid::new_v4().to_string();
    let ownerless: Option<String> = if adopt_ownerless {
        db.query_row(
            "SELECT id FROM workspaces WHERE NOT EXISTS (SELECT 1 FROM users
             WHERE users.workspace_id = workspaces.id)
             ORDER BY created_at, rowid LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?
    } else {
        None
    };
    let workspace = if let Some(workspace) = ownerless {
        workspace
    } else {
        let workspace = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO workspaces (id, created_at) VALUES (?, ?)",
            params![workspace, now],
        )?;
        workspace
    };
    db.execute(
        "INSERT INTO users (id, email, password_hash, created_at, workspace_id, config_managed)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![ident, email, encoded, now, workspace, config_managed],
    )?;
    Ok(ident)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::storage::DATABASE_NAME;

    const NOW: i64 = 10;
    const PASSWORD: &str = "synthetic-password";
    const ROTATED_PASSWORD: &str = "synthetic-next-password";

    fn fixture() -> (TempDir, Accounts) {
        let directory = tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, NOW).unwrap();
        (directory, Accounts::new(path))
    }

    fn writable(accounts: &Accounts) -> Connection {
        connect(&accounts.path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap()
    }

    #[test]
    fn address_and_password_rules_count_unicode_characters() {
        assert_eq!(
            normalize_email("\u{1c} ÄLICE@EXAMPLE.TEST\u{1f}"),
            "älice@example.test"
        );
        assert!(!valid_email("owner\u{1c}@example.test"));
        assert!(!valid_email("missing-at-sign"));
        assert!(valid_email(&format!("{}@example.test", "é".repeat(241))));
        assert!(!valid_email(&format!("{}@example.test", "é".repeat(242))));

        let eleven = "é".repeat(11);
        let twelve = "é".repeat(12);
        assert_eq!(password_problem(&eleven, &eleven), Some(SHORT_PASSWORD));
        assert_eq!(password_problem(&twelve, &eleven), Some(PASSWORD_MISMATCH));
        assert_eq!(password_problem(&twelve, &twelve), None);
        assert!(matches!(
            validate_admin_account("owner@example.test", &eleven),
            Err(AccountError::ConfiguredPassword)
        ));
    }

    #[test]
    fn first_account_adopts_origin_once_and_lookup_returns_its_workspace() {
        let (_directory, accounts) = fixture();
        let origin = accounts.origin_workspace().unwrap();
        assert_eq!(accounts.user_count().unwrap(), 0);
        assert!(accounts.only_user_id().unwrap().is_none());

        let first = accounts
            .create_first_user("  FIRST@EXAMPLE.TEST ", PASSWORD, NOW)
            .unwrap()
            .unwrap();
        assert!(
            accounts
                .create_first_user("second@example.test", PASSWORD, NOW)
                .unwrap()
                .is_none()
        );
        let user = accounts
            .user_by_email(" First@Example.Test ")
            .unwrap()
            .unwrap();
        assert_eq!(user.id, first);
        assert_eq!(user.email, "first@example.test");
        assert!(!user.config_managed);
        assert_eq!(user.workspace_id.as_deref(), Some(origin.as_str()));
        assert_eq!(
            accounts.only_user_id().unwrap().as_deref(),
            Some(first.as_str())
        );
        assert_eq!(
            accounts.account_workspace(&first).unwrap(),
            Some(origin.clone())
        );
        assert!(accounts.lan_access(&origin).unwrap());
        assert!(!accounts.lan_access("unknown-workspace").unwrap());
        assert!(accounts.account_workspace("admin").unwrap().is_none());
        assert_eq!(accounts.user_count().unwrap(), 1);
    }

    #[test]
    fn registration_uses_a_fresh_workspace_and_local_creation_adopts_an_empty_one() {
        let (_directory, accounts) = fixture();
        let origin = accounts.origin_workspace().unwrap();
        let registered = accounts
            .signup_user("registered@example.test", PASSWORD, NOW)
            .unwrap()
            .unwrap();
        let workspace = accounts.account_workspace(&registered).unwrap().unwrap();
        assert_ne!(workspace, origin);
        assert!(!accounts.lan_access(&workspace).unwrap());

        let local = accounts
            .create_account("local@example.test", PASSWORD, NOW + 1)
            .unwrap()
            .unwrap();
        assert_eq!(accounts.account_workspace(&local).unwrap(), Some(origin));
        assert!(
            accounts
                .create_account(" REGISTERED@example.test ", PASSWORD, NOW + 2)
                .unwrap()
                .is_none()
        );
        assert_eq!(accounts.user_count().unwrap(), 2);
    }

    #[test]
    fn local_creation_leaves_missing_and_incompatible_databases_unchanged() {
        let (directory, accounts) = fixture();
        let parent = directory.path().join("uninitialized");
        let missing = Accounts::new(parent.join(DATABASE_NAME));
        assert!(matches!(
            missing.create_account("owner@example.test", PASSWORD, NOW),
            Err(AccountError::MissingDatabase)
        ));
        assert!(!parent.exists());

        let db = writable(&accounts);
        db.pragma_update(None, "user_version", schema::LATEST - 1)
            .unwrap();
        drop(db);
        let before = fs::read(&accounts.path).unwrap();
        assert!(matches!(
            accounts.create_account("owner@example.test", PASSWORD, NOW),
            Err(AccountError::IncompatibleSchema)
        ));
        assert_eq!(fs::read(&accounts.path).unwrap(), before);
    }

    #[test]
    fn configured_password_rotation_preserves_totp_and_closes_only_its_sessions() {
        let (_directory, accounts) = fixture();
        let id = accounts
            .create_first_user("owner@example.test", PASSWORD, NOW)
            .unwrap()
            .unwrap();
        let initial_hash = accounts.user(&id).unwrap().unwrap().password_hash;
        let db = writable(&accounts);
        db.execute(
            "UPDATE users SET totp_secret=X'7365616c6564', totp_last_step=42 WHERE id = ?",
            [id.as_str()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO auth_sessions VALUES ('configured-session', ?, 1, 999)",
            [id.as_str()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO auth_challenges VALUES ('configured-challenge', ?, 999, 0)",
            [id.as_str()],
        )
        .unwrap();
        db.execute_batch("INSERT INTO auth_sessions VALUES ('other-session','other',1,999);")
            .unwrap();
        api_tokens::create(&db, &id, "fixture", None, NOW).unwrap();
        drop(db);

        let same = accounts
            .sync_admin("OWNER@EXAMPLE.TEST", PASSWORD, NOW)
            .unwrap();
        assert_eq!(same.account_id, id);
        assert!(!same.created);
        let user = accounts.user(&id).unwrap().unwrap();
        assert!(user.config_managed);
        assert!(user.password_hash == initial_hash);
        let db = writable(&accounts);
        let sessions: i64 = db
            .query_row("SELECT COUNT(*) FROM auth_sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sessions, 2);
        assert_eq!(api_tokens::list(&db, &id).unwrap().len(), 1);
        drop(db);

        let updated = accounts
            .sync_admin("owner@example.test", ROTATED_PASSWORD, NOW + 1)
            .unwrap();
        assert_eq!(updated.account_id, id);
        let user = accounts.user(&id).unwrap().unwrap();
        assert!(user.password_hash != initial_hash);
        assert!(verify_password(&user.password_hash, ROTATED_PASSWORD));
        assert_eq!(user.totp_secret.as_deref(), Some(b"sealed".as_slice()));
        assert_eq!(user.totp_last_step, 42);
        let db = writable(&accounts);
        let mut query = db.prepare("SELECT id_hash FROM auth_sessions").unwrap();
        let survivors: Vec<String> = query
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(survivors, ["other-session"]);
        let challenges: i64 = db
            .query_row("SELECT COUNT(*) FROM auth_challenges", [], |row| row.get(0))
            .unwrap();
        assert_eq!(challenges, 0);
        assert!(api_tokens::list(&db, &id).unwrap().is_empty());
    }

    #[test]
    fn configured_address_change_preserves_other_accounts_and_rolls_back_on_insert_failure() {
        let (_directory, accounts) = fixture();
        let origin = accounts.origin_workspace().unwrap();
        let previous = accounts
            .sync_admin("old@example.test", PASSWORD, NOW)
            .unwrap();
        assert!(previous.created);
        let registered = accounts
            .signup_user("registered@example.test", PASSWORD, NOW)
            .unwrap()
            .unwrap();

        assert!(matches!(
            accounts.sync_admin("REGISTERED@example.test", PASSWORD, NOW),
            Err(AccountError::OtherWorkspace)
        ));
        let db = writable(&accounts);
        db.execute_batch(
            "CREATE TRIGGER reject_configured_insert BEFORE INSERT ON users
             WHEN NEW.config_managed = 1
             BEGIN SELECT RAISE(ABORT, 'fixture insert rejected'); END;",
        )
        .unwrap();
        assert!(matches!(
            accounts.sync_admin("next@example.test", PASSWORD, NOW),
            Err(AccountError::Database)
        ));
        assert_eq!(
            accounts
                .account_workspace(&previous.account_id)
                .unwrap()
                .as_deref(),
            Some(origin.as_str())
        );
        db.execute_batch("DROP TRIGGER reject_configured_insert;")
            .unwrap();
        drop(db);

        let changed = accounts
            .sync_admin("next@example.test", PASSWORD, NOW + 1)
            .unwrap();
        assert!(changed.created);
        assert_eq!(changed.removed_emails, ["old@example.test"]);
        assert!(accounts.user(&previous.account_id).unwrap().is_none());
        assert!(accounts.user(&registered).unwrap().is_some());
        assert_eq!(
            accounts.account_workspace(&changed.account_id).unwrap(),
            Some(origin)
        );
        assert_eq!(accounts.user_count().unwrap(), 2);
    }
}
