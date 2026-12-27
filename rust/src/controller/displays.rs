// SPDX-License-Identifier: AGPL-3.0-only

//! The controller side of the LAN agent v1 protocol.

use std::path::PathBuf;
use std::time::Duration;

use axum::http::Method;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use rusqlite::types::Value as SqlValue;
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;
use thiserror::Error;
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::auth::secrets::Secrets;
use crate::storage::account_commands::{DeletionResult, DisplaySnapshot};
use crate::storage::displays::{
    Display, DisplayControl, DisplayStore, LanRevision, PendingLan, StoreError, UpdateChannel,
};
use crate::updates::ScopedUpdatePreference;

use super::agent_http::{
    AgentHttpError, fetch_fingerprint, normalize_agent_url, normalize_http_url, pinned_request,
    request_pairing,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(1);
const PREFERENCE_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_DISPLAY_LENGTH: usize = 100;
// Preserve the unreserved characters used by Python's quote(safe="").
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub struct PairInput<'a> {
    pub agent_url: &'a str,
    pub agent_fingerprint: &'a str,
    pub display_id: &'a str,
    pub code: &'a str,
    pub label: &'a str,
}

#[derive(Debug, Error)]
#[error("display operation failed (HTTP {status})")]
pub struct DisplayError {
    pub code: String,
    pub status: u16,
}

impl DisplayError {
    pub(super) fn new(code: &str, status: u16) -> Self {
        Self {
            code: code.to_owned(),
            status,
        }
    }

    fn reply(status: u16, body: &Value, fallback: &str) -> Self {
        let code = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or(fallback);
        Self::new(code, status)
    }
}

impl From<AgentHttpError> for DisplayError {
    fn from(error: AgentHttpError) -> Self {
        Self::new(error.code(), error.status())
    }
}

impl From<StoreError> for DisplayError {
    fn from(error: StoreError) -> Self {
        let (code, status) = match error {
            StoreError::Database => ("display_storage_unavailable", 500),
            StoreError::UnknownDisplay => ("unknown_display", 404),
            StoreError::AlreadyPaired => ("already_paired", 409),
            StoreError::LanUnavailable => ("lan_pairing_unavailable", 403),
            StoreError::RevisionChanged => ("stale_revision", 409),
        };
        Self::new(code, status)
    }
}

pub struct DisplayService {
    store: DisplayStore,
    local_url: String,
    fingerprint: String,
    /// The agent of the controller's own machine, when it has one.
    agent_port: u16,
    /// Orders to several displays run together: one that is away must not hold
    /// the others. Pairing and unpairing wait for them.
    lan_mutations: RwLock<()>,
}

impl DisplayService {
    pub fn new(database: PathBuf, local_url: String, fingerprint: String, agent_port: u16) -> Self {
        Self {
            store: DisplayStore::new(database),
            local_url,
            fingerprint,
            agent_port,
            lan_mutations: RwLock::new(()),
        }
    }

    pub fn store(&self) -> &DisplayStore {
        &self.store
    }

    pub async fn pair(
        &self,
        secrets: &Secrets,
        workspace_id: &str,
        input: PairInput<'_>,
    ) -> Result<Display, DisplayError> {
        let workspace_id = workspace_id.to_owned();
        let lookup = workspace_id.clone();
        if !storage(&self.store, move |store| store.lan_access(&lookup)).await? {
            return Err(StoreError::LanUnavailable.into());
        }

        let agent_url = normalize_agent_url(input.agent_url)?;
        let address = agent_url.clone();
        let result = self
            .pair_agent(secrets, workspace_id, agent_url, input)
            .await;
        // The code of a refusal can come from the host contacted: only its status is kept.
        let (outcome, status) = match &result {
            Ok(_) => ("paired", 200),
            Err(error) => ("failed", error.status),
        };
        eprintln!(
            "auth event=display_pairing transport=lan outcome={outcome} status={status} agent={address:?}"
        );
        result
    }

