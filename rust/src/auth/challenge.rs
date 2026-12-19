// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::{OptionalExtension, Transaction, params};
use thiserror::Error;

use crate::storage::accounts::{AccountError, Accounts, normalize_email};
use crate::storage::sessions::{SessionError, SessionStore};

use super::factors::{FactorError, recovery_code_hash, verify_totp_step};
use super::rate_limit::AttemptLimiter;
use super::secrets::Secrets;

const MAX_CHALLENGE_ATTEMPTS: i64 = 5;

pub enum ChallengeOutcome {
    Expired,
    Blocked {
        retry_after: u64,
        account_key: String,
    },
    Rejected {
        challenge_active: bool,
        account_key: String,
    },
    Authenticated {
        account_id: String,
        session_id: String,
        account_key: String,
    },
}

#[derive(Debug, Error)]
pub enum ChallengeError {
    #[error(transparent)]
    Account(#[from] AccountError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Factor(#[from] FactorError),
    #[error("could not open the stored second factor")]
    InvalidSecret,
}

impl From<rusqlite::Error> for ChallengeError {
    fn from(error: rusqlite::Error) -> Self {
        SessionError::from(error).into()
    }
}

pub struct ChallengeAuth<'a> {
    accounts: &'a Accounts,
    sessions: &'a SessionStore,
    secrets: &'a Secrets,
    limiter: &'a AttemptLimiter,
    ttl_seconds: i64,
}

enum CommittedAttempt {
    Rejected { challenge_active: bool },
    Authenticated { session_id: String },
}

impl<'a> ChallengeAuth<'a> {
    pub fn new(
        accounts: &'a Accounts,
        sessions: &'a SessionStore,
        secrets: &'a Secrets,
        limiter: &'a AttemptLimiter,
        ttl_seconds: i64,
    ) -> Self {
        Self {
            accounts,
            sessions,
            secrets,
            limiter,
            ttl_seconds,
        }
    }

    /// Complete the challenge extracted by the caller from the verified session cookie.
    pub fn complete(
        &self,
        ip: &str,
        challenge_id: &str,
        code: &str,
        now: i64,
    ) -> Result<ChallengeOutcome, ChallengeError> {
        if challenge_id.is_empty() {
            return Ok(ChallengeOutcome::Expired);
        }
        let owner = match self.sessions.challenge_account(challenge_id, now)? {
            Some(account_id) => self.accounts.user(&account_id)?,
            None => None,
        };
        let Some(owner) = owner else {
            self.sessions.end_challenge(challenge_id)?;
            return Ok(ChallengeOutcome::Expired);
        };

        let account_key = self.secrets.account_key(&normalize_email(&owner.email));
        let retry_after = self.limiter.retry_after(ip, Some(&account_key));
        if retry_after > 0 {
            return Ok(ChallengeOutcome::Blocked {
                retry_after,
                account_key,
            });
        }

        let attempt = self
            .sessions
            .with_write_transaction(|tx| self.finish_in(tx, challenge_id, &owner.id, code, now))?;
        match attempt {
            CommittedAttempt::Authenticated { session_id } => {
                self.limiter.record_success(&account_key, ip);
                Ok(ChallengeOutcome::Authenticated {
                    account_id: owner.id,
                    session_id,
                    account_key,
                })
            }
            CommittedAttempt::Rejected { challenge_active } => {
                self.limiter.record_failure(ip, Some(&account_key));
                Ok(ChallengeOutcome::Rejected {
                    challenge_active,
                    account_key,
                })
            }
        }
    }

