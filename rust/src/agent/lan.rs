// SPDX-License-Identifier: AGPL-3.0-only

//! Pairing, authenticated commands, and pinned controller health on the LAN.

use std::borrow::Cow;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use axum::http::Method;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use subtle::ConstantTimeEq as _;
use uuid::Uuid;

use crate::controller::agent_http::{normalize_http_url, pinned_request};
use crate::storage::displays::UpdateChannel;
use crate::updates::{ScopedUpdatePreference, UpdatePreference};

use super::remote::refresh_remote_health;
use super::state::{
    AgentError, AgentInner, AgentState, DisplayEffect, DisplayRecord, DisplayStatus, PairingCode,
    PairingSnapshot, Power, epoch_seconds, parse_uuid,
};

const CODE_SECONDS: f64 = 300.0;
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const PAIRING_IDLE: Duration = Duration::from_secs(15 * 60);
const FIRST_BLOCK: Duration = Duration::from_secs(60);
const MAX_BLOCK: Duration = Duration::from_secs(300);
const FAILURES_PER_BLOCK: u8 = 5;

const UNKNOWN_DISPLAY: AgentError = AgentError::new("unknown_display", 404);
const UNAUTHORIZED: AgentError = AgentError::new("unauthorized", 401);
const PAIRING_BLOCKED: AgentError = AgentError::new("pairing_attempts_exhausted", 429);
const INVALID_CODE: AgentError = AgentError::new("invalid_pairing_code", 403);
const UNKNOWN_COMMAND: AgentError = AgentError::new("unknown_command", 404);
const STALE_REVISION: AgentError = AgentError::new("stale_revision", 409);
const DISCONNECTED: AgentError = AgentError::new("display_disconnected", 409);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LanAction {
    Url,
    Power,
    Refresh,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct CommandReceipt {
    pub command_id: String,
    pub display_id: String,
    pub action: LanAction,
    pub status: String,
    pub revision: i64,
}

#[derive(Serialize)]
pub struct PairingReceipt {
    pub agent_id: String,
    pub display_id: String,
    pub pairing_id: String,
    pub token: String,
}

pub(super) struct PairingAttempt {
    failures: u8,
    block_delay: Duration,
    blocked_until: Instant,
    expires_at: Instant,
}

#[derive(Default)]
pub(super) struct ProbeHealth {
    failures: u8,
    successes: u8,
    issued: u64,
    applied: u64,
}

impl AgentState {
    pub fn pairing_snapshot(&self, output: &str) -> Result<PairingSnapshot, AgentError> {
        let mut inner = self.inner()?;
        let record = inner.displays.get(output).ok_or(UNKNOWN_DISPLAY)?;
        if record.status.paired {
            return Err(UNKNOWN_DISPLAY);
        }
        self.snapshot_pairing_code(&mut inner, output)
    }

    pub fn preview_pairing(&self, output: Option<&str>) -> Result<PairingSnapshot, AgentError> {
        let mut inner = self.inner()?;
        let available = |record: &DisplayRecord| record.status.connected && !record.status.paired;
        let output = if let Some(output) = output.filter(|value| !value.is_empty()) {
            if !inner.displays.get(output).is_some_and(available) {
                return Err(UNKNOWN_DISPLAY);
            }
            output.to_owned()
        } else {
            let mut candidates = inner.displays.iter().filter(|(_, row)| available(row));
            let (output, _) = candidates
                .next()
                .ok_or(AgentError::new("display_required", 400))?;
            if candidates.next().is_some() {
                return Err(AgentError::new("display_required", 400));
            }
            output.clone()
        };
        self.snapshot_pairing_code(&mut inner, &output)
    }

    pub fn qr_pairing(
        &self,
        output: &str,
        submitted: &str,
        peer: IpAddr,
    ) -> Result<PairingSnapshot, AgentError> {
        let mut inner = self.inner()?;
        if !self.addresses().remote_url.is_empty()
            || inner
                .displays
                .get(output)
                .is_none_or(|record| record.status.paired)
        {
            return Err(UNKNOWN_DISPLAY);
        }
        let snapshot = self.snapshot_pairing_code(&mut inner, output)?;
        let now = Instant::now();
        check_pairing_attempt(&mut inner, peer, now)?;
        if !equal(submitted, &snapshot.code) {
            record_pairing_failure(&mut inner, peer, now);
            return Err(AgentError::new("expired_pairing_code", 410));
        }
        Ok(snapshot)
    }

    pub fn lan_pair(&self, body: &Value, peer: IpAddr) -> Result<PairingReceipt, AgentError> {
        let name = field(body, "display_id");
        let submitted = field(body, "code");
        let server_url = field(body, "server_url");
        let server_url = server_url.trim_end_matches('/');
        let success_url = field(body, "success_url");
        let fingerprint = field(body, "server_fingerprint").to_ascii_lowercase();
        let mut inner = self.inner()?;
        let now = Instant::now();
        check_pairing_attempt(&mut inner, peer, now)?;
        let candidates = if name.is_empty() {
            let available: Vec<_> = inner
                .displays
                .iter()
                .filter(|(_, row)| row.status.connected && !row.status.paired)
                .map(|(output, _)| output.clone())
                .collect();
            if available.is_empty() {
                return Err(UNKNOWN_DISPLAY);
            }
            available
        } else {
            let record = inner
                .displays
                .get(&*name)
                .filter(|row| row.status.connected)
                .ok_or(UNKNOWN_DISPLAY)?;
            if record.status.paired {
                return Err(AgentError::new("already_paired", 409));
            }
            vec![name.into_owned()]
        };

        let mut matched = None;
        if self.addresses().remote_url.is_empty() {
            for output in candidates {
                let expected = pairing_code(&mut inner, &output, false, epoch_seconds(), now)?;
                if equal(&submitted, &expected.0) {
                    matched = Some(output);
                    break;
                }
            }
        }
        let Some(output) = matched else {
            record_pairing_failure(&mut inner, peer, now);
            return Err(INVALID_CODE);
        };

        if fingerprint.len() != 64 || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(AgentError::new("invalid_server_fingerprint", 422));
        }
        validate_pairing_urls(server_url, &success_url)?;
        let mut secret = [0; 40];
        getrandom::fill(&mut secret).map_err(|_| AgentError::new("internal_error", 500))?;
        let token = URL_SAFE_NO_PAD.encode(secret);
        let pairing_id = Uuid::new_v4().to_string();
        let mut next = inner.displays.get(&output).ok_or(UNKNOWN_DISPLAY)?.clone();
        next.status.paired = true;
        next.status.server_online = true;
        next.status.revision = 0;
        next.update_preference = None;
        next.update_preference_verified_at = None;
        next.server_url = Some(server_url.to_owned());
        next.server_fingerprint = Some(fingerprint);
        next.pairing_id = Some(pairing_id.clone());
        next.success_url = Some(success_url.to_string());
        next.token = Some(token.clone());
        next.screen_token = None;
        next.remote = false;
        self.replace_display(&mut inner, &output, next)?;
        inner.codes.remove(&output);
        inner.pairing_attempts.shift_remove(&peer);
        inner.health.remove(&output);
        self.apply_effect(&output, DisplayEffect::Navigate(success_url.into_owned()))?;
        Ok(PairingReceipt {
            agent_id: self.agent_id().to_owned(),
            display_id: output,
            pairing_id,
            token,
        })
    }

    pub fn lan_displays(
        &self,
        auth: Option<&str>,
    ) -> Result<IndexMap<String, DisplayStatus>, AgentError> {
        let supplied = auth.and_then(|header| header.strip_prefix("Bearer "));
        let inner = self.inner()?;
        let displays: IndexMap<_, _> = inner
            .displays
            .iter()
            .filter(|(_, record)| token_matches(record, supplied))
            .map(|(output, record)| (output.clone(), record.status.clone()))
            .collect();
        if displays.is_empty() {
            return Err(UNAUTHORIZED);
        }
        Ok(displays)
    }

    pub fn lan_display(
        &self,
        output: &str,
        auth: Option<&str>,
    ) -> Result<DisplayStatus, AgentError> {
        let inner = self.inner()?;
        Ok(authorize(&inner, output, auth)?.status.clone())
    }

    pub(super) fn lan_update_preference(
        &self,
        output: &str,
        auth: Option<&str>,
    ) -> Result<UpdatePreference, AgentError> {
        let inner = self.inner()?;
        Ok(update_preference(authorize_update_channel(
            &inner, output, auth,
        )?))
    }

    pub(super) fn lan_set_update_preference(
        &self,
        output: &str,
        body: Value,
        auth: Option<&str>,
    ) -> Result<UpdatePreference, AgentError> {
        let mut inner = self.inner()?;
        let mut next = authorize_update_channel(&inner, output, auth)?.clone();
        let requested = serde_json::from_value(body)
            .map_err(|_| AgentError::new("invalid_update_preference", 422))?;
        let changed = next.apply_update_preference(requested, false)?;
        let applied = update_preference(&next);
        if changed {
            self.replace_display(&mut inner, output, next)?;
        }
        Ok(applied)
    }

    pub fn lan_revoke(&self, output: &str, auth: Option<&str>) -> Result<(), AgentError> {
        let mut inner = self.inner()?;
        let connected = authorize(&inner, output, auth)?.status.connected;
        let code = if self.addresses().remote_url.is_empty() {
            Some(new_pairing_code(epoch_seconds())?)
        } else {
            None
        };
        self.replace_display(&mut inner, output, DisplayRecord::unpaired(connected))?;
        inner.codes.remove(output);
        if let Some(code) = code {
            inner.codes.insert(output.to_owned(), code);
        }
        inner.health.remove(output);
        self.apply_effect(output, DisplayEffect::Pairing)
    }

    pub fn lan_command(
        &self,
        output: &str,
        action: LanAction,
        body: &Value,
        auth: Option<&str>,
    ) -> Result<CommandReceipt, AgentError> {
        let mut inner = self.inner()?;
        let display = authorize(&inner, output, auth)?;
        let command_id = field(body, "command_id");
        if parse_uuid(&command_id).is_none() {
            return Err(AgentError::new("invalid_command_id", 422));
        }
        if let Some(receipt) = inner.commands.get(&*command_id) {
            authorize(&inner, &receipt.display_id, auth)?;
            return Ok(receipt.clone());
        }
        let revision = body
            .get("desired_revision")
            .and_then(|value| value.as_i64().or_else(|| value.as_bool().map(i64::from)))
            .filter(|revision| *revision > display.status.revision)
            .ok_or(STALE_REVISION)?;
        if !display.status.connected {
            return Err(DISCONNECTED);
        }

        let mut next = display.clone();
        match action {
            LanAction::Url => {
                next.status.url = normalize_http_url(&field(body, "url"))
                    .map_err(|error| AgentError::new(error.code(), error.status()))?;
            }
            LanAction::Power => {
                next.status.power = match field(body, "power").as_ref() {
                    "on" => Power::On,
                    "off" => Power::Off,
                    _ => return Err(AgentError::new("invalid_power", 422)),
                };
            }
            LanAction::Refresh if next.status.power == Power::Off => {
                return Err(AgentError::new("display_off", 409));
            }
            LanAction::Refresh => {}
        }
        next.status.revision = revision;
        let receipt = CommandReceipt {
            command_id: command_id.into_owned(),
            display_id: output.to_owned(),
            action,
            status: "applied".to_owned(),
            revision,
        };
        self.commit_display(&mut inner, output, next, Some(receipt.clone()), |next| {
            self.apply_lan_command(output, action, next)
        })?;
        Ok(receipt)
    }

    pub fn lan_command_result(
        &self,
        command_id: &str,
        auth: Option<&str>,
    ) -> Result<CommandReceipt, AgentError> {
        let inner = self.inner()?;
        let receipt = inner.commands.get(command_id).ok_or(UNKNOWN_COMMAND)?;
        authorize(&inner, &receipt.display_id, auth)?;
        Ok(receipt.clone())
    }

    pub async fn lan_health_check(&self, output: &str) -> Result<bool, AgentError> {
        let probe = {
            let mut inner = self.inner()?;
            let Some(record) = inner.displays.get(output).filter(|row| row.status.paired) else {
                return Ok(false);
            };
            if record.remote {
                return refresh_remote_health(self, &mut inner, output);
            }
            let identity = ProbeIdentity::from_record(record);
            let health = inner.health.entry(output.to_owned()).or_default();
            health.issued += 1;
            (identity, health.issued)
        };
        let (identity, sequence) = probe;
        let (healthy, preference) = identity.probe().await;
        self.complete_lan_probe(output, &identity, sequence, healthy, preference)
    }

    fn complete_lan_probe(
        &self,
        output: &str,
        identity: &ProbeIdentity,
        sequence: u64,
        healthy: bool,
        preference: Option<ScopedUpdatePreference>,
    ) -> Result<bool, AgentError> {
        let mut inner = self.inner()?;
        let Some(record) = inner.displays.get(output) else {
            return Ok(false);
        };
        if !record.status.paired || record.remote || !identity.matches(record) {
            return Ok(record.status.server_online);
        }
        let mut next = record.clone();
        let health = inner.health.entry(output.to_owned()).or_default();
        if sequence <= health.applied || sequence > health.issued {
            return Ok(next.status.server_online);
        }
        health.applied = sequence;
        if healthy {
            health.successes = health.successes.saturating_add(1);
            health.failures = 0;
        } else {
            health.failures = health.failures.saturating_add(1);
            health.successes = 0;
        }
        let online = health.successes >= 2 || (health.failures < 3 && next.status.server_online);
        let preference_changed = match preference.filter(|_| healthy && sequence == health.issued) {
            Some(preference) => match next.apply_update_preference(preference, true) {
                Ok(changed) => changed,
                Err(_) => next.update_preference_verified_at.take().is_some(),
            },
            None => next.update_preference_verified_at.take().is_some(),
        };
        let online_changed = next.status.server_online != online;
        next.status.server_online = online;
        let effect =
            (online_changed && next.status.power == Power::On).then(|| visible_effect(&next));
        let verified = next.update_preference_is_fresh();
        if online_changed || preference_changed {
            self.replace_display(&mut inner, output, next)?;
        } else if let Some(record) = inner.displays.get_mut(output) {
            record.update_preference_verified_at = next.update_preference_verified_at;
        }
        if verified {
            self.refresh_update_channel(&mut inner)?;
        }
        if let Some(effect) = effect {
            self.apply_effect(output, effect)?;
        }
        Ok(online)
    }

    fn snapshot_pairing_code(
        &self,
        inner: &mut AgentInner,
        output: &str,
    ) -> Result<PairingSnapshot, AgentError> {
        let (code, expires_at) = pairing_code(
            inner,
            output,
            !self.addresses().remote_url.is_empty(),
            epoch_seconds(),
            Instant::now(),
        )?;
        Ok(PairingSnapshot {
            output: output.to_owned(),
            code,
            expires_at,
            addresses: self.addresses().clone(),
            remote_admin_origin: inner.remote_admin_origin.clone(),
        })
    }

    fn apply_lan_command(
        &self,
        output: &str,
        action: LanAction,
        next: &DisplayRecord,
    ) -> Result<(), AgentError> {
        let playing = next.status.server_online && next.status.power == Power::On;
        match action {
            LanAction::Power => {
                self.apply_effect(output, DisplayEffect::Power(next.status.power))?;
                if next.status.power == Power::On {
                    self.apply_effect(output, visible_effect(next))?;
                }
            }
            LanAction::Url if playing => {
                self.apply_effect(output, DisplayEffect::Navigate(next.status.url.clone()))?;
            }
            LanAction::Refresh if playing => self.apply_effect(output, DisplayEffect::Refresh)?,
            LanAction::Url | LanAction::Refresh => {}
        }
        Ok(())
    }
}

