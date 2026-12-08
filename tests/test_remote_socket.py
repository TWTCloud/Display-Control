"""The outbound channel over real local TLS sockets."""

import base64
import json
import os
import socket
import sys
import threading
import time
import unittest
import uuid
from unittest.mock import MagicMock, patch

from simple_websocket import Client, ConnectionClosed
from simple_websocket.errors import SimpleWebsocketError
from wsproto.utilities import LocalProtocolError

from display_control.remote import MAX_FRAME_BYTES, WS_PATH, ProtocolError, encode
from display_control.remote_socket import WsLink
from display_control.entitlements import WorkspaceLimits, set_plan
from display_control.security import AttemptLimiter
from support import start_controller, unverified_context, wait_until

BAD_TOKEN = "definitely-not-a-screen-token"


class SocketCase(unittest.TestCase):
    def setUp(self):
        self.limiter = AttemptLimiter()
        self.controller, self.app, self.port = start_controller(self, limiter=self.limiter)
        self.hub = self.controller.remote
        self.origin = self.controller.origin_workspace()
        self.context = unverified_context()

    def connect(self):
        ws = Client.connect(f"wss://127.0.0.1:{self.port}{WS_PATH}", ssl_context=self.context)
        self.addCleanup(self.close, ws)
        return ws

    @staticmethod
    def close(ws):
        try:
            ws.close()
        except (SimpleWebsocketError, OSError):
            pass
        finally:
            # `Client.close` closes the socket under the reader thread, which can be between two
            # reads of one TLS record. OpenSSL keeps the raw fd number: if the next connection is
            # given that number first, the stale reader swallows the start of its handshake
            # (WRONG_VERSION_NUMBER on Linux, where fds are reused at once).
            ws.thread.join(timeout=2)

    @staticmethod
    def say(ws, message_type, **fields):
        ws.send(encode(message_type, **fields))

    @staticmethod
    def hear(ws, timeout=3):
        raw = ws.receive(timeout=timeout)
        return json.loads(raw) if raw is not None else None

    def hello(self, ws, outputs=("VGA-1",), **fields):
        self.say(ws, "hello", v=1, agent_id=str(uuid.uuid4()), hostname="screen-1",
                 outputs=list(outputs), screen_tokens={}, **fields)


