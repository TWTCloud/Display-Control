"""Provider negotiation and socket ownership at the Docker v2 transport boundary.

The network boundary is deterministic: no socket or worker is started here.
The provider itself has separate fetch/flow tests; these exercise the real link
and real v2 decoder, including its closed default extension allowlist.
"""

import json
import tempfile
import threading
import time
import unittest
import uuid
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from simple_websocket import ConnectionClosed

from display_control import remote_v2_link
from display_control.agent import AgentState, NullAdapter, REMOTE_V2_CAPABILITIES
from display_control.reader_protocol import encode, parse_hello
from display_control.remote import ProtocolError
from display_control.remote_v2_link import NegotiatingRemoteLink


REMOTE = "https://machine.example.test:8443"
ADMIN = "https://admin.example.test"
SURFACE = "8ea97db2-8bd8-4dc0-9ebe-330cf7adbb1d"
RID = "30cf6648-f8ce-47f0-b4be-47116c932343"


def welcome(*, capabilities=None, surfaces=None):
    fields = {"protocol_minor": 0, "server_time": 1000, "heartbeat_seconds": 20,
              "silence_seconds": 60, "admin_origin": ADMIN,
              "surfaces": surfaces if surfaces is not None else [{
                  "output": "HDMI-1", "surface_id": SURFACE, "generation": 3,
                  "capabilities": list(REMOTE_V2_CAPABILITIES)}]}
    if capabilities is not None:
        fields["capabilities"] = capabilities
    return encode("welcome", **fields)


def request(**changes):
    return {"protocol_version": 2, "type": "relay.request", "rid": RID,
            "resource": "dashboard", "method": "GET", "path": "/",
            "headers": [], "body": False, "window": 1, "timeout_ms": 1000,
            **changes}


class Clock:
    def __init__(self):
        self.now = 100.0

    def monotonic(self):
        return self.now


class Socket:
    def __init__(self, clock, *steps):
        self.clock, self.steps = clock, list(steps)
        self.sock = mock.Mock()
        self.outgoing, self.events = [], []
        self.closed = False

    def send(self, _raw):
        raise AssertionError("application frame bypassed its outbox")

    def receive(self, timeout=None):
        if not self.steps:
            raise ConnectionClosed(1000)
        delay, result = self.steps.pop(0)
        self.clock.now += delay
        if callable(result):
            result = result()
        if isinstance(result, Exception):
            raise result
        return result

    def close(self, **_fields):
        self.closed = True


class Outbox:
    instances = []

    def __init__(self, ws, **settings):
        self.ws, self.settings = ws, settings
        self.closed_event = threading.Event()
        self.close_reason = None
        self.finish_timeout = None
        self.instances.append(self)

    def send(self, raw):
        if self.close_reason is not None:
            return False
        self.ws.outgoing.append(json.loads(raw))
        return True

    def close(self, reason=""):
        if self.close_reason is None:
            self.close_reason = reason
            self.ws.events.append("outbox.close")

    def finish(self, timeout=6):
        self.finish_timeout = timeout
        self.close()
        self.ws.events.append("outbox.finish")
        self.ws.closed = True
        self.closed_event.set()


class Session:
    def __init__(self, provider, emit, violation):
        self.provider, self.emit, self.violation = provider, emit, violation
        self.messages = []
        self.cancelled = False

    def announce(self):
        return self.emit("relay.resources", resources=self.provider.configuration.announcements)

    def handle(self, message):
        self.messages.append(message)

    def refuse(self, rid, code):
        return self.emit("relay.error", rid=rid, code=code)

    def cancel_all(self):
        self.cancelled = True
        self.provider.events.append("session.cancel")


class Provider:
    instances = []

    def __init__(self, configuration):
        self.configuration = configuration
        self.sessions, self.events, self.shutdown_timeouts = [], [], []
        self.instances.append(self)

    def attach(self, emit, on_violation):
        session = Session(self, emit, on_violation)
        self.sessions.append(session)
        return session

    def shutdown(self, timeout=6):
        self.shutdown_timeouts.append(timeout)


class RelayAgentLinkTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.state = AgentState(Path(temporary.name), NullAdapter(["HDMI-1"]))
        self.state.remote_url = REMOTE
        self.state.enrol_remote("HDMI-1", "screen-token", REMOTE + "/pairing/success/ticket")
        self.clock = Clock()
        # Link presence and AgentState health must use the same monotonic clock.
        # Keep the real wall clock for unrelated setup/pairing expiration logic.
        agent_clock = SimpleNamespace(monotonic=self.clock.monotonic, time=time.time)
        patcher = mock.patch("display_control.agent.time", agent_clock)
        patcher.start()
        self.addCleanup(patcher.stop)
        Provider.instances.clear()
        Outbox.instances.clear()
        for name, replacement in (("time", self.clock), ("SocketOutbox", Outbox),
                                  ("RelayProvider", Provider)):
            patcher = mock.patch.object(remote_v2_link, name, replacement, create=True)
            patcher.start()
            self.addCleanup(patcher.stop)

    def link(self, configured=True):
        self.state.relay_configuration = SimpleNamespace(
            configured=configured, resources=(), announcements=[], error="")
        return NegotiatingRemoteLink(self.state, REMOTE)

    def run_session(self, link, *steps):
        ws = Socket(self.clock, *steps)
        with mock.patch.object(remote_v2_link.Client, "connect", return_value=ws):
            link._session()
        return ws

    def test_only_valid_present_configuration_advertises_a_root_capability(self):
        for configured in (False, True):
            with self.subTest(configured=configured):
                link = self.link(configured)
                hello = parse_hello(json.loads(link._hello()))
                self.assertEqual(hello.connection_capabilities,
                                 ("relay.http.provide",) if configured else ())
                self.assertEqual(hello.surfaces[0].capabilities, REMOTE_V2_CAPABILITIES)
        self.assertEqual(len(Provider.instances), 1)

    def test_optional_provider_start_failure_does_not_disable_the_control_link(self):
        with mock.patch.object(remote_v2_link, "RelayProvider", side_effect=RuntimeError("PRIVATE_ERROR")), \
                self.assertLogs("display_control.remote", level="WARNING") as logs:
            link = self.link()
        self.assertEqual(parse_hello(json.loads(link._hello())).connection_capabilities, ())
        self.assertNotIn("PRIVATE_ERROR", "\n".join(logs.output))
        ws = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])))
        self.assertEqual([frame["type"] for frame in ws.outgoing], ["hello"])

    def test_revocation_cancels_the_provider_before_persisting_credential_removal(self):
        link = self.link()

        def forget(_sender, message):
            self.assertEqual(message["type"], "revoked")
            session = Provider.instances[-1].sessions[-1]
            self.assertTrue(session.cancelled)
            self.assertFalse(session.emit("relay.error", rid=RID, code="busy"))
            return True

        with mock.patch.object(link._legacy, "_handle", side_effect=forget):
            self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])),
                             (0, encode("revoked", output="HDMI-1")))

    def test_absent_configuration_keeps_the_control_channel_unchanged(self):
        if hasattr(self.state, "relay_configuration"):
            del self.state.relay_configuration
        link = NegotiatingRemoteLink(self.state, REMOTE)
        ws = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])))
        self.assertEqual(parse_hello(ws.outgoing[0]).connection_capabilities, ())
        self.assertEqual(Provider.instances, [])
        self.assertEqual([frame["type"] for frame in ws.outgoing], ["hello"])

    def test_pairing_and_unnegotiated_welcomes_never_announce_a_catalogue(self):
        for capabilities in (None, [], ["relay.http.provide"], ["future.extension"]):
            with self.subTest(capabilities=capabilities):
                link = self.link()
                ws = self.run_session(link, (0, encode("code", output="HDMI-1", code="ABCD2345",
                    expires_at=1090, admin_origin=ADMIN)), (0, welcome(capabilities=capabilities)))
                self.assertNotIn("relay.resources", [frame["type"] for frame in ws.outgoing])
                self.assertEqual(Provider.instances[-1].sessions, [])

    def test_malformed_welcome_capabilities_disable_relay_without_breaking_control(self):
        link = self.link()
        frame = json.loads(welcome())
        frame["capabilities"] = {"relay.http.broker": True}
        ws = self.run_session(link, (0, json.dumps(frame)), (0, encode("heartbeat_ack", server_time=1000)))
        self.assertEqual([frame["type"] for frame in ws.outgoing], ["hello"])
        self.assertEqual(Provider.instances[-1].sessions, [])

    def test_an_explicit_empty_catalogue_is_announced_only_after_accepted_bindings(self):
        link = self.link()
        ws = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])))
        self.assertEqual([frame["type"] for frame in ws.outgoing], ["hello", "relay.resources"])
        self.assertEqual(ws.outgoing[1]["resources"], [])
        self.assertEqual(len(Provider.instances[-1].sessions), 1)

    def test_a_welcome_for_an_unheld_token_cannot_enable_the_provider(self):
        link = self.link()
        ws = Socket(self.clock, (0, welcome(capabilities=["relay.http.broker"], surfaces=[{
            "output": "HDMI-9", "surface_id": SURFACE, "generation": 3,
            "capabilities": list(REMOTE_V2_CAPABILITIES)}])))
        with mock.patch.object(remote_v2_link.Client, "connect", return_value=ws), \
                self.assertRaises(ProtocolError):
            link._session()
        self.assertEqual(Provider.instances[-1].sessions, [])
        self.assertTrue(ws.closed)

    def test_relay_frames_before_welcome_are_protocol_errors_without_provider_access(self):
        link = self.link()
        ws = Socket(self.clock, (0, json.dumps(request())))
        with mock.patch.object(remote_v2_link.Client, "connect", return_value=ws), \
                self.assertRaises(ProtocolError):
            link._session()
        self.assertEqual(Provider.instances[-1].sessions, [])
        self.assertTrue(ws.closed)

    def test_request_credit_cancel_reach_only_the_negotiated_session(self):
        link = self.link()
        frames = [request(), {"protocol_version": 2, "type": "relay.credit", "rid": RID, "chunks": 1},
                  {"protocol_version": 2, "type": "relay.cancel", "rid": RID}]
        self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])),
                         *((0, json.dumps(frame)) for frame in frames))
        session = Provider.instances[-1].sessions[0]
        self.assertEqual(session.messages, frames)
        self.assertTrue(session.cancelled)

    def test_correlatable_invalid_limits_are_refused_without_dispatch(self):
        link = self.link()
        ws = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])),
                              (0, json.dumps(request(window=-1))))
        self.assertEqual(ws.outgoing[-1], {"protocol_version": 2, "type": "relay.error",
                                          "rid": RID, "code": "bad_request"})
        self.assertEqual(Provider.instances[-1].sessions[0].messages, [])

    def test_malformed_relay_form_closes_instead_of_reaching_the_provider(self):
        link = self.link()
        ws = Socket(self.clock, (0, welcome(capabilities=["relay.http.broker"])),
                    (0, json.dumps(request(rid="not-a-uuid"))))
        with mock.patch.object(remote_v2_link.Client, "connect", return_value=ws), \
                self.assertRaises(ProtocolError):
            link._session()
        session = Provider.instances[-1].sessions[0]
        self.assertEqual(session.messages, [])
        self.assertTrue(session.cancelled)
        self.assertEqual(Outbox.instances[-1].close_reason, "protocol_error")

    def test_control_acknowledgements_and_heartbeats_share_the_bounded_outbox(self):
        link = self.link()
        command_id = str(uuid.uuid4())
        ws = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])),
            (0, json.dumps(request())),
            (0, encode("state", output="HDMI-1", generation=3, revision=1,
                       content={"kind": "web_url", "url": "https://content.example.test"}, power="on")),
            (0, encode("command", output="HDMI-1", generation=3, command_id=command_id,
                       action="reload_content", target_revision=1, expires_at=1090)),
            (0, encode("execute_grant", output="HDMI-1", generation=3, command_id=command_id)),
            (20, encode("heartbeat_ack", server_time=1020)))
        self.assertEqual([frame["type"] for frame in ws.outgoing],
                         ["hello", "relay.resources", "state_ack", "command_received",
                          "command_result", "heartbeat"])
        self.assertTrue(self.state.displays["HDMI-1"]["server_online"])
        self.assertIn(("HDMI-1", "refresh", None), self.state.adapter.events)
        self.assertEqual(ws.outgoing[-2]["status"], "applied")
        self.assertEqual(len(Outbox.instances), 1)
        self.assertEqual(Outbox.instances[0].settings["max_queued"], 128)
        self.assertEqual(Outbox.instances[0].settings["write_timeout"], 5)
        self.assertEqual(Outbox.instances[0].finish_timeout, 6)

    def test_reconnection_reuses_provider_but_old_emitter_cannot_write_to_new_socket(self):
        link = self.link()
        first = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])))
        provider = Provider.instances[-1]
        old_session = provider.sessions[0]
        first_count = len(first.outgoing)
        second = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])))
        self.assertEqual(len(Provider.instances), 1)
        self.assertEqual(len(provider.sessions), 2)
        self.assertFalse(old_session.emit("relay.error", rid=RID, code="busy"))
        self.assertEqual(len(first.outgoing), first_count)
        self.assertEqual([frame["type"] for frame in second.outgoing], ["hello", "relay.resources"])
        self.assertTrue(all(session.cancelled for session in provider.sessions))

    def test_replacement_welcome_withdraws_relay_and_cancels_the_previous_attachment(self):
        link = self.link()
        ws = Socket(self.clock, (0, welcome(capabilities=["relay.http.broker"])),
                    (0, welcome()), (0, json.dumps(request())))
        with mock.patch.object(remote_v2_link.Client, "connect", return_value=ws), \
                self.assertRaises(ProtocolError):
            link._session()
        provider = Provider.instances[-1]
        self.assertEqual(len(provider.sessions), 1)
        self.assertTrue(provider.sessions[0].cancelled)
        self.assertEqual(provider.sessions[0].messages, [])
        self.assertFalse(provider.sessions[0].emit("relay.error", rid=RID, code="busy"))

    def test_a_reply_decoded_during_stop_cannot_restart_work_or_send_after_release(self):
        link = self.link()

        def stop_then_reply():
            link.stop()
            return json.dumps(request(window=-1))

        ws = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])),
                              (0, stop_then_reply))
        self.assertEqual(ws.outgoing[-1]["type"], "release")
        session = Provider.instances[-1].sessions[0]
        self.assertEqual(session.messages, [])
        self.assertTrue(session.cancelled)

    def test_flow_violation_cancels_and_closes_only_the_captured_connection(self):
        link = self.link()

        def violate():
            Provider.instances[-1].sessions[-1].violation()
            return None

        first = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])), (0, violate))
        old = Provider.instances[-1].sessions[-1]
        second = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])))
        old.violation()
        self.assertEqual(Outbox.instances[0].close_reason, "relay_flow_violation")
        self.assertTrue(first.closed and second.closed)
        self.assertNotEqual(Outbox.instances[1].close_reason, "relay_flow_violation")

    def test_stop_cancels_before_release_and_shutdown_waits_only_at_run_exit(self):
        link = self.link()

        def stop():
            provider = Provider.instances[-1]
            link.stop()
            self.assertTrue(provider.sessions[-1].cancelled)
            self.assertEqual(provider.shutdown_timeouts, [])
            return None

        ws = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])), (0, stop))
        self.assertEqual(ws.outgoing[-1]["type"], "release")
        provider = Provider.instances[-1]
        link.run_forever()
        self.assertEqual(provider.shutdown_timeouts, [6])

    def test_unsupported_version_cancels_v2_before_legacy_and_keeps_its_one_hour_recheck(self):
        link = self.link()
        ws = self.run_session(link, (0, welcome(capabilities=["relay.http.broker"])),
                              (0, encode("error", code="unsupported_version")))
        session = Provider.instances[-1].sessions[0]

        def legacy():
            self.assertTrue(ws.closed and session.cancelled)
            self.assertIsNone(link._ws)
            return True

        with mock.patch.object(link._legacy, "_session", side_effect=legacy):
            self.assertTrue(link._session())
        self.assertEqual(link._fallback_until, 3700)


if __name__ == "__main__":
    unittest.main()