    fn finish_in(
        &self,
        tx: &Transaction<'_>,
        challenge_id: &str,
        account_id: &str,
        code: &str,
        now: i64,
    ) -> Result<CommittedAttempt, ChallengeError> {
        let attempt = SessionStore::count_challenge_attempt_in(
            tx,
            challenge_id,
            MAX_CHALLENGE_ATTEMPTS,
            now,
        )?;
        let Some(attempt) = attempt.filter(|attempt| attempt.account == account_id) else {
            SessionStore::end_challenge_in(tx, challenge_id)?;
            return Ok(CommittedAttempt::Rejected {
                challenge_active: false,
            });
        };
        let factor = tx
            .query_row(
                "SELECT totp_secret, totp_last_step FROM users WHERE id = ?",
                [account_id],
                |row| Ok((row.get::<_, Option<Vec<u8>>>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;

        if let Some((Some(sealed), last_step)) = factor.as_ref()
            && self.consume_factor_in(tx, account_id, sealed, *last_step, code, now)?
        {
            SessionStore::end_challenge_in(tx, challenge_id)?;
            let session_id =
                SessionStore::create_session_in(tx, account_id, self.ttl_seconds, now)?;
            return Ok(CommittedAttempt::Authenticated { session_id });
        }

        let challenge_active = factor.is_some() && !attempt.exhausted;
        if !challenge_active {
            SessionStore::end_challenge_in(tx, challenge_id)?;
        }
        Ok(CommittedAttempt::Rejected { challenge_active })
    }

    fn consume_factor_in(
        &self,
        tx: &Transaction<'_>,
        account_id: &str,
        sealed: &[u8],
        last_step: i64,
        code: &str,
        now: i64,
    ) -> Result<bool, ChallengeError> {
        let clear = self
            .secrets
            .unseal(sealed)
            .ok_or(ChallengeError::InvalidSecret)?;
        let secret = std::str::from_utf8(&clear).map_err(|_| ChallengeError::InvalidSecret)?;
        if let Some(step) = verify_totp_step(secret, code, last_step, now) {
            return Ok(tx.execute(
                "UPDATE users SET totp_last_step = ? WHERE id = ? AND totp_last_step < ?",
                params![step, account_id, step],
            )? == 1);
        }

        let Some(code_hmac) = recovery_code_hash(account_id, &self.secrets.session_key(), code)?
        else {
            return Ok(false);
        };
        Ok(tx.execute(
            "UPDATE recovery_codes SET used_at = ? \
             WHERE user_id = ? AND code_hmac = ? AND used_at IS NULL",
            params![now, account_id, code_hmac],
        )? == 1)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::storage::{DATABASE_NAME, schema};

    const NOW: i64 = 1_111_111_111;
    const TTL: i64 = 3600;
    const IP: &str = "192.0.2.14";
    const RFC_SECRET: &[u8] = b"GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    const RFC_CODE: &str = "050471";
    const RECOVERY_CODE: &str = "2345ABCD";

    struct Fixture {
        _directory: TempDir,
        accounts: Accounts,
        sessions: SessionStore,
        secrets: Secrets,
        limiter: AttemptLimiter,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempdir().unwrap();
            let database = directory.path().join(DATABASE_NAME);
            schema::migrate(&database, NOW).unwrap();
            let accounts = Accounts::new(database.clone());
            let sessions = SessionStore::new(database);
            let secrets = Secrets::load(directory.path()).unwrap();
            let sealed = secrets.seal(RFC_SECRET);
            let digest = recovery_code_hash("owner", &secrets.session_key(), RECOVERY_CODE)
                .unwrap()
                .unwrap();
            sessions
                .with_write_transaction(|tx| -> Result<(), SessionError> {
                    tx.execute(
                        "INSERT INTO users (id, email, password_hash, totp_secret, created_at, workspace_id) \
                         VALUES ('owner', ' Owner@Example.Invalid ', 'synthetic', ?, 1, \
                         (SELECT id FROM workspaces WHERE lan_access = 1))",
                        [sealed],
                    )?;
                    tx.execute(
                        "INSERT INTO recovery_codes (user_id, code_hmac) VALUES ('owner', ?)",
                        [digest],
                    )?;
                    Ok(())
                })
                .unwrap();
            Self {
                _directory: directory,
                accounts,
                sessions,
                secrets,
                limiter: AttemptLimiter::default(),
            }
        }

        fn auth(&self) -> ChallengeAuth<'_> {
            ChallengeAuth::new(
                &self.accounts,
                &self.sessions,
                &self.secrets,
                &self.limiter,
                TTL,
            )
        }

        fn challenge(&self) -> String {
            self.sessions.create_challenge("owner", 300, NOW).unwrap()
        }

        fn account_key(&self) -> String {
            self.secrets.account_key("owner@example.invalid")
        }
    }

    #[test]
    fn totp_proof_opens_one_session_and_consumes_its_step() {
        let fixture = Fixture::new();
        let auth = fixture.auth();
        let challenge = fixture.challenge();
        let ChallengeOutcome::Authenticated {
            account_id,
            session_id,
            account_key,
        } = auth.complete(IP, &challenge, RFC_CODE, NOW).unwrap()
        else {
            panic!("expected an authenticated second step");
        };
        assert_eq!(account_id, "owner");
        assert_eq!(account_key, fixture.account_key());
        assert_eq!(
            fixture
                .sessions
                .session_account(&session_id, TTL, NOW)
                .unwrap()
                .as_deref(),
            Some("owner")
        );
        assert!(
            fixture
                .sessions
                .challenge_account(&challenge, NOW)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            auth.complete(IP, &fixture.challenge(), RFC_CODE, NOW)
                .unwrap(),
            ChallengeOutcome::Rejected {
                challenge_active: true,
                ..
            }
        ));
    }

    #[test]
    fn failed_session_insert_rolls_back_recovery_consumption_and_attempt() {
        let fixture = Fixture::new();
        let auth = fixture.auth();
        let challenge = fixture.challenge();
        fixture
            .sessions
            .with_write_transaction(|tx| -> Result<(), SessionError> {
                tx.execute_batch(
                    "CREATE TRIGGER reject_login BEFORE INSERT ON auth_sessions \
                     BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
                )?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            auth.complete(IP, &challenge, RECOVERY_CODE, NOW),
            Err(ChallengeError::Session(SessionError::Database))
        ));
        let state = fixture
            .sessions
            .with_write_transaction(|tx| -> Result<_, SessionError> {
                let state = tx.query_row(
                    "SELECT auth_challenges.attempts, recovery_codes.used_at \
                     FROM auth_challenges JOIN recovery_codes \
                     ON recovery_codes.user_id = auth_challenges.account",
                    [],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
                )?;
                tx.execute_batch("DROP TRIGGER reject_login")?;
                Ok(state)
            })
            .unwrap();
        assert_eq!(state, (0, None));
        assert!(matches!(
            auth.complete(IP, &challenge, RECOVERY_CODE, NOW).unwrap(),
            ChallengeOutcome::Authenticated { .. }
        ));
        assert!(matches!(
            auth.complete(IP, &fixture.challenge(), RECOVERY_CODE, NOW)
                .unwrap(),
            ChallengeOutcome::Rejected { .. }
        ));
    }

    #[test]
    fn blocked_proof_does_not_count_and_expired_challenge_is_removed() {
        let fixture = Fixture::new();
        let challenge = fixture.challenge();
        for _ in 0..10 {
            fixture.limiter.record_failure(IP, None);
        }
        let auth = fixture.auth();
        assert!(matches!(
            auth.complete(IP, &challenge, RFC_CODE, NOW).unwrap(),
            ChallengeOutcome::Blocked { retry_after, .. } if retry_after > 0
        ));
        let attempts = fixture
            .sessions
            .with_write_transaction(|tx| -> Result<i64, SessionError> {
                Ok(tx.query_row("SELECT attempts FROM auth_challenges", [], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(attempts, 0);
        assert!(matches!(
            auth.complete(IP, &challenge, RFC_CODE, NOW + 300).unwrap(),
            ChallengeOutcome::Expired
        ));
        assert!(
            fixture
                .sessions
                .challenge_account(&challenge, NOW)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn fifth_failed_proof_ends_the_challenge() {
        let fixture = Fixture::new();
        let auth = fixture.auth();
        let challenge = fixture.challenge();
        for attempt in 1..=MAX_CHALLENGE_ATTEMPTS {
            let ChallengeOutcome::Rejected {
                challenge_active,
                account_key,
            } = auth.complete(IP, &challenge, "", NOW).unwrap()
            else {
                panic!("expected a rejected second step");
            };
            assert_eq!(challenge_active, attempt < MAX_CHALLENGE_ATTEMPTS);
            assert_eq!(account_key, fixture.account_key());
        }
        assert!(matches!(
            auth.complete(IP, &challenge, RFC_CODE, NOW).unwrap(),
            ChallengeOutcome::Expired
        ));
    }
}