fn visible_effect(record: &DisplayRecord) -> DisplayEffect {
    if record.status.server_online {
        DisplayEffect::Navigate(record.current_url().to_owned())
    } else {
        DisplayEffect::Offline
    }
}

struct ProbeIdentity {
    pairing_id: Option<String>,
    server_url: Option<String>,
    fingerprint: Option<String>,
    success_url: Option<String>,
    token: Option<String>,
}

impl ProbeIdentity {
    fn from_record(record: &DisplayRecord) -> Self {
        Self {
            pairing_id: record.pairing_id.clone(),
            server_url: record.server_url.clone(),
            fingerprint: record.server_fingerprint.clone(),
            success_url: record.success_url.clone(),
            token: record.token.clone(),
        }
    }

    fn matches(&self, record: &DisplayRecord) -> bool {
        self.pairing_id == record.pairing_id
            && self.server_url == record.server_url
            && self.fingerprint == record.server_fingerprint
            && self.success_url == record.success_url
            && self.token == record.token
    }

    async fn probe(&self) -> (bool, Option<ScopedUpdatePreference>) {
        let (Some(origin), Some(pin)) = (&self.server_url, &self.fingerprint) else {
            return (false, None);
        };
        if let (Some(token), Some(ticket)) = (
            self.token.as_deref(),
            self.success_url.as_deref().and_then(pairing_ticket),
        ) {
            let url = format!(
                "{}/v1/pairings/{ticket}/update-channel",
                origin.trim_end_matches('/')
            );
            match pinned_request(&url, pin, Method::GET, None, Some(token), PROBE_TIMEOUT).await {
                Ok((200, body)) => return (true, serde_json::from_value(body).ok()),
                Ok(_) => {} // Older controllers still support the original probe.
                Err(_) => return (false, None),
            }
        }
        let healthy = pinned_request(
            &format!("{origin}/v1/health"),
            pin,
            Method::GET,
            None,
            None,
            PROBE_TIMEOUT,
        )
        .await
        .is_ok_and(|(status, _)| status == 200);
        (healthy, None)
    }
}

