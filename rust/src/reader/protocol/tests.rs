// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::PathBuf;

use serde_json::json;

use super::*;

fn fixture_directory(profile: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures/reader")
        .join(profile)
}

fn fixture(profile: &str, name: &str) -> String {
    fs::read_to_string(fixture_directory(profile).join(name)).unwrap()
}

#[test]
fn normative_messages_round_trip_in_their_direction() {
    for entry in fs::read_dir(fixture_directory("valid")).unwrap() {
        let entry = entry.unwrap();
        let raw = fs::read_to_string(entry.path()).unwrap();
        let expected: Value = serde_json::from_str(&raw).unwrap();
        let kind = expected["type"].as_str().unwrap();
        let (allowed, other) = if CLIENT_MESSAGES.contains(&kind) {
            (CLIENT_MESSAGES, CONTROLLER_MESSAGES)
        } else {
            (CONTROLLER_MESSAGES, CLIENT_MESSAGES)
        };
        assert_eq!(decode(&raw, allowed).unwrap(), expected, "{kind}");
        assert_eq!(decode(&raw, other), Err(INVALID), "{kind}");

        let mut fields = expected.as_object().unwrap().clone();
        fields.shift_remove("type");
        let wire = encode(kind, fields).unwrap();
        assert_eq!(decode(&wire, allowed).unwrap(), expected, "{kind}");
    }
}

#[test]
fn invalid_fixtures_use_the_normative_error_codes() {
    let catalogue: Fields =
        serde_json::from_str(&fixture("invalid", "expected_errors.json")).unwrap();
    for (name, expectation) in catalogue {
        let allowed = if expectation["rejected_by"] == "controller" {
            CLIENT_MESSAGES
        } else {
            CONTROLLER_MESSAGES
        };
        let error = decode(&fixture("invalid", &name), allowed).unwrap_err();
        assert_eq!(error.code, expectation["code"].as_str().unwrap(), "{name}");
    }
}

#[test]
fn escaped_duplicate_keys_and_invalid_values_are_rejected_at_every_level() {
    for broken in [
        r#"{"protocol_version":2,"type":"heartbeat","type":"release"}"#,
        r#"{"protocol_version":2,"type":"heartbeat","future":[{"x":1,"\u0078":2}]}"#,
        r#"{"protocol_version":2,"type":"heartbeat","future":"\ud800"}"#,
        r#"{"protocol_version":2,"type":"heartbeat","future":1e999}"#,
    ] {
        assert_eq!(decode(broken, CLIENT_MESSAGES), Err(INVALID));
    }
}

#[test]
fn compact_frames_preserve_utf8_field_order_and_number_spelling() {
    let fields = json::parse(
        r#"{"code":"invalid_message","note":"café","future":{"tiny":1e-5,"float":-0.0,"large":1e16,"integer":18446744073709551616}}"#,
    )
    .unwrap();
    let wire = encode("error", fields.as_object().unwrap().clone()).unwrap();
    assert_eq!(
        wire,
        r#"{"protocol_version":2,"code":"invalid_message","note":"café","future":{"tiny":1e-05,"float":-0.0,"large":1e+16,"integer":18446744073709551616},"type":"error"}"#
    );
}

#[test]
fn frame_and_envelope_limits_are_independent() {
    let heartbeat = r#"{"protocol_version":2,"type":"heartbeat"}"#;
    let raw = format!(
        "{heartbeat}{}",
        " ".repeat(MAX_FRAME_BYTES - heartbeat.len())
    );
    assert!(matches!(decode_client(&raw), Ok(ClientMessage::Heartbeat)));
    assert_eq!(decode(&format!("{raw} "), CLIENT_MESSAGES), Err(TOO_LARGE));

    let prefix = r#"{"protocol_version":2,"type":"heartbeat","future":""#;
    let suffix = r#""}"#;
    let budget = MAX_ENVELOPE_BYTES - prefix.len() - suffix.len();
    let future = format!("{}{}", "é".repeat(budget / 2), "x".repeat(budget % 2));
    let raw = format!("{prefix}{future}{suffix}");
    assert_eq!(raw.len(), MAX_ENVELOPE_BYTES);
    assert!(decode(&raw, CLIENT_MESSAGES).is_ok());
    assert_eq!(
        decode(&format!("{prefix}{future}x{suffix}"), CLIENT_MESSAGES),
        Err(TOO_LARGE)
    );
    let message = json!({"future":{"values":["é",1e-5]}, "type":"heartbeat", "protocol_version":2});
    let expected_sync =
        r#"{"future": {"values": ["é", 1e-05]}, "type": "heartbeat", "protocol_version": 2}"#;
    assert_eq!(sync_message_size(&message).unwrap(), expected_sync.len());
}

