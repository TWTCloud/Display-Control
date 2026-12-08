"""Relay schemas and negotiation remain separate from the deployed web profile."""

import base64
import json
import unittest

from display_control import reader_protocol as reader, relay_catalogue as catalogue
from display_control import relay_protocol as relay
from display_control.relay_policy import DEFAULT_CONTROL_PORTS, RelayError, parse_resource

RID = "4cb7bd80-962d-43ad-8c5c-3ee9617d532d"
AGENT_TYPES = {"relay.resources", "relay.response", "relay.data", "relay.error", "relay.cancel"}
CONTROLLER_TYPES = {"relay.request", "relay.credit", "relay.cancel"}
ERRORS = {"unknown_resource", "method_not_allowed", "bad_request", "target_denied", "target_unreachable",
          "target_timeout", "target_tls_error", "too_large", "redirect_refused", "busy"}


def wire(message):
    return json.dumps(message, ensure_ascii=False, separators=(",", ":"))


def request(**changes):
    return {"protocol_version": 2, "type": "relay.request", "rid": RID, "resource": "grafana",
            "method": "GET", "path": "/d/kiosk?view=1", "headers": [], "body": False,
            "window": 8, "timeout_ms": 60000, **changes}


def response(**changes):
    return {"protocol_version": 2, "type": "relay.response", "rid": RID, "status": 200,
            "headers": [["Content-Type", "text/html"]], "body": True, **changes}


def data(**changes):
    return {"protocol_version": 2, "type": "relay.data", "rid": RID, "seq": 0,
            "data": base64.b64encode(b"hello").decode(), "last": False, **changes}


def announcement(resource_id="grafana", **changes):
    checked = parse_resource({"id": resource_id, "label": "é" * 100, "url": "http://nas.lan/",
                              **changes}, control_ports=DEFAULT_CONTROL_PORTS)
    return catalogue.announce_resource(checked)