class SocketTests(SocketCase):
    def test_token_enrolment_over_a_real_socket(self):
        ws = self.connect()
        self.hello(ws, enrolment_token=self.hub.create_enrolment_token(self.origin))
        self.assertEqual([self.hear(ws)["type"] for _ in range(3)],
                         ["welcome", "enrolled", "state"])
        (row,) = self.controller.rows(self.origin)
        self.assertEqual((row["transport"], row["display_id"]), ("remote", "VGA-1"))
        self.assertTrue(self.hub.online(row["id"]))

    def test_a_heartbeat_is_answered(self):
        ws = self.connect()
        self.hello(ws)
        self.assertEqual(self.hear(ws)["type"], "welcome")
        self.assertEqual(self.hear(ws)["type"], "code")
        self.say(ws, "heartbeat")
        self.assertEqual(self.hear(ws), {"type": "heartbeat_ack"})

    def test_internal_relay_violation_is_a_policy_close_without_an_error_frame(self):
        ws = self.connect()
        self.hello(ws)
        self.assertEqual([self.hear(ws)["type"] for _ in range(2)], ["welcome", "code"])
        with patch.object(self.hub, "handle", side_effect=ProtocolError("relay_flow_violation")):
            self.say(ws, "heartbeat")
            with self.assertRaises(ConnectionClosed) as caught:
                ws.receive(timeout=3)
        self.assertEqual(int(caught.exception.reason), 1008)
        self.assertEqual(caught.exception.message, "relay_flow_violation")

    def test_anything_before_hello_is_refused_and_the_socket_closed(self):
        ws = self.connect()
        self.say(ws, "heartbeat")
        self.assertEqual(self.hear(ws), {"type": "error", "code": "invalid_message"})
        with self.assertRaises(ConnectionClosed) as raised:
            ws.receive(timeout=3)
        self.assertEqual(int(raised.exception.reason), 1008)

    def test_a_silent_connection_is_closed_after_the_hello_timeout(self):
        with patch("display_control.remote_socket.HELLO_TIMEOUT", 0.3):
            ws = self.connect()
            self.assertEqual(self.hear(ws), {"type": "error", "code": "hello_timeout"})

    def test_an_oversized_frame_closes_the_connection(self):
        ws = self.connect()
        ws.send("x" * (MAX_FRAME_BYTES + 100))
        with self.assertRaises(ConnectionClosed):
            ws.receive(timeout=3)

    def test_a_hello_with_nothing_to_serve_is_answered_then_closed(self):
        for hello in ({"outputs": []}, {"outputs": ["VGA-1"], "screen_tokens": {"VGA-1": BAD_TOKEN}}):
            with self.subTest(hello=hello):
                ws = self.connect()
                self.say(ws, "hello", v=1, agent_id=str(uuid.uuid4()), hostname="screen-1",
                         **{"screen_tokens": {}, **hello})
                types = []
                with self.assertRaises(ConnectionClosed) as raised:
                    while True:
                        reply = self.hear(ws)
                        self.assertIsNotNone(reply, "the connection was left open")
                        types.append(reply["type"])
                self.assertEqual(types[0], "welcome")
                self.assertEqual(types[-1], "error")
                self.assertEqual(int(raised.exception.reason), 1008)

    def test_the_disconnection_of_the_agent_is_noticed(self):
        ws = self.connect()
        self.hello(ws, enrolment_token=self.hub.create_enrolment_token(self.origin))
        for _ in range(3):
            self.hear(ws)
        ident = self.controller.rows(self.origin)[0]["id"]
        ws.close()
        self.assertTrue(wait_until(lambda: not self.hub.online(ident)))

    def test_repeated_bad_screen_tokens_trip_the_rate_limiter(self):
        for _ in range(10):
            ws = self.connect()
            self.say(ws, "hello", v=1, agent_id=str(uuid.uuid4()), hostname="screen-1",
                     outputs=["VGA-1"], screen_tokens={"VGA-1": BAD_TOKEN})
            self.assertEqual(self.hear(ws)["type"], "welcome")
            self.assertEqual(self.hear(ws), {"type": "revoked", "output": "VGA-1"})
            self.close(ws)
        self.assertTrue(wait_until(lambda: self.limiter.retry_after("127.0.0.1") > 0))
        sockets = []
        wrap_socket = self.context.wrap_socket

        def record_socket(sock, **kwargs):
            wrapped = wrap_socket(sock, **kwargs)
            sockets.append(wrapped)
            return wrapped

        with patch.object(self.context, "wrap_socket", side_effect=record_socket):
            try:
                with self.assertRaises(SimpleWebsocketError) as raised:
                    Client.connect(f"wss://127.0.0.1:{self.port}{WS_PATH}",
                                   ssl_context=self.context)
            finally:
                for sock in sockets:
                    try:
                        sock.close()
                    except OSError:
                        pass
        self.assertIn("429", str(raised.exception))
        self.assertEqual(len(sockets), 1)
        self.assertEqual(sockets[0].fileno(), -1)


