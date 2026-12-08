"""An agent and a controller talking for real: enrolment, commands, revocation, reconnection."""

import socket
import ssl
import tempfile
import threading
import time
import unittest
from contextlib import nullcontext
from pathlib import Path
from unittest import mock

from simple_websocket import ConnectionClosed
from werkzeug.serving import make_server

from display_control.agent import AgentState, NullAdapter
from display_control import remote_link
from display_control.common import ensure_certificate, normalize_public_url
from display_control.remote import ProtocolError, encode
from display_control.remote_link import RemoteLink
from display_control.server import Controller, create_server_app
from support import start_controller, unverified_context, wait_until


class LinkCase(unittest.TestCase):
    def setUp(self):
        self.controller, _, self.port = start_controller(self)
        self.hub = self.controller.remote
        self.origin = self.controller.origin_workspace()
        self.url = f"https://127.0.0.1:{self.port}"
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.adapter = NullAdapter(["VGA-1"])
        self.state = AgentState(Path(temporary.name), self.adapter)
        self.state.remote_url = self.url

    def start_link(self, token=""):
        link = RemoteLink(self.state, self.url, token, ssl_context=unverified_context())
        thread = link.start()
        # LIFO: stop first, then wait for the thread, so it cannot write into the state directory
        # while it is being deleted.
        self.addCleanup(thread.join, 5)
        self.addCleanup(link.stop)
        return link

    def display(self):
        rows = self.controller.rows(self.origin)
        return rows[0] if rows else None

    def enrolled(self):
        return bool(self.display()) and self.state.displays["VGA-1"]["paired"]


class DualAddressTests(unittest.TestCase):
    def test_native_localhost_resolution_reaches_the_ipv4_only_controller(self):
        self.check_fallback("127.0.0.1", None)

    def test_ipv4_fallback_keeps_the_verified_tls_name_and_http_host(self):
        self.check_fallback("127.0.0.1", socket.AF_INET6)

    def test_ipv6_fallback_keeps_the_verified_tls_name_and_http_host(self):
        try:
            with socket.socket(socket.AF_INET6) as sock:
                sock.bind(("::1", 0))
        except OSError:
            self.skipTest("IPv6 loopback is unavailable")
        self.check_fallback("::1", socket.AF_INET)

    def check_fallback(self, listener_host, first_family):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        cert, key, fingerprint = ensure_certificate(root, "server", "localhost")
        controller = Controller(root, "https://localhost", fingerprint)
        app = create_server_app(controller, "test-password")
        hosts = []

        @app.before_request
        def record_host():
            from flask import request
            hosts.append(request.host)

        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(str(cert), str(key))
        server_names = []
        context.set_servername_callback(lambda sock, name, initial: server_names.append(name))
        server = make_server(listener_host, 0, app, threaded=True, ssl_context=context)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join, 2)
        self.addCleanup(server.shutdown)

        state = AgentState(root / "agent", NullAdapter(["VGA-1"]))
        state.remote_url = f"https://localhost:{server.server_port}"
        verified = ssl.create_default_context(cafile=str(cert))
        link = RemoteLink(state, state.remote_url, ssl_context=verified)
        addresses = [(socket.AF_INET6, socket.SOCK_STREAM, socket.IPPROTO_TCP, "",
                      ("::1", server.server_port, 0, 0)),
                     (socket.AF_INET, socket.SOCK_STREAM, socket.IPPROTO_TCP, "",
                      ("127.0.0.1", server.server_port))]
        addresses.sort(key=lambda address: address[0] != first_family)
        # Keep the refused address first even when libc prefers the listening family, while
        # using real TCP, verified TLS, WebSocket I/O and the unchanged v1 enrolment exchange.
        resolution = (mock.patch.object(socket, "getaddrinfo", return_value=addresses)
                      if first_family is not None else nullcontext())
        with resolution:
            link_thread = link.start()
            try:
                self.assertTrue(wait_until(lambda: state.pairing_code("VGA-1")[0] != ""))
                self.assertEqual(server_names, ["localhost"])
                self.assertEqual(len(hosts), 1)
                self.assertEqual(hosts[0], f"localhost:{server.server_port}")
                self.assertTrue(verified.check_hostname)
                self.assertEqual(verified.verify_mode, ssl.CERT_REQUIRED)
            finally:
                link.stop()
                link_thread.join(3)
        self.assertFalse(link_thread.is_alive())


