"""Production Docker v2 route over verified TLS, without a web-reader origin."""

import json
import socket
import ssl
import tempfile
import threading
import time
from pathlib import Path
from unittest import TestCase
from unittest.mock import MagicMock, patch

from simple_websocket import Client, ConnectionClosed
from simple_websocket.errors import SimpleWebsocketError

from display_control.agent import AgentState, NullAdapter
from display_control.docker_socket import WsLink
from display_control.reader_protocol import WS_PATH, ProtocolError, encode
from display_control.remote_v2_link import NegotiatingRemoteLink
from support import start_controller, wait_until
from test_docker_control import docker_hello
from test_remote_socket import BlockingWebSocket


class StreamWebSocket:
    """Pinned Base.send's one-send boundary, over a real local byte stream."""

    def __init__(self, sock):
        self.sock = sock

    def send(self, raw):
        self.sock.send(raw.encode())

    def close(self, **_fields):
        self.sock.close()


class PartialSocket:
    def __init__(self, sock):
        self.socket = sock

    def __getattr__(self, name):
        return getattr(self.socket, name)

    def send(self, data):
        return self.socket.send(data[:max(1, len(data) // 2)])


class DockerWriterTests(TestCase):
    def sockets(self):
        sender, receiver = socket.socketpair()
        sender.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 1024)
        receiver.settimeout(1)
        self.addCleanup(sender.close)
        self.addCleanup(receiver.close)
        return sender, receiver

    def test_partial_socket_send_does_not_truncate_a_protocol_frame(self):
        sender, receiver = self.sockets()
        link = WsLink(StreamWebSocket(PartialSocket(sender)))
        self.addCleanup(link.finish)
        link.send("heartbeat_ack", server_time=1000)
        self.assertEqual(receiver.recv(4096),
                         b'{"protocol_version":2,"server_time":1000,"type":"heartbeat_ack"}')

    def test_peer_that_never_reads_is_closed_without_blocking_the_producer(self):
        sender, _ = self.sockets()
        surfaces = [{"output": f"DP-{index}", "generation": 1, "revision": 1,
                     "content": {"kind": "web_url", "url": "https://example.test/" + "x" * 4000}}
                    for index in range(16)]
        with patch("display_control.docker_socket.WRITE_TIMEOUT_SECONDS", .1):
            link = WsLink(StreamWebSocket(sender))
            self.addCleanup(link.finish)
            started = time.monotonic()
            link.send("snapshot", surfaces=surfaces)
            self.assertLess(time.monotonic() - started, .2)
            self.assertTrue(link._closed.wait(1))
            link.finish()
            self.assertFalse(link._writer.is_alive())

    def test_overflow_is_nonblocking_and_performs_shutdown_outside_its_caller(self):
        ws = BlockingWebSocket()
        link = WsLink(ws)
        self.addCleanup(link.finish)
        caller = threading.get_ident()
        self.assertTrue(link.send("heartbeat_ack", server_time=1000))
        self.assertTrue(ws.started.wait(1))
        for _ in range(64):
            self.assertTrue(link.send("heartbeat_ack", server_time=1000))
        self.assertFalse(link.send("heartbeat_ack", server_time=1000))
        self.assertTrue(ws.interrupted.wait(.5))
        link.finish()
        self.assertNotIn(caller, ws.io_threads)
        self.assertEqual(link.close_reason, "outbox_full")
        self.assertFalse(link._writer.is_alive() or link._outbox.interruptor.is_alive())

    def test_close_is_idempotent_and_internal_violation_is_only_a_1008_close(self):
        ws = MagicMock()
        link = WsLink(ws)
        self.addCleanup(link.finish)
        link.close("relay_flow_violation")
        link.close("replaced")
        link.finish()
        ws.send.assert_not_called()
        ws.close.assert_called_once_with(reason=1008, message="relay_flow_violation")
        self.assertEqual(link.close_reason, "relay_flow_violation")

    def test_internal_flow_violation_is_rejected_before_the_wire_codec(self):
        ws = MagicMock()
        link = WsLink(ws)
        self.addCleanup(link.finish)
        self.assertFalse(link.send("error", code="relay_flow_violation"))
        link.finish()
        ws.send.assert_not_called()
        ws.close.assert_called_once_with(reason=1008, message="relay_flow_violation")

    def test_replacement_aborts_a_blocked_frame_without_draining_queued_commands(self):
        ws = BlockingWebSocket()
        link = WsLink(ws)
        self.addCleanup(link.finish)
        self.assertTrue(link.send("heartbeat_ack", server_time=1000))
        self.assertTrue(ws.started.wait(1))
        self.assertTrue(link.send("heartbeat_ack", server_time=1001))
        link.close("replaced")
        link.finish()
        self.assertEqual(len(ws.sent), 1)
        self.assertEqual(link.close_reason, "replaced")
        self.assertFalse(link._writer.is_alive() or link._outbox.interruptor.is_alive())


class DockerSocketTests(TestCase):
    def setUp(self):
        self.controller, _, self.port = start_controller(self)
        self.hub = self.controller.remote
        self.workspace = self.controller.origin_workspace()
        self.context = ssl.create_default_context(cafile=str(self.controller.directory / "server.pem"))
        original_wrap = self.context.wrap_socket

        def tracked_socket(*args, **kwargs):
            sock = original_wrap(*args, **kwargs)
            self.addCleanup(sock.close)
            return sock

        self.context.wrap_socket = tracked_socket

    @staticmethod
    def close(ws):
        try:
            ws.close()
        except (SimpleWebsocketError, OSError):
            pass
        finally:
            ws.sock.close()
            ws.thread.join(timeout=2)

    def connect(self, headers=None):
        ws = Client.connect(f"wss://127.0.0.1:{self.port}{WS_PATH}",
                            ssl_context=self.context, headers=headers or {})
        self.addCleanup(self.close, ws)
        return ws

    @staticmethod
    def hear(ws):
        raw = ws.receive(timeout=3)
        return json.loads(raw) if raw is not None else None

    def send_hello(self, ws, **options):
        hello = docker_hello(**options)
        ws.send(encode("hello", protocol_minor=hello.protocol_minor, client_kind="docker",
                       application_version=hello.application_version, build_id=hello.build_id,
                       instance=hello.instance, agent_id=hello.agent_id, hostname=hello.hostname,
                       enrolment_token=hello.enrolment_token, surfaces=[{
                           "output": item.output, "capabilities": list(item.capabilities),
                           "applied_revision": item.applied_revision,
                           **({"screen_token": item.screen_token} if item.screen_token else {})}
                           for item in hello.surfaces]))

    def test_route_without_web_reader_authenticates_enrolment_and_sends_snapshot(self):
        ws = self.connect()
        self.send_hello(ws, enrolment=self.hub.create_enrolment_token(self.workspace))
        enrolled, welcome, snapshot = self.hear(ws), self.hear(ws), self.hear(ws)
        self.assertEqual([item["type"] for item in (enrolled, welcome, snapshot)],
                         ["enrolled", "welcome", "snapshot"])
        self.assertEqual(welcome["surfaces"][0]["surface_id"], self.controller.rows(self.workspace)[0]["id"])
        ws.send(encode("heartbeat"))
        self.assertEqual(self.hear(ws)["type"], "heartbeat_ack")

    def test_internal_relay_violation_is_a_policy_close_without_encoding_an_error(self):
        ws = self.connect()
        self.send_hello(ws)
        self.assertEqual(self.hear(ws)["type"], "code")
        with patch.object(self.hub, "handle_v2", side_effect=ProtocolError("relay_flow_violation")):
            ws.send(encode("heartbeat"))
            with self.assertRaises(ConnectionClosed) as caught:
                ws.receive(timeout=3)
        self.assertEqual(int(caught.exception.reason), 1008)
        self.assertEqual(caught.exception.message, "relay_flow_violation")

    def test_any_present_origin_remains_the_browser_profile_without_a_web_service(self):
        for origin in ("", "null", "https://evil.example.test"):
            with self.subTest(origin=origin), self.assertRaises(SimpleWebsocketError) as caught:
                self.connect({"Origin": origin})
            self.assertEqual(caught.exception.status_code, 403)

    def test_web_hello_without_origin_does_not_authenticate_with_cookies(self):
        ws = self.connect({"Cookie": "__Host-reader=anything; __Host-session=anything"})
        ws.send(encode("hello", protocol_minor=0, client_kind="web", application_version="test",
                       build_id="test", instance=docker_hello().instance,
                       surfaces=[{"output": "web", "capabilities": [], "applied_revision": 0}]))
        self.assertEqual(self.hear(ws)["code"], "origin_refused")
        with self.assertRaises(ConnectionClosed):
            ws.receive(timeout=3)
        self.assertEqual(self.controller.rows(self.workspace), [])

    def test_production_agent_pairs_by_code_applies_state_and_consumes_refresh_once(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        adapter = NullAdapter(["DP-1"])
        state = AgentState(Path(temporary.name), adapter)
        state.remote_url = self.controller.public_url
        client = NegotiatingRemoteLink(state, self.controller.public_url, ssl_context=self.context)
        thread = client.start()
        self.addCleanup(thread.join, 3)
        self.addCleanup(client.stop)
        self.assertTrue(wait_until(lambda: state.pairing_code("DP-1")[0]), "Docker code was not accepted")
        code = state.pairing_code("DP-1")[0]
        self.hub.claim(self.workspace, code)
        self.assertTrue(wait_until(lambda: self.controller.rows(self.workspace)))
        ident = self.controller.rows(self.workspace)[0]["id"]
        self.controller.command(self.workspace, ident, "url", "https://content.example.test/")
        self.assertTrue(wait_until(lambda: self.hub.applied(self.workspace, ident) == 1))
        command = self.controller.command(self.workspace, ident, "refresh")
        self.assertTrue(wait_until(lambda: self.hub.last_refresh(self.workspace, ident)["status"] == "applied"))
        self.assertEqual([event for event in adapter.events if event[1] == "refresh"], [("DP-1", "refresh", None)])
        self.assertEqual(self.hub.last_refresh(self.workspace, ident)["command_id"], command["command_id"])
        self.assertEqual(self.controller.row(self.workspace, ident)["protocol_major"], 2)
        client.stop()
        thread.join(3)
        self.assertFalse(thread.is_alive())
