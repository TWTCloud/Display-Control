// SPDX-License-Identifier: AGPL-3.0-only

//! Outbound agent state and the authorization boundary for Docker v2 display effects.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::controller::agent_http::normalize_http_url;
use crate::reader::protocol::{CommandIdentity, MAX_SAFE_INTEGER, WS_PATH};
use crate::remote::agent_link::{
    AgentBackend, AgentOutput, AgentSnapshot, BackendError, BoundOutput, LegacyRefreshResult,
    RemoteCommand, RemoteCommandResult, RemoteStateResult, RemoteStateUpdate,
};
use crate::remote::connector::websocket_url;
use crate::remote::protocol::{CODE_ALPHABET, CODE_LENGTH, PENDING_SECONDS};
use crate::updates::{ScopedUpdatePreference, UPDATE_PREFERENCE_CAPABILITY};

use super::remote_journal::{CommandTarget, JournalError, RemoteJournal};
use super::state::{
    AgentError, AgentInner, AgentState, DisplayEffect, DisplayRecord, PairingCode, Power,
};

const OFFLINE_AFTER: Duration = Duration::from_secs(30);

pub struct RemoteAgentBackend {
    state: Arc<AgentState>,
    journal: Mutex<RemoteJournal>,
}

impl RemoteAgentBackend {
    pub fn new(state: Arc<AgentState>, directory: &Path) -> Result<Self, AgentError> {
        let journal = RemoteJournal::open(directory).map_err(|error| {
            let code = match error {
                JournalError::Invalid => "invalid_remote_command_journal",
                JournalError::Storage | JournalError::Conflict => {
                    "remote_command_journal_unavailable"
                }
            };
            AgentError::new(code, 500)
        })?;
        Ok(Self {
            state,
            journal: Mutex::new(journal),
        })
    }

    fn state(&self) -> Result<MutexGuard<'_, AgentInner>, BackendError> {
        self.state.inner().map_err(|_| BackendError)
    }

    fn journal(&self) -> Result<MutexGuard<'_, RemoteJournal>, BackendError> {
        self.journal.lock().map_err(|_| BackendError)
    }
}

impl AgentBackend for RemoteAgentBackend {
    fn snapshot(&self) -> AgentSnapshot {
        let Ok(inner) = self.state() else {
            return AgentSnapshot::default();
        };
        let mut snapshot = AgentSnapshot::default();
        for (output, record) in &inner.displays {
            if record.status.connected && (record.remote || !record.status.paired) {
                snapshot.outputs.push(AgentOutput {
                    output: output.clone(),
                    revision: record.status.revision,
                });
            }
            if record.remote
                && let Some(token) = record
                    .screen_token
                    .as_ref()
                    .filter(|token| !token.is_empty())
            {
                snapshot.screen_tokens.insert(output.clone(), token.clone());
            }
        }
        snapshot
    }

    fn link_seen(&self, seen_at: Instant) {
        if let Ok(mut inner) = self.state() {
            inner.link_seen = Some(seen_at);
        }
    }

    fn health_check(&self, output: &str) -> Result<(), BackendError> {
        let mut inner = self.state()?;
        refresh_remote_health(&self.state, &mut inner, output)
            .map(|_| ())
            .map_err(|_| BackendError)
    }

    fn set_admin_origin(&self, origin: Option<&str>) -> Result<(), BackendError> {
        if origin.is_some_and(|origin| !valid_admin_origin(origin)) {
            return Err(BackendError);
        }
        self.state()?.remote_admin_origin = origin.unwrap_or_default().to_owned();
        Ok(())
    }

    fn show_pairing_code(
        &self,
        output: &str,
        code: &str,
        expires_at: f64,
        server_time: Option<f64>,
    ) -> Result<(), BackendError> {
        let Some(code) = pairing_code(code, expires_at, server_time) else {
            return Ok(());
        };
        let mut inner = self.state()?;
        let Some(record) = inner.displays.get(output) else {
            return Ok(());
        };
        if record.status.paired {
            return Ok(());
        }
        inner.codes.insert(output.to_owned(), code);
        self.state
            .apply_effect(output, DisplayEffect::Pairing)
            .map_err(|_| BackendError)
    }