class EnrolmentTests(LinkCase):
    def test_a_token_enrols_the_screen_and_it_obeys(self):
        self.start_link(self.hub.create_enrolment_token(self.origin))
        self.assertTrue(wait_until(self.enrolled))
        ident = self.display()["id"]
        self.assertTrue(wait_until(lambda: self.hub.online(ident)))
        # Paired/online can be observed before the agent thread reaches the adapter.
        success_url = self.state.displays["VGA-1"]["success_url"]
        self.assertTrue(wait_until(
            lambda: ("VGA-1", "navigate", success_url) in self.adapter.events))
        self.controller.command(self.origin, ident, "url", "https://example.org/")
        self.assertTrue(wait_until(
            lambda: ("VGA-1", "navigate", "https://example.org/") in self.adapter.events))
        self.assertTrue(wait_until(lambda: self.hub.applied(self.origin, ident) == 1))
        self.controller.command(self.origin, ident, "refresh")
        self.assertTrue(wait_until(lambda: ("VGA-1", "refresh", None) in self.adapter.events))
        self.controller.command(self.origin, ident, "power", "off")
        self.assertTrue(wait_until(lambda: ("VGA-1", "power", "off") in self.adapter.events))

    def test_the_code_on_the_screen_enrols_it_when_someone_types_it(self):
        self.start_link()
        self.assertTrue(wait_until(lambda: self.state.pairing_code("VGA-1")[0] != ""))
        code, _ = self.state.pairing_code("VGA-1")
        self.assertTrue(wait_until(lambda: ("VGA-1", "pairing", None) in self.adapter.events))
        self.hub.claim(self.origin, code)
        self.assertTrue(wait_until(self.enrolled))

    def test_a_refused_token_falls_back_to_the_code_and_is_not_sent_again(self):
        link = self.start_link("made-up-token")
        self.assertTrue(wait_until(lambda: self.state.pairing_code("VGA-1")[0] != ""))
        self.assertTrue(link._token_refused)
        self.assertEqual(self.controller.rows(self.origin), [])


class ReconnectionTests(LinkCase):
    def enrol(self):
        self.start_link(self.hub.create_enrolment_token(self.origin))
        self.assertTrue(wait_until(self.enrolled))
        return self.display()["id"]

    def test_a_dropped_connection_is_replaced_with_the_stored_token(self):
        ident = self.enrol()
        self.assertTrue(wait_until(lambda: self.hub.online(ident)))
        old = self.hub._links[ident]
        old.close()
        self.assertTrue(wait_until(lambda: self.hub._links.get(ident) not in (None, old)))
        self.assertEqual(len(self.controller.rows(self.origin)), 1)

    def test_a_change_made_while_offline_arrives_on_reconnection(self):
        ident = self.enrol()
        self.assertTrue(wait_until(lambda: self.hub.online(ident)))
        old = self.hub._links[ident]
        self.hub.disconnect(old)
        self.controller.command(self.origin, ident, "url", "https://later.example.org/")
        old.close()
        self.assertTrue(wait_until(
            lambda: ("VGA-1", "navigate", "https://later.example.org/") in self.adapter.events))

    def test_revoking_sends_the_screen_back_to_the_code(self):
        ident = self.enrol()
        self.assertTrue(wait_until(lambda: self.hub.online(ident)))
        self.controller.revoke(self.origin, ident)
        self.assertTrue(wait_until(lambda: not self.state.displays["VGA-1"]["paired"]))
        self.assertTrue(wait_until(lambda: self.state.pairing_code("VGA-1")[0] != ""))
        self.assertEqual(self.controller.rows(self.origin), [])


SUCCESS = "https://display.example.org/pairing/success/ticket"