    async fn pair_agent(
        &self,
        secrets: &Secrets,
        workspace_id: String,
        agent_url: String,
        input: PairInput<'_>,
    ) -> Result<Display, DisplayError> {
        let agent_fingerprint = if input.agent_fingerprint.trim().is_empty() {
            fetch_fingerprint(&agent_url, self.agent_port, REQUEST_TIMEOUT).await?
        } else {
            input.agent_fingerprint.trim().to_ascii_lowercase()
        };
        if agent_fingerprint.len() != 64
            || !agent_fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(DisplayError::new("invalid_agent_fingerprint", 422));
        }
        let display_id = input.display_id.trim();
        if display_id.chars().count() > MAX_DISPLAY_LENGTH
            || input.code.len() != 6
            || !input.code.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(DisplayError::new("invalid_pairing_details", 422));
        }

        let pending = PendingLan {
            id: Uuid::new_v4().to_string(),
            workspace_id,
            agent_url,
            agent_fingerprint,
            display_id: display_id.to_owned(),
            label: input
                .label
                .trim()
                .chars()
                .take(MAX_DISPLAY_LENGTH)
                .collect(),
            ticket: new_ticket()?,
        };
        let _operation = self.lan_mutations.write().await;
        let mut reservation = storage(&self.store, move |store| {
            store.reserve_lan(&pending)?;
            Ok(Reservation {
                store,
                pending,
                active: true,
            })
        })
        .await?;
        let result = self
            .finish_pair(secrets, &reservation.pending, input.code)
            .await;
        if result.is_ok() {
            reservation.active = false;
        } else {
            reservation.cancel().await;
        }
        result
    }

    /// The page a display opens once paired, until another one is chosen.
    fn start_page(&self, ticket: &str) -> String {
        format!(
            "{}/pairing/success/{ticket}",
            self.local_url.trim_end_matches('/')
        )
    }

    async fn finish_pair(
        &self,
        secrets: &Secrets,
        pending: &PendingLan,
        code: &str,
    ) -> Result<Display, DisplayError> {
        let local_url = self.local_url.trim_end_matches('/');
        let success_url = self.start_page(&pending.ticket);
        let request = json!({
            "display_id": pending.display_id,
            "code": code,
            "server_url": local_url,
            "server_fingerprint": self.fingerprint,
            "success_url": success_url,
        });
        let (status, response) = request_pairing(
            &pending.agent_url,
            &pending.agent_fingerprint,
            &request,
            self.agent_port,
            REQUEST_TIMEOUT,
        )
        .await?;
        if status != 201 {
            return Err(DisplayError::reply(status, &response, "pairing_failed"));
        }
        let token = response
            .get("token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| DisplayError::reply(status, &response, "pairing_failed"))?;
        let display_id = response
            .get("display_id")
            .and_then(Value::as_str)
            .filter(|display_id| !display_id.is_empty())
            .unwrap_or(&pending.display_id);
        if display_id.is_empty() || display_id.chars().count() > MAX_DISPLAY_LENGTH {
            return Err(DisplayError::new("invalid_pairing_details", 422));
        }
        let default_label = format!("{} · {display_id}", agent_host(&pending.agent_url))
            .chars()
            .take(MAX_DISPLAY_LENGTH)
            .collect::<String>();
        let sealed_token = secrets.seal(token.as_bytes());
        let pending_row = pending.clone();
        let output = display_id.to_owned();
        let result = storage(&self.store, move |store| {
            store.finish_lan(&pending_row, &output, &default_label, &sealed_token)
        })
        .await;
        let target = AgentTarget {
            origin: &pending.agent_url,
            fingerprint: &pending.agent_fingerprint,
            display_id,
        };
        if result.is_err() {
            // The agent accepted the pairing before SQLite could commit it locally.
            let _ = target.revoke(token, CLEANUP_TIMEOUT).await;
        }
        result
    }

    pub(crate) async fn set_update_channel(
        &self,
        secrets: &Secrets,
        workspace_id: &str,
        id: &str,
        channel: UpdateChannel,
    ) -> Result<Display, DisplayError> {
        let (workspace_id, id) = (workspace_id.to_owned(), id.to_owned());
        let control = storage(&self.store, move |store| {
            store.set_update_channel(&workspace_id, &id, channel)?;
            store.control(&workspace_id, &id)
        })
        .await?;
        if control.display.transport == "lan"
            && control.display.state == "paired"
            && let Some(sealed) = control.sealed_token.as_deref()
            && let Ok(token) = open_token(secrets, sealed)
        {
            AgentTarget::from(&control)
                .deliver_update_preference(&token, scoped_preference(&control))
                .await;
        }
        Ok(control.display)
    }

    pub(crate) fn current_lan_update_preference(
        &self,
        secrets: &Secrets,
        ticket: &str,
        supplied_token: &str,
    ) -> Result<Option<ScopedUpdatePreference>, DisplayError> {
        let Some((sealed, preference)) = self.store.lan_update_preference(ticket)? else {
            return Ok(None);
        };
        let Ok(expected) = open_token(secrets, &sealed) else {
            return Ok(None);
        };
        Ok(bool::from(expected.as_bytes().ct_eq(supplied_token.as_bytes())).then_some(preference))
    }

    pub async fn command(
        &self,
        secrets: &Secrets,
        workspace_id: &str,
        id: &str,
        action: &str,
        value: &str,
    ) -> Result<Value, DisplayError> {
        let _operation = self.lan_mutations.read().await;
        let control = self.control(workspace_id, id).await?;
        require_lan(&control.display.transport)?;
        let sealed_token = control
            .sealed_token
            .as_deref()
            .filter(|token| !token.is_empty() && control.display.state == "paired")
            .ok_or_else(|| DisplayError::new("not_paired", 409))?;
        let start_page = self.start_page(&control.ticket);
        // Agents have no reset of their own: they are sent their start page again.
        let (action, value) = if action == "reset" {
            ("url", start_page.as_str())
        } else {
            (action, value)
        };
        // Stored as no chosen page, like a display that never received one.
        let chosen = |url: String| {
            if url == start_page {
                String::new()
            } else {
                url
            }
        };
        let (method, url, power) = match action {
            "url" => (Method::PUT, Some(normalize_http_url(value)?), None),
            "power" if matches!(value, "on" | "off") => (Method::PUT, None, Some(value.to_owned())),
            "power" => return Err(DisplayError::new("invalid_power", 422)),
            "refresh" => (Method::POST, None, None),
            _ => return Err(DisplayError::new("unknown_action", 404)),
        };

        let token = open_token(secrets, sealed_token)?;
        let target = AgentTarget::from(&control);
        let display_url = target.endpoint("displays");
        let (status, observed) = pinned_request(
            &display_url,
            target.fingerprint,
            Method::GET,
            None,
            Some(&token),
            REQUEST_TIMEOUT,
        )
        .await?;
        if status != 200 {
            return Err(DisplayError::reply(status, &observed, "agent_query_failed"));
        }
        let observed_revision = observed
            .get("revision")
            .and_then(Value::as_i64)
            .ok_or_else(invalid_response)?;
        let mut previous = control.display.revision;
        if observed_revision > previous {
            let observed_url = observed.get("url").and_then(Value::as_str);
            let observed_power = observed.get("power").and_then(Value::as_str);
            let (Some(observed_url), Some(observed_power)) = (observed_url, observed_power) else {
                return Err(invalid_response());
            };
            self.save_revision(
                &control.display,
                previous,
                LanRevision {
                    revision: observed_revision,
                    url: Some(chosen(observed_url.to_owned())),
                    power: Some(observed_power.to_owned()),
                    acknowledged: false,
                },
            )
            .await?;
            previous = observed_revision;
        }
        let revision = previous
            .checked_add(1)
            .ok_or_else(|| DisplayError::new("invalid_revision", 409))?;
        let mut request = json!({
            "command_id": Uuid::new_v4().to_string(),
            "desired_revision": revision,
        });
        if let Some(value) = url.as_deref().or(power.as_deref()) {
            request[action] = json!(value);
        }
        let (status, answer) = pinned_request(
            &format!("{display_url}/{action}"),
            target.fingerprint,
            method,
            Some(&request),
            Some(&token),
            REQUEST_TIMEOUT,
        )
        .await?;
        if status != 200 {
            return Err(DisplayError::reply(status, &answer, "command_failed"));
        }
        self.save_revision(
            &control.display,
            previous,
            LanRevision {
                revision,
                url: url.map(chosen),
                power,
                acknowledged: true,
            },
        )
        .await?;
        Ok(answer)
    }

    pub async fn revoke(
        &self,
        secrets: &Secrets,
        workspace_id: &str,
        id: &str,
    ) -> Result<(), DisplayError> {
        let _operation = self.lan_mutations.write().await;
        let control = self.control(workspace_id, id).await?;
        require_lan(&control.display.transport)?;
        let sealed_token = control
            .sealed_token
            .as_deref()
            .filter(|token| !token.is_empty());
        if let Some(sealed_token) = sealed_token {
            let token = open_token(secrets, sealed_token)?;
            AgentTarget::from(&control)
                .revoke(&token, REQUEST_TIMEOUT)
                .await?;
        }
        storage(&self.store, move |store| {
            store.remove_lan(&control.display.workspace_id, &control.display.id)
        })
        .await
    }

    /// Release the LAN pairings after the account deletion has committed.
    pub async fn cleanup_deleted_account(&self, secrets: &Secrets, deleted: &DeletionResult) {
        let Some(workspace_id) = deleted.workspace_id.as_deref().filter(|_| deleted.deleted) else {
            return;
        };
        for snapshot in &deleted.displays {
            let Some((target, sealed_token)) = deleted_lan_target(workspace_id, snapshot) else {
                continue;
            };
            let result = match open_token(secrets, sealed_token) {
                Ok(token) => target.revoke(&token, CLEANUP_TIMEOUT).await,
                Err(error) => Err(error),
            };
            if result.is_err() {
                eprintln!("auth event=deleted_account_cleanup_failed transport=lan");
            }
        }
    }

    async fn control(&self, workspace_id: &str, id: &str) -> Result<DisplayControl, DisplayError> {
        let (workspace_id, id) = (workspace_id.to_owned(), id.to_owned());
        storage(&self.store, move |store| store.control(&workspace_id, &id)).await
    }

    async fn save_revision(
        &self,
        display: &Display,
        previous: i64,
        change: LanRevision,
    ) -> Result<(), DisplayError> {
        let workspace_id = display.workspace_id.clone();
        let id = display.id.clone();
        storage(&self.store, move |store| {
            store.update_lan_revision(&workspace_id, &id, previous, change)
        })
        .await
    }
}

