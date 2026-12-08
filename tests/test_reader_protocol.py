"""The v2 wire contract exercised through the production codec, independently of v1."""

import json
import unittest
from pathlib import Path

from display_control import reader_protocol as protocol

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "reader"
CLIENT_TYPES = {"hello", "heartbeat", "release", "state_ack", "command_received", "command_result"}
CONTROLLER_TYPES = {"welcome", "code", "enrolled", "snapshot", "state", "heartbeat_ack", "command",
                    "execute_grant", "revoked", "error"}
ERROR_CODES = {
    "invalid_message", "message_too_large", "unsupported_version", "hello_timeout",
    "nothing_to_serve", "too_many_pending", "enrolment_token_invalid", "origin_refused",
    "invalid_ticket", "session_expired", "revoked", "already_open", "stale_generation",
    "invalid_csrf", "too_many_attempts", "too_many_pairings", "capability_missing",
    "stale_revision", "invalid_url", "url_credentials_forbidden", "https_url_required",
    "url_forbidden_origin", "display_offline", "display_off", "command_conflict", "command_unknown",
}


def fixture(name):
    return json.loads((FIXTURES / "valid" / name).read_text(encoding="utf-8"))


def wire(message):
    return json.dumps(message, ensure_ascii=False, separators=(",", ":"))


