// SPDX-License-Identifier: AGPL-3.0-only

//! E-mail confirmation and recovery share a send budget and use single-use proofs.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use data_encoding::HEXLOWER;
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::{OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};
use sha2::Sha256;
use thiserror::Error;

use super::password::{hash_password, verify_password};
use super::rate_limit::source_text;
use super::ui::Locale;
use crate::mail::{MailDispatcher, valid_mailbox};
use crate::storage::accounts::{MIN_EMAIL_MODE_PASSWORD, insert_account, normalize_email};
use crate::storage::sessions::token_hash;
use crate::storage::{api_tokens, connect, schema, version};

const SIGNUP_SECONDS: i64 = 24 * 3600;
const RECOVERY_SECONDS: i64 = 3600;
const SEND_WINDOW: Duration = Duration::from_secs(3600);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EmailError {
    #[error("invalid_email")]
    InvalidEmail,
    #[error("weak_password")]
    WeakPassword,
    #[error("invalid_email_token")]
    InvalidToken,
    #[error("too_many_attempts")]
    RateLimited { retry_after: u64 },
    #[error("email_unavailable")]
    Unavailable,
}

impl From<rusqlite::Error> for EmailError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}

type EnqueueMail = dyn Fn(&str, &str, &str) + Send + Sync;

pub struct EmailAccounts {
    path: PathBuf,
    public_url: String,
    enqueue: Box<EnqueueMail>,
    secret: [u8; 32],
    clock: Box<dyn Fn() -> Duration + Send + Sync>,
    budget: Mutex<SendBudget>,
}