#[test]
fn hello_keeps_future_minor_and_optional_web_ticket() {
    let raw = fixture("valid", "hello_unknown_optional_fields.json");
    let Ok(ClientMessage::Hello(hello)) = decode_client(&raw) else {
        panic!("expected a validated web hello");
    };
    assert_eq!(hello.client_kind, ClientKind::Web);
    assert_eq!(hello.protocol_minor, 3);
    assert_eq!(hello.ticket, "fixture-ticket-0001");
    assert_eq!(hello.surfaces[0].output, "web");

    let mut value = serde_json::from_str::<Value>(&raw).unwrap();
    value.as_object_mut().unwrap().shift_remove("ticket");
    assert!(
        parse_hello(&value)
            .ok()
            .is_some_and(|hello| hello.ticket.is_empty())
    );
}

#[test]
fn received_welcome_with_malformed_connection_capabilities_uses_empty_fallback() {
    let mut welcome: Value = serde_json::from_str(&fixture("valid", "welcome.json")).unwrap();
    welcome["capabilities"] = json!(["INVALID"]);
    assert_eq!(
        welcome_connection_capabilities(&welcome).unwrap(),
        Vec::<String>::new()
    );
    let mut fields = welcome.as_object().unwrap().clone();
    fields.shift_remove("type");
    assert_eq!(encode_value("welcome", fields), Err(INVALID));
}

#[test]
fn update_preferences_are_strict_and_bound_to_a_surface_identity() {
    let epoch = "83463c68-cadb-4ac7-a739-f12c77666b62";
    let mut fields = json!({
        "output": "HDMI-1",
        "generation": 1,
        "surface_id": "8454f7bd-6a45-4f4f-b37a-7fd0975d3d4d",
        "revision": 0,
        "content": null,
        "update_preference": {"epoch":epoch,"channel":"stable","revision":0}
    })
    .as_object()
    .unwrap()
    .clone();
    assert!(encode("state", fields.clone()).is_ok());
    fields.shift_remove("surface_id");
    assert_eq!(encode("state", fields.clone()), Err(INVALID));
    fields.insert(
        "surface_id".into(),
        json!("8454f7bd-6a45-4f4f-b37a-7fd0975d3d4d"),
    );
    for invalid in [
        json!({"epoch":epoch,"channel":"nightly","revision":0}),
        json!({"epoch":epoch,"channel":"stable","revision":-1}),
        json!({"epoch":epoch,"channel":"test","revision":MAX_SAFE_INTEGER + 1}),
        json!({"epoch":epoch,"channel":"test","revision":1,"authorized":true}),
        json!({"epoch":epoch,"channel":"stable"}),
        json!({"channel":"test","revision":1}),
        json!({"epoch":"invalid","channel":"test","revision":1}),
        Value::Null,
    ] {
        fields.insert("update_preference".into(), invalid);
        assert_eq!(encode("state", fields.clone()), Err(INVALID));
    }
}

#[test]
fn only_requested_extension_names_use_the_generic_envelope() {
    let future = r#"{"protocol_version":2,"type":"future.cancel","surfaces":[{}]}"#;
    assert_eq!(decode(future, CLIENT_MESSAGES), Err(INVALID));
    assert!(decode(future, &["future.cancel"]).is_ok());
    let reserved = r#"{"protocol_version":2,"type":"relay.body"}"#;
    assert_eq!(decode(reserved, &["relay.body"]), Err(INVALID));
}