pub(super) async fn storage<T: Send + 'static>(
    store: &DisplayStore,
    work: impl FnOnce(DisplayStore) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, DisplayError> {
    let store = store.clone();
    tokio::task::spawn_blocking(move || work(store))
        .await
        .map_err(|_| DisplayError::from(StoreError::Database))?
        .map_err(Into::into)
}

struct Reservation {
    store: DisplayStore,
    pending: PendingLan,
    active: bool,
}

impl Reservation {
    async fn cancel(&mut self) {
        let pending = self.pending.clone();
        if storage(&self.store, move |store| store.cancel_lan(&pending))
            .await
            .is_ok()
        {
            self.active = false;
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.active
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            // A dropped request may leave a reservation, even while the insert is running.
            let store = self.store.clone();
            let pending = self.pending.clone();
            drop(runtime.spawn_blocking(move || {
                let _ = store.cancel_lan(&pending);
            }));
        }
    }
}

fn scoped_preference(control: &DisplayControl) -> ScopedUpdatePreference {
    ScopedUpdatePreference {
        epoch: control.update_epoch,
        channel: control.display.update_channel,
        revision: control.display.update_channel_revision,
    }
}

struct AgentTarget<'a> {
    origin: &'a str,
    fingerprint: &'a str,
    display_id: &'a str,
}

