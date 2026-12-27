// SPDX-License-Identifier: AGPL-3.0-only

//! Session and second-factor challenge records shared with the Python controller.

use std::path::PathBuf;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use data_encoding::HEXLOWER;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::connect;

pub const SHARED_PASSWORD_ACCOUNT: &str = "admin";
const TOKEN_BYTES: usize = 24;
const SESSION_REFRESH_SECONDS: i64 = 60;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("could not access authentication storage")]
    Database,
    #[error("could not generate an authentication token")]
    RandomUnavailable,
    #[error("the authentication expiry is out of range")]
    InvalidExpiry,
    #[error("the authentication account no longer exists")]
    MissingAccount,
}

impl From<rusqlite::Error> for SessionError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Database
    }
}

#[derive(Clone)]
pub struct SessionStore {
    path: PathBuf,
}

pub struct ChallengeAttempt {
    pub account: String,
    pub exhausted: bool,
}

impl SessionStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub(super) fn connection(&self) -> Result<Connection, SessionError> {
        Ok(connect(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE)?)
    }

    /// Keep a proof, its consumption and the session it opens in one write.
    pub fn with_write_transaction<T, E>(
        &self,
        apply: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<SessionError>,
    {
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(SessionError::from)?;
        let result = apply(&tx)?;
        tx.commit().map_err(SessionError::from)?;
        Ok(result)
    }

    pub fn purge_expired(&self, now: i64) -> Result<(), SessionError> {
        self.with_write_transaction(|tx| {
            tx.execute("DELETE FROM auth_sessions WHERE expires_at <= ?", [now])?;
            tx.execute("DELETE FROM auth_challenges WHERE expires_at <= ?", [now])?;
            Ok(())
        })
    }

    pub fn create_session(
        &self,
        account: &str,
        ttl_seconds: i64,
        now: i64,
    ) -> Result<String, SessionError> {
        self.with_write_transaction(|tx| Self::create_session_in(tx, account, ttl_seconds, now))
    }

    /// Open a session for a verified principal within the caller's transaction.
    /// The shared-password route supplies the reserved account after its own check.
    pub fn create_session_in(
        tx: &Transaction<'_>,
        account: &str,
        ttl_seconds: i64,
        now: i64,
    ) -> Result<String, SessionError> {
        if account != SHARED_PASSWORD_ACCOUNT {
            require_user(tx, account)?;
        }
        let expires_at = expiry(now, ttl_seconds)?;
        let sid = new_token()?;
        tx.execute("DELETE FROM auth_sessions WHERE expires_at <= ?", [now])?;
        tx.execute(
            "INSERT INTO auth_sessions (id_hash, account, created_at, expires_at) VALUES (?, ?, ?, ?)",
            params![token_hash(&sid), account, now, expires_at],
        )?;
        Ok(sid)
    }

    /// Look up the stored owner. Named-account callers check its current workspace.
    /// The shared-password route accepts the reserved account in that mode.
    pub fn session_account(
        &self,
        sid: &str,
        ttl_seconds: i64,
        now: i64,
    ) -> Result<Option<String>, SessionError> {
        let db = self.connection()?;
        let digest = token_hash(sid);
        let Some((account, expires_at)) = live_session(&db, &digest, now)? else {
            return Ok(None);
        };
        let renewed_expiry = expiry(now, ttl_seconds)?;
        let refresh_before = renewed_expiry.saturating_sub(SESSION_REFRESH_SECONDS);
        if expires_at < refresh_before {
            let changed = db.execute(
                "UPDATE auth_sessions SET expires_at = ? \
                 WHERE id_hash = ? AND expires_at > ? AND expires_at < ?",
                params![renewed_expiry, digest, now, refresh_before],
            )?;
            if changed == 0 {
                // A concurrent check can refresh the session, and a logout can remove it.
                return Ok(live_session(&db, &digest, now)?.map(|(owner, _)| owner));
            }
        }
        Ok(Some(account))
    }

    /// Look up a session without extending it: the page asked on its own, not its user.
    pub fn session_account_in_background(
        &self,
        sid: &str,
        now: i64,
    ) -> Result<Option<String>, SessionError> {
        Self::live_account_in(&self.connection()?, sid, now)
    }

    pub fn live_account_in(
        db: &Connection,
        sid: &str,
        now: i64,
    ) -> Result<Option<String>, SessionError> {
        let session = live_session(db, &token_hash(sid), now)?;
        Ok(session.map(|(account, _)| account))
    }

    pub fn end_session(&self, sid: &str) -> Result<(), SessionError> {
        self.connection()?.execute(
            "DELETE FROM auth_sessions WHERE id_hash = ?",
            [token_hash(sid)],
        )?;
        Ok(())
    }

    pub fn end_account_sessions(&self, account: &str) -> Result<(), SessionError> {
        self.connection()?
            .execute("DELETE FROM auth_sessions WHERE account = ?", [account])?;
        Ok(())
    }

    pub fn end_other_sessions(&self, account: &str, keep_sid: &str) -> Result<(), SessionError> {
        Self::end_other_sessions_in(&self.connection()?, account, keep_sid)
    }

    pub fn end_other_sessions_in(
        db: &Connection,
        account: &str,
        keep_sid: &str,
    ) -> Result<(), SessionError> {
        db.execute(
            "DELETE FROM auth_sessions WHERE account = ? AND id_hash != ?",
            params![account, token_hash(keep_sid)],
        )?;
        Ok(())
    }

    pub fn create_challenge(
        &self,
        account: &str,
        ttl_seconds: i64,
        now: i64,
    ) -> Result<String, SessionError> {
        self.with_write_transaction(|tx| Self::create_challenge_in(tx, account, ttl_seconds, now))
    }

    pub fn create_challenge_in(
        tx: &Transaction<'_>,
        account: &str,
        ttl_seconds: i64,
        now: i64,
    ) -> Result<String, SessionError> {
        require_user(tx, account)?;
        let expires_at = expiry(now, ttl_seconds)?;
        let challenge = new_token()?;
        tx.execute("DELETE FROM auth_challenges WHERE expires_at <= ?", [now])?;
        tx.execute(
            "INSERT INTO auth_challenges (id_hash, account, expires_at) VALUES (?, ?, ?)",
            params![token_hash(&challenge), account, expires_at],
        )?;
        Ok(challenge)
    }

    pub fn challenge_account(
        &self,
        challenge: &str,
        now: i64,
    ) -> Result<Option<String>, SessionError> {
        Ok(self
            .connection()?
            .query_row(
                "SELECT account FROM auth_challenges WHERE id_hash = ? AND expires_at > ?",
                params![token_hash(challenge), now],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn use_challenge_attempt(
        &self,
        challenge: &str,
        max_attempts: i64,
        now: i64,
    ) -> Result<Option<String>, SessionError> {
        self.with_write_transaction(|tx| {
            tx.execute("DELETE FROM auth_challenges WHERE expires_at <= ?", [now])?;
            let attempt = Self::count_challenge_attempt_in(tx, challenge, max_attempts, now)?;
            if let Some(attempt) = attempt {
                if attempt.exhausted {
                    Self::end_challenge_in(tx, challenge)?;
                }
                return Ok(Some(attempt.account));
            }
            Ok(None)
        })
    }

    /// Count a live challenge attempt. The caller verifies the factor and
    /// deletes the challenge after success, exhaustion or loss of the account.
    pub fn count_challenge_attempt_in(
        tx: &Transaction<'_>,
        challenge: &str,
        max_attempts: i64,
        now: i64,
    ) -> Result<Option<ChallengeAttempt>, SessionError> {
        Ok(tx
            .query_row(
                "UPDATE auth_challenges SET attempts = attempts + 1 \
                 WHERE id_hash = ? AND expires_at > ? AND attempts < ? \
                 RETURNING account, attempts",
                params![token_hash(challenge), now, max_attempts],
                |row| {
                    Ok(ChallengeAttempt {
                        account: row.get(0)?,
                        exhausted: row.get::<_, i64>(1)? >= max_attempts,
                    })
                },
            )
            .optional()?)
    }

    pub fn end_challenge(&self, challenge: &str) -> Result<(), SessionError> {
        Self::end_challenge_in(&self.connection()?, challenge)
    }

    pub fn end_challenge_in(db: &Connection, challenge: &str) -> Result<(), SessionError> {
        db.execute(
            "DELETE FROM auth_challenges WHERE id_hash = ?",
            [token_hash(challenge)],
        )?;
        Ok(())
    }

    pub fn end_account_challenges_in(db: &Connection, account: &str) -> Result<(), SessionError> {
        db.execute("DELETE FROM auth_challenges WHERE account = ?", [account])?;
        Ok(())
    }
}

fn live_session(
    db: &Connection,
    digest: &str,
    now: i64,
) -> rusqlite::Result<Option<(String, i64)>> {
    db.query_row(
        "SELECT account, expires_at FROM auth_sessions WHERE id_hash = ? AND expires_at > ?",
        params![digest, now],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

fn require_user(db: &Connection, account: &str) -> Result<(), SessionError> {
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id = ?)",
        [account],
        |row| row.get(0),
    )?;
    if exists {
        Ok(())
    } else {
        Err(SessionError::MissingAccount)
    }
}

fn expiry(now: i64, ttl_seconds: i64) -> Result<i64, SessionError> {
    now.checked_add(ttl_seconds)
        .ok_or(SessionError::InvalidExpiry)
}

fn new_token() -> Result<String, SessionError> {
    let mut bytes = [0; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|_| SessionError::RandomUnavailable)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn token_hash(token: &str) -> String {
    HEXLOWER.encode(&Sha256::digest(token.as_bytes()))
}

#[cfg(test)]
mod tests {
    use std::{sync::Barrier, thread};

    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::storage::{DATABASE_NAME, schema};

    const NOW: i64 = 1_700_000_000;
    const TTL: i64 = 3600;

    fn fixture() -> (TempDir, SessionStore) {
        let directory = tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, NOW).unwrap();
        let store = SessionStore::new(path);
        store
            .connection()
            .unwrap()
            .execute_batch(
                "INSERT INTO workspaces (id,created_at,lan_access) VALUES ('one',1,0), ('two',1,0);
                 INSERT INTO users (id,email,password_hash,created_at,workspace_id)
                 VALUES ('owner','owner@example.invalid','synthetic',1,'one'),
                        ('other','other@example.invalid','synthetic',1,'two');",
            )
            .unwrap();
        (directory, store)
    }

    #[test]
    fn python_session_keeps_its_expiry_at_sixty_seconds_and_refreshes_afterward() {
        let (_directory, store) = fixture();
        let db = store.connection().unwrap();
        let python_digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        db.execute(
            "INSERT INTO auth_sessions VALUES (?, 'owner', ?, ?)",
            params![python_digest, NOW, NOW + TTL],
        )
        .unwrap();
        let expiry = || {
            db.query_row("SELECT expires_at FROM auth_sessions", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        };
        assert_eq!(
            store
                .session_account("abc", TTL, NOW + 60)
                .unwrap()
                .as_deref(),
            Some("owner"),
        );
        assert_eq!(expiry(), NOW + TTL);
        assert_eq!(
            store
                .session_account("abc", TTL, NOW + 61)
                .unwrap()
                .as_deref(),
            Some("owner"),
        );
        let refreshed = NOW + 61 + TTL;
        assert_eq!(expiry(), refreshed);
        assert_eq!(store.session_account("abc", TTL, refreshed).unwrap(), None);
        assert_eq!(expiry(), refreshed);

        let challenge = store.create_challenge("owner", 300, NOW).unwrap();
        store.purge_expired(refreshed).unwrap();
        assert!(live_session(&db, python_digest, NOW).unwrap().is_none());
        assert_eq!(store.challenge_account(&challenge, NOW).unwrap(), None);
    }

    #[test]
    fn session_generation_and_revocation_preserve_the_account_scope() {
        let (_directory, store) = fixture();
        let keep = store.create_session("owner", TTL, NOW).unwrap();
        let revoke = store.create_session("owner", TTL, NOW).unwrap();
        let other = store.create_session("other", TTL, NOW).unwrap();
        let shared = store
            .create_session(SHARED_PASSWORD_ACCOUNT, TTL, NOW)
            .unwrap();
        assert_eq!(keep.len(), 32);
        assert_eq!(URL_SAFE_NO_PAD.decode(&keep).unwrap().len(), TOKEN_BYTES);
        let digest: String = store
            .connection()
            .unwrap()
            .query_row(
                "SELECT id_hash FROM auth_sessions WHERE account = ?",
                [SHARED_PASSWORD_ACCOUNT],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(digest, token_hash(&shared));
        assert_ne!(digest, shared);
        assert!(matches!(
            store.create_session("missing", TTL, NOW),
            Err(SessionError::MissingAccount)
        ));

        store.end_other_sessions("owner", &keep).unwrap();
        assert_eq!(store.session_account(&revoke, TTL, NOW).unwrap(), None);
        assert_eq!(
            store.session_account(&keep, TTL, NOW).unwrap().as_deref(),
            Some("owner")
        );
        assert_eq!(
            store.session_account(&other, TTL, NOW).unwrap().as_deref(),
            Some("other")
        );
        store.end_session(&keep).unwrap();
        assert_eq!(store.session_account(&keep, TTL, NOW).unwrap(), None);
        assert_eq!(
            store.session_account(&shared, TTL, NOW).unwrap().as_deref(),
            Some(SHARED_PASSWORD_ACCOUNT),
        );
    }

    #[test]
    fn concurrent_challenges_share_the_attempt_limit_and_expire_at_the_deadline() {
        let (_directory, store) = fixture();
        let challenge = store.create_challenge("owner", 300, NOW).unwrap();
        assert_eq!(challenge.len(), 32);
        let barrier = Barrier::new(6);
        let accepted = thread::scope(|scope| {
            let workers: Vec<_> = (0..6)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        store
                            .use_challenge_attempt(&challenge, 5, NOW + 299)
                            .unwrap()
                            .is_some()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .filter(|&counted| counted)
                .count()
        });
        assert_eq!(accepted, 5);
        assert_eq!(
            store.challenge_account(&challenge, NOW + 299).unwrap(),
            None
        );

        let next = store.create_challenge("owner", 300, NOW).unwrap();
        assert_eq!(store.challenge_account(&next, NOW + 300).unwrap(), None);
        assert_eq!(
            store.use_challenge_attempt(&next, 5, NOW + 300).unwrap(),
            None
        );
        assert_eq!(store.challenge_account(&next, NOW).unwrap(), None);
    }

    #[test]
    fn failed_session_insert_rolls_back_factor_change_and_challenge_consumption() {
        let (_directory, store) = fixture();
        let challenge = store.create_challenge("owner", 300, NOW).unwrap();
        let db = store.connection().unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_login BEFORE INSERT ON auth_sessions
             BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
        )
        .unwrap();
        let result = store.with_write_transaction(|tx| {
            let attempt =
                SessionStore::count_challenge_attempt_in(tx, &challenge, 5, NOW)?.unwrap();
            tx.execute(
                "UPDATE users SET totp_last_step = 1 WHERE id = ?",
                [attempt.account.as_str()],
            )?;
            SessionStore::end_challenge_in(tx, &challenge)?;
            SessionStore::create_session_in(tx, &attempt.account, TTL, NOW)
        });
        assert!(matches!(result, Err(SessionError::Database)));
        let (attempts, last_step): (i64, i64) = db
            .query_row(
                "SELECT auth_challenges.attempts, users.totp_last_step \
                 FROM auth_challenges JOIN users ON auth_challenges.account = users.id",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((attempts, last_step), (0, 0));
        assert_eq!(
            store.challenge_account(&challenge, NOW).unwrap().as_deref(),
            Some("owner")
        );
    }
}
