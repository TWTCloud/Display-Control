"""Reader v2 over real TLS sockets, with the same durable hub as HTTPS sync."""

import base64
import http.client
import json
import os
import tempfile
import threading
import unittest
import uuid
from pathlib import Path
from unittest.mock import patch

import simple_websocket
from flask import Flask, jsonify, request
from simple_websocket import Client, ConnectionClosed
from simple_websocket.errors import SimpleWebsocketError
from werkzeug.serving import make_server

from display_control.common import DisplayError, ensure_certificate
from display_control.reader_hub import ReaderHub
from display_control.reader_protocol import MAX_FRAME_BYTES, WS_PATH, encode
from display_control.reader_service import READER_COOKIE, ReaderService
from display_control.reader_socket import SOCKET_TIMEOUT_SECONDS, serve_socket
from display_control.server import Controller, create_server_app
from support import Clock, free_port, unverified_context, wait_until


ORIGIN = "https://reader.example.test"
ADMIN = "https://admin.example.test"


class ReaderSocketTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.wall = Clock(1_700_000_000)
        self.monotonic = Clock(1000)
        self.controller = Controller(self.root, ADMIN, "unused", clock=self.wall)
        self.workspace = self.controller.origin_workspace()
        self.service = ReaderService(self.controller, ORIGIN, ADMIN)
        self.hub = ReaderHub(self.service, clock=self.monotonic)
        pending = self.service.pairing(origin=ORIGIN, ip="127.0.0.1")
        self.ident = self.service.claim(self.workspace, pending.payload["code"], "Salle")["id"]
        self.credentials = self.service.pairing(origin=ORIGIN, pairing_cookie=pending.pairing_cookie,
                                               csrf_token=pending.payload["csrf_token"])
        self.instance = str(uuid.uuid4())
        app = Flask(__name__)
        @app.route(WS_PATH, websocket=True)
        def reader_socket():
            if request.headers.get("Origin") != ORIGIN:
                return jsonify(error="origin_refused"), 403
            cookie = request.cookies.get(READER_COOKIE, "")
            try:
                identity = self.service.authenticate(cookie)
            except DisplayError as error:
                return jsonify(error=error.code), error.status
            request.environ["werkzeug.socket"].settimeout(SOCKET_TIMEOUT_SECONDS)
            ws = simple_websocket.Server(request.environ, max_message_size=MAX_FRAME_BYTES)
            serve_socket(self.hub, ws, identity, cookie)
            return ""
        cert, key, _ = ensure_certificate(self.root, "test", "127.0.0.1")
        self.port = free_port()
        server = make_server("127.0.0.1", self.port, app, threaded=True,
                             ssl_context=(str(cert), str(key)))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join, 2)
        self.addCleanup(server.shutdown)
        self.context = unverified_context()
        original_wrap = self.context.wrap_socket
        def wrapped_socket(*args, **kwargs):
            sock = original_wrap(*args, **kwargs)
            self.addCleanup(sock.close)
            return sock
        self.context.wrap_socket = wrapped_socket

    @staticmethod
    def close(ws):
        try:
            ws.close()
        except (SimpleWebsocketError, OSError):
            pass
        finally:
            ws.thread.join(timeout=2)

    def connect(self, *, origin=ORIGIN, cookie=None):
        headers = {"Cookie": cookie if cookie is not None else f"{READER_COOKIE}={self.credentials.reader_cookie}"}
        if origin is not None:
            headers["Origin"] = origin
        ws = Client.connect(f"wss://127.0.0.1:{self.port}{WS_PATH}", ssl_context=self.context, headers=headers)
        self.addCleanup(self.close, ws)
        return ws

    def ticket(self):
        return self.service.ticket(self.credentials.reader_cookie,
                                    self.credentials.payload["csrf_token"], ORIGIN).payload["ticket"]

    def hello(self, ws, *, ticket=None, instance=None, **fields):
        payload = {"protocol_minor": 0, "client_kind": "web", "application_version": "test",
                   "build_id": "test-build", "instance": instance or self.instance,
                   "ticket": ticket if ticket is not None else self.ticket(),
                   "surfaces": [{"output": "web", "capabilities": ["content.navigate", "content.reload", "player.reload"],
                                 "applied_revision": 0}]}
        payload.update(fields)
        ws.send(encode("hello", **payload))

    @staticmethod
    def hear(ws, timeout=3):
        raw = ws.receive(timeout=timeout)
        return json.loads(raw) if raw is not None else None

    def opened(self):
        ws = self.connect()
        self.hello(ws)
        welcome = self.hear(ws)
        snapshot = self.hear(ws)
        self.assertEqual((welcome["type"], snapshot["type"]), ("welcome", "snapshot"))
        return ws, welcome["surfaces"][0]["generation"]

    def test_valid_cookie_ticket_and_web_hello_open_exactly_one_reader(self):
        ws, generation = self.opened()
        self.assertEqual(generation, 2)
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "online")
        ws.send(encode("heartbeat"))
        self.assertEqual(self.hear(ws), {"protocol_version": 2, "type": "heartbeat_ack",
                                         "server_time": int(self.wall())})

    def test_origin_and_reader_cookie_are_required_before_upgrade(self):
        for origin, cookie, status in ((None, None, "403"), (ADMIN, None, "403"),
                ("https://evil.example/", None, "403"), (ORIGIN, "admin_session=anything", "401")):
            with self.subTest(origin=origin, cookie=cookie):
                with self.assertRaises(SimpleWebsocketError) as raised:
                    self.connect(origin=origin, cookie=cookie)
                self.assertIn(status, str(raised.exception))
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "offline")

    def test_ticket_is_consumed_once_and_never_sent_back(self):
        ticket = self.ticket()
        first = self.connect()
        self.hello(first, ticket=ticket)
        replies = [self.hear(first), self.hear(first)]
        self.assertNotIn(ticket, repr(replies))
        self.assertNotIn(self.credentials.reader_cookie, repr(replies))
        self.close(first)
        second = self.connect()
        self.hello(second, ticket=ticket)
        self.assertEqual(self.hear(second)["code"], "invalid_ticket")
        with self.assertRaises(ConnectionClosed) as raised:
            second.receive(timeout=3)
        self.assertEqual(int(raised.exception.reason), 1008)

    def test_docker_hello_on_web_cookie_is_refused_before_consuming_ticket(self):
        ticket = self.ticket()
        bad = self.connect()
        bad.send(encode("hello", protocol_minor=0, client_kind="docker", application_version="test",
                        build_id="test", instance=self.instance, agent_id=str(uuid.uuid4()), hostname="agent",
                        surfaces=[{"output": "HDMI-1", "capabilities": [], "applied_revision": 0}]))
        self.assertEqual(self.hear(bad)["code"], "origin_refused")
        good = self.connect()
        self.hello(good, ticket=ticket)
        self.assertEqual(self.hear(good)["type"], "welcome")

    def test_silent_handshake_times_out_and_non_hello_first_message_is_refused(self):
        with patch("display_control.reader_socket.HELLO_TIMEOUT", 0.2):
            silent = self.connect()
            self.assertEqual(self.hear(silent)["code"], "hello_timeout")
        invalid = self.connect()
        invalid.send(encode("heartbeat"))
        self.assertEqual(self.hear(invalid)["code"], "invalid_message")

    def test_second_tab_is_refused_and_same_tab_replaces_its_old_socket(self):
        first, generation = self.opened()
        second = self.connect()
        self.hello(second, instance=str(uuid.uuid4()))
        self.assertEqual(self.hear(second)["code"], "already_open")
        third = self.connect()
        self.hello(third)
        self.assertGreater(self.hear(third)["surfaces"][0]["generation"], generation)
        self.assertEqual(self.hear(third)["type"], "snapshot")
        with self.assertRaises(ConnectionClosed):
            first.receive(timeout=3)

    def test_server_silence_check_releases_lease_without_waiting_for_heartbeat(self):
        ws, _ = self.opened()
        self.monotonic.now += 60
        with self.assertRaises(ConnectionClosed):
            ws.receive(timeout=3)
        self.assertTrue(wait_until(lambda: self.hub.observation(self.workspace, self.ident)["presence"] == "offline"))

    def test_session_expiry_is_checked_while_socket_is_silent(self):
        ws, _ = self.opened()
        with self.controller._write() as db:
            db.execute("UPDATE reader_sessions SET expires_at=? WHERE surface_id=? AND workspace_id=?",
                       (int(self.wall()), self.ident, self.workspace))
        self.assertEqual(self.hear(ws)["code"], "session_expired")
        with self.assertRaises(ConnectionClosed):
            ws.receive(timeout=3)

    def test_receipt_grant_and_result_use_the_persisted_hub_over_tls(self):
        ws, generation = self.opened()
        command = self.hub.command(self.workspace, self.ident, "reload_content")
        self.assertEqual(self.hear(ws)["command_id"], command["command_id"])
        receipt = encode("command_received", output="web", generation=generation, command_id=command["command_id"])
        ws.send(receipt)
        self.assertEqual(self.hear(ws)["type"], "execute_grant")
        ws.send(receipt)
        ws.send(encode("heartbeat"))
        self.assertEqual(self.hear(ws)["type"], "heartbeat_ack")
        ws.send(encode("command_result", output="web", generation=generation,
                       command_id=command["command_id"], status="applied"))
        self.assertTrue(wait_until(lambda: self.hub.commands(self.workspace, self.ident)[0]["status"] == "applied"))

    def test_old_generation_and_future_protocol_are_closed_without_grant(self):
        ws, generation = self.opened()
        command = self.hub.command(self.workspace, self.ident, "reload_content")
        self.hear(ws)
        ws.send(encode("command_received", output="web", generation=generation + 1,
                       command_id=command["command_id"]))
        self.assertEqual(self.hear(ws)["code"], "stale_generation")
        self.assertEqual(self.hub.commands(self.workspace, self.ident)[0]["status"], "pending")
        future = self.connect()
        future.send('{"type":"hello","protocol_version":999}')
        self.assertEqual(self.hear(future)["code"], "unsupported_version")

    def test_observed_socket_close_releases_the_lease_immediately(self):
        ws, _ = self.opened()
        self.close(ws)
        self.assertTrue(wait_until(lambda: self.hub.observation(self.workspace, self.ident)["presence"] == "offline"))