class ReaderProtocolTests(unittest.TestCase):
    def refuses(self, message, code="invalid_message", allowed=None):
        raw = wire(message) if isinstance(message, dict) else message
        with self.assertRaises(protocol.ProtocolError) as raised:
            protocol.decode(raw, CLIENT_TYPES | CONTROLLER_TYPES if allowed is None else allowed)
        self.assertEqual(raised.exception.code, code)

    def test_all_valid_fixtures_are_accepted_without_discarding_optional_fields(self):
        for path in sorted((FIXTURES / "valid").glob("*.json")):
            with self.subTest(path=path.name):
                raw = path.read_text(encoding="utf-8")
                message = json.loads(raw)
                allowed = CLIENT_TYPES if message["type"] in CLIENT_TYPES else CONTROLLER_TYPES
                self.assertEqual(protocol.decode(raw, allowed), message)

    def test_all_invalid_fixtures_report_the_contract_error_at_the_correct_end(self):
        expected = json.loads((FIXTURES / "invalid" / "expected_errors.json").read_text())
        for name, expectation in expected.items():
            with self.subTest(path=name):
                allowed = CLIENT_TYPES if expectation["rejected_by"] == "controller" else CONTROLLER_TYPES
                self.refuses((FIXTURES / "invalid" / name).read_text(encoding="utf-8"),
                             expectation["code"], allowed)

    def test_direction_filter_applies_to_every_message_type(self):
        for path in (FIXTURES / "valid").glob("*.json"):
            with self.subTest(path=path.name):
                message = json.loads(path.read_text())
                wrong_end = CONTROLLER_TYPES if message["type"] in CLIENT_TYPES else CLIENT_TYPES
                self.refuses(message, allowed=wrong_end)

    def test_v1_is_not_silently_accepted_as_v2(self):
        self.refuses({"v": 1, "type": "heartbeat"}, "unsupported_version")

    def test_non_objects_binary_and_non_text_input_are_contract_errors(self):
        for raw in ("not json", "[]", "null", '"heartbeat"', "3", "[" * 10000,
                    b'{"protocol_version":2,"type":"heartbeat"}', None, 42):
            with self.subTest(raw=repr(raw)[:80]):
                self.refuses(raw)

    def test_duplicate_json_keys_are_not_ambiguous_commands(self):
        self.refuses('{"protocol_version":2,"type":"heartbeat","type":"release"}')
        self.refuses('{"protocol_version":2,"type":"heartbeat","future":{"x":1,"x":2}}')

    def test_non_finite_numbers_are_refused_even_in_future_optional_fields(self):
        for number in ("NaN", "Infinity", "-Infinity", "1e999", "-1e999"):
            with self.subTest(number=number):
                self.refuses('{"protocol_version":2,"type":"heartbeat","future":%s}' % number)

    def test_invalid_utf8_surrogates_are_contract_errors(self):
        self.refuses('{"protocol_version":2,"type":"heartbeat","future":"\ud800"}')
        self.refuses('{"protocol_version":2,"type":"heartbeat","future":"\\ud800"}')

    def test_frame_limit_is_measured_on_received_utf8_including_whitespace(self):
        raw = '{"protocol_version":2,"type":"heartbeat"}'
        at_limit = raw + " " * (128 * 1024 - len(raw.encode()))
        self.assertEqual(protocol.decode(at_limit, CLIENT_TYPES)["type"], "heartbeat")
        self.refuses(at_limit + " ", "message_too_large")
        self.refuses(raw + "é" * (64 * 1024), "message_too_large")

    def test_envelope_limit_counts_unknown_fields_and_utf8_without_ascii_expansion(self):
        message = {"protocol_version": 2, "type": "heartbeat", "future": ""}
        padding = 2048 - len(wire(message).encode())
        message["future"] = "é" * (padding // 2) + "x" * (padding % 2)
        self.assertEqual(protocol.decode(wire(message), CLIENT_TYPES), message)
        message["future"] += "x"
        self.refuses(message, "message_too_large")

    def test_the_full_sixteen_surface_announcements_and_snapshot_fit(self):
        hello = fixture("hello_surface_at_limit.json")
        hello["surfaces"] = [{**hello["surfaces"][0], "output": "O" * 98 + f"{index:02}"}
                             for index in range(16)]
        self.assertEqual(len(protocol.decode(wire(hello), CLIENT_TYPES)["surfaces"]), 16)
        record = fixture("state_url_at_limit.json")
        del record["protocol_version"]
        del record["type"]
        snapshot = {"protocol_version": 2, "type": "snapshot", "surfaces": [
            {**record, "output": f"output-{index}"} for index in range(16)]}
        self.assertEqual(len(protocol.decode(wire(snapshot), CONTROLLER_TYPES)["surfaces"]), 16)

    def test_surface_and_state_size_boundaries_include_unknown_fields(self):
        cases = (("hello_web.json", 3072, lambda message: message["surfaces"][0]),
                 ("snapshot_web_waiting.json", 5120, lambda message: message["surfaces"][0]),
                 ("state.json", 5120, lambda message: message),
                 ("state_ack.json", 5120, lambda message: message))
        for name, ceiling, record_for in cases:
            with self.subTest(name=name):
                message = fixture(name)
                record = record_for(message)
                record["future"] = ""
                record["future"] = "x" * (ceiling - len(wire(record).encode()))
                self.assertEqual(protocol.decode(wire(message), CLIENT_TYPES | CONTROLLER_TYPES), message)
                record["future"] += "x"
                self.refuses(message, "message_too_large")

    def test_unknown_message_requires_an_explicit_negotiated_namespaced_allowance(self):
        message = {"protocol_version": 2, "type": "future.cancel", "request_id": "future"}
        self.refuses(message, allowed=CLIENT_TYPES)
        self.assertEqual(protocol.decode(wire(message), CLIENT_TYPES | {"future.cancel"}), message)
        self.refuses({**message, "type": "unknown"}, allowed={"unknown"})

    def test_unknown_extension_counts_surfaces_inside_the_full_envelope_budget(self):
        message = {"protocol_version": 2, "type": "future.cancel", "surfaces": [""]}
        padding = 2048 - len(wire(message).encode())
        message["surfaces"][0] = "é" * (padding // 2) + "x" * (padding % 2)
        self.assertEqual(protocol.decode(wire(message), {"future.cancel"}), message)
        message["surfaces"][0] += "x"
        self.refuses(message, "message_too_large", allowed={"future.cancel"})

    def test_each_stable_error_can_be_transmitted_but_unknown_error_codes_cannot(self):
        for code in ERROR_CODES:
            with self.subTest(code=code):
                raw = protocol.encode("error", code=code)
                self.assertEqual(protocol.decode(raw, CONTROLLER_TYPES)["code"], code)
        self.refuses({"protocol_version": 2, "type": "error", "code": "secret traceback"})

    def test_encode_injects_the_version_and_preserves_utf8(self):
        raw = protocol.encode("error", code="invalid_message", future="é")
        self.assertIn("é", raw)
        self.assertNotIn("\\u00e9", raw)
        self.assertEqual(json.loads(raw), {"protocol_version": 2, "type": "error",
                                          "code": "invalid_message", "future": "é"})

    def test_encode_cannot_produce_invalid_frames(self):
        for message_type, fields, code in (
            ("heartbeat", {"protocol_version": 3}, "unsupported_version"),
            ("heartbeat", {"future": float("nan")}, "invalid_message"),
            ("state", {"output": "web"}, "invalid_message"),
            ("heartbeat", {"future": "x" * 2048}, "message_too_large"),
            ("unknown", {}, "invalid_message"),
        ):
            with self.subTest(type=message_type, code=code):
                with self.assertRaises(protocol.ProtocolError) as raised:
                    protocol.encode(message_type, **fields)
                self.assertEqual(raised.exception.code, code)

    def test_encode_rejects_non_string_message_types_as_protocol_errors(self):
        for message_type in (None, True, 1, [], {}):
            with self.subTest(message_type=message_type):
                with self.assertRaises(Exception) as raised:
                    protocol.encode(message_type)
                self.assertIsInstance(raised.exception, protocol.ProtocolError)
                self.assertEqual(raised.exception.code, "invalid_message")

    def test_encode_cannot_create_duplicate_keys_by_coercing_python_mapping_keys(self):
        with self.assertRaises(protocol.ProtocolError) as raised:
            protocol.encode("heartbeat", future={1: "first", "1": "second"})
        self.assertEqual(raised.exception.code, "invalid_message")

    def test_hello_result_keeps_surface_declarations_separate_from_state(self):
        source = fixture("hello_docker_screen_token.json")
        hello = protocol.parse_hello(source)
        self.assertEqual((hello.client_kind, hello.protocol_minor, hello.agent_id,
                          hello.hostname, hello.instance),
                         ("docker", 0, "5d1f0b3a-92c4-4e68-b7a3-0c6e8d2f4a19",
                          "hote-de-recette", "7a9c2d14-8b3e-4f65-a1d0-52e8c9b04f12"))
        self.assertEqual((hello.application_version, hello.build_id, hello.enrolment_token, hello.ticket),
                         ("0.0.0-fixture", "fixture-build-0001", "", ""))
        first = hello.surfaces[0]
        self.assertEqual((first.output, first.applied_revision, first.screen_token),
                         ("HDMI-A-1", 4, "fixture-screen-token-0001"))
        self.assertEqual(first.capabilities, ("content.navigate", "content.reload",
                                             "display.power.on", "display.power.off"))
        source["surfaces"][0]["capabilities"].clear()
        self.assertIn("content.navigate", first.capabilities)

    def test_hello_web_keeps_ticket_and_future_minor(self):
        hello = protocol.parse_hello(fixture("hello_unknown_optional_fields.json"))
        self.assertEqual((hello.client_kind, hello.protocol_minor, hello.ticket, hello.agent_id),
                         ("web", 3, "fixture-ticket-0001", ""))

    def test_hello_without_ticket_leaves_authentication_to_the_service(self):
        message = fixture("hello_web.json")
        del message["ticket"]
        self.assertEqual(protocol.parse_hello(message).ticket, "")

    def test_direct_hello_parsing_cannot_bypass_the_wire_contract(self):
        message = fixture("hello_web.json")
        for changes in ({"type": "release"}, {"protocol_version": True}, {"protocol_minor": -1},
                        {"future": "x" * 2048}):
            with self.subTest(changes=list(changes)):
                with self.assertRaises(protocol.ProtocolError):
                    protocol.parse_hello({**message, **changes})

    def test_required_hello_fields_and_safe_protocol_minor_are_checked(self):
        source = fixture("hello_web.json")
        for field in ("protocol_minor", "client_kind", "application_version", "build_id",
                      "instance", "surfaces"):
            with self.subTest(missing=field):
                message = {key: value for key, value in source.items() if key != field}
                self.refuses(message)
        for minor in (True, "0", -1, 2 ** 53, 0.0):
            with self.subTest(minor=minor):
                self.refuses({**source, "protocol_minor": minor})

    def test_hello_uses_byte_budgets_for_versions_and_character_budgets_for_outputs(self):
        source = fixture("hello_docker_code_route.json")
        source["hostname"] = "é" * 50
        source["application_version"] = "é" * 50
        source["build_id"] = "é" * 50
        source["surfaces"][0]["output"] = "é" * 100
        self.assertEqual(protocol.decode(wire(source), CLIENT_TYPES), source)
        for field in ("hostname", "application_version", "build_id"):
            with self.subTest(field=field):
                self.refuses({**source, field: "é" * 51})
        source["surfaces"][0]["output"] += "é"
        self.refuses(source)

    def test_output_names_and_surface_keys_are_not_ambiguous(self):
        for output in ("", "a\nb", "VGA-1\n", 42, "x" * 101):
            with self.subTest(output=repr(output)):
                message = fixture("hello_docker_code_route.json")
                message["surfaces"][0]["output"] = output
                self.refuses(message)
        message = fixture("hello_docker_screen_token.json")
        message["surfaces"][1]["output"] = message["surfaces"][0]["output"]
        self.refuses(message)
        message = fixture("hello_web.json")
        message["surfaces"][0]["output"] = "HDMI-A-1"
        self.refuses(message)

    def test_authentication_profiles_cannot_be_mixed_in_the_hello_shape(self):
        for name, changes in (("hello_web.json", {"agent_id": "5d1f0b3a-92c4-4e68-b7a3-0c6e8d2f4a19"}),
                              ("hello_web.json", {"enrolment_token": "docker-token"}),
                              ("hello_docker_code_route.json", {"ticket": "web-ticket"})):
            with self.subTest(name=name, field=list(changes)):
                self.refuses({**fixture(name), **changes})
        message = fixture("hello_web.json")
        message["surfaces"][0]["screen_token"] = "docker-token"
        self.refuses(message)
        message = fixture("hello_web.json")
        message["surfaces"][0]["capabilities"].append("display.power.off")
        self.refuses(message)

    def test_client_announcements_and_state_records_are_never_combined(self):
        for field, value in (("surface_id", "0b6e4f8a-2c1d-4a97-8e35-1d7f9a3c5b60"),
                             ("generation", 1), ("revision", 1), ("content", None), ("power", "on")):
            with self.subTest(announcement_field=field):
                message = fixture("hello_web.json")
                message["surfaces"][0][field] = value
                self.refuses(message)
        for field, value in (("capabilities", []), ("applied_revision", 0), ("screen_token", "secret")):
            with self.subTest(state_field=field):
                self.refuses({**fixture("state.json"), field: value})

    def test_client_frames_never_select_a_surface_by_database_id(self):
        for name in ("hello_web.json", "state_ack.json", "command_received.json", "command_result.json"):
            with self.subTest(name=name):
                self.refuses({**fixture(name), "surface_id": "0b6e4f8a-2c1d-4a97-8e35-1d7f9a3c5b60"})

    def test_docker_identity_and_opaque_authentication_fields_have_bounded_shapes(self):
        source = fixture("hello_docker_code_route.json")
        for changes in ({"agent_id": "not-a-uuid"}, {"agent_id": None}, {"hostname": 1},
                        {"hostname": "line\nbreak"}, {"enrolment_token": True},
                        {"enrolment_token": "x" * 201}):
            with self.subTest(changes=list(changes)):
                self.refuses({**source, **changes})
        for value in (None, 42, "", "x" * 201):
            with self.subTest(screen_token=repr(value)[:20]):
                message = fixture("hello_docker_code_route.json")
                message["surfaces"][0]["screen_token"] = value
                self.refuses(message)
        for value in (None, 42, "x" * 201):
            with self.subTest(ticket=repr(value)[:20]):
                self.refuses({**fixture("hello_web.json"), "ticket": value})

    def test_capabilities_are_an_ascii_list_and_revisions_are_safe_integers(self):
        for capabilities in (None, "content.reload", [1], ["é"], ["x" * 65], ["x"] * 33):
            with self.subTest(capabilities=repr(capabilities)[:80]):
                message = fixture("hello_web.json")
                message["surfaces"][0]["capabilities"] = capabilities
                self.refuses(message)
        for revision in (True, -1, 1.0, "1", 2 ** 53):
            with self.subTest(revision=revision):
                message = fixture("hello_web.json")
                message["surfaces"][0]["applied_revision"] = revision
                self.refuses(message)

    def test_connection_capabilities_are_optional_separate_and_stricter_than_surface_capabilities(self):
        message = fixture("hello_docker_code_route.json")
        message["capabilities"] = ["relay.http.provide", "future.cap"]
        message["surfaces"][0]["capabilities"] = ["x" * 64] * 32
        parsed = protocol.parse_hello(message)
        self.assertEqual(parsed.connection_capabilities, ("relay.http.provide", "future.cap"))
        self.assertEqual(parsed.surfaces[0].capabilities, ("x" * 64,) * 32)
        message["capabilities"].clear()
        self.assertEqual(parsed.connection_capabilities, ("relay.http.provide", "future.cap"))
        self.assertEqual(protocol.parse_hello(fixture("hello_web.json")).connection_capabilities, ())
        for value in (None, "relay.http.provide", [1], [""], ["é"], ["UPPER"], ["with-dash"],
                      ["with_space"], ["x" * 33], ["x"] * 9):
            with self.subTest(value=value):
                self.refuses({**fixture("hello_docker_code_route.json"), "capabilities": value})
        message["capabilities"] = ["x" * 32] * 8
        self.assertEqual(len(protocol.parse_hello(message).connection_capabilities), 8)

    def test_welcome_ignores_only_malformed_connection_capabilities_and_local_encoding_is_strict(self):
        message = {**fixture("welcome.json"), "capabilities": ["relay.http.broker", "future.cap"]}
        self.assertEqual(protocol.welcome_connection_capabilities(message), ("relay.http.broker", "future.cap"))
        self.assertEqual(protocol.welcome_connection_capabilities(fixture("welcome.json")), ())
        for value in (None, "relay.http.broker", [1], [""], ["é"], ["x" * 33], ["x"] * 9):
            with self.subTest(value=value):
                malformed = {**message, "capabilities": value}
                self.assertEqual(protocol.decode(wire(malformed), CONTROLLER_TYPES), malformed)
                self.assertEqual(protocol.welcome_connection_capabilities(malformed), ())
                with self.assertRaises(protocol.ProtocolError):
                    protocol.encode("welcome", **{key: value for key, value in malformed.items()
                                                 if key not in ("protocol_version", "type")})
        self.refuses({**message, "heartbeat_seconds": 0, "capabilities": "bad"})

    def test_surface_state_has_required_generation_revision_and_content_shape(self):
        source = fixture("state.json")
        for changes in ({"generation": True}, {"generation": 0}, {"generation": 2 ** 53},
                        {"revision": True}, {"revision": -1}, {"revision": 2 ** 53},
                        {"content": "https://example.org/"}, {"content": {}},
                        {"content": {"kind": "html", "url": "https://example.org/"}},
                        {"content": {"kind": "web_url", "url": 1}}, {"power": "standby"}):
            with self.subTest(changes=changes):
                self.refuses({**source, **changes})
        for field in ("output", "generation", "revision", "content"):
            with self.subTest(missing=field):
                self.refuses({key: value for key, value in source.items() if key != field})

    def test_acknowledgements_accept_only_documented_status_render_and_error_shapes(self):
        source = fixture("state_ack.json")
        for changes in ({"status": "unknown"}, {"render": "ready"}, {"error": 1},
                        {"error": "x" * 101}, {"error": "line\nbreak"}):
            with self.subTest(changes=changes):
                self.refuses({**source, **changes})
        for render in ("unknown", "loading", "ready_cooperative", "error_observed"):
            with self.subTest(render=render):
                self.assertEqual(protocol.decode(wire({**source, "render": render}),
                                                 CLIENT_TYPES)["render"], render)

    def test_command_id_action_revision_and_expiry_have_strict_types(self):
        source = fixture("command.json")
        for changes in ({"command_id": "not-a-uuid"}, {"command_id": None}, {"action": "navigate"},
                        {"target_revision": True}, {"target_revision": -1},
                        {"target_revision": 2 ** 53}, {"expires_at": True}, {"expires_at": -1},
                        {"expires_at": "tomorrow"}):
            with self.subTest(changes=changes):
                self.refuses({**source, **changes})
        future_expiry = {**source, "expires_at": 1791600090.5, "action": "reload_player"}
        self.assertEqual(protocol.decode(wire(future_expiry), CONTROLLER_TYPES), future_expiry)

    def test_command_receipt_grant_and_result_each_require_a_uuid_and_surface(self):
        for name in ("command_received.json", "execute_grant.json", "command_result.json"):
            source = fixture(name)
            for field in ("output", "generation", "command_id"):
                with self.subTest(name=name, missing=field):
                    self.refuses({key: value for key, value in source.items() if key != field})
            self.refuses({**source, "command_id": "unknown"})
        for status in ("applied", "failed", "unknown"):
            source = {**fixture("command_result.json"), "status": status}
            self.assertEqual(protocol.decode(wire(source), CLIENT_TYPES)["status"], status)
        self.refuses({**fixture("command_result.json"), "status": "received"})

    def test_welcome_times_identity_and_accepted_capabilities_are_checked(self):
        source = fixture("welcome.json")
        for changes in ({"protocol_minor": True}, {"server_time": True}, {"server_time": -1},
                        {"heartbeat_seconds": 0}, {"silence_seconds": "60"},
                        {"admin_origin": 42}, {"surfaces": {}}, {"surfaces": []}):
            with self.subTest(changes=changes):
                self.refuses({**source, **changes})
        for field, value in (("surface_id", "not-a-uuid"), ("generation", True),
                             ("capabilities", "content.navigate")):
            with self.subTest(field=field):
                message = fixture("welcome.json")
                message["surfaces"][0][field] = value
                self.refuses(message)

    def test_docker_code_and_enrolment_messages_validate_their_nested_fields(self):
        source = fixture("code.json")
        for changes in ({"code": "01234567"}, {"code": "K7M2QX9"}, {"expires_at": True},
                        {"output": ""}):
            with self.subTest(changes=changes):
                self.refuses({**source, **changes})
        for screens in ([], {}, [{"output": "HDMI-A-1", "screen_token": "secret"}],
                        [{"output": "HDMI-A-1", "screen_token": "", "success_url": "/success"}]):
            with self.subTest(screens=screens):
                self.refuses({**fixture("enrolled.json"), "screens": screens})

    def test_connection_messages_do_not_carry_a_surface_or_generation(self):
        for name in ("heartbeat.json", "heartbeat_ack.json", "release.json"):
            for changes in ({"output": "web"}, {"generation": 1}):
                with self.subTest(name=name, changes=changes):
                    self.refuses({**fixture(name), **changes})

    def test_only_documented_surface_arrays_are_excluded_from_the_envelope_budget(self):
        for name in ("heartbeat.json", "release.json", "state.json", "command.json", "error.json"):
            for field in ("surfaces", "screens"):
                with self.subTest(name=name, field=field):
                    self.refuses({**fixture(name), field: [{"future": "x" * 100}]})

    def test_state_dependent_authorization_is_left_to_the_connection_service(self):
        message = {**fixture("command_result.json"), "output": "not-announced", "generation": 999}
        self.assertEqual(protocol.decode(wire(message), CLIENT_TYPES), message)


if __name__ == "__main__":
    unittest.main()