    fn enrol(
        &self,
        output: &str,
        screen_token: &str,
        success_url: &str,
    ) -> Result<(), BackendError> {
        let mut inner = self.state()?;
        let Some(mut record) = inner.displays.get(output).cloned() else {
            return Ok(());
        };
        if !record.status.connected || record.status.paired {
            return Ok(());
        }
        record.status.paired = true;
        record.status.power = Power::On;
        record.status.url.clear();
        record.status.revision = 0;
        record.status.server_online = true;
        record.remote = true;
        record.update_preference = None;
        record.update_preference_verified_at = None;
        record.screen_token = Some(screen_token.to_owned());
        record.success_url = Some(success_url.to_owned());
        self.state
            .replace_display(&mut inner, output, record)
            .map_err(|_| BackendError)?;
        inner.codes.remove(output);
        self.state
            .apply_effect(output, DisplayEffect::Navigate(success_url.to_owned()))
            .map_err(|_| BackendError)
    }

    fn revoke(&self, output: &str) -> Result<(), BackendError> {
        let mut inner = self.state()?;
        let Some(record) = remote_display(&inner, output) else {
            return Ok(());
        };
        let unpaired = DisplayRecord::unpaired(record.status.connected);
        self.state
            .replace_display(&mut inner, output, unpaired)
            .map_err(|_| BackendError)?;
        inner.codes.remove(output);
        self.state
            .apply_effect(output, DisplayEffect::Pairing)
            .map_err(|_| BackendError)
    }

