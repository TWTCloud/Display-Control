// SPDX-License-Identifier: AGPL-3.0-only

//! one-auth verifies external identities. The controller owns accounts and sessions.

mod http;
mod storage;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::http::HeaderMap;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use one_auth::oidc::{BeginOptions, Oidc, PendingLogin, ProviderInfo};
use one_auth::proxy::{PROXY_ISSUER, Proxy};
use one_auth::settings::ProviderKind;
use rusqlite::Transaction;
use thiserror::Error;

use crate::storage::sessions::{SessionError, SessionStore, token_hash};

use super::federation_config::{CLOUDFLARE_PROXY, FederationConfig, HEADER_PROXY};
use super::rate_limit::source_text;
use storage::BoundSession;

pub const OIDC_COOKIE: &str = "__Host-oidc";
pub const OIDC_COOKIE_MAX_AGE: u64 = 600;
const PENDING_LIFETIME: Duration = Duration::from_secs(OIDC_COOKIE_MAX_AGE);
const MAX_PENDING: usize = 1024;

#[derive(Debug, Error)]
pub enum FederationError {
    #[error(transparent)]
    Configuration(#[from] one_auth::Error),
    #[error("could not configure the identity provider HTTP client")]
    ClientConfiguration,
    #[error("no authentication mode is enabled")]
    NoSignIn,
    #[error("the named provider is unavailable")]
    UnknownProvider,
    #[error("the browser's sign-in attempt is missing or expired")]
    Expired,
    #[error("the authentication attempt is invalid")]
    Invalid,
    #[error("the identity provider is unavailable")]
    Unavailable,
    #[error("the provider did not authorize sign-in")]
    Denied,
    #[error("no TWT Cast account is linked to this identity")]
    UnknownIdentity,
    #[error("sign in to the existing account and link the provider from Account")]
    LinkRequired,
    #[error("the identity is already linked to another account")]
    IdentityTaken,
    #[error("the original session is no longer available")]
    SessionMismatch,
    #[error("a current proof of authentication is required")]
    NotConfirmed,
    #[error("authentication storage is unavailable")]
    Storage,
}

impl From<SessionError> for FederationError {
    fn from(_: SessionError) -> Self {
        Self::Storage
    }
}

impl From<rusqlite::Error> for FederationError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

pub struct BrowserStart {
    pub authorization_url: String,
    pub browser_token: String,
}

pub enum BrowserOutcome {
    SignedIn { sid: String },
    Linked,
    Confirmed,
}

pub struct ExternalSession {
    pub provider: String,
    pub confirmed: bool,
    pub can_confirm: bool,
}

/// An assertion from the proxy configured on this controller.
pub struct ProxyAssertion<'a> {
    federation: &'a Federation,
    identity: one_auth::Identity,
}

pub struct Federation {
    oidc: Oidc,
    proxy: Proxy,
    client: Option<reqwest::Client>,
    origin: String,
    local_enabled: bool,
    confirming: BTreeSet<String>,
    domains: BTreeMap<String, BTreeSet<String>>,
    sessions: SessionStore,
    pending: Mutex<HashMap<String, Pending>>,
}

enum Purpose {
    SignIn,
    Link(BoundSession),
    Confirm(BoundSession),
}

struct Pending {
    login: PendingLogin,
    purpose: Purpose,
    source: String,
    created: Instant,
}

struct PreparedBrowser {
    login: PendingLogin,
    start: BrowserStart,
}

impl ProxyAssertion<'_> {
    pub async fn link<F>(
        self,
        sid: &str,
        prove_local: impl FnOnce() -> F,
    ) -> Result<(), FederationError>
    where
        F: Future<Output = Result<bool, FederationError>>,
    {
        let Self {
            federation,
            identity,
        } = self;
        let session = federation.authorize_link(sid, prove_local).await?;
        let provider = proxy_provider(&identity);
        federation
            .database(move |tx| storage::link(tx, &session, &identity, timestamp()))
            .await?;
        eprintln!("auth event=external_identity_linked provider={provider}");
        Ok(())
    }
}

