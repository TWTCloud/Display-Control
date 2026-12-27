// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use serde_json::json;

use super::*;
use crate::agent::state::{AgentAddresses, DisplayEffects, EffectError};

const DISPLAY: &str = "HDMI-1";
const COMMAND: &str = "08406730-32a4-4a56-8726-a4853a75c88a";

#[derive(Default)]
struct Effects {
    count: AtomicUsize,
    power_changes: AtomicUsize,
}

impl DisplayEffects for Effects {
    fn apply(&self, _output: &str, effect: DisplayEffect) -> Result<(), EffectError> {
        self.count.fetch_add(1, Ordering::Relaxed);
        if matches!(effect, DisplayEffect::Power(_)) {
            self.power_changes.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[test]
fn update_preferences_are_authenticated_per_output_and_retried_without_display_effects() {
    let directory = tempfile::tempdir().unwrap();
    let outputs = [DISPLAY.to_owned(), "VGA-1".to_owned()];
    let effects = Arc::new(Effects::default());
    let open = || {
        AgentState::open(
            directory.path(),
            &outputs,
            AgentAddresses::default(),
            effects.clone(),
        )
        .unwrap()
    };
    let state = open();
    let pair = |state: &AgentState, output: &str| {
        let code = state.pairing_snapshot(output).unwrap().code;
        state.lan_pair(
            &json!({
                "display_id": output,
                "code": code,
                "server_url": "https://controller.example.invalid:8780",
                "server_fingerprint": "b".repeat(64),
                "success_url": "https://controller.example.invalid:8780/pairing/success/synthetic",
            }),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        )
        .unwrap()
    };
    let first = pair(&state, DISPLAY);
    let auth = format!("Bearer {}", first.token);
    let other_auth = format!("Bearer {}", pair(&state, &outputs[1]).token);
    let epoch = Uuid::new_v4();
    let requested = || json!({"epoch":epoch, "channel": "test", "revision": 3});
    let stable = UpdatePreference {
        channel: UpdateChannel::Stable,
        revision: 0,
    };
    let test = UpdatePreference {
        channel: UpdateChannel::Test,
        revision: 3,
    };
    let previous_effects = effects.count.load(Ordering::Relaxed);

    for rejected in [None, Some(other_auth.as_str()), Some(first.token.as_str())] {
        assert_eq!(
            state
                .lan_set_update_preference(DISPLAY, requested(), rejected)
                .unwrap_err()
                .status(),
            401
        );
        assert_eq!(
            state
                .lan_update_preference(DISPLAY, rejected)
                .unwrap_err()
                .status(),
            401
        );
    }
    assert_eq!(
        state.lan_update_preference(DISPLAY, Some(&auth)).unwrap(),
        stable
    );
    for change in [
        json!({"epoch":epoch, "channel": "nightly", "revision": 3}),
        json!({"epoch":epoch, "channel": "test", "revision": -1}),
    ] {
        assert_eq!(
            state
                .lan_set_update_preference(DISPLAY, change, Some(&auth))
                .unwrap_err()
                .status(),
            422
        );
    }
    assert_eq!(
        state
            .lan_set_update_preference(DISPLAY, requested(), Some(&auth))
            .unwrap_err()
            .status(),
        409
    );
    let (identity, sequence) = {
        let mut inner = state.inner().unwrap();
        let identity = ProbeIdentity::from_record(&inner.displays[DISPLAY]);
        inner.health.entry(DISPLAY.into()).or_default().issued = 1;
        (identity, 1)
    };
    state
        .complete_lan_probe(
            DISPLAY,
            &identity,
            sequence,
            true,
            Some(ScopedUpdatePreference {
                epoch,
                channel: UpdateChannel::Stable,
                revision: 0,
            }),
        )
        .unwrap();
    for change in [
        requested(),
        requested(),
        json!({"epoch":epoch, "channel": "stable", "revision": 2}),
    ] {
        assert_eq!(
            state
                .lan_set_update_preference(DISPLAY, change, Some(&auth))
                .unwrap(),
            test
        );
    }
    assert_eq!(
        state
            .lan_set_update_preference(
                DISPLAY,
                json!({"epoch":epoch, "channel": "stable", "revision": 3}),
                Some(&auth),
            )
            .unwrap_err()
            .status(),
        409
    );
    let status = state.lan_display(DISPLAY, Some(&auth)).unwrap();
    assert_eq!(status.revision, 0);
    assert_eq!(status.power, Power::On);
    assert!(status.url.is_empty());
    assert_eq!(
        state
            .lan_update_preference(&outputs[1], Some(&other_auth))
            .unwrap(),
        stable
    );
    assert_eq!(effects.count.load(Ordering::Relaxed), previous_effects);
    {
        let mut inner = state.inner().unwrap();
        inner.health.get_mut(DISPLAY).unwrap().issued = 2;
    }
    state
        .complete_lan_probe(DISPLAY, &identity, 2, false, None)
        .unwrap();
    assert!(!state.inner().unwrap().displays[DISPLAY].update_preference_is_fresh());
    assert_eq!(
        state.lan_update_preference(DISPLAY, Some(&auth)).unwrap(),
        test
    );
    drop(state);

    let state = open();
    assert_eq!(
        state.lan_update_preference(DISPLAY, Some(&auth)).unwrap(),
        test
    );
    let restored_epoch = Uuid::new_v4();
    {
        let mut inner = state.inner().unwrap();
        inner.health.entry(DISPLAY.into()).or_default().issued = 1;
    }
    state
        .complete_lan_probe(
            DISPLAY,
            &identity,
            1,
            true,
            Some(ScopedUpdatePreference {
                epoch: restored_epoch,
                channel: UpdateChannel::Stable,
                revision: 0,
            }),
        )
        .unwrap();
    assert_eq!(
        state.lan_update_preference(DISPLAY, Some(&auth)).unwrap(),
        stable
    );
    assert_eq!(
        state
            .lan_set_update_preference(DISPLAY, requested(), Some(&auth))
            .unwrap_err()
            .status(),
        409
    );

    state.lan_revoke(DISPLAY, Some(&auth)).unwrap();
    let new_auth = format!("Bearer {}", pair(&state, DISPLAY).token);
    assert_eq!(
        state
            .lan_update_preference(DISPLAY, Some(&new_auth))
            .unwrap(),
        stable
    );
}

#[test]
fn opens_python_state_and_reads_the_previous_receipt() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("agent.json");
    let disk = format!(
        r#"{{
  "agent_id": "910514b2-c92d-4fed-9a7e-30532d60236c",
  "displays": {{
    "HDMI-1": {{"connected": true, "paired": true, "power": "off", "url": "", "revision": 9,
      "server_online": true, "pairing_id": "f058f415-8555-4c62-9cdb-ba295380fc14",
      "server_url": "https://controller.example.invalid:8780", "server_fingerprint": "{pin}",
      "success_url": "https://controller.example.invalid:8780/pairing/success/synthetic",
      "token": "fixture-screen-token", "note": "legacy field"}},
    "VGA-1": {{"connected": true, "paired": false, "power": "on", "url": "", "revision": 0,
      "server_online": false}}
  }},
  "commands": {{"{COMMAND}": {{"command_id": "{COMMAND}", "display_id": "HDMI-1",
    "action": "power", "status": "applied", "revision": 9}}}}
}}"#,
        pin = "b".repeat(64),
    );
    fs::write(&path, disk).unwrap();
    let effects = Arc::new(Effects::default());
    let state = AgentState::open(
        directory.path(),
        &[DISPLAY.to_owned()],
        AgentAddresses::default(),
        effects.clone(),
    )
    .unwrap();
    let status = state
        .lan_display(DISPLAY, Some("Bearer fixture-screen-token"))
        .unwrap();
    assert!(!status.server_online);
    assert_eq!(status.power, Power::Off);
    assert_eq!(state.agent_id(), "910514b2-c92d-4fed-9a7e-30532d60236c");
    assert!(!state.statuses().unwrap()["VGA-1"].connected);
    let duplicate = state
        .lan_command(
            DISPLAY,
            LanAction::Power,
            &json!({"command_id": COMMAND, "desired_revision": 9, "power": "off"}),
            Some("Bearer fixture-screen-token"),
        )
        .unwrap();
    assert_eq!(duplicate.revision, 9);
    assert_eq!(effects.power_changes.load(Ordering::Relaxed), 0);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["displays"][DISPLAY]["note"], "legacy field");
    assert_eq!(saved["commands"][COMMAND]["status"], "applied");
}