    fn apply_legacy_state(
        &self,
        output: &str,
        revision: i64,
        url: &str,
        power: &str,
    ) -> Result<Option<&'static str>, BackendError> {
        let mut inner = self.state()?;
        apply_state(&self.state, &mut inner, output, revision, url, power).map_err(|_| BackendError)
    }

    fn refresh_legacy(&self, output: &str) -> Result<LegacyRefreshResult, BackendError> {
        let inner = self.state()?;
        let Some(record) = remote_display(&inner, output) else {
            let revision = inner
                .displays
                .get(output)
                .map_or(0, |row| row.status.revision);
            return Ok(LegacyRefreshResult {
                revision,
                error: Some("unknown_display"),
            });
        };
        let error = if !record.status.connected {
            Some("display_disconnected")
        } else if record.status.power != Power::On {
            Some("display_off")
        } else if record.status.server_online {
            self.state
                .apply_effect(output, DisplayEffect::Refresh)
                .err()
                .map(AgentError::code)
        } else {
            None
        };
        Ok(LegacyRefreshResult {
            revision: record.status.revision,
            error,
        })
    }

    fn apply_state(
        &self,
        binding: &BoundOutput,
        update: &RemoteStateUpdate,
    ) -> Result<RemoteStateResult, BackendError> {
        let mut inner = self.state()?;
        let output = &binding.output;
        let Some(record) = remote_display(&inner, output) else {
            return Ok(RemoteStateResult::Missing);
        };
        let power = match update.authorized_power(
            binding,
            record.status.revision,
            &record.status.url,
            record.status.power.as_str(),
        ) {
            Ok(power) => power,
            Err(error) => return Ok(RemoteStateResult::Failed(error)),
        };
        refresh_remote_health(&self.state, &mut inner, output).map_err(|_| BackendError)?;
        match apply_state(
            &self.state,
            &mut inner,
            output,
            update.revision,
            &update.url,
            power,
        )
        .map_err(|_| BackendError)?
        {
            None => Ok(RemoteStateResult::Applied),
            Some(error) => Ok(RemoteStateResult::Failed(error)),
        }
    }

    fn apply_update_preferences(
        &self,
        updates: &[(&BoundOutput, ScopedUpdatePreference)],
        authenticated_welcome: bool,
    ) -> Result<(), BackendError> {
        let mut inner = self.state()?;
        let mut displays = inner.displays.clone();
        let mut changed = false;
        if authenticated_welcome {
            for record in displays.values_mut().filter(|record| record.remote) {
                changed |= record.update_preference_verified_at.take().is_some();
            }
        }
        for (binding, preference) in updates {
            if !binding.capabilities.contains(UPDATE_PREFERENCE_CAPABILITY) {
                return Err(BackendError);
            }
            if let Some(record) = displays.get_mut(&binding.output).filter(|record| {
                record.status.paired && record.remote && record.screen_token.is_some()
            }) {
                changed |= record
                    .apply_update_preference(*preference, authenticated_welcome)
                    .map_err(|_| BackendError)?;
            }
        }
        if changed {
            self.state.replace_displays(&mut inner, displays)
        } else {
            self.state.refresh_update_channel(&mut inner)
        }
        .map_err(|_| BackendError)
    }

    fn refresh_update_channel(&self) -> Result<(), BackendError> {
        let mut inner = self.state()?;
        for record in inner.displays.values_mut().filter(|record| record.remote) {
            if record.update_preference_is_fresh() {
                record.update_preference_verified_at = Some(Instant::now());
            }
        }
        self.state
            .refresh_update_channel(&mut inner)
            .map_err(|_| BackendError)
    }

    fn invalidate_update_channel(&self) -> Result<(), BackendError> {
        let mut inner = self.state()?;
        let mut changed = false;
        for record in inner.displays.values_mut().filter(|record| record.remote) {
            changed |= record.update_preference_verified_at.take().is_some();
        }
        if changed {
            self.state
                .refresh_update_channel(&mut inner)
                .map_err(|_| BackendError)?;
        }
        Ok(())
    }

    fn clear_pending_commands(&self) {
        if let Ok(mut journal) = self.journal() {
            journal.clear_pending();
        }
    }

    fn record_command(
        &self,
        binding: &BoundOutput,
        command: &RemoteCommand,
        server_now: f64,
    ) -> Result<bool, BackendError> {
        let inner = self.state()?;
        let target = command_target(&inner, &binding.output);
        self.journal()?
            .record(binding, command, server_now, target)
            .map_err(|_| BackendError)
    }

    fn execute_grant(
        &self,
        binding: &BoundOutput,
        identity: &CommandIdentity,
        server_now: f64,
    ) -> Result<Option<RemoteCommandResult>, BackendError> {
        // Keep the display lock from the authorization check through the effect. All callers
        // needing both locks acquire the display lock first.
        let inner = self.state()?;
        let target = command_target(&inner, &binding.output);
        self.journal()?
            .grant(binding, identity, server_now, target, || {
                self.state
                    .apply_effect(&binding.output, DisplayEffect::Refresh)
                    .err()
                    .map(AgentError::code)
            })
            .map_err(|_| BackendError)
    }
}

pub(super) fn refresh_remote_health(
    state: &AgentState,
    inner: &mut AgentInner,
    output: &str,
) -> Result<bool, AgentError> {
    let Some(record) = remote_display(inner, output) else {
        return Ok(false);
    };
    let online = inner
        .link_seen
        .is_some_and(|seen| seen.elapsed() <= OFFLINE_AFTER);
    if record.status.server_online == online {
        return Ok(online);
    }
    let mut next = record.clone();
    next.status.server_online = online;
    let effect = (next.status.power == Power::On).then(|| next.connection_effect());
    state.replace_display(inner, output, next)?;
    if let Some(effect) = effect {
        state.apply_effect(output, effect)?;
    }
    Ok(online)
}