class RawClient:
    """A bare TLS client speaking just enough WebSocket to upgrade, send frames and not read."""

    def upgrade(self, headers=True, receive_buffer=None):
        raw = socket.socket()
        if receive_buffer:
            raw.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, receive_buffer)
        raw.connect(("127.0.0.1", self.port))
        sock = unverified_context().wrap_socket(raw, server_hostname="127.0.0.1")
        self.addCleanup(sock.close)
        key = f"Sec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}\r\n" if headers else ""
        sock.sendall((f"GET {WS_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\n"
                      f"Connection: Upgrade\r\n{key}Sec-WebSocket-Version: 13\r\n\r\n").encode())
        return sock

    @staticmethod
    def frame(payload):
        mask = os.urandom(4)
        length = bytes([0x80 | len(payload)]) if len(payload) < 126 else \
            bytes([0x80 | 126]) + len(payload).to_bytes(2, "big")
        return b"\x81" + length + mask + bytes(
            byte ^ mask[index % 4] for index, byte in enumerate(payload))

    @staticmethod
    def read_all(sock, timeout=2):
        sock.settimeout(timeout)
        data = b""
        try:
            while chunk := sock.recv(4096):
                data += chunk
        except (TimeoutError, OSError):
            pass
        return data


class RawSocketTests(RawClient, SocketCase):
    def test_no_http_response_is_written_on_the_upgraded_socket(self):
        sock = self.upgrade()
        head = b""
        while b"\r\n\r\n" not in head:
            head += sock.recv(4096)
        self.assertTrue(head.startswith(b"HTTP/1.1 101"))
        sock.sendall(self.frame(b'{"type":"heartbeat"}'))
        frames = head.split(b"\r\n\r\n", 1)[1] + self.read_all(sock)
        self.assertIn(b"invalid_message", frames)
        self.assertNotIn(b"HTTP/1.", frames)

    def test_an_upgrade_without_a_key_is_a_plain_400_without_traceback(self):
        with self.assertNoLogs(level="ERROR"):
            sock = self.upgrade(headers=False)
            reply = self.read_all(sock)
        self.assertTrue(reply.startswith(b"HTTP/1.1 400"), reply[:40])


class ReconnectionTests(SocketCase):
    def test_a_replaced_connection_is_closed_with_the_reason_replaced(self):
        first = self.connect()
        self.hello(first, enrolment_token=self.hub.create_enrolment_token(self.origin))
        screen_token = [self.hear(first) for _ in range(3)][1]["screens"][0]["screen_token"]
        second = self.connect()
        self.say(second, "hello", v=1, agent_id=str(uuid.uuid4()), hostname="screen-1",
                 outputs=["VGA-1"], screen_tokens={"VGA-1": screen_token})
        with self.assertRaises(ConnectionClosed) as raised:
            while True:
                first.receive(timeout=3)
        self.assertEqual(raised.exception.message, "replaced")
        self.assertEqual(self.hear(second)["type"], "welcome")


class RefusalCountingTests(SocketCase):
    def test_refusals_are_reported_even_when_the_request_for_a_code_is_refused(self):
        for _ in range(5):
            ws = self.connect()
            self.hello(ws)
            self.assertEqual(self.hear(ws)["type"], "welcome")
        ws = self.connect()
        with patch.object(self.limiter, "record_failure",
                          wraps=self.limiter.record_failure) as record:
            self.say(ws, "hello", v=1, agent_id=str(uuid.uuid4()), hostname="screen-1",
                     outputs=["VGA-1", "VGA-2"], screen_tokens={"VGA-1": BAD_TOKEN})
            while (reply := self.hear(ws)) is not None and reply["type"] != "error":
                pass
            self.assertEqual(reply, {"type": "error", "code": "too_many_pending"})
            self.assertTrue(wait_until(lambda: record.call_count == 1))


