"""Production Docker v2 negotiation, binding and durable command effects."""

import json
import socket
import ssl
import tempfile
import threading
import time
import unittest
import uuid
from pathlib import Path
from unittest import mock

from simple_websocket import ConnectionClosed
from simple_websocket.errors import ConnectionError

from display_control import remote_v2_link
from display_control.agent import AgentState, NullAdapter, REMOTE_V2_CAPABILITIES
from display_control.reader_protocol import CONTROLLER_MESSAGES, decode, encode, parse_hello
from display_control.remote import ProtocolError
from display_control.remote_hub import Link, RemoteHub
from display_control.remote_v2_link import NegotiatingRemoteLink
from display_control.server import Controller


REMOTE = "https://machine.example.test:8443"
ADMIN = "https://admin.example.test"


class V2LinkCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.adapter = NullAdapter(["HDMI-1"])
        self.state = AgentState(self.directory, self.adapter)
        self.state.remote_url = REMOTE
        self.link = NegotiatingRemoteLink(self.state, REMOTE, "enrol-token")
        self.ws = mock.Mock()

    def enrolled(self):
        self.link._handle(self.ws, decode(encode("enrolled", screens=[{
            "output": "HDMI-1", "screen_token": "screen-token",
            "success_url": "https://elsewhere.example.test/pairing/success/ticket"}]),
            CONTROLLER_MESSAGES))
        self.state.link_seen = time.monotonic()
        self.adapter.events.clear()

    def welcome(self, **changes):
        frame = {"protocol_minor": 0, "server_time": 1000, "heartbeat_seconds": 20,
                 "silence_seconds": 60, "admin_origin": ADMIN, "surfaces": [{
                     "output": "HDMI-1", "surface_id": str(uuid.uuid4()), "generation": 3,
                     "capabilities": list(REMOTE_V2_CAPABILITIES)}], **changes}
        return self.link._handle(self.ws, decode(encode("welcome", **frame), CONTROLLER_MESSAGES))

    def state_frame(self, **changes):
        return decode(encode("state", output="HDMI-1", generation=3, revision=1,
                             content={"kind": "web_url", "url": "https://content.example.test"},
                             power="on", **changes), CONTROLLER_MESSAGES)

    def sent(self):
        return [json.loads(call.args[0]) for call in self.ws.send.call_args_list]