impl EmailAccounts {
    pub fn new(
        path: PathBuf,
        public_url: &str,
        mailer: Arc<MailDispatcher>,
        secret: [u8; 32],
    ) -> Result<Self, EmailError> {
        let public_url = public_url.trim();
        let (_, authority) = public_url
            .split_once("://")
            .ok_or(EmailError::Unavailable)?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        let is_https =
            url::Url::parse(public_url).is_ok_and(|url| url.scheme() == "https" && url.has_host());
        if authority.contains(['/', '\\', '@', '?', '#'])
            || authority
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || !is_https
        {
            return Err(EmailError::Unavailable);
        }
        Ok(Self {
            path,
            public_url: format!("https://{authority}"),
            enqueue: Box::new(move |recipient, subject, body| {
                mailer.enqueue(recipient, subject, body);
            }),
            secret,
            clock: Box::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
            }),
            budget: Mutex::default(),
        })
    }

    pub fn request_signup(
        &self,
        email: &str,
        password: &str,
        ip: &str,
        locale: Locale,
    ) -> Result<(), EmailError> {
        let (email, key) = self.address(email, ip)?;
        validate_password(password)?;
        let password_hash = hash_password(password).map_err(|_| EmailError::Unavailable)?;
        let token = self.write(|db| {
            if account_exists(db, &email)? {
                return Ok(None);
            }
            self.pending(db, &email, Pending::Signup(&password_hash))
                .map(Some)
        })?;
        let (subject, body) = signup_message(locale, &self.public_url, token.as_deref());
        (self.enqueue)(&email, subject, &body);
        log_request("signup_pending", ip, &key);
        Ok(())
    }

    pub fn confirm_signup(&self, token: &str, password: &str) -> Result<String, EmailError> {
        let token = validated_hash(token)?;
        let expected = self.write(|db| {
            self.valid_token(db, &token, Purpose::Signup)?
                .password_hash
                .ok_or(EmailError::InvalidToken)
        })?;
        if !verify_password(&expected, password) {
            return Err(EmailError::InvalidToken);
        }
        let (account, email) = self.write(|db| {
            let record = self.valid_token(db, &token, Purpose::Signup)?;
            if record.password_hash.as_deref() != Some(expected.as_str())
                || account_exists(db, &record.email)?
            {
                return Err(EmailError::InvalidToken);
            }
            let now = self.timestamp();
            let account = insert_account(db, &record.email, &expected, now, false, false)?;
            db.execute(
                "UPDATE email_tokens SET used_at = ? WHERE email = ? AND purpose = 'signup'
                 AND used_at IS NULL",
                params![now, record.email],
            )?;
            Ok((account, record.email))
        })?;
        eprintln!(
            "auth event=signup_confirmed user={}",
            self.email_key(&email)
        );
        Ok(account)
    }

    pub fn request_recovery(
        &self,
        email: &str,
        ip: &str,
        locale: Locale,
    ) -> Result<(), EmailError> {
        let (email, key) = self.address(email, ip)?;
        let token = self.write(|db| {
            let Some(user_id) = unmanaged_account(db, &email)? else {
                return Ok(None);
            };
            self.pending(db, &email, Pending::Recovery(&user_id))
                .map(Some)
        })?;
        if let Some(token) = token {
            let (subject, body) = recovery_message(locale, &self.public_url, &token);
            (self.enqueue)(&email, subject, &body);
        }
        log_request("recovery_requested", ip, &key);
        Ok(())
    }

    pub fn confirm_recovery(&self, token: &str, password: &str) -> Result<(), EmailError> {
        validate_password(password)?;
        let token = validated_hash(token)?;
        self.write(|db| self.valid_token(db, &token, Purpose::Recovery))?;
        let password_hash = hash_password(password).map_err(|_| EmailError::Unavailable)?;
        let email = self.write(|db| {
            let record = self.valid_token(db, &token, Purpose::Recovery)?;
            let account = record.user_id.ok_or(EmailError::InvalidToken)?;
            if unmanaged_account(db, &record.email)?.as_deref() != Some(account.as_str()) {
                return Err(EmailError::InvalidToken);
            }
            db.execute(
                "UPDATE users SET password_hash = ? WHERE id = ?",
                params![password_hash, account],
            )?;
            db.execute("DELETE FROM auth_sessions WHERE account = ?", [&account])?;
            db.execute("DELETE FROM auth_challenges WHERE account = ?", [&account])?;
            api_tokens::revoke_all(db, &account)?;
            db.execute(
                "UPDATE email_tokens SET used_at = ? WHERE user_id = ? AND purpose = 'recovery'
                 AND used_at IS NULL",
                params![self.timestamp(), account],
            )?;
            Ok(record.email)
        })?;
        eprintln!("auth event=recovery_done user={}", self.email_key(&email));
        Ok(())
    }

    fn address(&self, value: &str, ip: &str) -> Result<(String, String), EmailError> {
        let email = normalize_email(value);
        let key = self.email_key(&email);
        self.budget
            .lock()
            .map_err(|_| EmailError::Unavailable)?
            .take(ip, &key, (self.clock)())?;
        if !valid_signup_email(&email) {
            return Err(EmailError::InvalidEmail);
        }
        Ok((email, key))
    }

    fn timestamp(&self) -> i64 {
        i64::try_from((self.clock)().as_secs()).unwrap_or(i64::MAX)
    }

    fn email_key(&self, email: &str) -> String {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.secret)
            .expect("HMAC accepts a 32-byte key");
        mac.update(email.as_bytes());
        HEXLOWER.encode(&mac.finalize().into_bytes()[..12])
    }

    fn write<T>(
        &self,
        operation: impl FnOnce(&Transaction<'_>) -> Result<T, EmailError>,
    ) -> Result<T, EmailError> {
        let mut db = connect(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version(&tx)? != schema::LATEST {
            return Err(EmailError::Unavailable);
        }
        let result = operation(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    fn pending(
        &self,
        db: &Transaction<'_>,
        email: &str,
        pending: Pending<'_>,
    ) -> Result<String, EmailError> {
        let (purpose, password_hash, user_id, ttl) = match pending {
            Pending::Signup(hash) => (Purpose::Signup, Some(hash), None, SIGNUP_SECONDS),
            Pending::Recovery(account) => {
                (Purpose::Recovery, None, Some(account), RECOVERY_SECONDS)
            }
        };
        let now = self.timestamp();
        db.execute("DELETE FROM email_tokens WHERE expires_at <= ?", [now])?;
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| EmailError::Unavailable)?;
        let token = URL_SAFE_NO_PAD.encode(bytes);
        db.execute(
            "INSERT INTO email_tokens (id_hash, purpose, email, password_hash, user_id, expires_at)
             VALUES (?, ?, ?, ?, ?, ?)",
            params![
                token_hash(&token),
                purpose.as_str(),
                email,
                password_hash,
                user_id,
                now.saturating_add(ttl)
            ],
        )?;
        Ok(token)
    }

    fn valid_token(
        &self,
        db: &Transaction<'_>,
        hash: &str,
        purpose: Purpose,
    ) -> Result<TokenRecord, EmailError> {
        db.query_row(
            "SELECT email, password_hash, user_id FROM email_tokens WHERE id_hash = ?
             AND purpose = ? AND used_at IS NULL AND expires_at > ?",
            params![hash, purpose.as_str(), self.timestamp()],
            |row| {
                Ok(TokenRecord {
                    email: row.get(0)?,
                    password_hash: row.get(1)?,
                    user_id: row.get(2)?,
                })
            },
        )
        .optional()?
        .ok_or(EmailError::InvalidToken)
    }
}

enum Pending<'a> {
    Signup(&'a str),
    Recovery(&'a str),
}

enum Purpose {
    Signup,
    Recovery,
}

impl Purpose {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Signup => "signup",
            Self::Recovery => "recovery",
        }
    }
}

struct TokenRecord {
    email: String,
    password_hash: Option<String>,
    user_id: Option<String>,
}

fn account_exists(db: &Transaction<'_>, email: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM users WHERE email = ?)",
        [email],
        |row| row.get(0),
    )
}