class StuckPeerTests(RawClient, SocketCase):
    def setUp(self):
        super().setUp()
        patcher = patch("display_control.remote_socket.SOCKET_TIMEOUT_SECONDS", 1.0)
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_an_agent_that_stops_reading_cannot_freeze_the_hub_for_longer_than_the_bound(self):
        sock = self.upgrade(receive_buffer=2048)
        sock.sendall(self.frame(json.dumps({
            "type": "hello", "v": 1, "agent_id": str(uuid.uuid4()), "hostname": "screen-1",
            "outputs": ["VGA-1"], "screen_tokens": {},
            "enrolment_token": self.hub.create_enrolment_token(self.origin)}).encode()))
        self.assertTrue(wait_until(lambda: self.controller.rows(self.origin)))
        ident = self.controller.rows(self.origin)[0]["id"]
        link = self.hub._links[ident]
        holding = threading.Event()

        def flood():
            with self.hub.lock:
                holding.set()
                for _ in range(3000):
                    link.send("command", padding="x" * 9000)

        flooding = threading.Thread(target=flood, daemon=True)
        flooding.start()
        self.addCleanup(flooding.join, 10)
        self.addCleanup(sock.close)
        self.assertTrue(holding.wait(3))
        time.sleep(0.3)
        answered = threading.Event()
        threading.Thread(target=lambda: (self.hub.online(ident), answered.set()),
                         daemon=True).start()
        # The agent keeps sending heartbeats (so the reading side never times out) but never reads:
        # only the bound on the write can free the hub.
        deadline = time.monotonic() + 8
        while not answered.is_set() and time.monotonic() < deadline:
            sock.sendall(self.frame(b'{"type":"heartbeat"}'))
            answered.wait(0.3)
        self.assertTrue(answered.is_set(), "the hub stayed locked behind a peer that does not read")

    def test_a_connection_silent_for_longer_than_the_bound_is_closed(self):
        ws = self.connect()
        self.hello(ws)
        self.assertEqual(self.hear(ws)["type"], "welcome")
        self.assertEqual(self.hear(ws)["type"], "code")
        with self.assertRaises(ConnectionClosed):
            ws.receive(timeout=5)


class WsLinkTests(unittest.TestCase):
    def dead_socket(self):
        ws = MagicMock()
        ws.send.side_effect = LocalProtocolError("sending in a closed state")
        ws.close.side_effect = LocalProtocolError("closing in a closed state")
        return ws

    def test_sending_and_closing_after_the_peer_closed_never_raise(self):
        link = WsLink(self.dead_socket())
        self.addCleanup(link.finish)
        link.send("heartbeat_ack")
        link.close("replaced")
        link.close("again")

    def test_a_failed_send_gives_up_on_the_connection_at_once(self):
        ws = MagicMock()
        ws.send.side_effect = TimeoutError("The write operation timed out")
        link = WsLink(ws)
        link.send("state")
        link.send("state")
        self.assertTrue(link._closed.wait(1))
        link.finish()
        ws.send.assert_called_once()
        ws.sock.shutdown.assert_called_once()
        ws.close.assert_not_called()

    def test_close_is_idempotent_and_the_first_reason_wins(self):
        ws = MagicMock()
        link = WsLink(ws)
        link.close("protocol_error")
        link.close("replaced")
        link.finish()
        ws.close.assert_called_once_with(reason=1008, message="protocol_error")


class BlockingWebSocket:
    """A send interrupted only by the socket shutdown, like a nonreading peer."""

    def __init__(self):
        self.sock = MagicMock()
        self.started = threading.Event()
        self.interrupted = threading.Event()
        self.io_threads = []
        self.sent = []
        self.sock.shutdown.side_effect = self.interrupt

    def interrupt(self, *_):
        self.io_threads.append(threading.get_ident())
        self.interrupted.set()

    def send(self, raw):
        self.io_threads.append(threading.get_ident())
        self.sent.append(raw)
        self.started.set()
        self.interrupted.wait(2)
        raise OSError("peer stopped reading")

    def close(self, **_fields):
        self.interrupt()