class HostileFrameTests(unittest.TestCase):
    """What a compromised or buggy controller could send, fed straight to the message handler."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.adapter = NullAdapter(["VGA-1"])
        self.state = AgentState(Path(temporary.name), self.adapter)
        self.state.remote_url = "https://display.example.org"
        self.link = RemoteLink(self.state, "https://display.example.org")

    def handle(self, kind, **fields):
        return self.link._handle(None, {"type": kind, **fields})

    def enrolled(self, *screens):
        self.handle("enrolled", screens=list(screens))
        return self.state.displays["VGA-1"]["paired"]

    def screen(self, **changes):
        return {"output": "VGA-1", "screen_token": "t", "success_url": SUCCESS, **changes}

    def test_a_valid_enrolment_is_applied(self):
        self.assertTrue(self.enrolled(self.screen()))

    def test_a_malformed_screens_field_is_ignored(self):
        for screens in (5, True, "VGA-1", {"output": "VGA-1"}, [5], [None], [[]]):
            with self.subTest(screens=screens):
                self.handle("enrolled", screens=screens)
                self.assertFalse(self.state.displays["VGA-1"]["paired"])

    def test_a_success_url_must_be_an_https_pairing_page(self):
        for url in ("http://display.example.org/pairing/success/t",
                    "https://display.example.org/anything",
                    "https://display.example.org/",
                    "https://display.example.org/pairing/success/",
                    "https://display.example.org/pairing/success/a/b",
                    "https://display.example.org/pairing/success/t?next=x",
                    "https://display.example.org/pairing/success/t#x",
                    "https://display.example.org/pairing/success/<b>",
                    "javascript:alert(1)"):
            with self.subTest(url=url):
                self.assertFalse(self.enrolled(self.screen(success_url=url)))

    def test_the_success_page_is_reached_at_the_address_the_agent_was_given(self):
        # The controller may know itself under another name (LAN address, proxy): only its path
        # is trusted, the origin is always the agent's own DISPLAY_REMOTE_URL.
        for url in ("https://10.0.0.1:8780/pairing/success/ticket-1_x",
                    "https://display.example.org:443/pairing/success/ticket-1_x",
                    "https://elsewhere.example.org/pairing/success/ticket-1_x"):
            with self.subTest(url=url):
                self.assertTrue(self.enrolled(self.screen(success_url=url)))
                self.assertEqual(self.state.displays["VGA-1"]["success_url"],
                                 "https://display.example.org/pairing/success/ticket-1_x")
                self.state.forget_remote("VGA-1")

    def code(self, **changes):
        message = {"output": "VGA-1", "code": "ABCD2345", "expires_at": time.time() + 600}
        message.update(changes)
        self.handle("code", **message)
        return self.state.pairing_code("VGA-1")[0]

    def test_a_valid_code_is_shown(self):
        self.assertEqual(self.code(), "ABCD2345")
        self.assertIn(("VGA-1", "pairing", None), self.adapter.events)

    def test_a_malformed_code_is_ignored(self):
        for changes in ({"expires_at": 10 ** 401}, {"expires_at": float("inf")},
                        {"expires_at": float("nan")}, {"expires_at": True},
                        {"expires_at": -1}, {"expires_at": 0}, {"expires_at": 2 ** 40},
                        {"expires_at": "soon"}, {"code": "ABCD234"}, {"code": "ABCD23456"},
                        {"code": "ABCD234O"}, {"code": "abcd2345"}, {"code": "<b>xxxxx"},
                        {"output": "no\nwrap"}):
            with self.subTest(changes=changes):
                self.code(**changes)
                self.assertEqual(self.state.pairing_code("VGA-1"), ("", 0))
        self.assertEqual(self.adapter.events, [])

    def test_a_code_for_an_enrolled_screen_does_not_change_what_it_shows(self):
        self.enrolled(self.screen())
        self.adapter.events.clear()
        self.code()
        self.assertEqual(self.adapter.events, [])

    def test_the_link_survives_an_unexpected_error_without_logging_its_message(self):
        link = self.link
        outcomes = [TypeError("secret-token"), None]

        def session():
            outcome = outcomes.pop(0)
            if outcome:
                raise outcome
            link._stop.set()
            return False

        with mock.patch.object(link, "_session", side_effect=session), \
                self.assertLogs("display_control.remote", "WARNING") as logs:
            link.run_forever()
        self.assertEqual(outcomes, [])
        self.assertIn("TypeError", logs.output[0])
        self.assertNotIn("secret-token", "".join(logs.output))


class FakeClock:
    def __init__(self):
        self.now = 100.0

    def monotonic(self):
        return self.now


class ScriptedSocket:
    """A controller connection that plays `(seconds elapsed, frame or exception)` steps."""

    def __init__(self, clock, *steps):
        self.clock, self.steps = clock, list(steps)
        self.sock = mock.Mock()

    def send(self, data):
        pass

    def close(self):
        pass

    def receive(self, timeout=None):
        elapsed, outcome = self.steps.pop(0)
        self.clock.now += elapsed
        if isinstance(outcome, Exception):
            raise outcome
        return outcome


class BackoffTests(unittest.TestCase):
    """The delay before reconnecting goes back to 1 s only after a session worth keeping."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.state = AgentState(Path(temporary.name), NullAdapter(["VGA-1"]))
        self.link = RemoteLink(self.state, "https://display.example.org")
        self.clock = FakeClock()
        patcher = mock.patch.object(remote_link, "time", self.clock)
        patcher.start()
        self.addCleanup(patcher.stop)

    def session(self, *steps):
        ws = ScriptedSocket(self.clock, *steps)
        with mock.patch.object(remote_link.Client, "connect", return_value=ws):
            return self.link._session()

    WELCOME = encode("welcome", v=1, heartbeat_seconds=20)
    ACK = encode("heartbeat_ack")
    CLOSED = ConnectionClosed(1000, "replaced")

    def test_a_welcomed_session_that_lasted_a_heartbeat_period_is_worth_keeping(self):
        self.assertTrue(self.session((0, self.WELCOME), (25, self.CLOSED)))

    def test_a_welcomed_session_acknowledged_by_the_controller_is_worth_keeping(self):
        self.assertTrue(self.session((0, self.WELCOME), (2, self.ACK), (1, self.CLOSED)))

    def test_a_session_closed_right_after_the_welcome_is_not(self):
        self.assertFalse(self.session((0, self.WELCOME), (1, self.CLOSED)))

    def test_a_session_that_was_never_welcomed_is_not(self):
        self.assertFalse(self.session((30, self.CLOSED)))

    def test_a_hostile_frame_ends_the_session_with_an_error_not_a_reset(self):
        with self.assertRaises(ProtocolError):
            self.session((0, self.WELCOME), (30, "not json"))

    def test_the_delay_doubles_until_a_worthwhile_session_resets_it(self):
        waits = []
        self.link._stop = mock.Mock(is_set=lambda: len(waits) == 4, wait=waits.append)
        with mock.patch.object(self.link, "_session", side_effect=[False, False, True, False]), \
                mock.patch.object(remote_link.random, "uniform", return_value=1.0):
            self.link.run_forever()
        self.assertEqual(waits, [2.0, 4.0, 1.0, 2.0])