class HelloAndBindingTests(V2LinkCase):
    def test_hello_advertises_the_actual_implemented_capabilities_and_persisted_tokens(self):
        hello = parse_hello(json.loads(self.link._hello()))
        self.assertEqual(hello.client_kind, "docker")
        self.assertTrue(hello.application_version and hello.build_id)
        self.assertEqual(hello.enrolment_token, "enrol-token")
        self.assertEqual(hello.agent_id, self.state.agent_id)
        self.assertEqual(hello.surfaces[0].capabilities, REMOTE_V2_CAPABILITIES)
        self.assertNotIn("player.reload", hello.surfaces[0].capabilities)
        self.assertEqual(hello.connection_capabilities, ())
        self.enrolled()
        self.state.apply_remote_state("HDMI-1", 4, "https://content.example.test", "on")
        again = NegotiatingRemoteLink(AgentState(self.directory, NullAdapter(["HDMI-1"])),
                                      REMOTE, "enrol-token")
        resumed = parse_hello(json.loads(again._hello()))
        self.assertEqual(resumed.surfaces[0].screen_token, "screen-token")
        self.assertEqual(resumed.surfaces[0].applied_revision, 4)
        self.assertEqual(resumed.enrolment_token, "")
        self.assertNotEqual(resumed.instance, hello.instance)
        self.assertEqual(parse_hello(json.loads(self.link._hello())).instance, hello.instance)

    def test_code_and_heartbeat_can_arrive_before_welcome(self):
        self.link._handle(self.ws, decode(encode("code", output="HDMI-1", code="ABCD2345",
                                                expires_at=1090, admin_origin=ADMIN),
                                         CONTROLLER_MESSAGES))
        self.assertEqual(self.state._codes["HDMI-1"]["value"], "ABCD2345")
        self.assertEqual(self.state.pairing_url("HDMI-1", "ABCD2345", "https://local"),
                         ADMIN + "/?claim=ABCD2345")
        self.assertEqual(self.link._bindings, {})
        self.assertFalse(self.link._handle(self.ws, decode(encode("heartbeat_ack", server_time=1001),
                                                          CONTROLLER_MESSAGES)))

    def test_welcome_cannot_grant_unknown_outputs_or_unadvertised_capabilities(self):
        self.enrolled()
        for surface in ({"output": "HDMI-9", "capabilities": ["content.navigate"]},
                        {"output": "HDMI-1", "capabilities": ["player.reload"]}):
            with self.subTest(surface=surface), self.assertRaises(ProtocolError):
                self.welcome(surfaces=[{"surface_id": str(uuid.uuid4()), "generation": 3,
                                       **surface}])
        self.assertEqual(self.link._bindings, {})

    def test_invalid_admin_origin_is_not_used_for_the_pairing_qr(self):
        self.enrolled()
        with self.assertRaises(ProtocolError):
            self.welcome(admin_origin="https://admin.example.test/path")
        self.assertEqual(self.state.remote_admin_origin, "")

    def test_snapshot_applies_navigation_and_power_then_acknowledges_each_revision(self):
        self.enrolled()
        self.welcome()
        self.link._handle(self.ws, decode(encode("snapshot", surfaces=[{
            "output": "HDMI-1", "generation": 3, "revision": 1,
            "content": {"kind": "web_url", "url": "https://content.example.test"},
            "power": "off"}]), CONTROLLER_MESSAGES))
        self.assertEqual(self.adapter.events, [("HDMI-1", "power", "off")])
        self.assertEqual(self.sent()[-1]["type"], "state_ack")
        self.assertEqual(self.sent()[-1]["status"], "applied")
        self.assertEqual(self.sent()[-1]["render"], "unknown")
        frame = self.state_frame()
        frame["revision"] = 2
        self.link._handle(self.ws, frame)
        self.assertEqual(self.adapter.events[-2:], [("HDMI-1", "power", "on"),
                                                   ("HDMI-1", "navigate",
                                                    "https://content.example.test")])

    def test_state_is_ignored_before_welcome_or_for_an_old_generation(self):
        self.enrolled()
        self.link._handle(self.ws, self.state_frame())
        self.welcome()
        frame = self.state_frame()
        frame["generation"] = 2
        self.link._handle(self.ws, frame)
        frame["output"] = "HDMI-9"
        self.link._handle(self.ws, frame)
        self.assertEqual(self.adapter.events, [])
        self.assertEqual(self.state.displays["HDMI-1"]["revision"], 0)
        self.assertEqual(self.sent(), [])

    def test_a_command_requires_an_applied_snapshot_for_its_current_generation(self):
        self.enrolled()
        self.welcome()
        command = decode(encode("command", output="HDMI-1", generation=3,
                                command_id=str(uuid.uuid4()), action="reload_content",
                                target_revision=0, expires_at=1090), CONTROLLER_MESSAGES)
        self.link._handle(self.ws, command)
        self.assertEqual(self.sent(), [])
        self.assertEqual(self.adapter.events, [])
        state = self.state_frame()
        self.link._handle(self.ws, state)
        command["target_revision"] = 1
        self.link._handle(self.ws, command)
        self.assertEqual(self.sent()[-1]["type"], "command_received")
        self.welcome(surfaces=[{"output": "HDMI-1", "surface_id": str(uuid.uuid4()),
                                "generation": 4, "capabilities": list(REMOTE_V2_CAPABILITIES)}])
        self.ws.reset_mock()
        command["generation"] = 4
        command["command_id"] = str(uuid.uuid4())
        self.link._handle(self.ws, command)
        self.assertEqual(self.sent(), [])

    def test_a_failed_snapshot_does_not_enable_commands(self):
        self.enrolled()
        self.welcome()
        frame = self.state_frame()
        with mock.patch.object(self.state, "apply_remote_state", return_value="display_command_failed"):
            self.link._handle(self.ws, frame)
        self.ws.reset_mock()
        command = decode(encode("command", output="HDMI-1", generation=3,
                                command_id=str(uuid.uuid4()), action="reload_content",
                                target_revision=0, expires_at=1090), CONTROLLER_MESSAGES)
        self.link._handle(self.ws, command)
        self.assertEqual(self.sent(), [])

    def test_code_uses_the_pre_welcome_server_timestamp_with_a_skewed_local_clock(self):
        machine = Link()
        raw_frames = []
        machine.send = lambda kind, **fields: raw_frames.append(encode(kind, **fields))
        controller = Controller(self.directory / "controller", REMOTE, "00" * 32, clock=lambda: 1000)
        hub = RemoteHub(controller, ADMIN)
        self.link.enrolment_token = ""
        hello = parse_hello(json.loads(self.link._hello()))
        self.assertEqual(hub.accept_v2(machine, "203.0.113.1", hello), 0)
        self.assertEqual(machine.protocol_major, 2)
        self.assertIsNotNone(machine.docker)
        frame = decode(raw_frames[0], CONTROLLER_MESSAGES)
        self.assertEqual(frame["expires_at"] - frame["server_time"], 600)
        for skew in (-3600, 3600):
            with self.subTest(skew=skew), \
                    mock.patch("display_control.agent.time.time", return_value=1000 + skew):
                self.link._handle(self.ws, frame)
                code, expires = self.state.pairing_code("HDMI-1")
                self.assertEqual(code, frame["code"])
                self.assertGreaterEqual(expires - (1000 + skew), 599)

    def test_state_cannot_apply_an_unaccepted_navigation_or_power_capability(self):
        self.enrolled()
        self.welcome(surfaces=[{"output": "HDMI-1", "surface_id": str(uuid.uuid4()),
                                "generation": 3, "capabilities": ["content.reload"]}])
        self.link._handle(self.ws, self.state_frame())
        self.assertEqual(self.sent()[-1]["error"], "capability_missing")
        self.assertEqual(self.adapter.events, [])

    def test_a_conflicting_state_at_the_same_revision_is_refused(self):
        self.enrolled()
        self.welcome()
        frame = self.state_frame()
        self.link._handle(self.ws, frame)
        self.adapter.events.clear()
        frame["content"]["url"] = "https://elsewhere.example.test"
        self.link._handle(self.ws, frame)
        self.assertEqual(self.sent()[-1]["error"], "stale_revision")
        self.assertEqual(self.adapter.events, [])

    def test_revocation_forgets_the_token_and_requests_one_reconnection(self):
        self.enrolled()
        self.welcome()
        self.assertTrue(self.link._handle(self.ws, decode(encode("revoked", output="HDMI-1"),
                                                         CONTROLLER_MESSAGES)))
        self.assertEqual(self.state.remote_tokens(), {})