class BoundedLegacyWriterTests(unittest.TestCase):
    def sockets(self):
        sender, receiver = socket.socketpair()
        sender.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 1024)
        receiver.settimeout(1)
        self.addCleanup(sender.close)
        self.addCleanup(receiver.close)
        return sender, receiver

    def test_a_blocked_v1_writer_does_not_hold_the_producer_or_registry_lock(self):
        ws = BlockingWebSocket()
        link = WsLink(ws)
        lock = threading.RLock()
        returned = threading.Event()
        caller = []

        def produce():
            with lock:
                caller.append(threading.get_ident())
                link.send("heartbeat_ack")
            returned.set()

        producer = threading.Thread(target=produce, daemon=True)
        producer.start()
        try:
            self.assertTrue(ws.started.wait(1))
            self.assertTrue(returned.wait(.1), "v1 still performs socket writes in its caller")
            self.assertTrue(lock.acquire(timeout=.1))
            lock.release()
            link.close("replaced")
            self.assertTrue(ws.interrupted.wait(.5))
            self.assertNotIn(caller[0], ws.io_threads)
        finally:
            ws.interrupted.set()
            producer.join(1)
            if hasattr(link, "finish"):
                link.finish()

    def test_v1_outbox_refuses_overflow_and_interrupts_its_only_blocked_writer(self):
        ws = BlockingWebSocket()
        link = WsLink(ws)
        try:
            self.assertTrue(link.send("heartbeat_ack"))
            self.assertTrue(ws.started.wait(1))
            for _ in range(64):
                self.assertTrue(link.send("heartbeat_ack"))
            started = time.monotonic()
            self.assertFalse(link.send("heartbeat_ack"))
            self.assertLess(time.monotonic() - started, .1)
            self.assertTrue(ws.interrupted.wait(.5))
            self.assertFalse(link.send("heartbeat_ack"))
        finally:
            ws.interrupted.set()
            if hasattr(link, "finish"):
                link.finish()

    def test_v1_internal_relay_violation_only_sends_a_policy_close(self):
        ws = MagicMock()
        link = WsLink(ws)
        self.addCleanup(link.finish)
        link.close("relay_flow_violation")
        link.close("protocol_error")
        link.finish()
        ws.send.assert_not_called()
        ws.close.assert_called_once_with(reason=1008, message="relay_flow_violation")
        self.assertEqual(link.close_reason, "relay_flow_violation")
        self.assertFalse(link._writer.is_alive() or link._outbox.interruptor.is_alive())

    def test_v1_never_encodes_an_internal_relay_violation_as_a_protocol_error(self):
        ws = MagicMock()
        link = WsLink(ws)
        self.addCleanup(link.finish)
        self.assertFalse(link.send("error", code="relay_flow_violation"))
        link.finish()
        ws.send.assert_not_called()
        ws.close.assert_called_once_with(reason=1008, message="relay_flow_violation")

    def test_v1_close_and_replacement_do_no_socket_io_in_the_callers_thread(self):
        ws = MagicMock()
        io_threads = []
        ws.close.side_effect = lambda **_fields: io_threads.append(threading.get_ident())
        ws.sock.shutdown.side_effect = lambda *_args: io_threads.append(threading.get_ident())
        caller = threading.get_ident()
        link = WsLink(ws)
        self.addCleanup(link.finish)
        link.close("replaced")
        self.assertFalse(link.send("heartbeat_ack"))
        link.finish()
        self.assertTrue(io_threads)
        self.assertNotIn(caller, io_threads)
        self.assertEqual(link.close_reason, "replaced")

    def test_v1_replacement_discards_pending_frames_and_stops_both_workers(self):
        ws = BlockingWebSocket()
        link = WsLink(ws)
        self.addCleanup(link.finish)
        self.assertTrue(link.send("state", revision=1))
        self.assertTrue(ws.started.wait(1))
        self.assertTrue(link.send("state", revision=2))
        started = time.monotonic()
        link.close("replaced")
        link.close("protocol_error")
        link.finish()
        self.assertLess(time.monotonic() - started, 1)
        self.assertEqual(len(ws.sent), 1)
        self.assertEqual(link.close_reason, "replaced")
        self.assertFalse(link._writer.is_alive() or link._outbox.interruptor.is_alive())

    def test_v1_frame_is_written_in_full_even_when_native_send_would_be_partial(self):
        from test_docker_socket import PartialSocket, StreamWebSocket

        sender, receiver = self.sockets()
        link = WsLink(StreamWebSocket(PartialSocket(sender)))
        self.addCleanup(link.finish)
        self.assertTrue(link.send("heartbeat_ack"))
        self.assertEqual(receiver.recv(4096), b'{"type":"heartbeat_ack"}')

    def test_v1_real_nonreading_socket_has_an_independent_write_budget(self):
        from test_docker_socket import StreamWebSocket

        sender, _ = self.sockets()
        with patch("display_control.remote_socket.WRITE_TIMEOUT_SECONDS", .1):
            link = WsLink(StreamWebSocket(sender))
        self.addCleanup(link.finish)
        started = time.monotonic()
        self.assertTrue(link.send("command", padding="x" * 9000))
        self.assertLess(time.monotonic() - started, .1)
        self.assertTrue(link._closed.wait(1))
        link.finish()
        self.assertFalse(link._writer.is_alive() or link._outbox.interruptor.is_alive())