fn apply_state(
    state: &AgentState,
    inner: &mut AgentInner,
    output: &str,
    revision: i64,
    url: &str,
    power: &str,
) -> Result<Option<&'static str>, AgentError> {
    let url = if url.is_empty() {
        String::new()
    } else {
        match normalize_http_url(url) {
            Ok(url) => url,
            Err(error) => return Ok(Some(error.code())),
        }
    };
    let power = match power {
        "on" => Power::On,
        "off" => Power::Off,
        _ => return Ok(Some("invalid_power")),
    };
    let Some(record) = remote_display(inner, output) else {
        return Ok(Some("unknown_display"));
    };
    if revision < record.status.revision {
        return Ok(Some("stale_revision"));
    }
    if !record.status.connected {
        return Ok(Some("display_disconnected"));
    }

    let changed_power = power != record.status.power;
    let changed_url = url != record.status.url;
    let mut next = record.clone();
    next.status.power = power;
    next.status.url = url;
    next.status.revision = revision;
    if changed_power && let Err(error) = state.apply_effect(output, DisplayEffect::Power(power)) {
        return Ok(Some(error.code()));
    }
    if power == Power::On
        && (changed_power || changed_url)
        && let Err(error) = state.apply_effect(output, next.visible_effect())
    {
        return Ok(Some(error.code()));
    }
    state.replace_display(inner, output, next)?;
    Ok(None)
}

fn remote_display<'a>(inner: &'a AgentInner, output: &str) -> Option<&'a DisplayRecord> {
    inner.displays.get(output).filter(|record| record.remote)
}

fn command_target(inner: &AgentInner, output: &str) -> Option<CommandTarget> {
    let status = &remote_display(inner, output)?.status;
    Some(CommandTarget {
        connected: status.connected,
        online: status.server_online,
        revision: status.revision,
        power_on: status.power == Power::On,
    })
}

fn pairing_code(code: &str, expires_at: f64, server_time: Option<f64>) -> Option<PairingCode> {
    if code.len() != CODE_LENGTH
        || !code
            .bytes()
            .all(|byte| CODE_ALPHABET.as_bytes().contains(&byte))
        || !(0.0..=MAX_SAFE_INTEGER as f64).contains(&expires_at)
    {
        return None;
    }
    let monotonic_expires_at = if let Some(server_time) = server_time {
        let remaining = expires_at - server_time;
        if !((0.0..=MAX_SAFE_INTEGER as f64).contains(&server_time)
            && 0.0 < remaining
            && remaining <= PENDING_SECONDS as f64)
        {
            return None;
        }
        Some(Instant::now() + Duration::from_secs_f64(remaining))
    } else {
        if !(0.0 < expires_at && expires_at < (1_u64 << 40) as f64) {
            return None;
        }
        None
    };
    Some(PairingCode {
        value: code.to_owned(),
        expires_at,
        monotonic_expires_at,
        remote: true,
    })
}

