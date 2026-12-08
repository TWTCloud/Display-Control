"""T7 routing contracts, written without execution while ci-runner is offline."""

import json
import tempfile
import unittest
import uuid
from dataclasses import replace
from pathlib import Path
from unittest.mock import Mock, patch

from display_control.agent import AgentState, NullAdapter
from display_control.reader_protocol import CLIENT_MESSAGES, decode, encode
from display_control.relay_broker import RelayRequest
from display_control.relay_front import create_relay_app
from display_control.relay_protocol import BROKER_CAPABILITY, PROVIDE_CAPABILITY, RELAY_AGENT_MESSAGES
from display_control.remote import ProtocolError
from support import FakeLink
from test_docker_control import docker_hello
from test_relay_broker import data, response
from test_relay_service import RelayServiceCase, announcement


class AgentCatalogueStartupTests(unittest.TestCase):
    def test_missing_catalogue_keeps_the_agent_control_state_available(self):
        with tempfile.TemporaryDirectory() as directory:
            state = AgentState(Path(directory), NullAdapter(["DP-1"]))
            self.assertFalse(state.relay_configuration.configured)
            self.assertIn("DP-1", state.displays)

    def test_catalogue_is_read_once_and_never_overwrites_the_control_state(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / "relay.json"
            path.write_text(json.dumps({"resources": [{"id": "grafana",
                            "url": "http://192.168.1.20:3000/d/kiosk"}]}))
            path.chmod(0o600)
            state = AgentState(root, NullAdapter(["DP-1"]))
            self.assertTrue(state.relay_configuration.configured)
            self.assertEqual(state.relay_configuration.resources[0].id, "grafana")
            path.write_text('{"resources":[]}')
            self.assertEqual(state.relay_configuration.resources[0].id, "grafana")
            self.assertIn("DP-1", state.displays)


class RelayRoutingTests(RelayServiceCase):
    def types(self, link):
        return self.hub.v2.message_types(link)

    def test_default_controller_never_negotiates_or_accepts_relay_messages(self):
        link, _ = self.enrolled()
        self.assertEqual(link.of_type("welcome")[-1]["capabilities"], [])
        self.assertEqual(self.types(link), CLIENT_MESSAGES)
        with self.assertRaises(ProtocolError):
            self.hub.handle_v2(link, {"protocol_version": 2, "type": "relay.resources", "resources": []})

    def test_constructing_a_valid_isolated_relay_app_enables_the_future_broker_offer(self):
        create_relay_app(self.controller, "relay.example.test",
                         public_url="https://control.example.test", clock=self.clock)
        link, _ = self.enrolled()
        self.assertEqual(link.of_type("welcome")[-1]["capabilities"], [BROKER_CAPABILITY])
        self.assertTrue(RELAY_AGENT_MESSAGES.issubset(self.types(link)))

    def test_new_readiness_does_not_retroactively_change_a_previous_welcome(self):
        link, _ = self.enrolled()
        self.hub.relay_enabled = True
        self.assertEqual(self.types(link), CLIENT_MESSAGES)
        self.assertEqual(link.of_type("welcome")[-1]["capabilities"], [])

    def test_a_provider_declaration_without_a_current_attachment_is_not_authority(self):
        self.hub.relay_enabled = True
        link, _ = self.enrolled()
        self.assertTrue(RELAY_AGENT_MESSAGES.issubset(self.types(link)))
        link.retired = True
        self.assertEqual(self.types(link), CLIENT_MESSAGES)
        with self.assertRaises(ProtocolError):
            self.hub.handle_v2(link, {"protocol_version": 2, "type": "relay.resources", "resources": []})

    def test_agent_without_provide_does_not_receive_a_relay_allowlist(self):
        self.hub.relay_enabled = True
        link = FakeLink()
        hello = replace(docker_hello(enrolment=self.hub.create_enrolment_token(self.workspace)),
                        connection_capabilities=())
        self.hub.accept_v2(link, "198.51.100.17", hello)
        self.assertEqual(self.types(link), CLIENT_MESSAGES)

    def test_catalogue_routes_without_output_fields_and_empty_snapshot_removes_it(self):
        self.hub.relay_enabled = True
        link, _ = self.enrolled()
        self.hub.handle_v2(link, {"protocol_version": 2, "type": "relay.resources",
                                  "resources": [announcement()]})
        self.assertEqual(len(self.service.resources(self.workspace)), 1)
        self.hub.handle_v2(link, {"protocol_version": 2, "type": "relay.resources", "resources": []})
        self.assertEqual(self.service.resources(self.workspace), [])

    def test_body_frames_route_without_per_chunk_database_reads_or_writes(self):
        self.hub.relay_enabled = True
        provider, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        stream = self.hub.relay.open(self.service.authorize(access), RelayRequest())
        self.addCleanup(stream.close)
        with patch.object(self.controller, "_db", side_effect=AssertionError("per-chunk DB read")), \
                patch.object(self.controller, "_write", side_effect=AssertionError("per-chunk DB write")):
            self.hub.handle_v2(provider, response(stream.rid))
            self.hub.handle_v2(provider, data(stream.rid, last=True))
        head = stream.wait_head()
        self.assertTrue(stream.acknowledge(head))
        chunk = stream.next_chunk()
        self.assertEqual(chunk.data, b"hello")
        self.assertTrue(stream.acknowledge(chunk))

    def test_socket_and_domain_layers_use_the_same_negotiated_decode_allowlist(self):
        from display_control import docker_socket

        self.hub.relay_enabled = True
        link = FakeLink()
        link.finish = Mock()
        raw_hello = encode("hello", protocol_minor=0, client_kind="docker",
                           application_version="test", build_id="test-build", instance=str(uuid.uuid4()),
                           agent_id=str(uuid.uuid4()), hostname="fixture",
                           enrolment_token=self.hub.create_enrolment_token(self.workspace),
                           capabilities=[PROVIDE_CAPABILITY],
                           surfaces=[{"output": "DP-1", "capabilities": ["content.navigate"],
                                      "applied_revision": 0}])
        ws = Mock()
        ws.receive.side_effect = [raw_hello, encode("relay.resources", resources=[announcement()]),
                                  encode("release")]
        with patch.object(docker_socket, "WsLink", return_value=link), \
                patch.object(docker_socket, "release_socket"):
            docker_socket.serve_socket(self.hub, ws, "198.51.100.17", Mock())
        self.assertEqual(len(self.service.resources(self.workspace)), 1)
        self.assertIsNone(link.closed_with)
        link.finish.assert_called_once()

    def test_global_wire_constants_stay_closed(self):
        self.assertFalse(RELAY_AGENT_MESSAGES.intersection(CLIENT_MESSAGES))
        with self.assertRaises(ProtocolError):
            decode(encode("relay.resources", resources=[]), CLIENT_MESSAGES)
