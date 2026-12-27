// SPDX-License-Identifier: AGPL-3.0-only

//! Authenticated account changes and one-time recovery code disclosures.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use indexmap::IndexMap;
use rusqlite::{OptionalExtension, Transaction, params};
use thiserror::Error;

use crate::storage::account_commands::{AccountCommandError, DeletionResult, delete_account_rows};
use crate::storage::accounts::{Account, AccountError, Accounts, password_problem};
use crate::storage::sessions::{SessionError, SessionStore, token_hash};

use super::factors::{
    FactorError, generate_recovery_codes, generate_totp_secret, recovery_code_hash, totp_uri,
    verify_totp_step,
};
use super::federation::{Federation, FederationError, timestamp};
use super::password::{PasswordError, hash_password, verify_password};
use super::secrets::Secrets;

mod api_tokens;

pub use api_tokens::Proof;

const DISCLOSURE_LIMIT: usize = 100;
const DISCLOSURE_TTL_SECONDS: i64 = 300;

#[derive(Debug, Error)]
pub enum ManageError {
    #[error(transparent)]
    Account(#[from] AccountError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Password(#[from] PasswordError),
    #[error(transparent)]
    Factor(#[from] FactorError),
    #[error(transparent)]
    Delete(#[from] AccountCommandError),
    #[error(transparent)]
    Federation(#[from] FederationError),
    #[error("could not open the second-factor secret")]
    InvalidSecret,
    #[error("invalid second-factor timestamp")]
    InvalidTimestamp,
    #[error("could not prepare the recovery code disclosure")]
    Disclosure,
}

impl From<rusqlite::Error> for ManageError {
    fn from(error: rusqlite::Error) -> Self {
        SessionError::from(error).into()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PasswordChange {
    Unavailable,
    IncorrectPassword,
    InvalidPassword(&'static str),
    Changed,
}

pub struct PendingTotp {
    pub secret: String,
    pub uri: String,
}

pub enum TotpEnable {
    Unavailable,
    IncorrectCode,
    /// Opaque reference stored in the signed Flask-compatible cookie.
    Enabled(String),
}

struct Disclosure {
    account_id: String,
    sid_hash: String,
    sealed_codes: Vec<u8>,
    expires_at: i64,
}

/// Shared by the controller's request handlers, with codes sealed in memory.
#[derive(Default)]
pub struct RecoveryDisclosures {
    records: Mutex<IndexMap<String, Disclosure>>,
}

impl RecoveryDisclosures {
    fn lock(&self) -> MutexGuard<'_, IndexMap<String, Disclosure>> {
        self.records.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Disclosure {
    fn publish(self, reference: String, records: &mut IndexMap<String, Self>, now: i64) {
        records.retain(|_, record| record.expires_at > now && record.account_id != self.account_id);
        if records.len() >= DISCLOSURE_LIMIT {
            records.shift_remove_index(0);
        }
        records.insert(reference, self);
    }
}

struct StoredFactor {
    sealed: Option<Vec<u8>>,
    last_step: i64,
}

pub struct ManageAuth<'a> {
    accounts: &'a Accounts,
    sessions: &'a SessionStore,
    secrets: &'a Secrets,
    disclosures: &'a RecoveryDisclosures,
}

impl<'a> ManageAuth<'a> {
    pub fn new(
        accounts: &'a Accounts,
        sessions: &'a SessionStore,
        secrets: &'a Secrets,
        disclosures: &'a RecoveryDisclosures,
    ) -> Self {
        Self {
            accounts,
            sessions,
            secrets,
            disclosures,
        }
    }

    pub fn change_password(
        &self,
        account_id: &str,
        sid: &str,
        current: &str,
        password: &str,
        confirmation: &str,
    ) -> Result<PasswordChange, ManageError> {
        let Some(account) = self.accounts.user(account_id)? else {
            return Ok(PasswordChange::Unavailable);
        };
        if !verify_password(&account.password_hash, current) {
            return Ok(PasswordChange::IncorrectPassword);
        }
        if let Some(problem) = password_problem(password, confirmation) {
            return Ok(PasswordChange::InvalidPassword(problem));
        }

        let replacement = hash_password(password)?;
        self.sessions.with_write_transaction(|tx| {
            let changed = tx.execute(
                "UPDATE users SET password_hash = ? WHERE id = ? AND password_hash = ?",
                params![replacement, account_id, account.password_hash],
            )?;
            if changed == 0 {
                return Ok(PasswordChange::IncorrectPassword);
            }
            end_other_logins(tx, account_id, sid)?;
            end_recovery_links(tx, account_id)?;
            Ok(PasswordChange::Changed)
        })
    }

    pub fn change_password_confirmed(
        &self,
        account_id: &str,
        sid: &str,
        password: &str,
        confirmation: &str,
    ) -> Result<PasswordChange, ManageError> {
        if let Some(problem) = password_problem(password, confirmation) {
            return Ok(PasswordChange::InvalidPassword(problem));
        }
        let replacement = hash_password(password)?;
        self.sessions.with_write_transaction(|tx| {
            if !Self::take_confirmation(tx, account_id, sid)? {
                return Ok(PasswordChange::IncorrectPassword);
            }
            if tx.execute(
                "UPDATE users SET password_hash=? WHERE id=?",
                params![replacement, account_id],
            )? != 1
            {
                return Ok(PasswordChange::Unavailable);
            }
            end_other_logins(tx, account_id, sid)?;
            end_recovery_links(tx, account_id)?;
            Ok(PasswordChange::Changed)
        })
    }

    pub(crate) fn take_confirmation(
        tx: &Transaction<'_>,
        account_id: &str,
        sid: &str,
    ) -> Result<bool, ManageError> {
        let confirmed = Federation::take_confirmation_in(tx, sid, timestamp())?;
        Ok(confirmed.as_deref() == Some(account_id))
    }

    /// Produce the sealed value for the existing `totp_setup` cookie field.
    pub fn start_totp(&self, account_id: &str) -> Result<Option<String>, ManageError> {
        if self.account_awaiting_totp(account_id)?.is_none() {
            return Ok(None);
        }
        let secret = generate_totp_secret()?;
        let sealed = String::from_utf8(self.secrets.seal(secret.as_bytes()))
            .map_err(|_| ManageError::InvalidSecret)?;
        Ok(Some(sealed))
    }

    pub fn pending_totp(
        &self,
        account_id: &str,
        sealed: &str,
    ) -> Result<Option<PendingTotp>, ManageError> {
        if sealed.is_empty() {
            return Ok(None);
        }
        let Some(account) = self.account_awaiting_totp(account_id)? else {
            return Ok(None);
        };
        let secret = self.open_totp(sealed.as_bytes())?;
        let uri = totp_uri(&secret, &account.email);
        Ok(Some(PendingTotp { secret, uri }))
    }

    pub fn enable_totp(
        &self,
        account_id: &str,
        sid: &str,
        sealed: &str,
        code: &str,
        now: i64,
    ) -> Result<TotpEnable, ManageError> {
        self.enable_totp_with_proof(account_id, sid, sealed, code, now, false)
    }

    pub fn enable_totp_confirmed(
        &self,
        account_id: &str,
        sid: &str,
        sealed: &str,
        code: &str,
        now: i64,
    ) -> Result<TotpEnable, ManageError> {
        self.enable_totp_with_proof(account_id, sid, sealed, code, now, true)
    }

    fn enable_totp_with_proof(
        &self,
        account_id: &str,
        sid: &str,
        sealed: &str,
        code: &str,
        now: i64,
        external: bool,
    ) -> Result<TotpEnable, ManageError> {
        if sealed.is_empty() {
            return Ok(TotpEnable::Unavailable);
        }
        // Keep publication ordered with other factor changes while SQLite commits.
        let mut disclosures = self.disclosures.lock();
        let mut staged = None;
        let outcome = self
            .sessions
            .with_write_transaction(|tx| -> Result<_, ManageError> {
                // The session can end between the start of the request and this write.
                if SessionStore::live_account_in(tx, sid, now)?.as_deref() != Some(account_id) {
                    return Ok(TotpEnable::Unavailable);
                }
                let available: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM users WHERE id = ? AND totp_secret IS NULL)",
                    [account_id],
                    |row| row.get(0),
                )?;
                if !available {
                    return Ok(TotpEnable::Unavailable);
                }
                let secret = self.open_totp(sealed.as_bytes())?;
                let Some(step) = verify_totp_step(&secret, code, 0, now) else {
                    return Ok(TotpEnable::IncorrectCode);
                };
                if external && !Self::take_confirmation(tx, account_id, sid)? {
                    return Ok(TotpEnable::Unavailable);
                }
                tx.execute(
                    "UPDATE users SET totp_secret = ?, totp_last_step = ? WHERE id = ?",
                    params![self.secrets.seal(secret.as_bytes()), step, account_id],
                )?;
                let (reference, disclosure) = self.replace_codes_in(tx, account_id, sid, now)?;
                end_other_logins(tx, account_id, sid)?;
                staged = Some((reference.clone(), disclosure));
                Ok(TotpEnable::Enabled(reference))
            })?;
        if let Some((reference, disclosure)) = staged {
            disclosure.publish(reference, &mut disclosures, now);
        }
        Ok(outcome)
    }

    pub fn regenerate_recovery_codes(
        &self,
        account_id: &str,
        sid: &str,
        password: &str,
        code: &str,
        now: i64,
    ) -> Result<Option<String>, ManageError> {
        let Some(account) = self.password_snapshot(account_id, password)? else {
            return Ok(None);
        };
        let mut disclosures = self.disclosures.lock();
        let replacement =
            self.factor_change(account_id, sid, &account.password_hash, code, now, |tx| {
                self.replace_codes_in(tx, account_id, sid, now)
            })?;
        let Some((reference, disclosure)) = replacement else {
            return Ok(None);
        };
        disclosure.publish(reference.clone(), &mut disclosures, now);
        Ok(Some(reference))
    }

    pub fn regenerate_confirmed(
        &self,
        account_id: &str,
        sid: &str,
        now: i64,
    ) -> Result<Option<String>, ManageError> {
        let mut disclosures = self.disclosures.lock();
        let generated = self
            .sessions
            .with_write_transaction(|tx| -> Result<_, ManageError> {
                if !has_second_factor(tx, account_id)?
                    || !Self::take_confirmation(tx, account_id, sid)?
                {
                    return Ok(None);
                }
                let replacement = self.replace_codes_in(tx, account_id, sid, now)?;
                end_other_logins(tx, account_id, sid)?;
                Ok(Some(replacement))
            })?;
        let Some((reference, disclosure)) = generated else {
            return Ok(None);
        };
        disclosure.publish(reference.clone(), &mut disclosures, now);
        Ok(Some(reference))
    }

    pub fn disable_totp(
        &self,
        account_id: &str,
        sid: &str,
        password: &str,
        code: &str,
        now: i64,
    ) -> Result<bool, ManageError> {
        let Some(account) = self.password_snapshot(account_id, password)? else {
            return Ok(false);
        };
        let mut disclosures = self.disclosures.lock();
        let disabled =
            self.factor_change(account_id, sid, &account.password_hash, code, now, |tx| {
                tx.execute(
                    "UPDATE users SET totp_secret = NULL, totp_last_step = 0 WHERE id = ?",
                    [account_id],
                )?;
                tx.execute("DELETE FROM recovery_codes WHERE user_id = ?", [account_id])?;
                Ok(())
            })?;
        if disabled.is_some() {
            disclosures.retain(|_, disclosure| disclosure.account_id != account_id);
        }
        Ok(disabled.is_some())
    }

    pub fn disable_confirmed(&self, account_id: &str, sid: &str) -> Result<bool, ManageError> {
        let mut disclosures = self.disclosures.lock();
        let disabled = self
            .sessions
            .with_write_transaction(|tx| -> Result<_, ManageError> {
                if !has_second_factor(tx, account_id)?
                    || !Self::take_confirmation(tx, account_id, sid)?
                {
                    return Ok(false);
                }
                tx.execute(
                    "UPDATE users SET totp_secret=NULL, totp_last_step=0 WHERE id=?",
                    [account_id],
                )?;
                tx.execute("DELETE FROM recovery_codes WHERE user_id=?", [account_id])?;
                end_other_logins(tx, account_id, sid)?;
                Ok(true)
            })?;
        if disabled {
            disclosures.retain(|_, disclosure| disclosure.account_id != account_id);
        }
        Ok(disabled)
    }

    /// Delete an account after reauthentication and return snapshots for post-commit cleanup.
    pub fn delete(
        &self,
        account_id: &str,
        password: &str,
        code: &str,
        now: i64,
    ) -> Result<Option<DeletionResult>, ManageError> {
        let Some(account) = self.password_snapshot(account_id, password)? else {
            return Ok(None);
        };
        if account.config_managed {
            return Err(AccountCommandError::ManagedDeletion.into());
        }

        let mut disclosures = self.disclosures.lock();
        let deleted = self
            .sessions
            .with_write_transaction(|tx| -> Result<_, ManageError> {
                let Some(factor) = current_factor(tx, account_id, &account.password_hash)? else {
                    return Ok(None);
                };
                if factor.sealed.is_some()
                    && !self.consume_factor_in(tx, account_id, &factor, code, now)?
                {
                    return Ok(None);
                }
                let result = delete_account_rows(tx, account_id, now)?;
                Ok(result.deleted.then_some(result))
            })?;
        if deleted.is_some() {
            disclosures.retain(|_, disclosure| disclosure.account_id != account_id);
        }
        Ok(deleted)
    }

    pub fn delete_confirmed(
        &self,
        account_id: &str,
        sid: &str,
        now: i64,
    ) -> Result<Option<DeletionResult>, ManageError> {
        let mut disclosures = self.disclosures.lock();
        let deleted = self
            .sessions
            .with_write_transaction(|tx| -> Result<_, ManageError> {
                if !Self::take_confirmation(tx, account_id, sid)? {
                    return Ok(None);
                }
                let result = delete_account_rows(tx, account_id, now)?;
                Ok(result.deleted.then_some(result))
            })?;
        if deleted.is_some() {
            disclosures.retain(|_, disclosure| disclosure.account_id != account_id);
        }
        Ok(deleted)
    }

    pub fn remaining_recovery_codes(&self, account_id: &str) -> Result<i64, ManageError> {
        Ok(self.accounts.remaining_recovery_codes(account_id)?)
    }

    pub fn take_disclosure(
        &self,
        account_id: &str,
        sid: &str,
        reference: &str,
        now: i64,
    ) -> Option<Vec<String>> {
        let record = {
            let mut records = self.disclosures.lock();
            let record = records.get(reference)?;
            if record.account_id != account_id || record.sid_hash != token_hash(sid) {
                return None;
            }
            records.shift_remove(reference)?
        };
        if record.expires_at <= now {
            return None;
        }
        serde_json::from_slice(&self.secrets.unseal(&record.sealed_codes)?).ok()
    }

    fn account_awaiting_totp(&self, account_id: &str) -> Result<Option<Account>, ManageError> {
        Ok(self
            .accounts
            .user(account_id)?
            .filter(|account| account.totp_secret.is_none()))
    }

    fn open_totp(&self, sealed: &[u8]) -> Result<String, ManageError> {
        self.secrets
            .unseal(sealed)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or(ManageError::InvalidSecret)
    }

    fn password_snapshot(
        &self,
        account_id: &str,
        password: &str,
    ) -> Result<Option<Account>, ManageError> {
        Ok(self
            .accounts
            .user(account_id)?
            .filter(|account| verify_password(&account.password_hash, password)))
    }

    pub fn verify_link_proof(
        &self,
        account_id: &str,
        password: &str,
        code: &str,
        now: i64,
    ) -> Result<bool, ManageError> {
        let Some(account) = self.password_snapshot(account_id, password)? else {
            return Ok(false);
        };
        self.sessions.with_write_transaction(|tx| {
            let Some(factor) = current_factor(tx, account_id, &account.password_hash)? else {
                return Ok(false);
            };
            if factor.sealed.is_none() {
                return Ok(true);
            }
            self.consume_factor_in(tx, account_id, &factor, code, now)
        })
    }

    fn factor_change<T>(
        &self,
        account_id: &str,
        sid: &str,
        password_hash: &str,
        code: &str,
        now: i64,
        change: impl FnOnce(&Transaction<'_>) -> Result<T, ManageError>,
    ) -> Result<Option<T>, ManageError> {
        self.sessions.with_write_transaction(|tx| {
            let Some(factor) = current_factor(tx, account_id, password_hash)? else {
                return Ok(None);
            };
            if !self.consume_factor_in(tx, account_id, &factor, code, now)? {
                return Ok(None);
            }
            let result = change(tx)?;
            end_other_logins(tx, account_id, sid)?;
            Ok(Some(result))
        })
    }

    fn consume_factor_in(
        &self,
        tx: &Transaction<'_>,
        account_id: &str,
        factor: &StoredFactor,
        code: &str,
        now: i64,
    ) -> Result<bool, ManageError> {
        let Some(sealed) = factor.sealed.as_ref() else {
            return Ok(false);
        };
        let secret = self.open_totp(sealed)?;
        if let Some(step) = verify_totp_step(&secret, code, factor.last_step, now) {
            return Ok(tx.execute(
                "UPDATE users SET totp_last_step = ? WHERE id = ? AND totp_last_step < ?",
                params![step, account_id, step],
            )? == 1);
        }
        if now < 0 {
            return Err(ManageError::InvalidTimestamp);
        }
        let Some(digest) = recovery_code_hash(account_id, &self.secrets.session_key(), code)?
        else {
            return Ok(false);
        };
        Ok(tx.execute(
            "UPDATE recovery_codes SET used_at = ? \
             WHERE user_id = ? AND code_hmac = ? AND used_at IS NULL",
            params![now, account_id, digest],
        )? == 1)
    }

    fn replace_codes_in(
        &self,
        tx: &Transaction<'_>,
        account_id: &str,
        sid: &str,
        now: i64,
    ) -> Result<(String, Disclosure), ManageError> {
        let mut old_codes = tx.prepare("SELECT code_hmac FROM recovery_codes WHERE user_id = ?")?;
        let previous = old_codes
            .query_map([account_id], |row| row.get(0))?
            .collect::<rusqlite::Result<HashSet<String>>>()?;
        let codes = generate_recovery_codes(account_id, &self.secrets.session_key(), &previous)?;
        tx.execute("DELETE FROM recovery_codes WHERE user_id = ?", [account_id])?;
        let mut insert = tx.prepare(
            "INSERT INTO recovery_codes (user_id, code_hmac, used_at) VALUES (?, ?, NULL)",
        )?;
        for code in &codes {
            insert.execute(params![account_id, code.code_hmac])?;
        }

        let mut reference = [0; 32];
        getrandom::fill(&mut reference).map_err(|_| ManageError::Disclosure)?;
        let plaintext: Vec<_> = codes.iter().map(|code| &code.code).collect();
        let json = serde_json::to_vec(&plaintext).map_err(|_| ManageError::Disclosure)?;
        Ok((
            URL_SAFE_NO_PAD.encode(reference),
            Disclosure {
                account_id: account_id.to_owned(),
                sid_hash: token_hash(sid),
                sealed_codes: self.secrets.seal(&json),
                expires_at: now.saturating_add(DISCLOSURE_TTL_SECONDS),
            },
        ))
    }
}

fn has_second_factor(tx: &Transaction<'_>, account_id: &str) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND totp_secret IS NOT NULL)",
        [account_id],
        |row| row.get(0),
    )
}

fn current_factor(
    tx: &Transaction<'_>,
    account_id: &str,
    password_hash: &str,
) -> Result<Option<StoredFactor>, ManageError> {
    Ok(tx
        .query_row(
            "SELECT totp_secret, totp_last_step FROM users WHERE id = ? AND password_hash = ?",
            params![account_id, password_hash],
            |row| {
                Ok(StoredFactor {
                    sealed: row.get(0)?,
                    last_step: row.get(1)?,
                })
            },
        )
        .optional()?)
}

fn end_other_logins(tx: &Transaction<'_>, account_id: &str, sid: &str) -> Result<(), ManageError> {
    SessionStore::end_other_sessions_in(tx, account_id, sid)?;
    SessionStore::end_account_challenges_in(tx, account_id)?;
    Ok(())
}

fn end_recovery_links(tx: &Transaction<'_>, account_id: &str) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM email_tokens WHERE user_id = ? AND purpose = 'recovery'",
        [account_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::storage::{DATABASE_NAME, schema};

    const NOW: i64 = 1_111_111_111;
    const TTL: i64 = 3_600;
    const PASSWORD: &str = "synthetic password";
    const EMAIL: &str = "owner@example.test";
    const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    const RFC_CODE: &str = "050471";

    struct Fixture {
        _directory: TempDir,
        account_id: String,
        accounts: Accounts,
        sessions: SessionStore,
        secrets: Secrets,
        disclosures: RecoveryDisclosures,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempdir().unwrap();
            let database = directory.path().join(DATABASE_NAME);
            schema::migrate(&database, NOW).unwrap();
            let accounts = Accounts::new(database.clone());
            let account_id = accounts
                .create_first_user(EMAIL, PASSWORD, NOW)
                .unwrap()
                .unwrap();
            let secrets = Secrets::load(directory.path()).unwrap();
            Self {
                _directory: directory,
                account_id,
                accounts,
                sessions: SessionStore::new(database),
                secrets,
                disclosures: RecoveryDisclosures::default(),
            }
        }

        fn manage(&self) -> ManageAuth<'_> {
            ManageAuth::new(
                &self.accounts,
                &self.sessions,
                &self.secrets,
                &self.disclosures,
            )
        }

        fn session(&self) -> String {
            self.sessions
                .create_session(&self.account_id, TTL, NOW)
                .unwrap()
        }

        fn challenge(&self) -> String {
            self.sessions
                .create_challenge(&self.account_id, TTL, NOW)
                .unwrap()
        }

        fn enable(&self, sid: &str) -> String {
            let setup = String::from_utf8(self.secrets.seal(RFC_SECRET.as_bytes())).unwrap();
            let manage = self.manage();
            let pending = manage
                .pending_totp(&self.account_id, &setup)
                .unwrap()
                .unwrap();
            assert!(pending.secret == RFC_SECRET);
            assert!(pending.uri == totp_uri(RFC_SECRET, EMAIL));
            let outcome = manage
                .enable_totp(&self.account_id, sid, &setup, RFC_CODE, NOW)
                .unwrap();
            match outcome {
                TotpEnable::Enabled(reference) => reference,
                _ => panic!("the fixture second factor should be enabled"),
            }
        }
    }

    #[test]
    fn password_change_keeps_only_the_current_session() {
        let fixture = Fixture::new();
        let current = fixture.session();
        let other = fixture.session();
        let challenge = fixture.challenge();
        let manage = fixture.manage();
        let account_id = &fixture.account_id;
        let replacement = "replacement password";

        assert_eq!(
            manage
                .change_password(account_id, &current, "wrong", "short", "short")
                .unwrap(),
            PasswordChange::IncorrectPassword
        );
        assert_eq!(
            manage
                .change_password(account_id, &current, PASSWORD, replacement, replacement)
                .unwrap(),
            PasswordChange::Changed
        );

        let user = fixture.accounts.user(account_id).unwrap().unwrap();
        assert!(verify_password(&user.password_hash, replacement));
        assert!(
            fixture
                .sessions
                .session_account(&other, TTL, NOW)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            fixture
                .sessions
                .session_account(&current, TTL, NOW)
                .unwrap(),
            Some(account_id.clone())
        );
        assert_eq!(
            fixture.sessions.challenge_account(&challenge, NOW).unwrap(),
            None
        );
    }

    #[test]
    fn only_a_live_session_enables_the_second_factor() {
        let fixture = Fixture::new();
        let account_id = &fixture.account_id;
        let setup = String::from_utf8(fixture.secrets.seal(RFC_SECRET.as_bytes())).unwrap();
        let closed = fixture.session();
        fixture.sessions.end_session(&closed).unwrap();
        let expired = fixture
            .sessions
            .create_session(account_id, TTL, NOW - TTL)
            .unwrap();
        for sid in [closed, expired] {
            let outcome = fixture
                .manage()
                .enable_totp(account_id, &sid, &setup, RFC_CODE, NOW)
                .unwrap();
            assert!(matches!(outcome, TotpEnable::Unavailable));
        }
        let user = fixture.accounts.user(account_id).unwrap().unwrap();
        assert!(user.totp_secret.is_none());
        fixture.enable(&fixture.session());
    }

    #[test]
    fn recovery_codes_are_disclosed_once_and_replacement_retires_old_proofs() {
        let fixture = Fixture::new();
        let current = fixture.session();
        let other = fixture.session();
        let challenge = fixture.challenge();
        let account_id = &fixture.account_id;
        let reference = fixture.enable(&current);
        let manage = fixture.manage();

        assert!(
            fixture
                .sessions
                .session_account(&other, TTL, NOW)
                .unwrap()
                .is_none()
        );
        assert!(
            fixture
                .sessions
                .challenge_account(&challenge, NOW)
                .unwrap()
                .is_none()
        );
        assert!(manage.start_totp(account_id).unwrap().is_none());
        assert!(
            manage
                .take_disclosure(account_id, &other, &reference, NOW)
                .is_none()
        );
        let codes = manage
            .take_disclosure(account_id, &current, &reference, NOW)
            .unwrap();
        assert_eq!(codes.len(), 10);
        assert!(
            manage
                .take_disclosure(account_id, &current, &reference, NOW)
                .is_none()
        );
        assert!(
            manage
                .regenerate_recovery_codes(account_id, &current, PASSWORD, RFC_CODE, NOW)
                .unwrap()
                .is_none()
        );

        let replacement = manage
            .regenerate_recovery_codes(account_id, &current, PASSWORD, &codes[0], NOW)
            .unwrap()
            .unwrap();
        assert!(
            !manage
                .disable_totp(account_id, &current, PASSWORD, &codes[0], NOW)
                .unwrap()
        );
        let codes = manage
            .take_disclosure(account_id, &current, &replacement, NOW)
            .unwrap();
        assert!(
            manage
                .disable_totp(account_id, &current, PASSWORD, &codes[0], NOW)
                .unwrap()
        );
        assert_eq!(manage.remaining_recovery_codes(account_id).unwrap(), 0);
    }

    #[test]
    fn failed_account_deletion_rolls_back_recovery_code_consumption() {
        let fixture = Fixture::new();
        let current = fixture.session();
        let reference = fixture.enable(&current);
        let manage = fixture.manage();
        let account_id = &fixture.account_id;
        let codes = manage
            .take_disclosure(account_id, &current, &reference, NOW)
            .unwrap();
        assert!(matches!(
            manage.delete(account_id, PASSWORD, &codes[0], i64::MAX),
            Err(ManageError::Delete(AccountCommandError::InvalidDeletion))
        ));
        assert_eq!(manage.remaining_recovery_codes(account_id).unwrap(), 10);

        let result = manage
            .delete(account_id, PASSWORD, &codes[0], NOW)
            .unwrap()
            .unwrap();
        assert!(result.deleted);
        assert!(result.workspace_id.is_some());
        assert!(fixture.accounts.user(account_id).unwrap().is_none());
        assert!(
            fixture
                .sessions
                .session_account(&current, TTL, NOW)
                .unwrap()
                .is_none()
        );
    }
}