class CommandGrantTests(V2LinkCase):
    def setUp(self):
        super().setUp()
        self.enrolled()
        self.welcome()
        self.link._handle(self.ws, self.state_frame())
        self.adapter.events.clear()
        self.ws.reset_mock()

    def command(self, **changes):
        fields = {"output": "HDMI-1", "generation": 3, "command_id": str(uuid.uuid4()),
                  "action": "reload_content", "target_revision": 1, "expires_at": 1090,
                  **changes}
        return decode(encode("command", **fields), CONTROLLER_MESSAGES)

    def grant(self, command):
        return decode(encode("execute_grant", **{key: command[key]
                                                 for key in ("output", "generation", "command_id")}),
                      CONTROLLER_MESSAGES)

    def test_receipt_then_grant_applies_once_without_advancing_revision(self):
        command = self.command()
        self.link._handle(self.ws, command)
        self.assertEqual(self.sent()[0]["type"], "command_received")
        self.assertEqual(self.adapter.events, [])
        self.link._handle(self.ws, self.grant(command))
        self.link._handle(self.ws, self.grant(command))
        self.link._handle(self.ws, command)
        self.assertEqual(self.adapter.events, [("HDMI-1", "refresh", None)])
        self.assertEqual([frame["type"] for frame in self.sent()],
                         ["command_received", "command_result"])
        self.assertEqual(self.sent()[-1]["status"], "applied")
        self.assertEqual(self.state.displays["HDMI-1"]["revision"], 1)
        journal = json.loads((self.directory / "remote-commands.json").read_text())
        entry = next(iter(journal["commands"].values()))
        self.assertEqual(entry["surface_id"], self.link._bindings["HDMI-1"]["surface_id"])

    def test_ungranted_or_stale_commands_never_have_an_effect(self):
        for changes in ({"generation": 2}, {"target_revision": 0}, {"output": "HDMI-9"},
                        {"action": "reload_player"}, {"expires_at": 999}):
            command = self.command(**changes)
            self.link._handle(self.ws, command)
            self.link._handle(self.ws, self.grant(command))
        self.assertEqual(self.sent(), [])
        self.assertEqual(self.adapter.events, [])

    def test_client_wall_clock_skew_does_not_expire_server_commands(self):
        with mock.patch("display_control.agent.time.time", return_value=1):
            command = self.command()
            self.link._handle(self.ws, command)
            self.link._handle(self.ws, self.grant(command))
        self.assertEqual(self.adapter.events, [("HDMI-1", "refresh", None)])

    def test_second_boundary_quantification_does_not_refuse_a_fresh_server_command(self):
        clock = Clock()
        clock.now = 1000.99
        with mock.patch.object(remote_v2_link, "time", clock):
            self.welcome(server_time=1000)
            self.link._handle(self.ws, self.state_frame())
            self.ws.reset_mock()
            clock.now = 1001.01
            command = self.command(expires_at=1091)
            self.link._handle(self.ws, command)
            self.assertEqual(self.sent()[-1]["type"], "command_received")
            self.link._handle(self.ws, self.grant(command))
            self.assertEqual(self.adapter.events, [("HDMI-1", "refresh", None)])
            self.ws.reset_mock()
            self.link._handle(self.ws, self.command(expires_at=1094))
            self.assertEqual(self.sent(), [])

    def test_frame_surface_id_cannot_override_the_validated_welcome_identity(self):
        command = self.command()
        command["surface_id"] = str(uuid.uuid4())
        self.link._handle(self.ws, command)
        journal = json.loads((self.directory / "remote-commands.json").read_text())
        entry = next(iter(journal["commands"].values()))
        self.assertEqual(entry["surface_id"], self.link._bindings["HDMI-1"]["surface_id"])
        self.assertNotEqual(entry["surface_id"], command["surface_id"])

    def test_a_receipt_write_failure_does_not_send_a_receipt_or_effect(self):
        command = self.command()
        with mock.patch("display_control.agent.atomic_json", side_effect=OSError("disk full")):
            with self.assertRaises(OSError):
                self.link._handle(self.ws, command)
        self.assertEqual(self.sent(), [])
        self.assertEqual(self.adapter.events, [])


