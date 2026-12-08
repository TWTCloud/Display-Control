"""Hub lifecycle retires ephemeral flows without advertising the future relay."""

import tempfile
import unittest
from pathlib import Path

from display_control.relay_broker import RelayAuthorization, RelayBroker, RelayFailure, RelayRequest
from display_control.server import Controller, create_server_app
from support import Clock, FakeLink
from test_docker_control import docker_hello


class RelayLifecycleTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.clock = Clock()
        self.controller = Controller(Path(directory.name), "https://control.example.test", "aa",
                                     clock=self.clock)
        create_server_app(self.controller, "synthetic-admin-password", public_url="https://control.example.test")
        self.hub = self.controller.remote
        self.workspace = self.controller.origin_workspace()

    def enrolled(self):
        link = FakeLink()
        token = self.hub.create_enrolment_token(self.workspace)
        self.hub.accept_v2(link, "198.51.100.21", docker_hello(enrolment=token))
        return link

    def stream(self, link):
        # Deliberate local approval stub: production remains closed until T5/T6.
        self.hub.relay = RelayBroker(clock=self.clock, is_current=lambda auth: bool(auth.link.outputs))
        self.addCleanup(self.hub.relay.shutdown)
        return self.hub.relay.open(RelayAuthorization(
            link, link.instance, self.workspace, "synthetic-consumer", "synthetic-resource",
            "grafana", "a" * 64, 1), RelayRequest())

    def assert_disconnected(self, stream):
        self.assertEqual(self.hub.relay.counts(), {"active": 0, "waiting": 0})
        with self.assertRaises(RelayFailure) as raised:
            stream.wait_head()
        self.assertEqual(raised.exception.code, "disconnected")

    def test_default_hub_keeps_relay_closed_even_for_an_authenticated_docker(self):
        link = self.enrolled()
        authorization = RelayAuthorization(link, link.instance, self.workspace, "screen", "resource",
                                           "grafana", "a" * 64, 1)
        with self.assertRaises(RelayFailure) as raised:
            self.hub.relay.open(authorization, RelayRequest())
        self.assertEqual(raised.exception.code, "revoked")
        self.assertEqual(link.of_type("relay.request"), [])
        self.assertEqual(link.of_type("welcome")[-1]["capabilities"], [])

    def test_disconnect_retires_all_flows_before_returning(self):
        link = self.enrolled()
        stream = self.stream(link)
        self.hub.disconnect(link)
        self.assert_disconnected(stream)

    def test_replacement_retires_before_closing_old_link(self):
        link = self.enrolled()
        stream = self.stream(link)
        tokens = {screen["output"]: screen["screen_token"] for screen in link.of_type("enrolled")[0]["screens"]}
        original_close = link.close
        def close(reason):
            self.assert_disconnected(stream)
            original_close(reason)
        link.close = close
        recent = FakeLink()
        self.hub.accept_v2(recent, "198.51.100.22", docker_hello(tokens=tokens))
        self.assertEqual(link.closed_with, "replaced")
        self.assert_disconnected(stream)

    def test_revoke_drops_flows_after_committed_surface_removal(self):
        link = self.enrolled()
        stream = self.stream(link)
        ident = link.outputs["DP-1"]
        self.controller.revoke(self.workspace, ident)
        self.assert_disconnected(stream)
        self.assertEqual(self.controller.rows(self.workspace), [])
