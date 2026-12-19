// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use serde_json::json;

use super::*;
use crate::agent::state::{AgentAddresses, DisplayEffects, EffectError};

const DISPLAY: &str = "HDMI-1";
const COMMAND: &str = "08406730-32a4-4a56-8726-a4853a75c88a";

#[derive(Default)]
struct Effects {
    power_changes: AtomicUsize,
}

impl DisplayEffects for Effects {
    fn apply(&self, _output: &str, effect: DisplayEffect) -> Result<(), EffectError> {
        if matches!(effect, DisplayEffect::Power(_)) {
            self.power_changes.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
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