#[test]
fn simultaneous_delivery_of_one_command_applies_power_once() {
    let directory = tempfile::tempdir().unwrap();
    let effects = Arc::new(Effects::default());
    let state = AgentState::open(
        directory.path(),
        &[DISPLAY.to_owned()],
        AgentAddresses::default(),
        effects.clone(),
    )
    .unwrap();
    let code = state.pairing_snapshot(DISPLAY).unwrap().code;
    let pairing = state
        .lan_pair(
            &json!({
                "display_id": DISPLAY,
                "code": code,
                "server_url": "https://controller.example.invalid:8780",
                "server_fingerprint": "b".repeat(64),
                "success_url": "https://controller.example.invalid:8780/pairing/success/synthetic",
            }),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        )
        .unwrap();
    let auth = format!("Bearer {}", pairing.token);
    let command = json!({"command_id": COMMAND, "desired_revision": 1, "power": "off"});
    let start = Barrier::new(2);
    thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                start.wait();
                state
                    .lan_command(DISPLAY, LanAction::Power, &command, Some(&auth))
                    .unwrap();
            });
        }
    });
    assert_eq!(effects.power_changes.load(Ordering::Relaxed), 1);
    assert_eq!(
        state.lan_display(DISPLAY, Some(&auth)).unwrap().power,
        Power::Off
    );
    assert_eq!(
        state
            .lan_command_result(COMMAND, Some(&auth))
            .unwrap()
            .revision,
        1
    );
}