class Clock:
    def __init__(self):
        self.now = 100.0

    def monotonic(self):
        return self.now


class ScriptedSocket:
    def __init__(self, clock, *steps):
        self.clock, self.steps = clock, list(steps)
        self.sock = mock.Mock()
        self.sent, self.waits = [], []
        self.closed = False

    def send(self, data):
        self.sent.append(json.loads(data))

    def receive(self, timeout=None):
        self.waits.append(timeout)
        if not self.steps:
            self.clock.now += timeout
            return None
        delay, outcome = self.steps.pop(0)
        self.clock.now += delay
        if isinstance(outcome, Exception):
            raise outcome
        return outcome

    def close(self, **_fields):
        self.closed = True


class ImmediateOutbox:
    """Deterministic transport boundary; no writer thread uses the fake clock."""

    def __init__(self, ws, **_settings):
        self.ws = ws
        self.closed_event = threading.Event()
        self.close_reason = None

    def send(self, raw):
        if self.close_reason is not None:
            return False
        self.ws.send(raw)
        return True

    def close(self, reason=""):
        self.close_reason = reason

    def finish(self, timeout=6):
        self.ws.close()
        self.closed_event.set()


class NegotiationTests(V2LinkCase):
    def setUp(self):
        super().setUp()
        self.clock = Clock()
        patcher = mock.patch.object(remote_v2_link, "time", self.clock)
        patcher.start()
        self.addCleanup(patcher.stop)
        outbox = mock.patch.object(remote_v2_link, "SocketOutbox", ImmediateOutbox,
                                   create=True)
        outbox.start()
        self.addCleanup(outbox.stop)

    def test_only_an_explicit_404_enters_v1_mode(self):
        with mock.patch.object(remote_v2_link.Client, "connect", side_effect=ConnectionError(404)):
            self.assertFalse(self.link._session())
        with mock.patch.object(self.link._legacy, "_session", return_value=True) as legacy:
            self.assertTrue(self.link._session())
        legacy.assert_called_once_with()

    def test_tls_dns_timeout_http_auth_and_server_errors_never_downgrade(self):
        for error in (ssl.SSLCertVerificationError("bad cert"), OSError("dns"),
                      TimeoutError("slow"), ConnectionError(403), ConnectionError(500),
                      ConnectionError(None)):
            with self.subTest(error=type(error).__name__):
                link = NegotiatingRemoteLink(self.state, REMOTE)
                with mock.patch.object(remote_v2_link.Client, "connect", side_effect=error), \
                        self.assertRaises(type(error)):
                    link._session()
                self.assertEqual(link._fallback_until, 0)

    def test_unsupported_version_closes_v2_before_the_v1_socket_is_opened(self):
        ws = ScriptedSocket(self.clock, (0, encode("error", code="unsupported_version")))
        with mock.patch.object(remote_v2_link.Client, "connect", return_value=ws):
            self.link._session()
        self.assertTrue(ws.closed)
        with mock.patch.object(self.link._legacy, "_session", return_value=True) as legacy:
            self.link._session()
        legacy.assert_called_once_with()
        self.assertIsNone(self.link._ws)

    def test_an_authentication_error_or_unparseable_future_frame_does_not_downgrade(self):
        for raw in (encode("error", code="origin_refused"),
                    '{"protocol_version":3,"type":"welcome"}'):
            with self.subTest(raw=raw):
                link = NegotiatingRemoteLink(self.state, REMOTE)
                ws = ScriptedSocket(self.clock, (0, raw), (1, ConnectionClosed(1008)))
                with mock.patch.object(remote_v2_link.Client, "connect", return_value=ws):
                    try:
                        link._session()
                    except ProtocolError:
                        pass
                self.assertEqual(link._fallback_until, 0)

    def test_v2_is_retried_only_at_a_reconnection_after_one_hour(self):
        with mock.patch.object(remote_v2_link.Client, "connect", side_effect=ConnectionError(404)):
            self.link._session()
        self.clock.now += 3599
        with mock.patch.object(self.link._legacy, "_session", return_value=True) as legacy:
            self.link._session()
        legacy.assert_called_once_with()
        self.clock.now += 1
        ws = ScriptedSocket(self.clock, (0, ConnectionClosed(1000)))
        with mock.patch.object(remote_v2_link.Client, "connect", return_value=ws) as connect:
            self.link._session()
        self.assertTrue(connect.call_args.args[0].endswith("/v2/readers/ws"))

    def test_silence_is_detected_at_45_seconds_without_waiting_for_the_next_heartbeat(self):
        ws = ScriptedSocket(self.clock)
        with mock.patch.object(remote_v2_link.Client, "connect", return_value=ws):
            self.assertFalse(self.link._session())
        self.assertEqual(self.clock.now, 145)
        self.assertEqual(ws.waits, [20, 20, 5])
        self.assertTrue(ws.closed)

    def test_v2_backoff_never_exceeds_30_seconds(self):
        waits = []

        def wait(delay):
            waits.append(delay)
            if len(waits) == 10:
                self.link._stop.set()

        with mock.patch.object(self.link, "_session", return_value=False), \
                mock.patch.object(self.link._stop, "wait", side_effect=wait), \
                mock.patch.object(remote_v2_link.random, "uniform", return_value=1):
            self.link.run_forever()
        self.assertEqual(waits, [2, 4, 8, 16, 30, 30, 30, 30, 30, 30])

    def test_stop_queues_a_v2_release_and_requests_close_without_a_direct_write(self):
        self.link._ws = self.ws
        self.link._outbox = ImmediateOutbox(self.ws)
        self.link.stop()
        self.assertEqual(json.loads(self.ws.send.call_args.args[0])["type"], "release")
        self.assertEqual(self.link._outbox.close_reason, "")
        self.assertTrue(self.link._legacy._stop.is_set())


