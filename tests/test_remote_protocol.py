"""Protocol v1: what both sides of the outbound channel accept or refuse."""

import unittest
import uuid

from display_control.remote import (AGENT_MESSAGES, CONTROLLER_MESSAGES, MAX_FRAME_BYTES,
                                    ProtocolError, decode, encode, normalize_code, parse_ack,
                                    parse_hello, valid_output)

AGENT_ID = str(uuid.uuid4())


def hello(**changes):
    message = {"type": "hello", "v": 1, "agent_id": AGENT_ID, "hostname": "screen-1",
               "outputs": ["VGA-1"], "screen_tokens": {}}
    message.update(changes)
    return message


class DecodeTests(unittest.TestCase):
    def refuses(self, raw, code="invalid_message", allowed=AGENT_MESSAGES):
        with self.assertRaises(ProtocolError) as raised:
            decode(raw, allowed)
        self.assertEqual(raised.exception.code, code)

    def test_a_message_survives_a_round_trip(self):
        raw = encode("state", output="VGA-1", revision=3, url="https://a.test/", power="on")
        self.assertEqual(decode(raw, CONTROLLER_MESSAGES)["revision"], 3)

    def test_what_is_not_a_known_json_object_is_refused(self):
        for raw in ("not json", "[]", '"hello"', '{"type": "unknown"}', '{"no": "type"}',
                    '{"type": []}', '{"type": {}}', b'{"type": "hello"}', "[" * 10000):
            with self.subTest(raw=raw[:20]):
                self.refuses(raw)

    def test_non_finite_numbers_are_refused(self):
        for constant in ("NaN", "Infinity", "-Infinity"):
            with self.subTest(constant=constant):
                self.refuses('{"type": "code", "expires_at": %s}' % constant,
                             allowed=CONTROLLER_MESSAGES)

    def test_each_side_accepts_only_its_own_message_types(self):
        self.refuses(encode("welcome"))
        self.refuses(encode("hello"), allowed=CONTROLLER_MESSAGES)

    def test_an_oversized_frame_is_refused_before_parsing(self):
        self.refuses("x" * (MAX_FRAME_BYTES + 1), "message_too_large")


class HelloTests(unittest.TestCase):
    def test_a_valid_hello(self):
        parsed = parse_hello(hello(screen_tokens={"VGA-1": "secret"}, enrolment_token="once"))
        self.assertEqual((parsed.agent_id, parsed.hostname, parsed.outputs),
                         (AGENT_ID, "screen-1", ("VGA-1",)))
        self.assertEqual((parsed.screen_tokens, parsed.enrolment_token),
                         ({"VGA-1": "secret"}, "once"))

    def test_optional_fields_default_to_empty(self):
        parsed = parse_hello({"type": "hello", "v": 1, "agent_id": AGENT_ID, "outputs": []})
        self.assertEqual((parsed.hostname, parsed.screen_tokens, parsed.enrolment_token),
                         ("", {}, ""))

    def test_version_must_be_exactly_one(self):
        for version in (2, 0, "1", True, None):
            with self.subTest(version=version), self.assertRaises(ProtocolError) as raised:
                parse_hello(hello(v=version))
            self.assertEqual(raised.exception.code, "unsupported_version")

    def test_malformed_fields_are_refused(self):
        bad = [{"agent_id": "not-a-uuid"}, {"agent_id": None}, {"hostname": "x" * 101},
               {"hostname": "a\nb"}, {"hostname": 3}, {"outputs": "VGA-1"},
               {"outputs": ["a\nb"]}, {"outputs": ["VGA-1\n"]},
               {"outputs": ["VGA-1", "VGA-1"]},
               {"outputs": [f"O{index}" for index in range(17)]},
               {"screen_tokens": {"a\nb": "x"}}, {"screen_tokens": {"VGA-1": ""}},
               {"screen_tokens": {"VGA-1": 3}}, {"screen_tokens": []},
               {"enrolment_token": 3}, {"enrolment_token": "x" * 201}]
        for changes in bad:
            with self.subTest(changes=changes), self.assertRaises(ProtocolError) as raised:
                parse_hello(hello(**changes))
            self.assertEqual(raised.exception.code, "invalid_message")

    def test_only_a_hello_opens_a_connection(self):
        with self.assertRaises(ProtocolError):
            parse_hello({"type": "heartbeat"})


class AckTests(unittest.TestCase):
    def test_a_valid_ack(self):
        ack = parse_ack({"type": "ack", "output": "VGA-1", "revision": 2,
                         "command_id": None, "status": "applied"})
        self.assertEqual((ack.output, ack.revision, ack.command_id, ack.status, ack.error),
                         ("VGA-1", 2, None, "applied", ""))

    def test_malformed_acks_are_refused(self):
        good = {"type": "ack", "output": "VGA-1", "revision": 2, "command_id": None,
                "status": "applied"}
        for changes in ({"output": "a\nb"}, {"revision": -1}, {"revision": True},
                        {"revision": "2"}, {"status": "done"}, {"command_id": "nope"},
                        {"error": "x" * 101}, {"error": 3}):
            with self.subTest(changes=changes), self.assertRaises(ProtocolError):
                parse_ack({**good, **changes})


class SmallHelpersTests(unittest.TestCase):
    def test_output_names(self):
        self.assertTrue(valid_output("HDMI-A-1"))
        self.assertTrue(valid_output("screen-0"))
        self.assertFalse(valid_output(""))
        self.assertFalse(valid_output("a\nb"))
        self.assertFalse(valid_output("VGA-1\n"))
        self.assertFalse(valid_output("x" * 101))
        self.assertFalse(valid_output(3))

    def test_codes_are_normalised_for_people_who_type_them(self):
        self.assertEqual(normalize_code(" abcd-efgh "), "ABCDEFGH")


if __name__ == "__main__":
    unittest.main()