class NothingToServeTests(unittest.TestCase):
    def test_an_agent_with_no_remote_output_does_not_connect(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        state = AgentState(Path(temporary.name), NullAdapter([]))
        self.assertEqual(state.remote_outputs(), [])
        link = RemoteLink(state, "https://display.example.org")
        with mock.patch.object(remote_link, "NO_OUTPUT_WAIT_SECONDS", 0.05), \
                mock.patch.object(remote_link.Client, "connect") as connect:
            thread = link.start()
            time.sleep(0.4)
            link.stop()
            thread.join(3)
        connect.assert_not_called()
        self.assertFalse(thread.is_alive())


class StalledServer:
    """Accepts TCP connections and never answers; with `tls`, completes TLS but never upgrades."""

    def __init__(self, test, tls=False):
        self.connections = 0
        self._held = []
        self._context = None
        if tls:
            temporary = tempfile.TemporaryDirectory()
            test.addCleanup(temporary.cleanup)
            cert, key, _ = ensure_certificate(Path(temporary.name), "server", "127.0.0.1")
            self._context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            self._context.load_cert_chain(str(cert), str(key))
        self._listener = socket.socket()
        self._listener.bind(("127.0.0.1", 0))
        self._listener.listen()
        self.port = self._listener.getsockname()[1]
        thread = threading.Thread(target=self._accept, daemon=True)
        thread.start()
        test.addCleanup(thread.join, 2)
        test.addCleanup(self.close)

    def _accept(self):
        while True:
            try:
                sock, _ = self._listener.accept()
            except OSError:
                return
            self.connections += 1
            if self._context:
                try:
                    sock = self._context.wrap_socket(sock, server_side=True)
                except OSError:
                    continue
            self._held.append(sock)

    def close(self):
        self._listener.close()
        for sock in self._held:
            sock.close()


class TrackingContext:
    """Records the actual TLS sockets handed to the WebSocket client."""

    def __init__(self, context):
        self.context = context
        self.sockets = []

    def wrap_socket(self, sock, **kwargs):
        wrapped = self.context.wrap_socket(sock, **kwargs)
        self.sockets.append(wrapped)
        return wrapped


class HandshakeTimeoutTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.state = AgentState(Path(temporary.name), NullAdapter(["VGA-1"]))
        patcher = mock.patch.object(remote_link, "HANDSHAKE_TIMEOUT", 0.3)
        patcher.start()
        self.addCleanup(patcher.stop)

    def link_to(self, server):
        return RemoteLink(self.state, f"https://127.0.0.1:{server.port}",
                          ssl_context=unverified_context())

    def test_a_stalled_handshake_ends_with_an_os_error(self):
        for tls in (False, True):
            with self.subTest(tls=tls):
                server = StalledServer(self, tls=tls)
                context = TrackingContext(unverified_context())
                started = time.monotonic()
                with self.assertRaises(OSError):
                    RemoteLink(self.state, f"https://127.0.0.1:{server.port}",
                               ssl_context=context)._session()
                self.assertLess(time.monotonic() - started, 3)
                self.assertEqual(len(context.sockets), 1)
                self.assertEqual(context.sockets[0].fileno(), -1)

    def test_a_refused_certificate_closes_the_attempt_socket(self):
        server = StalledServer(self, tls=True)
        context = TrackingContext(ssl.create_default_context())
        link = RemoteLink(self.state, f"https://127.0.0.1:{server.port}",
                          ssl_context=context)
        with self.assertRaises(ssl.SSLCertVerificationError):
            link._session()
        self.assertEqual(len(context.sockets), 1)
        self.assertEqual(context.sockets[0].fileno(), -1)

    def test_one_failed_attempt_does_not_close_another_links_socket(self):
        server = StalledServer(self, tls=True)
        context = TrackingContext(unverified_context())
        link = RemoteLink(self.state, f"https://127.0.0.1:{server.port}",
                          ssl_context=context)
        failures = []
        with mock.patch.object(remote_link, "HANDSHAKE_TIMEOUT", 2.0):
            thread = threading.Thread(target=lambda: self._collect_failure(link, failures))
            thread.start()
            self.assertTrue(wait_until(lambda: len(context.sockets) == 1))
            self.assertGreaterEqual(context.sockets[0].fileno(), 0)
            refused = StalledServer(self, tls=True)
            refused_context = TrackingContext(ssl.create_default_context())
            refused_link = RemoteLink(self.state, f"https://127.0.0.1:{refused.port}",
                                      ssl_context=refused_context)
            with self.assertRaises(ssl.SSLCertVerificationError):
                refused_link._session()
            self.assertEqual(refused_context.sockets[0].fileno(), -1)
            self.assertGreaterEqual(context.sockets[0].fileno(), 0)
            thread.join(4)
        self.assertFalse(thread.is_alive())
        self.assertEqual(len(failures), 1)
        self.assertIsInstance(failures[0], TimeoutError)
        self.assertEqual(context.sockets[0].fileno(), -1)

    @staticmethod
    def _collect_failure(link, failures):
        try:
            link._session()
        except OSError as error:
            failures.append(error)

    def test_a_wrap_failure_closes_the_raw_socket(self):
        server = StalledServer(self)
        sockets = []
        error = RuntimeError("wrap refused")
        context = mock.Mock()

        def refuse(sock, **kwargs):
            sockets.append(sock)
            raise error

        context.wrap_socket.side_effect = refuse
        link = RemoteLink(self.state, f"https://127.0.0.1:{server.port}",
                          ssl_context=context)
        with self.assertRaises(RuntimeError) as raised:
            link._session()
        self.assertIs(raised.exception, error)
        self.assertEqual(len(sockets), 1)
        self.assertEqual(sockets[0].fileno(), -1)

    def test_failure_just_after_connect_closes_the_session_socket(self):
        raw, peer = socket.socketpair()
        self.addCleanup(peer.close)

        class ResetFailureSocket:
            def settimeout(self, timeout):
                raise RuntimeError("timeout reset failed")

            def close(self):
                raw.close()

        ws = mock.Mock(sock=ResetFailureSocket())
        ws.close.side_effect = raw.close
        link = RemoteLink(self.state, "https://127.0.0.1", ssl_context=unverified_context())
        with mock.patch.object(remote_link.Client, "connect", return_value=ws):
            with self.assertRaisesRegex(RuntimeError, "timeout reset failed"):
                link._session()
        self.assertEqual(raw.fileno(), -1)
        self.assertIsNone(link._ws)

    def test_close_failure_preserves_the_initial_error_and_closes_the_socket(self):
        raw = socket.socket()
        self.addCleanup(raw.close)

        class ResetFailureSocket:
            def settimeout(self, timeout):
                raise RuntimeError("timeout reset failed")

            def close(self):
                raw.close()

        ws = mock.Mock(sock=ResetFailureSocket())
        ws.close.side_effect = RuntimeError("close failed")
        link = RemoteLink(self.state, "https://127.0.0.1", ssl_context=unverified_context())
        with mock.patch.object(remote_link.Client, "connect", return_value=ws):
            with self.assertRaisesRegex(RuntimeError, "timeout reset failed"):
                link._session()
        self.assertEqual(raw.fileno(), -1)

    def test_the_link_retries_after_a_stalled_handshake_and_stops(self):
        for tls in (False, True):
            with self.subTest(tls=tls):
                server = StalledServer(self, tls=tls)
                link = self.link_to(server)
                thread = link.start()
                self.assertTrue(wait_until(lambda: server.connections >= 2, timeout=10))
                link.stop()
                thread.join(3)
                self.assertFalse(thread.is_alive())


class NormalSessionSocketTests(LinkCase):
    def test_stopping_a_connected_session_closes_its_tls_socket(self):
        context = TrackingContext(unverified_context())
        link = RemoteLink(self.state, self.url, ssl_context=context)
        thread = link.start()
        try:
            self.assertTrue(wait_until(lambda: link._ws is not None))
            self.assertEqual(len(context.sockets), 1)
            self.assertGreaterEqual(context.sockets[0].fileno(), 0)
        finally:
            link.stop()
            thread.join(5)
        self.assertFalse(thread.is_alive())
        self.assertEqual(context.sockets[0].fileno(), -1)


class UrlTests(unittest.TestCase):
    def test_remote_url_uses_the_same_rules_as_the_public_url(self):
        self.assertEqual(normalize_public_url("https://display.example.org/", "DISPLAY_REMOTE_URL"),
                         "https://display.example.org")
        with self.assertRaises(SystemExit) as raised:
            normalize_public_url("http://display.example.org", "DISPLAY_REMOTE_URL")
        self.assertIn("DISPLAY_REMOTE_URL", str(raised.exception))
        with self.assertRaises(SystemExit) as raised:
            normalize_public_url("http://display.example.org")
        self.assertIn("DISPLAY_PUBLIC_URL", str(raised.exception))


if __name__ == "__main__":
    unittest.main()