impl<'a> From<&'a DisplayControl> for AgentTarget<'a> {
    fn from(control: &'a DisplayControl) -> Self {
        Self {
            origin: &control.display.agent_url,
            fingerprint: &control.agent_fingerprint,
            display_id: &control.display.display_id,
        }
    }
}

impl AgentTarget<'_> {
    fn endpoint(&self, resource: &str) -> String {
        format!(
            "{}/v1/{resource}/{}",
            self.origin,
            utf8_percent_encode(self.display_id, PATH_SEGMENT)
        )
    }

    async fn deliver_update_preference(&self, token: &str, preference: ScopedUpdatePreference) {
        // The controller has committed the preference before attempting delivery.
        // An offline agent or an older agent returning 404 leaves that choice intact.
        let _ = pinned_request(
            &format!("{}/update-channel", self.endpoint("displays")),
            self.fingerprint,
            Method::PUT,
            Some(&json!(preference)),
            Some(token),
            PREFERENCE_TIMEOUT,
        )
        .await;
    }

    async fn revoke(&self, token: &str, timeout: Duration) -> Result<(), DisplayError> {
        let (status, answer) = pinned_request(
            &self.endpoint("pairings"),
            self.fingerprint,
            Method::DELETE,
            None,
            Some(token),
            timeout,
        )
        .await?;
        if status == 204 {
            Ok(())
        } else {
            Err(DisplayError::reply(status, &answer, "revoke_failed"))
        }
    }
}