impl Federation {
    pub fn new(config: FederationConfig, sessions: SessionStore) -> Result<Self, FederationError> {
        let oidc = Oidc::new(&config.settings.oidc)?;
        let proxy = Proxy::new(&config.settings.proxy)?;
        let local_enabled = config.local_enabled();
        if !local_enabled && !oidc.is_enabled() && !proxy.is_enabled() {
            return Err(FederationError::NoSignIn);
        }
        let confirming = config
            .settings
            .oidc
            .providers
            .iter()
            .filter(|provider| provider.kind == ProviderKind::Oidc)
            .map(|provider| provider.name.clone())
            .collect();
        let client = (oidc.is_enabled() || config.settings.proxy.cloudflare_access.is_some())
            .then(http::client)
            .transpose()?;
        Ok(Self {
            oidc,
            proxy,
            client,
            origin: config.origin,
            local_enabled,
            confirming,
            domains: config.provision_domains,
            sessions,
            pending: Mutex::default(),
        })
    }

    pub fn local_enabled(&self) -> bool {
        self.local_enabled
    }

    pub fn proxy_enabled(&self) -> bool {
        self.proxy.is_enabled()
    }

    pub fn providers(&self) -> impl Iterator<Item = ProviderInfo<'_>> {
        self.oidc.providers()
    }

    pub async fn begin_sign_in(
        &self,
        provider: &str,
        ip: &str,
    ) -> Result<BrowserStart, FederationError> {
        self.begin(provider, Purpose::SignIn, None, ip).await
    }

    /// Ask for local proof once the provider can start an authorization flow.
    pub async fn begin_link<F>(
        &self,
        provider: &str,
        sid: &str,
        ip: &str,
        prove_local: impl FnOnce() -> F,
    ) -> Result<BrowserStart, FederationError>
    where
        F: Future<Output = Result<bool, FederationError>>,
    {
        let prepared = self.prepare_browser(provider, None).await?;
        let session = self.authorize_link(sid, prove_local).await?;
        self.register_browser(prepared, Purpose::Link(session), ip)
    }

    pub async fn begin_confirmation(
        &self,
        sid: &str,
        ip: &str,
    ) -> Result<BrowserStart, FederationError> {
        let digest = token_hash(sid);
        let (session, identity) = self
            .database(move |tx| {
                let now = timestamp();
                let session = storage::bind(tx, digest, now)?;
                let identity = storage::confirmation_identity(tx, &session, now)?;
                Ok((session, identity))
            })
            .await?;
        if !self.confirming.contains(&identity.provider) {
            return Err(FederationError::NotConfirmed);
        }
        self.begin(
            &identity.provider,
            Purpose::Confirm(session),
            Some(identity.subject),
            ip,
        )
        .await
    }

    pub async fn finish(
        &self,
        provider: &str,
        cookie: Option<&str>,
        query: &str,
        current_sid: Option<&str>,
        session_seconds: i64,
    ) -> Result<BrowserOutcome, FederationError> {
        let pending = self.take_pending(cookie, Instant::now())?;
        match &pending.purpose {
            Purpose::Link(session) | Purpose::Confirm(session)
                if !session.matches_cookie(current_sid) =>
            {
                return Err(FederationError::SessionMismatch);
            }
            _ => {}
        }
        let client = self
            .client
            .as_ref()
            .ok_or(FederationError::UnknownProvider)?;
        let http = |request| http::fetch(client.clone(), request);
        let login = self
            .oidc
            .finish(&http, provider, pending.login, query)
            .await
            .map_err(round_trip_error)?;
        let provider = provider.to_owned();
        let outcome = match pending.purpose {
            Purpose::SignIn => {
                let domains = self.domains.get(&provider).cloned().unwrap_or_default();
                let previous = current_sid.map(token_hash);
                let sid = self
                    .database({
                        let provider = provider.clone();
                        move |tx| {
                            storage::sign_in(
                                tx,
                                &provider,
                                &login.identity,
                                &domains,
                                previous.as_deref(),
                                session_seconds,
                                timestamp(),
                            )
                        }
                    })
                    .await?;
                eprintln!("auth event=external_signed_in provider={provider}");
                BrowserOutcome::SignedIn { sid }
            }
            Purpose::Link(session) => {
                self.database(move |tx| storage::link(tx, &session, &login.identity, timestamp()))
                    .await?;
                eprintln!("auth event=external_identity_linked provider={provider}");
                BrowserOutcome::Linked
            }
            Purpose::Confirm(session) => {
                if !login.reauthenticated || login.auth_time.is_none() {
                    return Err(FederationError::NotConfirmed);
                }
                self.database(move |tx| {
                    storage::confirm(tx, &session, &provider, &login.identity, timestamp())
                })
                .await?;
                BrowserOutcome::Confirmed
            }
        };
        Ok(outcome)
    }

    /// `peer` is the socket address peer, independently of any forwarding headers.
    pub async fn proxy_sign_in(
        &self,
        peer: IpAddr,
        headers: &HeaderMap,
        old_sid: Option<&str>,
        session_seconds: i64,
    ) -> Result<Option<String>, FederationError> {
        let Some(identity) = self.proxy_identity(peer, headers).await? else {
            return Ok(None);
        };
        let provider = proxy_provider(&identity);
        let previous = old_sid.map(token_hash);
        let sid = self
            .database(move |tx| {
                storage::sign_in(
                    tx,
                    provider,
                    &identity,
                    &BTreeSet::new(),
                    previous.as_deref(),
                    session_seconds,
                    timestamp(),
                )
            })
            .await?;
        eprintln!("auth event=external_signed_in provider={provider}");
        Ok(Some(sid))
    }

    /// Validate the socket peer and assertion before requesting local proof.
    pub async fn prepare_proxy_link(
        &self,
        peer: IpAddr,
        headers: &HeaderMap,
    ) -> Result<ProxyAssertion<'_>, FederationError> {
        let identity = self
            .proxy_identity(peer, headers)
            .await?
            .ok_or(FederationError::Denied)?;
        storage::validate_identity(&identity)?;
        Ok(ProxyAssertion {
            federation: self,
            identity,
        })
    }

    pub async fn external_session(
        &self,
        sid: &str,
    ) -> Result<Option<ExternalSession>, FederationError> {
        let digest = token_hash(sid);
        let (identity, now) = self
            .database(move |tx| {
                let now = timestamp();
                Ok((storage::identity_for_sid(tx, &digest, now)?, now))
            })
            .await?;
        Ok(identity.map(|identity| ExternalSession {
            confirmed: identity.confirmed(now),
            can_confirm: self.confirming.contains(&identity.provider),
            provider: identity.provider,
        }))
    }

    /// Read the owner of a recently confirmed external session inside the mutation transaction.
    pub fn confirmed_account_in(
        tx: &Transaction<'_>,
        sid: &str,
        now: i64,
    ) -> Result<Option<String>, FederationError> {
        storage::confirmed_account_in(tx, &token_hash(sid), now)
    }

    async fn begin(
        &self,
        provider: &str,
        purpose: Purpose,
        subject: Option<String>,
        ip: &str,
    ) -> Result<BrowserStart, FederationError> {
        let prepared = self.prepare_browser(provider, subject).await?;
        self.register_browser(prepared, purpose, ip)
    }

    async fn prepare_browser(
        &self,
        provider: &str,
        subject: Option<String>,
    ) -> Result<PreparedBrowser, FederationError> {
        let (Some(client), true) = (
            &self.client,
            self.providers().any(|entry| entry.name == provider),
        ) else {
            return Err(FederationError::UnknownProvider);
        };
        let callback = format!("{}/login/oidc/{provider}/callback", self.origin);
        let http = |request| http::fetch(client.clone(), request);
        let options = BeginOptions {
            reauthenticate: subject,
            data: None,
        };
        let started = self
            .oidc
            .begin(&http, provider, &callback, options)
            .await
            .map_err(round_trip_error)?;

        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| FederationError::Unavailable)?;
        Ok(PreparedBrowser {
            login: started.pending,
            start: BrowserStart {
                authorization_url: started.authorization_url,
                browser_token: URL_SAFE_NO_PAD.encode(bytes),
            },
        })
    }

    fn register_browser(
        &self,
        prepared: PreparedBrowser,
        purpose: Purpose,
        ip: &str,
    ) -> Result<BrowserStart, FederationError> {
        let mut entries = self.pending.lock().map_err(|_| FederationError::Storage)?;
        entries.retain(|_, entry| entry.created.elapsed() < PENDING_LIFETIME);
        if entries.len() >= MAX_PENDING {
            drop_oldest_of_busiest(&mut entries);
        }
        entries.insert(
            token_hash(&prepared.start.browser_token),
            Pending {
                login: prepared.login,
                purpose,
                source: source_text(ip),
                created: Instant::now(),
            },
        );
        Ok(prepared.start)
    }

    fn take_pending(&self, cookie: Option<&str>, now: Instant) -> Result<Pending, FederationError> {
        let cookie = cookie
            .filter(|value| valid_browser_token(value))
            .ok_or(FederationError::Expired)?;
        self.pending
            .lock()
            .map_err(|_| FederationError::Storage)?
            .remove(&token_hash(cookie))
            .filter(|entry| now.saturating_duration_since(entry.created) < PENDING_LIFETIME)
            .ok_or(FederationError::Expired)
    }

    async fn proxy_identity(
        &self,
        peer: IpAddr,
        headers: &HeaderMap,
    ) -> Result<Option<one_auth::Identity>, FederationError> {
        let identity = if let Some(client) = &self.client {
            let http = |request| http::fetch(client.clone(), request);
            self.proxy.authenticate(&http, peer, headers).await
        } else {
            self.proxy.header_identity(peer, headers)
        };
        identity.map_err(round_trip_error)
    }

    async fn authorize_link<F>(
        &self,
        sid: &str,
        prove_local: impl FnOnce() -> F,
    ) -> Result<BoundSession, FederationError>
    where
        F: Future<Output = Result<bool, FederationError>>,
    {
        let digest = token_hash(sid);
        let session = self
            .database(move |tx| storage::bind(tx, digest, timestamp()))
            .await?;
        let local_proven = self.local_enabled && prove_local().await?;
        self.database(move |tx| {
            storage::authorize_link(tx, &session, local_proven, timestamp())?;
            Ok(session)
        })
        .await
    }

    async fn database<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Transaction<'_>) -> Result<T, FederationError> + Send + 'static,
    ) -> Result<T, FederationError> {
        let sessions = self.sessions.clone();
        tokio::task::spawn_blocking(move || sessions.with_write_transaction(work))
            .await
            .map_err(|_| FederationError::Storage)?
    }
}