fn pairing_ticket(success_url: &str) -> Option<&str> {
    let (_, path) = https_authority_and_path(success_url)?;
    let ticket = path.strip_prefix("/pairing/success/")?;
    (!ticket.is_empty()
        && ticket.len() <= 128
        && ticket
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
    .then_some(ticket)
}

fn field<'a>(body: &'a Value, key: &str) -> Cow<'a, str> {
    match body.get(key) {
        None => Cow::Borrowed(""),
        Some(Value::String(value)) => Cow::Borrowed(value),
        Some(Value::Bool(true)) => Cow::Borrowed("True"),
        Some(Value::Bool(false)) => Cow::Borrowed("False"),
        Some(Value::Null) => Cow::Borrowed("None"),
        Some(value) => Cow::Owned(value.to_string()),
    }
}

fn authorize<'a>(
    inner: &'a AgentInner,
    output: &str,
    auth: Option<&str>,
) -> Result<&'a DisplayRecord, AgentError> {
    let display = inner.displays.get(output).ok_or(UNKNOWN_DISPLAY)?;
    let supplied = auth.map(|header| header.strip_prefix("Bearer ").unwrap_or(header));
    if token_matches(display, supplied) {
        Ok(display)
    } else {
        Err(UNAUTHORIZED)
    }
}