class WithoutTheLibraryTests(unittest.TestCase):
    def test_the_controller_starts_and_does_not_expose_the_channel(self):
        with patch.dict(sys.modules, {"simple_websocket": None}):
            controller, app, _ = start_controller(self)
        self.assertEqual(app.test_client().get(WS_PATH).status_code, 404)
        self.assertIsNotNone(controller.remote)




class QuotaSocketTests(SocketCase):
    def setUp(self):
        self.limiter = AttemptLimiter()
        self.controller, self.app, self.port = start_controller(
            self, limiter=self.limiter,
            entitlements_factory=lambda controller: WorkspaceLimits(controller.db_path, 1))
        self.hub = self.controller.remote
        self.origin = self.controller.origin_workspace()
        self.context = unverified_context()

    def test_mixed_agent_receives_its_new_output_on_the_same_tls_socket_after_plan_raise(self):
        agent = str(uuid.uuid4())
        first = self.connect()
        self.say(first, "hello", v=1, agent_id=agent, hostname="synthetic-agent",
                 outputs=["VGA-1"], screen_tokens={},
                 enrolment_token=self.hub.create_enrolment_token(self.origin))
        self.assertEqual(self.hear(first)["type"], "welcome")
        enrolled = self.hear(first)
        self.assertEqual(enrolled["type"], "enrolled")
        token = enrolled["screens"][0]["screen_token"]
        self.assertEqual(self.hear(first)["type"], "state")
        mixed = self.connect()
        self.say(mixed, "hello", v=1, agent_id=agent, hostname="synthetic-agent",
                 outputs=["VGA-1", "HDMI-1"], screen_tokens={"VGA-1": token},
                 enrolment_token=self.hub.create_enrolment_token(self.origin))
        self.assertEqual(self.hear(mixed)["type"], "welcome")
        self.assertEqual(self.hear(mixed)["output"], "VGA-1")
        self.assertEqual(self.hear(mixed), {"type": "error", "code": "screen_limit_reached"})
        set_plan(self.controller.db_path, self.origin, 2)
        self.say(mixed, "heartbeat")
        added = self.hear(mixed)
        self.assertEqual(added["type"], "enrolled")
        self.assertEqual([screen["output"] for screen in added["screens"]], ["HDMI-1"])
        self.assertEqual(self.hear(mixed)["output"], "HDMI-1")
        self.assertEqual(self.hear(mixed), {"type": "heartbeat_ack"})
        self.assertEqual(len(self.controller.rows(self.origin)), 2)
        self.say(mixed, "heartbeat")
        self.assertEqual(self.hear(mixed), {"type": "heartbeat_ack"})


if __name__ == "__main__":
    unittest.main()