fn unmanaged_account(db: &Transaction<'_>, email: &str) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT id FROM users WHERE email = ? AND config_managed = 0",
        [email],
        |row| row.get(0),
    )
    .optional()
}

fn valid_signup_email(email: &str) -> bool {
    valid_mailbox(email)
        && email
            .split_once('@')
            .is_some_and(|(_, domain)| domain.contains('.'))
}

fn validate_password(password: &str) -> Result<(), EmailError> {
    if password.chars().count() < MIN_EMAIL_MODE_PASSWORD {
        return Err(EmailError::WeakPassword);
    }
    Ok(())
}

pub fn valid_email_token(token: &str) -> bool {
    token.len() == 43
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn validated_hash(token: &str) -> Result<String, EmailError> {
    if !valid_email_token(token) {
        return Err(EmailError::InvalidToken);
    }
    Ok(token_hash(token))
}

#[derive(PartialEq, Eq, Hash)]
enum Scope {
    Ip(String),
    Recipient(String),
    Instance,
}

#[derive(Default)]
struct SendBudget {
    history: HashMap<Scope, VecDeque<Duration>>,
}

impl SendBudget {
    fn take(&mut self, ip: &str, recipient: &str, now: Duration) -> Result<(), EmailError> {
        self.history.retain(|_, entries| {
            while entries
                .front()
                .is_some_and(|time| time.saturating_add(SEND_WINDOW) <= now)
            {
                entries.pop_front();
            }
            !entries.is_empty()
        });
        let limits = [
            (Scope::Ip(source_text(ip)), 5),
            (Scope::Recipient(recipient.to_owned()), 3),
            (Scope::Instance, 200),
        ];
        let wait = limits
            .iter()
            .filter_map(|(scope, maximum)| {
                self.history
                    .get(scope)
                    .filter(|entries| entries.len() >= *maximum)
                    .and_then(VecDeque::front)
            })
            .map(|first| first.saturating_add(SEND_WINDOW).saturating_sub(now))
            .max()
            .unwrap_or_default();
        if !wait.is_zero() {
            return Err(EmailError::RateLimited {
                retry_after: wait.as_secs() + u64::from(wait.subsec_nanos() != 0),
            });
        }
        for (scope, _) in limits {
            self.history.entry(scope).or_default().push_back(now);
        }
        Ok(())
    }
}

fn log_request(event: &str, ip: &str, key: &str) {
    let ip = ip
        .parse::<IpAddr>()
        .map_or_else(|_| "-".to_owned(), |address| address.to_string());
    eprintln!("auth event={event} ip={ip} user={key}");
}

fn signup_message(locale: Locale, url: &str, token: Option<&str>) -> (&'static str, String) {
    match (locale, token) {
        (Locale::French, None) => (
            "Votre compte TWT Cast",
            format!(
                "Un compte existe déjà pour cette adresse.\n\nConnexion : {url}/login\n\
                     Mot de passe oublié : {url}/recover\n"
            ),
        ),
        (Locale::French, Some(token)) => (
            "Confirmez votre adresse e-mail",
            format!(
                "Confirmez votre adresse pour activer votre compte TWT Cast.\n\n\
                     {url}/join#t={token}\n\nCe lien est valable 24 heures. \
                     Pour finaliser, ressaisissez le mot de passe choisi à l’inscription. \
                     Si vous n’avez pas demandé ce compte, ignorez ce message.\n"
            ),
        ),
        (Locale::English, None) => (
            "Your TWT Cast account",
            format!(
                "An account already exists for this address.\n\nSign in: {url}/login\n\
                     Forgot your password: {url}/recover\n"
            ),
        ),
        (Locale::English, Some(token)) => (
            "Confirm your email address",
            format!(
                "Confirm your address to activate your TWT Cast account.\n\n\
                     {url}/join#t={token}\n\nThis link is valid for 24 hours. \
                     To finish, re-enter the password you chose when signing up. \
                     If you did not request this account, ignore this message.\n"
            ),
        ),
    }
}

fn recovery_message(locale: Locale, url: &str, token: &str) -> (&'static str, String) {
    match locale {
        Locale::French => (
            "Réinitialisez votre mot de passe",
            format!(
                "Pour choisir un nouveau mot de passe TWT Cast :\n\n\
                     {url}/recover#t={token}\n\n\
                     Ce lien est valable une heure. Le second facteur reste actif.\n\
                     Si vous n’avez rien demandé, ignorez ce message.\n"
            ),
        ),
        Locale::English => (
            "Reset your password",
            format!(
                "To choose a new TWT Cast password:\n\n\
                     {url}/recover#t={token}\n\n\
                     This link is valid for one hour. Your second factor remains enabled.\n\
                     If you did not request this, ignore this message.\n"
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use rusqlite::Connection;
    use tempfile::TempDir;

    use super::*;
    use crate::auth::manage::{ManageAuth, PasswordChange, RecoveryDisclosures};
    use crate::auth::secrets::Secrets;
    use crate::storage::DATABASE_NAME;
    use crate::storage::accounts::Accounts;
    use crate::storage::sessions::SessionStore;

    const NOW: u64 = 10_000;
    const URL: &str = "https://controller.example.test";
    const EMAIL: &str = "reader@example.test";
    const IP: &str = "203.0.113.1";
    const PASSWORD: &str = "synthetic-password";
    const NEW_PASSWORD: &str = "synthetic-next-password";

    type Message = (String, String, String);

    struct Fixture {
        _directory: TempDir,
        service: EmailAccounts,
        outbox: Arc<Mutex<Vec<Message>>>,
        clock: Arc<AtomicU64>,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join(DATABASE_NAME);
            schema::migrate(&path, NOW as i64).unwrap();
            let outbox = Arc::new(Mutex::new(Vec::new()));
            let messages = outbox.clone();
            let clock = Arc::new(AtomicU64::new(NOW));
            let wall_clock = clock.clone();
            let service = EmailAccounts {
                path,
                public_url: URL.to_owned(),
                enqueue: Box::new(move |recipient, subject, body| {
                    messages.lock().unwrap().push((
                        recipient.to_owned(),
                        subject.to_owned(),
                        body.to_owned(),
                    ));
                }),
                secret: [17; 32],
                clock: Box::new(move || Duration::from_secs(wall_clock.load(Ordering::Relaxed))),
                budget: Mutex::default(),
            };
            Self {
                _directory: directory,
                service,
                outbox,
                clock,
            }
        }

        fn token(&self) -> String {
            let outbox = self.outbox.lock().unwrap();
            let (_, _, body) = outbox.last().unwrap();
            let (_, after_fragment) = body.split_once("#t=").unwrap();
            after_fragment.lines().next().unwrap().to_owned()
        }
    }

    #[test]
    fn signup_uses_pending_hashes_and_rolls_back_failed_activation() {
        let fixture = Fixture::new();
        let service = &fixture.service;
        let accounts = Accounts::new(service.path.clone());
        service
            .request_signup("Reader@Example.Test", PASSWORD, IP, Locale::French)
            .unwrap();
        let token = fixture.token();
        assert!(valid_email_token(&token));
        assert_eq!(accounts.user_count().unwrap(), 0);
        let db = Connection::open(&service.path).unwrap();
        let (stored_hash, password_hash): (String, String) = db
            .query_row(
                "SELECT id_hash, password_hash FROM email_tokens",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored_hash, token_hash(&token));
        assert!(verify_password(&password_hash, PASSWORD));
        assert_eq!(
            service.confirm_signup(&token, NEW_PASSWORD),
            Err(EmailError::InvalidToken)
        );

        db.execute_batch(
            "CREATE TRIGGER reject_test_account BEFORE INSERT ON users
             BEGIN SELECT RAISE(ABORT, 'fixture error'); END;",
        )
        .unwrap();
        assert_eq!(
            service.confirm_signup(&token, PASSWORD),
            Err(EmailError::Unavailable)
        );
        let workspaces: i64 = db
            .query_row("SELECT COUNT(*) FROM workspaces", [], |row| row.get(0))
            .unwrap();
        assert_eq!(workspaces, 1);
        db.execute_batch("DROP TRIGGER reject_test_account")
            .unwrap();
        let account = service.confirm_signup(&token, PASSWORD).unwrap();
        let user = accounts.user(&account).unwrap().unwrap();
        assert_eq!(user.email, EMAIL);
        assert!(!accounts.lan_access(&user.workspace_id.unwrap()).unwrap());
        assert_eq!(
            service.confirm_signup(&token, PASSWORD),
            Err(EmailError::InvalidToken)
        );
    }

    #[test]
    fn recovery_revokes_live_sessions_and_other_proofs_and_keeps_totp() {
        let fixture = Fixture::new();
        let service = &fixture.service;
        let accounts = Accounts::new(service.path.clone());
        let account = accounts
            .create_account(EMAIL, PASSWORD, NOW as i64)
            .unwrap()
            .unwrap();
        let sessions = SessionStore::new(service.path.clone());
        let sid = sessions.create_session(&account, 600, NOW as i64).unwrap();
        let challenge = sessions
            .create_challenge(&account, 600, NOW as i64)
            .unwrap();
        let db = Connection::open(&service.path).unwrap();
        api_tokens::create(&db, &account, "fixture", None, NOW as i64).unwrap();
        db.execute(
            "UPDATE users SET totp_secret = ?, totp_last_step = 55 WHERE id = ?",
            params![b"fixture".as_slice(), account],
        )
        .unwrap();

        service.request_recovery(EMAIL, IP, Locale::French).unwrap();
        let first = fixture.token();
        service
            .request_recovery(EMAIL, IP, Locale::English)
            .unwrap();
        let second = fixture.token();
        assert_eq!(
            service.confirm_signup(&second, PASSWORD),
            Err(EmailError::InvalidToken)
        );
        assert_eq!(
            service.confirm_recovery(&first, "too short"),
            Err(EmailError::WeakPassword)
        );
        service.confirm_recovery(&first, NEW_PASSWORD).unwrap();
        assert_eq!(
            service.confirm_recovery(&second, PASSWORD),
            Err(EmailError::InvalidToken)
        );
        assert!(
            sessions
                .session_account(&sid, 600, NOW as i64)
                .unwrap()
                .is_none()
        );
        assert!(
            sessions
                .challenge_account(&challenge, NOW as i64)
                .unwrap()
                .is_none()
        );
        assert!(api_tokens::list(&db, &account).unwrap().is_empty());
        let user = accounts.user(&account).unwrap().unwrap();
        assert!(verify_password(&user.password_hash, NEW_PASSWORD));
        assert_eq!(user.totp_secret.as_deref(), Some(b"fixture".as_slice()));
        assert_eq!(user.totp_last_step, 55);
    }

    #[test]
    fn a_new_password_leaves_only_the_links_of_other_accounts() {
        for external in [false, true] {
            let fixture = Fixture::new();
            let service = &fixture.service;
            let accounts = Accounts::new(service.path.clone());
            let sessions = SessionStore::new(service.path.clone());
            let secrets = Secrets::load(fixture._directory.path()).unwrap();
            let disclosures = RecoveryDisclosures::default();
            let manage = ManageAuth::new(&accounts, &sessions, &secrets, &disclosures);
            let account = accounts
                .create_account(EMAIL, PASSWORD, NOW as i64)
                .unwrap()
                .unwrap();
            let now = jiff::Timestamp::now().as_second();
            let sid = sessions.create_session(&account, 600, now).unwrap();
            service
                .request_signup("other@example.test", PASSWORD, IP, Locale::French)
                .unwrap();
            let signup = fixture.token();
            service.request_recovery(EMAIL, IP, Locale::French).unwrap();
            let recovery = fixture.token();

            let changed = if external {
                let db = Connection::open(&service.path).unwrap();
                db.execute(
                    "INSERT INTO user_identities VALUES (?,'https://issuer.example.test','one',1)",
                    [&account],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO auth_external_sessions
                     VALUES (?,'company-idp','https://issuer.example.test','one',?)",
                    params![token_hash(&sid), now],
                )
                .unwrap();
                manage.change_password_confirmed(&account, &sid, NEW_PASSWORD, NEW_PASSWORD)
            } else {
                manage.change_password(&account, &sid, PASSWORD, NEW_PASSWORD, NEW_PASSWORD)
            };
            assert_eq!(changed.unwrap(), PasswordChange::Changed);
            assert_eq!(
                service.confirm_recovery(&recovery, PASSWORD),
                Err(EmailError::InvalidToken),
                "external: {external}"
            );
            service.confirm_signup(&signup, PASSWORD).unwrap();
        }
    }

    #[test]
    fn silent_recovery_requests_use_the_same_budget_and_preserve_expiry() {
        let fixture = Fixture::new();
        let service = &fixture.service;
        for last in 1..=3 {
            let ip = format!("198.51.100.{last}");
            service
                .request_recovery(EMAIL, &ip, Locale::French)
                .unwrap();
        }
        assert!(fixture.outbox.lock().unwrap().is_empty());
        assert_eq!(
            service.request_signup(EMAIL, PASSWORD, IP, Locale::French),
            Err(EmailError::RateLimited { retry_after: 3600 })
        );
        fixture
            .clock
            .fetch_add(SEND_WINDOW.as_secs(), Ordering::Relaxed);
        service
            .request_signup(EMAIL, PASSWORD, IP, Locale::French)
            .unwrap();
        fixture
            .clock
            .fetch_add(SIGNUP_SECONDS as u64, Ordering::Relaxed);
        assert_eq!(
            service.confirm_signup(&fixture.token(), PASSWORD),
            Err(EmailError::InvalidToken)
        );
    }

    #[test]
    fn one_ipv6_network_shares_its_sending_budget() {
        let mut budget = SendBudget::default();
        let mut send = |ip: &str, recipient: &str| budget.take(ip, recipient, Duration::ZERO);
        for host in 1..=5 {
            send(
                &format!("2001:db8:0:1::{host}"),
                &format!("{host}@example.test"),
            )
            .unwrap();
        }
        assert_eq!(
            send("2001:db8:0:1::6", "6@example.test"),
            Err(EmailError::RateLimited { retry_after: 3600 })
        );
        send("2001:db8:0:2::1", "7@example.test").unwrap();
    }
}