#[test]
fn remote_code_expiry_uses_the_link_clock_and_never_issues_a_local_code() {
    let mut inner = AgentInner::default();
    let now = Instant::now();
    inner.codes.insert(
        DISPLAY.to_owned(),
        PairingCode {
            value: "ABCD2345".to_owned(),
            expires_at: 4_000.0,
            monotonic_expires_at: Some(now + Duration::from_secs(10)),
            remote: true,
        },
    );
    assert_eq!(
        pairing_code(&mut inner, DISPLAY, true, 5_000.0, now).unwrap(),
        ("ABCD2345".to_owned(), 5_010),
    );
    assert_eq!(
        pairing_code(
            &mut inner,
            DISPLAY,
            true,
            5_000.0,
            now + Duration::from_secs(10)
        )
        .unwrap(),
        (String::new(), 0),
    );
}

const START_PAGE: &str = "https://controller.example.invalid:8780/pairing/success/synthetic";
const PAGE: &str = "https://menu.example.invalid/";

#[derive(Default)]
struct RecordedEffects(Mutex<Vec<DisplayEffect>>);

impl RecordedEffects {
    fn take(&self) -> Vec<DisplayEffect> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl DisplayEffects for RecordedEffects {
    fn apply(&self, output: &str, effect: DisplayEffect) -> Result<(), EffectError> {
        assert_eq!(output, DISPLAY);
        self.0.lock().unwrap().push(effect);
        Ok(())
    }
}

struct PairedDisplay {
    directory: tempfile::TempDir,
    effects: Arc<RecordedEffects>,
    state: AgentState,
    auth: String,
    revision: i64,
}

impl PairedDisplay {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let effects = Arc::new(RecordedEffects::default());
        let state = open(directory.path(), effects.clone());
        let code = state.pairing_snapshot(DISPLAY).unwrap().code;
        let pairing = state
            .lan_pair(
                &json!({
                    "display_id": DISPLAY,
                    "code": code,
                    "server_url": "https://controller.example.invalid:8780",
                    "server_fingerprint": "b".repeat(64),
                    "success_url": START_PAGE,
                }),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            )
            .unwrap();
        effects.take();
        Self {
            directory,
            effects,
            state,
            auth: format!("Bearer {}", pairing.token),
            revision: 0,
        }
    }

    fn command(&mut self, action: LanAction, field: &str, value: &str) -> Vec<DisplayEffect> {
        self.revision += 1;
        self.state
            .lan_command(
                DISPLAY,
                action,
                &json!({
                    "command_id": Uuid::new_v4().to_string(),
                    "desired_revision": self.revision,
                    field: value,
                }),
                Some(&self.auth),
            )
            .unwrap();
        self.effects.take()
    }

    fn probes(&self, healthy: bool, count: usize) -> Vec<DisplayEffect> {
        for _ in 0..count {
            let (identity, sequence) = {
                let mut inner = self.state.inner().unwrap();
                let identity = ProbeIdentity::from_record(&inner.displays[DISPLAY]);
                let health = inner.health.entry(DISPLAY.to_owned()).or_default();
                health.issued += 1;
                (identity, health.issued)
            };
            self.state
                .complete_lan_probe(DISPLAY, &identity, sequence, healthy, None)
                .unwrap();
        }
        self.effects.take()
    }

    fn restart(&self) -> AgentState {
        open(self.directory.path(), self.effects.clone())
    }
}

fn open(directory: &std::path::Path, effects: Arc<RecordedEffects>) -> AgentState {
    AgentState::open(
        directory,
        &[DISPLAY.to_owned()],
        AgentAddresses::default(),
        effects,
    )
    .unwrap()
}

