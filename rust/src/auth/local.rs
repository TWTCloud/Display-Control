// SPDX-License-Identifier: AGPL-3.0-only

//! Password sign-in for the controller's local login modes.

use std::borrow::Cow;

use rusqlite::{OptionalExtension, params};
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::storage::accounts::{Account, AccountError, Accounts, normalize_email};
use crate::storage::sessions::{SHARED_PASSWORD_ACCOUNT, SessionError, SessionStore};

use super::password::verify_password;
use super::rate_limit::AttemptLimiter;
use super::secrets::Secrets;

const SHARED_PASSWORD_SESSION_SECONDS: i64 = 31 * 24 * 3600;
const TOTP_PENDING_SECONDS: i64 = 300;

pub enum LoginMode<'a> {
    SharedPassword {
        password: &'a str,
    },
    Email {
        dummy_hash: &'a str,
        session_seconds: i64,
    },
}

impl LoginMode<'_> {
    pub fn session_seconds(&self) -> i64 {
        match self {
            Self::SharedPassword { .. } => SHARED_PASSWORD_SESSION_SECONDS,
            Self::Email {
                session_seconds, ..
            } => *session_seconds,
        }
    }
}

pub enum LoginOutcome {
    Refused,
    Throttled { retry_after: u64 },
    Challenge { challenge: String },
    Authenticated { account: String, sid: String },
}

#[derive(Debug, Error)]
pub enum LoginError {
    #[error(transparent)]
    Account(#[from] AccountError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

pub struct LocalAuth<'a> {
    accounts: &'a Accounts,
    sessions: &'a SessionStore,
    secrets: &'a Secrets,
    limiter: &'a AttemptLimiter,
    mode: LoginMode<'a>,
}

impl<'a> LocalAuth<'a> {
    pub fn new(
        accounts: &'a Accounts,
        sessions: &'a SessionStore,
        secrets: &'a Secrets,
        limiter: &'a AttemptLimiter,
        mode: LoginMode<'a>,
    ) -> Self {
        Self {
            accounts,
            sessions,
            secrets,
            limiter,
            mode,
        }
    }

    pub fn sign_in(
        &self,
        ip: &str,
        email: &str,
        password: &str,
        now: i64,
    ) -> Result<LoginOutcome, LoginError> {
        let account_key = match &self.mode {
            LoginMode::SharedPassword { .. } => Cow::Borrowed(SHARED_PASSWORD_ACCOUNT),
            LoginMode::Email { .. } => {
                Cow::Owned(self.secrets.account_key(&normalize_email(email)))
            }
        };
        let retry_after = self.limiter.retry_after(ip, Some(account_key.as_ref()));
        if retry_after > 0 {
            return Ok(LoginOutcome::Throttled { retry_after });
        }

        let outcome = match &self.mode {
            LoginMode::SharedPassword {
                password: configured,
            } => {
                if bool::from(password.as_bytes().ct_eq(configured.as_bytes())) {
                    let account = SHARED_PASSWORD_ACCOUNT.to_owned();
                    let sid =
                        self.sessions
                            .create_session(&account, self.mode.session_seconds(), now)?;
                    LoginOutcome::Authenticated { account, sid }
                } else {
                    LoginOutcome::Refused
                }
            }
            LoginMode::Email { dummy_hash, .. } => {
                let user = self.accounts.user_by_email(email)?;
                let hash = user
                    .as_ref()
                    .map_or(*dummy_hash, |record| record.password_hash.as_str());
                let verified = verify_password(hash, password);
                match user.filter(|_| verified) {
                    Some(user) => self.open(&user, now)?,
                    None => LoginOutcome::Refused,
                }
            }
        };
        match &outcome {
            LoginOutcome::Refused => self.limiter.record_failure(ip, Some(account_key.as_ref())),
            LoginOutcome::Authenticated { .. } => {
                self.limiter.record_success(account_key.as_ref(), ip);
            }
            // Keep the counters until the second factor has been verified.
            LoginOutcome::Challenge { .. } | LoginOutcome::Throttled { .. } => {}
        }
        Ok(outcome)
    }