fn authorize_update_channel<'a>(
    inner: &'a AgentInner,
    output: &str,
    auth: Option<&str>,
) -> Result<&'a DisplayRecord, AgentError> {
    let display = inner.displays.get(output).ok_or(UNKNOWN_DISPLAY)?;
    let supplied = auth.and_then(|header| header.strip_prefix("Bearer "));
    if display.status.paired && !display.remote && token_matches(display, supplied) {
        Ok(display)
    } else {
        Err(UNAUTHORIZED)
    }
}

fn update_preference(display: &DisplayRecord) -> UpdatePreference {
    display
        .update_preference
        .map(ScopedUpdatePreference::preference)
        .unwrap_or(UpdatePreference {
            channel: UpdateChannel::Stable,
            revision: 0,
        })
}

fn token_matches(display: &DisplayRecord, supplied: Option<&str>) -> bool {
    display
        .token
        .as_deref()
        .filter(|expected| !expected.is_empty())
        .zip(supplied)
        .is_some_and(|(expected, supplied)| equal(expected, supplied))
}

fn equal(left: &str, right: &str) -> bool {
    bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

fn https_authority_and_path(value: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = value.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") || normalize_http_url(value).ok()? != value {
        return None;
    }
    let (authority, target) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    Some((authority, target.split(['?', '#']).next()?))
}