fn kept(url: &str, online: bool) -> DisplayEffect {
    DisplayEffect::Keep {
        url: url.to_owned(),
        online,
    }
}

#[test]
fn a_chosen_page_stays_in_place_during_an_outage_and_when_the_controller_returns() {
    let mut display = PairedDisplay::new();
    display.command(LanAction::Url, "url", PAGE);

    assert_eq!(display.probes(false, 2), []);
    assert_eq!(display.probes(false, 1), [kept(PAGE, false)]);
    assert!(!display.state.statuses().unwrap()[DISPLAY].server_online);
    assert_eq!(display.probes(false, 5), []);

    assert_eq!(display.probes(true, 1), []);
    assert_eq!(display.probes(true, 1), [kept(PAGE, true)]);
    assert!(display.state.statuses().unwrap()[DISPLAY].server_online);
}

#[test]
fn a_screen_without_a_chosen_page_waits_for_the_controller() {
    let mut display = PairedDisplay::new();
    let start_page = || DisplayEffect::Navigate(START_PAGE.to_owned());
    assert_eq!(display.probes(false, 3), [DisplayEffect::Offline]);
    assert_eq!(display.probes(true, 2), [start_page()]);

    display.command(LanAction::Url, "url", PAGE);
    display.command(LanAction::Url, "url", START_PAGE);
    assert_eq!(display.probes(false, 3), [DisplayEffect::Offline]);
    assert_eq!(display.probes(true, 2), [start_page()]);
}

#[test]
fn only_the_last_orders_are_remembered() {
    let mut display = PairedDisplay::new();
    for power in ["off", "on"].iter().cycle().take(102) {
        display.command(LanAction::Power, "power", power);
    }
    let inner = display.state.inner().unwrap();
    assert_eq!(inner.commands.len(), 100);
    let last = inner.commands.values().last().unwrap();
    assert_eq!(last.revision, 102);
}

#[test]
fn a_screen_turned_off_stays_off_during_an_outage() {
    let mut display = PairedDisplay::new();
    display.command(LanAction::Url, "url", PAGE);
    display.command(LanAction::Power, "power", "off");

    assert_eq!(display.probes(false, 3), []);
    assert_eq!(
        display.command(LanAction::Power, "power", "on"),
        [DisplayEffect::Power(Power::On), kept(PAGE, false)]
    );
}

#[test]
fn a_page_chosen_before_the_controller_is_seen_again_is_shown() {
    let mut display = PairedDisplay::new();
    display.probes(false, 3);

    assert_eq!(
        display.command(LanAction::Url, "url", PAGE),
        [kept(PAGE, false)]
    );
    assert_eq!(display.probes(true, 2), [kept(PAGE, true)]);
}

#[test]
fn a_refresh_received_before_the_controller_is_seen_again_is_not_lost() {
    let mut display = PairedDisplay::new();
    display.command(LanAction::Url, "url", PAGE);
    display.probes(false, 3);

    assert_eq!(
        display.command(LanAction::Refresh, "unused", ""),
        [DisplayEffect::Refresh]
    );
}

#[test]
fn an_agent_restarted_during_an_outage_finds_its_page_again() {
    let mut display = PairedDisplay::new();
    let startup = |state: &AgentState| state.startup_effect(DISPLAY).unwrap();
    assert_eq!(startup(&display.restart()), DisplayEffect::Offline);

    display.command(LanAction::Url, "url", PAGE);
    assert_eq!(startup(&display.restart()), kept(PAGE, false));

    display.command(LanAction::Power, "power", "off");
    assert_eq!(
        startup(&display.restart()),
        DisplayEffect::Power(Power::Off)
    );

    display.command(LanAction::Power, "power", "on");
    display
        .state
        .lan_revoke(DISPLAY, Some(&display.auth))
        .unwrap();
    assert_eq!(display.effects.take(), [DisplayEffect::Pairing]);
    assert_eq!(startup(&display.restart()), DisplayEffect::Pairing);
}

#[test]
fn one_ipv6_network_shares_its_pairing_attempts() {
    let directory = tempfile::tempdir().unwrap();
    let state = open(directory.path(), Arc::new(RecordedEffects::default()));
    let attempt = |peer: &str| {
        let body = json!({"display_id": DISPLAY, "code": ""});
        let answer = state.lan_pair(&body, peer.parse().unwrap());
        answer.err().unwrap().status()
    };
    for host in 1..=5 {
        assert_eq!(attempt(&format!("2001:db8:0:1::{host}")), 403);
    }
    assert_eq!(attempt("2001:db8:0:1::6"), 429);
    assert_eq!(attempt("2001:db8:0:2::1"), 403);
}