    /// Open what the account allows now: it may have changed while its password was checked.
    fn open(&self, user: &Account, now: i64) -> Result<LoginOutcome, SessionError> {
        self.sessions.with_write_transaction(|tx| {
            let second_factor = tx
                .query_row(
                    "SELECT totp_secret IS NOT NULL FROM users WHERE id = ? AND password_hash = ?",
                    params![user.id, user.password_hash],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(match second_factor {
                None => LoginOutcome::Refused,
                Some(true) => LoginOutcome::Challenge {
                    challenge: SessionStore::create_challenge_in(
                        tx,
                        &user.id,
                        TOTP_PENDING_SECONDS,
                        now,
                    )?,
                },
                Some(false) => LoginOutcome::Authenticated {
                    account: user.id.clone(),
                    sid: SessionStore::create_session_in(
                        tx,
                        &user.id,
                        self.mode.session_seconds(),
                        now,
                    )?,
                },
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::auth::password::hash_password;
    use crate::storage::{DATABASE_NAME, schema};

    const NOW: i64 = 1_800_000_000;
    const IP: &str = "192.0.2.1";
    const EMAIL: &str = "operator@example.test";
    const PASSWORD: &str = "fixture-display-password";

    struct Fixture {
        directory: tempfile::TempDir,
        accounts: Accounts,
        sessions: SessionStore,
        secrets: Secrets,
        limiter: AttemptLimiter,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join(DATABASE_NAME);
            schema::migrate(&path, NOW).unwrap();
            let secrets = Secrets::load(directory.path()).unwrap();
            Self {
                directory,
                accounts: Accounts::new(path.clone()),
                sessions: SessionStore::new(path),
                secrets,
                limiter: AttemptLimiter::default(),
            }
        }

        fn auth<'a>(&'a self, mode: LoginMode<'a>) -> LocalAuth<'a> {
            LocalAuth::new(
                &self.accounts,
                &self.sessions,
                &self.secrets,
                &self.limiter,
                mode,
            )
        }
    }

    #[test]
    fn shared_password_opens_the_reserved_account_for_thirty_one_days() {
        let fixture = Fixture::new();
        let auth = fixture.auth(LoginMode::SharedPassword { password: PASSWORD });
        assert!(matches!(
            auth.sign_in(IP, EMAIL, "other fixture password", NOW)
                .unwrap(),
            LoginOutcome::Refused
        ));
        let LoginOutcome::Authenticated { account, sid } =
            auth.sign_in(IP, EMAIL, PASSWORD, NOW).unwrap()
        else {
            panic!("the shared password should open a session");
        };
        assert_eq!(account, "admin");
        let ttl = 31 * 24 * 3600;
        assert_eq!(
            fixture.sessions.session_account(&sid, ttl, NOW).unwrap(),
            Some(account)
        );
        assert_eq!(
            fixture
                .sessions
                .session_account(&sid, ttl, NOW + ttl)
                .unwrap(),
            None
        );

        for _ in 0..10 {
            fixture.limiter.record_failure(IP, None);
        }
        assert!(matches!(
            auth.sign_in(IP, EMAIL, PASSWORD, NOW).unwrap(),
            LoginOutcome::Throttled { retry_after } if retry_after > 0
        ));
    }

    #[test]
    fn a_sign_in_follows_the_account_in_place_when_it_ends() {
        let fixture = Fixture::new();
        let id = fixture
            .accounts
            .create_first_user(EMAIL, PASSWORD, NOW)
            .unwrap()
            .unwrap();
        let auth = fixture.auth(LoginMode::Email {
            dummy_hash: "",
            session_seconds: 3600,
        });
        let db = Connection::open(fixture.directory.path().join(DATABASE_NAME)).unwrap();
        let factor = fixture.secrets.seal(b"fixture totp seed");

        // The account read before its password is checked can change meanwhile.
        let verified = fixture.accounts.user(&id).unwrap().unwrap();
        db.execute("UPDATE users SET totp_secret = ?", [&factor])
            .unwrap();
        assert!(matches!(
            auth.open(&verified, NOW).unwrap(),
            LoginOutcome::Challenge { .. }
        ));
        for second_factor in [None, Some(&factor)] {
            db.execute(
                "UPDATE users SET password_hash = 'replaced', totp_secret = ?",
                [second_factor],
            )
            .unwrap();
            assert!(matches!(
                auth.open(&verified, NOW).unwrap(),
                LoginOutcome::Refused
            ));
        }
        let sessions: i64 = db
            .query_row("SELECT COUNT(*) FROM auth_sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sessions, 0);
    }

    #[test]
    fn named_account_sign_in_uses_the_dummy_hash_and_defers_second_factor_sessions() {
        let fixture = Fixture::new();
        let id = fixture
            .accounts
            .create_first_user(EMAIL, PASSWORD, NOW)
            .unwrap()
            .unwrap();
        let dummy_password = "fixture-absent-user-password";
        let dummy_hash = hash_password(dummy_password).unwrap();
        let auth = fixture.auth(LoginMode::Email {
            dummy_hash: &dummy_hash,
            session_seconds: 3600,
        });
        assert!(matches!(
            auth.sign_in(IP, "unknown@example.test", dummy_password, NOW)
                .unwrap(),
            LoginOutcome::Refused
        ));
        let LoginOutcome::Authenticated { account, sid } = auth
            .sign_in(IP, " OPERATOR@EXAMPLE.TEST ", PASSWORD, NOW)
            .unwrap()
        else {
            panic!("the named account should open a session");
        };
        assert_eq!(account, id);
        assert_eq!(
            fixture.sessions.session_account(&sid, 3600, NOW).unwrap(),
            Some(id.clone())
        );

        let db = Connection::open(fixture.directory.path().join(DATABASE_NAME)).unwrap();
        db.execute(
            "UPDATE users SET totp_secret = ? WHERE id = ?",
            params![fixture.secrets.seal(b"fixture totp seed"), id],
        )
        .unwrap();
        let LoginOutcome::Challenge { challenge } = auth.sign_in(IP, EMAIL, PASSWORD, NOW).unwrap()
        else {
            panic!("the second factor should be requested before opening a session");
        };
        let sessions: i64 = db
            .query_row("SELECT COUNT(*) FROM auth_sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sessions, 1);
        assert_eq!(
            fixture.sessions.challenge_account(&challenge, NOW).unwrap(),
            Some(id)
        );
        assert_eq!(
            fixture
                .sessions
                .challenge_account(&challenge, NOW + 300)
                .unwrap(),
            None
        );
    }
}