fn valid_admin_origin(value: &str) -> bool {
    let Some((_, authority)) = value.split_once("://") else {
        return false;
    };
    value.bytes().all(|byte| (33..=126).contains(&byte))
        && !authority.contains(['/', '?', '#'])
        && websocket_url(value, WS_PATH).is_ok()
        && url::Url::parse(value).is_ok_and(|parsed| parsed.port() != Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use crate::remote::agent_link::RemoteCommandAction;
    use crate::storage::displays::UpdateChannel;

    use super::super::state::{AgentAddresses, DisplayEffects, EffectError};

    const OUTPUT: &str = "HDMI-1";

    #[derive(Default)]
    struct FakeEffects(Mutex<Vec<&'static str>>);

    impl DisplayEffects for FakeEffects {
        fn apply(&self, output: &str, effect: DisplayEffect) -> Result<(), EffectError> {
            assert_eq!(output, OUTPUT);
            let name = match effect {
                DisplayEffect::Pairing => "pairing",
                DisplayEffect::Offline => "offline",
                DisplayEffect::Navigate(_) => "navigate",
                DisplayEffect::Keep { online: true, .. } => "keep",
                DisplayEffect::Keep { online: false, .. } => "keep during the outage",
                DisplayEffect::Refresh => "refresh",
                DisplayEffect::Power(_) => "power",
            };
            self.0.lock().unwrap().push(name);
            Ok(())
        }
    }

    #[test]
    fn a_code_announced_as_expired_leaves_the_screen_until_the_next_one() {
        let directory = tempfile::tempdir().unwrap();
        let state = Arc::new(
            AgentState::open(
                directory.path(),
                &[OUTPUT.to_owned()],
                AgentAddresses {
                    remote_url: "https://controller.example.test".to_owned(),
                    ..AgentAddresses::default()
                },
                Arc::new(FakeEffects::default()),
            )
            .unwrap(),
        );
        let backend = RemoteAgentBackend::new(state.clone(), directory.path()).unwrap();
        let shown = |code: &str, expires_at, server_time| {
            backend
                .show_pairing_code(OUTPUT, code, expires_at, server_time)
                .unwrap();
            state.pairing_snapshot(OUTPUT).unwrap().code
        };
        assert_eq!(shown("ABCD2345", 1600.0, Some(1000.0)), "ABCD2345");
        assert_eq!(shown("ABCD2345", 1.0, None), "");
        assert_eq!(shown("WXYZ6789", 1600.0, Some(1000.0)), "WXYZ6789");
    }

    #[test]
    fn outbound_backend_shares_pairing_state_and_revalidates_the_revision_before_refresh() {
        let directory = tempfile::tempdir().unwrap();
        let effects = Arc::new(FakeEffects::default());
        let state = Arc::new(
            AgentState::open(
                directory.path(),
                &[OUTPUT.to_owned()],
                AgentAddresses {
                    remote_url: "https://controller.example.test".to_owned(),
                    ..AgentAddresses::default()
                },
                effects.clone(),
            )
            .unwrap(),
        );
        let backend = RemoteAgentBackend::new(state.clone(), directory.path()).unwrap();
        backend
            .show_pairing_code(OUTPUT, "ABCD2345", 1601.0, Some(1000.0))
            .unwrap();
        assert!(!state.inner().unwrap().codes.contains_key(OUTPUT));
        backend
            .show_pairing_code(OUTPUT, "ABCD2345", 1600.0, Some(1000.0))
            .unwrap();
        assert!(
            state.inner().unwrap().codes[OUTPUT]
                .monotonic_expires_at
                .is_some()
        );
        backend
            .enrol(
                OUTPUT,
                "fixture-screen-token",
                "https://controller.example.test/pairing/success/fixture_ticket",
            )
            .unwrap();
        backend.link_seen(Instant::now());
        assert_eq!(
            backend.snapshot().screen_tokens[OUTPUT],
            "fixture-screen-token"
        );
        assert!(!state.inner().unwrap().codes.contains_key(OUTPUT));

        let binding = BoundOutput {
            output: OUTPUT.into(),
            surface_id: "5ac009fd-8a50-41e6-9df5-c15775a8fc49".into(),
            generation: 1,
            capabilities: BTreeSet::from([
                "content.navigate".into(),
                "content.reload".into(),
                UPDATE_PREFERENCE_CAPABILITY.into(),
            ]),
        };
        let request = RemoteCommand {
            identity: CommandIdentity {
                output: OUTPUT.into(),
                generation: 1,
                command_id: "3a41949f-83ae-49da-b64d-11980a81b2f6".into(),
            },
            action: RemoteCommandAction::ReloadContent,
            target_revision: 0,
            expires_at: 1090.0,
        };
        assert!(backend.record_command(&binding, &request, 1000.0).unwrap());

        let update = RemoteStateUpdate {
            revision: 1,
            url: "https://screen.example.test".to_owned(),
            power: Some("off".into()),
        };
        assert!(matches!(
            backend.apply_state(&binding, &update),
            Ok(RemoteStateResult::Failed("capability_missing"))
        ));
        assert!(matches!(
            backend.apply_state(
                &binding,
                &RemoteStateUpdate {
                    power: None,
                    ..update
                }
            ),
            Ok(RemoteStateResult::Applied)
        ));
        assert!(matches!(
            backend.execute_grant(&binding, &request.identity, 1001.0),
            Ok(Some(RemoteCommandResult::Failed("stale_revision")))
        ));
        let public_state = state.statuses().unwrap();
        assert_eq!(public_state[OUTPUT].revision, 1);
        assert!(public_state[OUTPUT].paired);
        assert_eq!(public_state[OUTPUT].url, "https://screen.example.test");
        assert_eq!(
            *effects.0.lock().unwrap(),
            ["pairing", "navigate", "navigate"]
        );

        let epoch = uuid::Uuid::new_v4();
        let preference = ScopedUpdatePreference {
            epoch,
            channel: UpdateChannel::Test,
            revision: 1,
        };
        backend
            .apply_update_preferences(&[(&binding, preference)], true)
            .unwrap();
        backend
            .apply_update_preferences(
                &[(
                    &binding,
                    ScopedUpdatePreference {
                        epoch,
                        channel: UpdateChannel::Stable,
                        revision: 0,
                    },
                )],
                false,
            )
            .unwrap();
        assert_eq!(
            state.inner().unwrap().displays[OUTPUT].update_preference,
            Some(preference)
        );
        assert_eq!(state.statuses().unwrap()[OUTPUT].revision, 1);
        assert_eq!(
            *effects.0.lock().unwrap(),
            ["pairing", "navigate", "navigate"]
        );

        let restored = ScopedUpdatePreference {
            epoch: uuid::Uuid::new_v4(),
            channel: UpdateChannel::Stable,
            revision: 0,
        };
        assert!(
            backend
                .apply_update_preferences(&[(&binding, restored)], false)
                .is_err()
        );
        backend
            .apply_update_preferences(&[(&binding, restored)], true)
            .unwrap();
        assert_eq!(
            state.inner().unwrap().displays[OUTPUT].update_preference,
            Some(restored)
        );
        assert!(state.inner().unwrap().displays[OUTPUT].update_preference_is_fresh());
        backend.invalidate_update_channel().unwrap();
        assert!(!state.inner().unwrap().displays[OUTPUT].update_preference_is_fresh());

        backend.revoke(OUTPUT).unwrap();
        assert!(backend.snapshot().screen_tokens.is_empty());
        assert!(!state.statuses().unwrap()[OUTPUT].paired);
        assert_eq!(
            state.inner().unwrap().displays[OUTPUT].update_preference,
            None
        );
        assert_eq!(effects.0.lock().unwrap().last(), Some(&"pairing"));
    }

    #[test]
    fn a_remote_screen_keeps_its_page_while_the_link_is_down() {
        let directory = tempfile::tempdir().unwrap();
        let effects = Arc::new(FakeEffects::default());
        let state = Arc::new(
            AgentState::open(
                directory.path(),
                &[OUTPUT.to_owned()],
                AgentAddresses {
                    remote_url: "https://controller.example.test".to_owned(),
                    ..AgentAddresses::default()
                },
                effects.clone(),
            )
            .unwrap(),
        );
        let backend = RemoteAgentBackend::new(state.clone(), directory.path()).unwrap();
        let shown_when_the_link = |up: bool| {
            let mut inner = state.inner().unwrap();
            inner.link_seen = up.then(Instant::now);
            effects.0.lock().unwrap().clear();
            refresh_remote_health(&state, &mut inner, OUTPUT).unwrap();
            effects.0.lock().unwrap().clone()
        };
        backend
            .enrol(
                OUTPUT,
                "fixture-screen-token",
                "https://controller.example.test/pairing/success/fixture_ticket",
            )
            .unwrap();
        assert_eq!(shown_when_the_link(false), ["offline"]);
        assert_eq!(shown_when_the_link(true), ["navigate"]);

        backend
            .apply_legacy_state(OUTPUT, 1, "https://screen.example.test", "on")
            .unwrap();
        assert_eq!(shown_when_the_link(false), ["keep during the outage"]);
        assert_eq!(shown_when_the_link(true), ["keep"]);

        backend
            .apply_legacy_state(OUTPUT, 2, "https://screen.example.test", "off")
            .unwrap();
        assert_eq!(shown_when_the_link(false), [""; 0]);
    }
}