class BoundedWriteTests(unittest.TestCase):
    def test_a_nonreading_peer_cannot_leave_the_client_blocked_in_a_write(self):
        sender, receiver = socket.socketpair()
        self.addCleanup(sender.close)
        self.addCleanup(receiver.close)
        sender.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
        bounded = remote_v2_link._WriteSocket(sender, timeout=0.05)
        started = time.monotonic()
        with self.assertRaises(OSError):
            bounded.send(b"x" * (4 * 1024 * 1024))
        self.assertLess(time.monotonic() - started, 1)
        self.assertEqual(sender.fileno(), -1)

    def test_each_websocket_frame_is_written_in_full_without_changing_the_read_timeout(self):
        sender = mock.Mock()
        bounded = remote_v2_link._WriteSocket(sender)
        self.assertEqual(bounded.send(b"whole frame"), 11)
        sender.sendall.assert_called_once_with(b"whole frame")
        sender.send.assert_not_called()
        sender.settimeout.assert_not_called()

    def test_native_and_application_writes_share_one_budget_including_the_lock_wait(self):
        sender, receiver = socket.socketpair()
        self.addCleanup(sender.close)
        self.addCleanup(receiver.close)
        sender.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
        bounded = remote_v2_link._WriteSocket(sender, timeout=0.4)
        native_frame = b"native-pong" * 6000
        application_started = threading.Event()
        native_errors = []
        received = bytearray()

        def native_write():
            try:
                bounded.send(native_frame)
            except OSError as error:
                native_errors.append(error)

        def drain_only_the_native_frame():
            application_started.wait(1)
            # The native frame holds the writer lock for most of the next
            # writer's budget. Its peer then stops reading application bytes.
            time.sleep(0.25)
            while len(received) < len(native_frame):
                data = receiver.recv(len(native_frame) - len(received))
                if not data:
                    return
                received.extend(data)

        native = threading.Thread(target=native_write, daemon=True)
        drain = threading.Thread(target=drain_only_the_native_frame, daemon=True)
        native.start()
        deadline = time.monotonic() + 1
        while not bounded._write_lock.locked() and time.monotonic() < deadline:
            time.sleep(0.001)
        self.assertTrue(bounded._write_lock.locked())
        drain.start()
        started = time.monotonic()
        application_started.set()
        with self.assertRaises(OSError):
            bounded.send(b"application" * (512 * 1024))
        elapsed = time.monotonic() - started
        native.join(1)
        drain.join(1)
        self.assertFalse(native.is_alive() or drain.is_alive())
        self.assertEqual(native_errors, [])
        self.assertEqual(received, native_frame)
        self.assertLess(elapsed, 0.55)


if __name__ == "__main__":
    unittest.main()
