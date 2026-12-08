"""T9 old-controller and v1 fallback matrix over real sockets; run only on ci-runner.

Each controller variant keeps the production application, TLS listener, hub and
v1 adapter. A lot 2 controller lacks only the v2 route; a controller of another
major refuses the agent's major through the production v2 error path; a
controller without any outbound channel lacks both routes. The agent, its
fallback window, backoff, provider and quotas are unchanged. The one-hour return
to v2 stays covered with an injected clock in test_remote_v2_link.
"""

import time
from unittest.mock import patch

from werkzeug.exceptions import NotFound

from display_control import reader_protocol, remote
from display_control.remote import ProtocolError
from test_relay_socket import RelaySocketCase

V1_PATH, V2_PATH = remote.WS_PATH, reader_protocol.WS_PATH


def remove_route(case, app, path):
    """Serve this path as an application without the route: Flask's own 404."""
    endpoints = [rule.endpoint for rule in app.url_map.iter_rules() if rule.rule == path]
    case.assertEqual(len(endpoints), 1, f"Controller route {path} is not uniquely registered")

    def absent(**_):
        raise NotFound()

    app.view_functions[endpoints[0]] = absent


class FallbackCase(RelaySocketCase):
    def assert_v1_fallback(self, agent):
        self.assertEqual(self.controller.row(self.workspace, agent.screen)["protocol_major"], 1)
        self.assert_control_alive(agent, 1)
        self.assertEqual(self.attempt_paths(agent), [V2_PATH, V1_PATH],
                         "The agent retried v2 or reconnected instead of keeping v1")
        # The production window, not a test value, keeps v2 closed for one hour.
        self.assertGreater(agent.client._fallback_until, time.monotonic() + 3500)
        with self.wire.condition:
            self.assertFalse(any(protocol == 2 and link.agent_id == agent.state.agent_id
                                 for protocol, link in self.wire.accepted))
        self.assertIsNotNone(agent.client._provider)
        self.assert_no_relay(agent)


class Lot2ControllerFallbackTests(FallbackCase):
    def prepare_controller(self, app):
        remove_route(self, app, V2_PATH)

    def test_configured_agent_falls_back_to_v1_on_a_real_404_without_relay_or_loop(self):
        self.assertFalse(self.hub.relay_enabled)
        agent = self.start_agent(fallback=True)
        self.assert_v1_fallback(agent)


class OtherMajorControllerTests(FallbackCase):
    def setUp(self):
        super().setUp()

        def refuse_major(raw, allowed):
            raise ProtocolError("unsupported_version")

        # Only the controller's Docker v2 route decodes through this binding;
        # its production handler sends the error frame and closes the socket.
        patcher = patch("display_control.docker_socket.decode", side_effect=refuse_major)
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_unsupported_version_falls_back_to_v1_even_with_a_broker(self):
        self.enable_facade(listener=False)
        agent = self.start_agent(fallback=True)
        with self.wire.condition:
            self.assertEqual(self.wire.frames[2, "received.error"], 1)
            self.assertEqual(self.wire.frames[2, "received.welcome"], 0)
        self.assert_v1_fallback(agent)


class NoOutboundChannelControllerTests(RelaySocketCase):
    def prepare_controller(self, app):
        remove_route(self, app, V2_PATH)
        remove_route(self, app, V1_PATH)

    def test_failed_fallback_keeps_backoff_without_enrolment_command_or_relay(self):
        agent = self.start_agent(fallback=True, enrol=False)
        with self.wire.condition:
            self.assertTrue(self.wire.condition.wait_for(
                lambda: len([attempt for attempt in self.wire.attempts
                             if attempt[0] == agent.state.agent_id]) >= 3, timeout=10),
                "The agent stopped trying to reach the controller")
            times = [moment for agent_id, _, moment in self.wire.attempts
                     if agent_id == agent.state.agent_id][:3]
        self.assertEqual(self.attempt_paths(agent)[:3], [V2_PATH, V1_PATH, V1_PATH])
        # Lower bounds of the production backoff (2 s then 4 s, jitter 0.5-1):
        # a failed fallback must never become a tight reconnection loop.
        self.assertGreaterEqual(times[1] - times[0], 1)
        self.assertGreaterEqual(times[2] - times[1], 2)
        self.assertTrue(agent.thread.is_alive())
        self.assertEqual([row for row in self.controller.rows(self.workspace)
                          if row["agent_id"] == agent.state.agent_id], [])
        self.assertEqual(agent.state.remote_tokens(), {})
        self.assertFalse(any(event[1] == "navigate" for event in agent.adapter.events))
        with self.wire.condition:
            self.assertEqual(self.wire.accepted, [])
            self.assertEqual(self.wire.transports, {})
        self.assert_no_relay(agent)