class RelayProtocolTests(unittest.TestCase):
    def refuses(self, message, code="invalid_message", allowed=None):
        with self.assertRaises(reader.ProtocolError) as raised:
            reader.decode(wire(message), AGENT_TYPES | CONTROLLER_TYPES if allowed is None else allowed)
        self.assertEqual(raised.exception.code, code)

    def test_valid_messages_round_trip_with_separate_direction_sets(self):
        cases = [("agent", {"protocol_version": 2, "type": "relay.resources", "resources": []}),
                 ("controller", request()), ("agent", response()), ("agent", data()),
                 ("controller", {"protocol_version": 2, "type": "relay.credit", "rid": RID, "chunks": 1}),
                 ("agent", {"protocol_version": 2, "type": "relay.error", "rid": RID, "code": "busy"}),
                 ("both", {"protocol_version": 2, "type": "relay.cancel", "rid": RID})]
        for direction, message in cases:
            with self.subTest(type=message["type"]):
                allowed = AGENT_TYPES if direction == "agent" else CONTROLLER_TYPES
                raw = reader.encode(message["type"], **{key: value for key, value in message.items()
                                                      if key not in ("protocol_version", "type")})
                self.assertEqual(reader.decode(raw, allowed), message)
                self.refuses(message, allowed=reader.CLIENT_MESSAGES | reader.CONTROLLER_MESSAGES)
                if direction != "both":
                    self.refuses(message, allowed=CONTROLLER_TYPES if direction == "agent" else AGENT_TYPES)
        self.assertEqual(relay.RELAY_AGENT_MESSAGES, AGENT_TYPES)
        self.assertEqual(relay.RELAY_CONTROLLER_MESSAGES, CONTROLLER_TYPES)

    def test_relay_body_is_reserved_even_with_an_explicit_allowance_or_local_encoding(self):
        message = {**data(), "type": "relay.body"}
        self.refuses(message, allowed={"relay.body"})
        with self.assertRaises(reader.ProtocolError):
            reader.encode("relay.body", rid=RID, seq=0, data="", last=True)

    def test_rid_uuid_and_connection_scope_are_checked_for_every_relay_type(self):
        messages = [request(), response(), data(),
                    {"protocol_version": 2, "type": "relay.credit", "rid": RID, "chunks": 1},
                    {"protocol_version": 2, "type": "relay.error", "rid": RID, "code": "busy"},
                    {"protocol_version": 2, "type": "relay.cancel", "rid": RID}]
        for message in messages:
            for value in (None, 12, True, "not-a-uuid"):
                with self.subTest(type=message["type"], rid=value):
                    self.refuses({**message, "rid": value})
            self.refuses({key: value for key, value in message.items() if key != "rid"})
        for message in [*messages, {"protocol_version": 2, "type": "relay.resources", "resources": []}]:
            for field in ("surface_id", "output", "generation", "surfaces", "screens", "host", "port",
                          "scheme", "url", "target_host", "target_port"):
                with self.subTest(type=message["type"], field=field):
                    self.refuses({**message, field: "forbidden"})

    def test_required_request_fields_have_strict_types_and_body_stays_disabled(self):
        for field in ("resource", "method", "path", "headers", "body", "window", "timeout_ms"):
            with self.subTest(missing=field):
                message = {key: value for key, value in request().items() if key != field}
                self.refuses(message)
        for changes in ({"resource": ""}, {"resource": "A"}, {"resource": "x" * 33}, {"resource": True},
                        {"method": "POST"}, {"method": "get"}, {"method": True}, {"body": True},
                        {"body": 0}, {"body": None}, {"path": "http://lan/"}, {"path": "é"},
                        {"path": "/é"}, {"path": "/a\nb"}, {"path": False}):
            with self.subTest(changes=changes):
                self.refuses(request(**changes))
        self.assertEqual(reader.decode(wire(request(method="HEAD")), CONTROLLER_TYPES)["method"], "HEAD")

    def test_request_path_is_raw_ascii_and_has_a_2048_byte_budget(self):
        path = "/" + "x" * 2047
        self.assertEqual(reader.decode(wire(request(path=path)), CONTROLLER_TYPES)["path"], path)
        self.refuses(request(path=path + "x"), "message_too_large")
        raw_path = "/d/%C3%A9?search=%2F"
        self.assertEqual(reader.decode(wire(request(path=raw_path)), CONTROLLER_TYPES)["path"], raw_path)

    def test_all_other_known_message_fields_are_required(self):
        for message, fields in ((response(), ("status", "headers", "body")),
                                (data(), ("seq", "data", "last")),
                                ({"protocol_version": 2, "type": "relay.credit", "rid": RID, "chunks": 1}, ("chunks",)),
                                ({"protocol_version": 2, "type": "relay.error", "rid": RID, "code": "busy"}, ("code",)),
                                ({"protocol_version": 2, "type": "relay.resources", "resources": []}, ("resources",))):
            for field in fields:
                with self.subTest(type=message["type"], missing=field):
                    self.refuses({key: value for key, value in message.items() if key != field})

    def test_structured_json_field_values_are_protocol_errors_without_unhandled_exceptions(self):
        for message, fields in ((request(), ("rid", "resource", "method", "path", "headers", "body")),
                                (response(), ("status", "headers", "body")),
                                (data(), ("seq", "data", "last"))):
            for field in fields:
                for value in ({}, []):
                    if field == "headers" and value == []:
                        continue
                    with self.subTest(type=message["type"], field=field, value=value):
                        self.refuses({**message, field: value})

    def test_catalogue_decoder_revalidates_t1_and_enforces_count_and_compact_utf8_budget(self):
        entries = [announcement(f"r-{index}") for index in range(16)]
        message = {"protocol_version": 2, "type": "relay.resources", "resources": entries}
        self.assertEqual(len(reader.decode(wire(message), AGENT_TYPES)["resources"]), 16)
        self.refuses({**message, "resources": [*entries, announcement("seventeenth")]}, "message_too_large")
        self.refuses({**message, "resources": [entries[0], entries[0]]})
        hostile = {**entries[0], "methods": ["POST"]}
        # Even an announcer which knows the public digest algorithm must pass T1.
        import hashlib
        public = {key: value for key, value in hostile.items() if key != "digest"}
        hostile["digest"] = hashlib.sha256(json.dumps(public, ensure_ascii=False, sort_keys=True,
                                                    separators=(",", ":")).encode()).hexdigest()
        self.refuses({**message, "resources": [hostile]})
        entries = [announcement(f"r-{index}", paths=["/", "/" + "a" * 2000]) for index in range(4)]
        missing = 12 * 1024 - len(wire(entries).encode())
        paths = ["/", "/" + "a" * 2000, "/" + "b" * (missing - 4)]
        entries[-1] = announcement("r-3", paths=paths)
        self.assertEqual(len(wire(entries).encode()), 12 * 1024)
        self.assertEqual(reader.decode(wire({**message, "resources": entries}), AGENT_TYPES)["resources"], entries)
        paths[-1] += "b"
        entries[-1] = announcement("r-3", paths=paths)
        self.refuses({**message, "resources": entries}, "message_too_large")

    def test_request_limits_are_clamped_independently_and_non_integer_or_negative_is_correlatable(self):
        for window, timeout, expected in ((0, 0, (1, 1)), (1, 1, (1, 1)), (8, 60000, (8, 60000)),
                                          (1000000, 600000, (8, 60000)), (2 ** 53 - 1, 2 ** 53 - 1, (8, 60000))):
            with self.subTest(window=window, timeout=timeout):
                self.assertEqual(relay.clamp_request_limits(window, timeout), expected)
                decoded = reader.decode(wire(request(window=window, timeout_ms=timeout)), CONTROLLER_TYPES)
                self.assertEqual((decoded["window"], decoded["timeout_ms"]), (window, timeout))
        for field in ("window", "timeout_ms"):
            for value in (True, False, 1.0, "1", None, [], -1):
                with self.subTest(field=field, value=value):
                    with self.assertRaises(relay.RelayRequestError) as raised:
                        reader.decode(wire(request(**{field: value})), CONTROLLER_TYPES)
                    self.assertNotIsInstance(raised.exception, reader.ProtocolError)
                    self.assertEqual((raised.exception.rid, raised.exception.code), (RID, "bad_request"))
            self.refuses(request(**{field: 2 ** 53}))
        for window, timeout in ((-1, 1), (1, "1"), (True, 1)):
            with self.subTest(window=window, timeout=timeout):
                with self.assertRaises(RelayError) as raised:
                    relay.clamp_request_limits(window, timeout)
                self.assertEqual(raised.exception.code, "bad_request")
        self.refuses(request(rid="bad", window=-1))

    def test_header_count_raw_utf8_bytes_and_crlf_are_checked_symmetrically(self):
        for factory, allowed in ((request, CONTROLLER_TYPES), (response, AGENT_TYPES)):
            with self.subTest(type=factory()["type"]):
                pairs = [["X", ""] for _ in range(40)]
                self.assertEqual(len(reader.decode(wire(factory(headers=pairs)), allowed)["headers"]), 40)
                self.refuses(factory(headers=[*pairs, ["X", ""]]), "message_too_large")
                # One pair consumes name + ': ' + UTF-8 value + CRLF = 8192 bytes.
                value = "é" * 4093 + "x"
                self.assertEqual(reader.decode(wire(factory(headers=[["X", value]])), allowed)["headers"],
                                 [["X", value]])
                self.refuses(factory(headers=[["X", value + "x"]]), "message_too_large")
                for headers in (None, {}, ["X"], [["X"]], [["X", "y", "z"]], [[1, "y"]],
                                [["X", None]], [["X\rY", "z"]], [["X", "z\nY"]]):
                    with self.subTest(headers=headers):
                        self.refuses(factory(headers=headers))

    def test_response_status_and_body_and_credit_counts_are_strict(self):
        for status in (200, 599):
            self.assertEqual(reader.decode(wire(response(status=status, body=False)), AGENT_TYPES)["status"], status)
        for changes in ({"status": 199}, {"status": 600}, {"status": True}, {"status": 200.0},
                        {"body": 0}, {"body": "true"}):
            self.refuses(response(**changes))
        for chunks in (0, -1, True, 1.0, "1", 2 ** 53):
            self.refuses({"protocol_version": 2, "type": "relay.credit", "rid": RID, "chunks": chunks})
        message = {"protocol_version": 2, "type": "relay.credit", "rid": RID, "chunks": 2 ** 53 - 1}
        self.assertEqual(reader.decode(wire(message), CONTROLLER_TYPES), message)

    def test_data_uses_strict_canonical_base64_and_decoded_8192_byte_chunks(self):
        payload = bytes(range(256)) * 32
        encoded = base64.b64encode(payload).decode()
        self.assertEqual(reader.decode(wire(data(data=encoded)), AGENT_TYPES)["data"], encoded)
        self.refuses(data(data=base64.b64encode(payload + b"x").decode()), "message_too_large")
        self.assertEqual(reader.decode(wire(data(data="", last=True)), AGENT_TYPES)["data"], "")
        for encoded in (None, 1, "é", "aGVsbG8", "aGVsbG8=\n", "aGVsbG8===", "!!!!", "aGVsbG8_", "Zh=="):
            with self.subTest(encoded=encoded):
                self.refuses(data(data=encoded))
        for changes in ({"seq": True}, {"seq": -1}, {"seq": 1.0}, {"seq": 2 ** 53},
                        {"last": 0}, {"last": "false"}):
            self.refuses(data(**changes))
        self.assertEqual(reader.decode(wire(data(seq=2 ** 53 - 1)), AGENT_TYPES)["seq"], 2 ** 53 - 1)

    def test_error_codes_are_a_closed_list_separate_from_generic_errors(self):
        for code in ERRORS:
            message = {"protocol_version": 2, "type": "relay.error", "rid": RID, "code": code}
            self.assertEqual(reader.decode(wire(message), AGENT_TYPES), message)
        for code in ("invalid_message", "bad_response", "traceback secrets", None, True):
            self.refuses({"protocol_version": 2, "type": "relay.error", "rid": RID, "code": code})
        self.assertEqual(relay.RELAY_ERROR_CODES, ERRORS)

    def test_only_each_known_payload_is_excluded_from_its_own_envelope(self):
        payloads = {"headers": [["X", "x" * 4096]], "data": "x" * 4096,
                    "resources": ["x" * 4096], "surfaces": ["x" * 4096]}
        for message, field in ((request(), "data"), (response(), "resources"), (data(), "headers"),
                               ({"protocol_version": 2, "type": "relay.resources", "resources": []}, "data"),
                               ({"protocol_version": 2, "type": "future.message"}, "resources")):
            with self.subTest(type=message["type"], field=field):
                self.refuses({**message, field: payloads[field]}, "message_too_large",
                             allowed={message["type"]})
        for message_type in ("relay.cancel", "relay.response", "relay.data", "future.message"):
            self.refuses({"protocol_version": 2, "type": message_type, "rid": RID, "path": "/" + "x" * 2047},
                         "message_too_large", allowed={message_type})
        message = data(data=base64.b64encode(b"x" * 8192).decode(), future="")
        envelope = {key: value for key, value in message.items() if key != "data"}
        message["future"] = "é" * ((2048 - len(wire(envelope).encode())) // 2)
        while len(wire({key: value for key, value in message.items() if key != "data"}).encode()) < 2048:
            message["future"] += "x"
        self.assertEqual(reader.decode(wire(message), AGENT_TYPES), message)
        self.refuses({**message, "future": message["future"] + "x"}, "message_too_large")

    def test_relay_frames_still_obey_the_received_128k_frame_budget(self):
        raw = wire(data())
        raw += " " * (128 * 1024 - len(raw.encode()))
        self.assertEqual(reader.decode(raw, AGENT_TYPES)["rid"], RID)
        with self.assertRaises(reader.ProtocolError) as raised:
            reader.decode(raw + " ", AGENT_TYPES)
        self.assertEqual(raised.exception.code, "message_too_large")

    def test_negotiation_requires_docker_auth_attached_output_and_complementary_capabilities(self):
        context = {"client_kind": "docker", "authenticated": True, "attached_outputs": ("HDMI-A-1",),
                   "agent_capabilities": ("relay.http.provide",),
                   "controller_capabilities": ("relay.http.broker",)}
        self.assertEqual(relay.relay_allowlist(direction="agent", **context), AGENT_TYPES)
        self.assertEqual(relay.relay_allowlist(direction="controller", **context), CONTROLLER_TYPES)
        for changes in ({"client_kind": "web"}, {"authenticated": False}, {"authenticated": 1},
                        {"attached_outputs": ()}, {"agent_capabilities": ()},
                        {"controller_capabilities": ()}, {"agent_capabilities": ("future.provide",)},
                        {"controller_capabilities": ("relay.http.provide",)},
                        {"agent_capabilities": ("relay.http.provide",) * 9}):
            with self.subTest(changes=changes):
                self.assertEqual(relay.relay_allowlist(direction="agent", **{**context, **changes}), frozenset())
        for direction in ("unknown", None, [], {}):
            with self.subTest(direction=direction):
                self.assertEqual(relay.relay_allowlist(direction=direction, **context), frozenset())
        self.assertEqual(relay.negotiated_connection_capabilities(
            ("relay.http.provide", "future.cap"), ("relay.http.provide", "future.cap")),
                         frozenset({"relay.http.provide"}))


if __name__ == "__main__":
    unittest.main()