fn deleted_lan_target<'a>(
    workspace_id: &str,
    snapshot: &'a DisplaySnapshot,
) -> Option<(AgentTarget<'a>, &'a [u8])> {
    if snapshot_text(snapshot, "workspace_id")? != workspace_id
        || snapshot_text(snapshot, "transport")? != "lan"
    {
        return None;
    }
    let SqlValue::Blob(sealed_token) = snapshot.get("token")? else {
        return None;
    };
    if sealed_token.is_empty() {
        return None;
    }
    Some((
        AgentTarget {
            origin: snapshot_text(snapshot, "agent_url")?,
            fingerprint: snapshot_text(snapshot, "agent_fingerprint")?,
            display_id: snapshot_text(snapshot, "display_id")?,
        },
        sealed_token,
    ))
}

pub(crate) fn snapshot_text<'a>(snapshot: &'a DisplaySnapshot, field: &str) -> Option<&'a str> {
    match snapshot.get(field)? {
        SqlValue::Text(value) => Some(value),
        _ => None,
    }
}

fn require_lan(transport: &str) -> Result<(), DisplayError> {
    let code = match transport {
        "lan" => return Ok(()),
        "web" => "reader_unavailable",
        "remote" => "remote_unavailable",
        _ => "unsupported_transport",
    };
    Err(DisplayError::new(code, 503))
}

fn open_token(secrets: &Secrets, sealed: &[u8]) -> Result<String, DisplayError> {
    secrets
        .unseal(sealed)
        .and_then(|token| String::from_utf8(token).ok())
        .ok_or_else(|| DisplayError::new("agent_credentials_unavailable", 500))
}

fn invalid_response() -> DisplayError {
    DisplayError::new("invalid_json_response", 502)
}

fn new_ticket() -> Result<String, DisplayError> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| DisplayError::new("pairing_failed", 500))?;
    Ok(URL_SAFE_NO_PAD.encode(random))
}

fn agent_host(origin: &str) -> &str {
    origin
        .strip_prefix("https://")
        .and_then(|authority| authority.rsplit_once(':'))
        .map_or(origin, |(host, _)| host.trim_matches(['[', ']']))
}