fn validate_pairing_urls(server_url: &str, success_url: &str) -> Result<(), AgentError> {
    let invalid = AgentError::new("invalid_server_url", 422);
    let (server_authority, _) = https_authority_and_path(server_url).ok_or(invalid)?;
    let (success_authority, path) = https_authority_and_path(success_url).ok_or(invalid)?;
    if server_authority != success_authority || !path.starts_with("/pairing/success/") {
        return Err(invalid);
    }
    Ok(())
}

fn check_pairing_attempt(
    inner: &mut AgentInner,
    peer: IpAddr,
    now: Instant,
) -> Result<(), AgentError> {
    while inner
        .pairing_attempts
        .first()
        .is_some_and(|(_, attempt)| attempt.expires_at <= now)
    {
        inner.pairing_attempts.shift_remove_index(0);
    }
    if inner
        .pairing_attempts
        .get(&peer)
        .is_some_and(|attempt| attempt.blocked_until > now)
    {
        return Err(PAIRING_BLOCKED);
    }
    Ok(())
}

fn record_pairing_failure(inner: &mut AgentInner, peer: IpAddr, now: Instant) {
    let mut attempt = inner
        .pairing_attempts
        .shift_remove(&peer)
        .unwrap_or(PairingAttempt {
            failures: 0,
            block_delay: Duration::ZERO,
            blocked_until: now,
            expires_at: now,
        });
    attempt.expires_at = now + PAIRING_IDLE;
    attempt.failures += 1;
    if attempt.failures == FAILURES_PER_BLOCK {
        attempt.failures = 0;
        attempt.block_delay = (attempt.block_delay * 2).clamp(FIRST_BLOCK, MAX_BLOCK);
        attempt.blocked_until = now + attempt.block_delay;
    }
    inner.pairing_attempts.insert(peer, attempt);
}