fn proxy_provider(identity: &one_auth::Identity) -> &'static str {
    if identity.issuer == PROXY_ISSUER {
        HEADER_PROXY
    } else {
        CLOUDFLARE_PROXY
    }
}

pub(super) fn timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or_default()
}

/// The source with the most unfinished attempts gives a place back: none can hold them all.
fn drop_oldest_of_busiest(entries: &mut HashMap<String, Pending>) {
    let mut held = HashMap::<&str, usize>::new();
    for entry in entries.values() {
        *held.entry(&entry.source).or_default() += 1;
    }
    let oldest = entries
        .iter()
        .max_by_key(|(_, entry)| (held[entry.source.as_str()], Reverse(entry.created)))
        .map(|(key, _)| key.clone());
    if let Some(key) = oldest {
        entries.remove(&key);
    }
}

fn valid_browser_token(token: &str) -> bool {
    token.len() == 43
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn round_trip_error(error: one_auth::Error) -> FederationError {
    match error {
        one_auth::Error::UnknownProvider => FederationError::UnknownProvider,
        one_auth::Error::LoginExpired => FederationError::Expired,
        one_auth::Error::Unreachable { .. }
        | one_auth::Error::Status { .. }
        | one_auth::Error::Unreadable { .. }
        | one_auth::Error::InsecureUrl { .. } => FederationError::Unavailable,
        one_auth::Error::Denied { .. } => FederationError::Denied,
        one_auth::Error::ReauthenticationNotProven
        | one_auth::Error::ReauthenticationUnsupported
        | one_auth::Error::WrongAccount => FederationError::NotConfirmed,
        _ => FederationError::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;

    use one_auth::AuthSettings;
    use serde_json::json;

    use super::*;

    fn local_federation() -> Federation {
        Federation::new(
            FederationConfig {
                settings: AuthSettings::default(),
                origin: String::new(),
                provision_domains: BTreeMap::new(),
            },
            SessionStore::new(PathBuf::from("fixture.sqlite3")),
        )
        .unwrap()
    }

    fn pending_login() -> PendingLogin {
        serde_json::from_value(json!({
            "provider": "fixture", "state": "fixture-state", "nonce": "fixture-nonce",
            "pkce_verifier": "fixture-verifier", "started_at": 10_000,
            "redirect_url": "https://display.example.test/login/oidc/fixture/callback"
        }))
        .unwrap()
    }

    #[test]
    fn unfinished_attempts_of_one_network_leave_room_for_the_others() {
        let federation = local_federation();
        let begin = |ip: &str, browser_token: String| {
            let prepared = PreparedBrowser {
                login: pending_login(),
                start: BrowserStart {
                    authorization_url: "https://identity.example.test/authorize".into(),
                    browser_token,
                },
            };
            federation
                .register_browser(prepared, Purpose::SignIn, ip)
                .map(|start| start.browser_token)
        };
        let first = begin("192.0.2.1", "A".repeat(43)).unwrap();
        for host in 1..=MAX_PENDING {
            begin(&format!("2001:db8:0:1::{host:x}"), format!("{host:043}")).unwrap();
        }
        let last = begin("192.0.2.2", "B".repeat(43)).unwrap();

        assert_eq!(federation.pending.lock().unwrap().len(), MAX_PENDING);
        let now = Instant::now();
        for token in [first, last, format!("{MAX_PENDING:043}")] {
            assert!(
                federation.take_pending(Some(&token), now).is_ok(),
                "{token}"
            );
        }
        assert!(matches!(
            federation.take_pending(Some(&format!("{:043}", 1)), now),
            Err(FederationError::Expired)
        ));
    }

    #[tokio::test]
    async fn an_unknown_provider_does_not_request_local_proof() {
        let federation = local_federation();
        let checked = Cell::new(false);
        let failed = federation
            .begin_link("unconfigured", "fixture-sid", "192.0.2.1", || async {
                checked.set(true);
                Ok(true)
            })
            .await;
        assert!(matches!(failed, Err(FederationError::UnknownProvider)));
        assert!(!checked.get());
        assert!(federation.pending.lock().unwrap().is_empty());
    }

    #[test]
    fn a_browser_attempt_can_only_be_taken_with_its_own_cookie_once() {
        let federation = local_federation();
        let cookie = "A".repeat(43);
        let login = pending_login();
        let started = Instant::now();
        federation.pending.lock().unwrap().insert(
            token_hash(&cookie),
            Pending {
                login: login.clone(),
                purpose: Purpose::SignIn,
                source: String::new(),
                created: started,
            },
        );
        assert!(matches!(
            federation.take_pending(None, started),
            Err(FederationError::Expired)
        ));
        assert!(matches!(
            federation.take_pending(Some(&"B".repeat(43)), started),
            Err(FederationError::Expired)
        ));
        assert!(federation.take_pending(Some(&cookie), started).is_ok());
        assert!(matches!(
            federation.take_pending(Some(&cookie), started),
            Err(FederationError::Expired)
        ));

        federation.pending.lock().unwrap().insert(
            token_hash(&cookie),
            Pending {
                login,
                purpose: Purpose::SignIn,
                source: String::new(),
                created: started,
            },
        );
        assert!(matches!(
            federation.take_pending(Some(&cookie), started + PENDING_LIFETIME),
            Err(FederationError::Expired)
        ));
        assert!(federation.pending.lock().unwrap().is_empty());
    }
}