class ReaderAppSocketTest(unittest.TestCase):
    """Production host routing and upgrade authorization, without Flask test doubles."""

    close = staticmethod(ReaderSocketTest.close)
    hear = staticmethod(ReaderSocketTest.hear)

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.port = free_port()
        self.reader_origin = f"https://127.0.0.1:{self.port}"
        self.admin_origin = f"https://localhost:{self.port}"
        self.clock = Clock(1_700_000_000)
        self.controller = Controller(root, self.admin_origin, "unused", clock=self.clock)
        self.workspace = self.controller.origin_workspace()
        app = create_server_app(self.controller, "test-password", public_url=self.admin_origin,
                                reader_url=self.reader_origin, clock=self.clock)
        self.service = self.controller.reader_service
        self.hub = self.controller.reader_hub
        pending = self.service.pairing(origin=self.reader_origin, ip="127.0.0.1")
        self.ident = self.service.claim(self.workspace, pending.payload["code"], "Salle")["id"]
        self.credentials = self.service.pairing(origin=self.reader_origin, pairing_cookie=pending.pairing_cookie,
                                               csrf_token=pending.payload["csrf_token"])
        self.instance = str(uuid.uuid4())
        cert, key, _ = ensure_certificate(root, "test", "127.0.0.1")
        server = make_server("127.0.0.1", self.port, app, threaded=True,
                             ssl_context=(str(cert), str(key)))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join, 2)
        self.addCleanup(server.shutdown)
        self.context = unverified_context()

    def ticket(self):
        return self.service.ticket(self.credentials.reader_cookie,
                                    self.credentials.payload["csrf_token"], self.reader_origin).payload["ticket"]

    def cookie_header(self):
        return f"{READER_COOKIE}={self.credentials.reader_cookie}"

    def request(self, path, *, method="GET", host=None, headers=None, body=None):
        connection = http.client.HTTPSConnection("127.0.0.1", self.port, context=self.context, timeout=5)
        try:
            connection.request(method, path, body=body,
                               headers={"Host": host or f"127.0.0.1:{self.port}", **(headers or {})})
            response = connection.getresponse()
            return response.status, dict(response.headers), response.read()
        finally:
            connection.close()

    def upgrade_status(self, *, origin=None, cookie=None, host=None, query=""):
        headers = {"Upgrade": "websocket", "Connection": "Upgrade", "Sec-WebSocket-Version": "13",
                   "Sec-WebSocket-Key": base64.b64encode(os.urandom(16)).decode()}
        if origin is not None:
            headers["Origin"] = origin
        if cookie is not None:
            headers["Cookie"] = cookie
        return self.request(WS_PATH + query, host=host, headers=headers)[0]

    def connect(self, query=""):
        ws = Client.connect(f"wss://127.0.0.1:{self.port}{WS_PATH}{query}", ssl_context=self.context,
                             headers={"Origin": self.reader_origin, "Cookie": self.cookie_header()})
        self.addCleanup(self.close, ws)
        return ws

    def hello(self, ws, ticket):
        ws.send(encode("hello", protocol_minor=0, client_kind="web", application_version="test",
                        build_id="test-build", instance=self.instance, ticket=ticket,
                        surfaces=[{"output": "web", "capabilities": ["content.navigate", "content.reload", "player.reload"],
                                   "applied_revision": 0}]))

    def test_production_route_rejects_web_without_cookie_exact_origin_or_reader_host_before_upgrade(self):
        cookie = self.cookie_header()
        for options, status in (({"origin": self.reader_origin}, 401),
                ({"origin": "", "cookie": cookie}, 403),
                ({"origin": "null", "cookie": cookie}, 403),
                ({"origin": self.admin_origin, "cookie": cookie}, 403),
                ({"origin": "https://evil.example.test", "cookie": cookie}, 403),
                ({"origin": self.reader_origin, "cookie": cookie, "host": f"localhost:{self.port}"}, 403),
                ({"origin": self.reader_origin, "cookie": "__Host-session=admin-session"}, 401),
                ({"origin": self.reader_origin, "query": "?ticket=" + self.ticket()}, 401)):
            with self.subTest(status=status, origin=options.get("origin"), host=options.get("host")):
                self.assertEqual(self.upgrade_status(**options), status)
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "offline")

    def test_origin_free_profile_cannot_consume_web_ticket_even_with_reader_cookie(self):
        ticket = self.ticket()
        ws = Client.connect(f"wss://127.0.0.1:{self.port}{WS_PATH}", ssl_context=self.context,
                             headers={"Cookie": self.cookie_header()})
        self.addCleanup(self.close, ws)
        self.hello(ws, ticket)
        self.assertEqual(self.hear(ws)["code"], "origin_refused")
        good = self.connect()
        self.hello(good, ticket)
        self.assertEqual(self.hear(good)["type"], "welcome")

    def test_production_route_with_reader_cookie_origin_and_hello_ticket_sends_welcome_snapshot(self):
        ticket = self.ticket()
        ws = self.connect()
        self.hello(ws, ticket)
        welcome, snapshot = self.hear(ws), self.hear(ws)
        self.assertEqual((welcome["type"], snapshot["type"]), ("welcome", "snapshot"))
        self.assertEqual(welcome["admin_origin"], self.admin_origin)
        self.assertEqual(welcome["surfaces"][0]["surface_id"], self.ident)
        self.assertEqual(snapshot["surfaces"][0]["content"], None)
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "online")

    def test_production_route_does_not_accept_a_query_ticket_as_hello_authentication(self):
        ws = self.connect("?ticket=" + self.ticket())
        self.hello(ws, "")
        self.assertEqual(self.hear(ws)["code"], "invalid_ticket")

    def test_production_https_sync_accepts_a_valid_batch_above_the_legacy_frame_limit(self):
        body = json.dumps({"instance": self.instance, "applied_revision": 0,
                           "messages": [{"protocol_version": 2, "type": "heartbeat", "optional": "x" * 1500}
                                        for _ in range(12)]})
        self.assertGreater(len(body), 16 * 1024)
        status, _, raw = self.request("/v2/reader/sync", method="POST", body=body,
            headers={"Origin": self.reader_origin, "Cookie": self.cookie_header(),
                     "Content-Type": "application/json", "X-CSRF-Token": self.credentials.payload["csrf_token"]})
        self.assertEqual(status, 200, raw)
        self.assertEqual(json.loads(raw)["snapshot"]["type"], "snapshot")

    def test_production_invalid_sync_does_not_slide_expiry_after_refresh_interval(self):
        original_expiry = self.service.authenticate(self.credentials.reader_cookie).expires_at
        self.clock.now += 61
        body = json.dumps({"instance": self.instance, "applied_revision": 0,
                           "messages": [{"protocol_version": 2, "type": "state_ack", "output": "web",
                                         "generation": 1, "revision": True, "status": "applied"}]})
        status, _, _ = self.request("/v2/reader/sync", method="POST", body=body,
            headers={"Origin": self.reader_origin, "Cookie": self.cookie_header(),
                     "Content-Type": "application/json", "X-CSRF-Token": self.credentials.payload["csrf_token"]})
        self.assertEqual(status, 400)
        self.assertEqual(self.service.authenticate(self.credentials.reader_cookie).expires_at, original_expiry)


if __name__ == "__main__":
    unittest.main()