pub(super) fn new_pairing_code(now: f64) -> Result<PairingCode, AgentError> {
    const RANGE: u32 = 1_000_000;
    const LIMIT: u32 = u32::MAX - u32::MAX % RANGE;
    let value = loop {
        let mut random = [0; 4];
        getrandom::fill(&mut random).map_err(|_| AgentError::new("internal_error", 500))?;
        let number = u32::from_ne_bytes(random);
        if number < LIMIT {
            break format!("{:06}", number % RANGE);
        }
    };
    Ok(PairingCode {
        value,
        expires_at: now + CODE_SECONDS,
        monotonic_expires_at: None,
        remote: false,
    })
}

fn pairing_code(
    inner: &mut AgentInner,
    output: &str,
    remote: bool,
    wall_now: f64,
    monotonic_now: Instant,
) -> Result<(String, i64), AgentError> {
    if remote {
        let code = inner.codes.get(output).filter(|code| code.remote);
        let live = code.and_then(|code| {
            let expiry = if let Some(end) = code.monotonic_expires_at {
                let remaining = end.checked_duration_since(monotonic_now)?;
                if remaining.is_zero() {
                    return None;
                }
                wall_now + remaining.as_secs_f64()
            } else {
                code.expires_at
            };
            (expiry > wall_now).then(|| (code.value.clone(), expiry as i64))
        });
        return Ok(live.unwrap_or_default());
    }
    if let Some(code) = inner
        .codes
        .get(output)
        .filter(|code| code.expires_at > wall_now)
    {
        return Ok((code.value.clone(), code.expires_at as i64));
    }
    let code = new_pairing_code(wall_now)?;
    let snapshot = (code.value.clone(), code.expires_at as i64);
    inner.codes.insert(output.to_owned(), code);
    Ok(snapshot)
}

#[cfg(test)]
mod tests;
