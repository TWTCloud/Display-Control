"""Dedicated relay listener: original target, bounded I/O and stream cancellation."""

import socket
import ssl
import tempfile
import threading
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from display_control.common import ensure_certificate

try:
    import display_control.relay_http as relay_http
except ModuleNotFoundError as error:
    if error.name != "display_control.relay_http":
        raise
    relay_http = None

TRANSPORT_READY = (relay_http is not None and callable(getattr(relay_http, "make_relay_server", None))
                   and isinstance(getattr(relay_http, "RAW_TARGET_ENV", None), str)
                   and isinstance(getattr(relay_http, "TRANSPORT_ENV", None), str))
RAW_TARGET_ENV = relay_http.RAW_TARGET_ENV if TRANSPORT_READY else None
TRANSPORT_ENV = relay_http.TRANSPORT_ENV if TRANSPORT_READY else None


class RelayHTTPContractTests(unittest.TestCase):
    def test_dedicated_transport_module_and_factory_exist(self):
        self.assertIsNotNone(relay_http, "T6 transport missing: implement display_control.relay_http")
        self.assertTrue(callable(getattr(relay_http, "make_relay_server", None)),
                        "T6 transport requires make_relay_server(app,host,port,cert=None,key=None)")
        for name in ("RAW_TARGET_ENV", "TRANSPORT_ENV"):
            self.assertIsInstance(getattr(relay_http, name, None), str, name)
            self.assertTrue(getattr(relay_http, name, ""), name)
        self.assertEqual(relay_http.MAX_CONNECTIONS, 96)
        self.assertEqual(relay_http.READ_TIMEOUT, 5)
        self.assertEqual(relay_http.IDLE_TIMEOUT, 15)


class Stream:
    def __init__(self, deadline=None):
        self.deadline = deadline
        self.failed = self.done = False
        self.closed = threading.Event()
        self.closes = 0

    def observe(self):
        return SimpleNamespace(deadline=self.deadline, failed=self.failed, done=self.done)

    def close(self):
        self.closes += 1
        self.closed.set()


@unittest.skipUnless(TRANSPORT_READY, "T6 transport contract is asserted separately")
class RelayHTTPCase(unittest.TestCase):
    def start(self, app, *, tls=False):
        cert = key = None
        if tls:
            temporary = tempfile.TemporaryDirectory()
            self.addCleanup(temporary.cleanup)
            cert, key, _ = ensure_certificate(Path(temporary.name), "relay", "127.0.0.1")
        server = relay_http.make_relay_server(app, "127.0.0.1", 0, cert, key)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()

        def stop():
            server.shutdown()
            server.server_close()
            thread.join(2)
            self.assertFalse(thread.is_alive())
            self.assertFalse(server.watcher.is_alive())
            self.assertEqual(server.worker_count, 0)
            self.assertEqual(server.connection_count, 0)

        self.addCleanup(stop)
        return server, cert

    def connect(self, server, cert=None, *, receive_buffer=None):
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.addCleanup(sock.close)
        if receive_buffer:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, receive_buffer)
        sock.settimeout(2)
        sock.connect(("127.0.0.1", server.server_port))
        if cert is not None:
            sock = ssl.create_default_context(cafile=str(cert)).wrap_socket(sock,
                                                                           server_hostname="127.0.0.1")
        sock.settimeout(2)
        self.addCleanup(sock.close)
        return sock

    @staticmethod
    def read_all(sock):
        response = bytearray()
        while True:
            try:
                part = sock.recv(65536)
            except ConnectionResetError:
                break
            if not part:
                break
            response.extend(part)
        return bytes(response)

    @staticmethod
    def ok(environ, start_response):
        body = b"ok"
        start_response("200 OK", [("Content-Length", str(len(body)))])
        return [body]


class ListenerTests(RelayHTTPCase):
    def test_original_target_is_preserved_before_http_server_double_slash_normalization(self):
        seen = []

        def app(environ, start_response):
            seen.append((environ[RAW_TARGET_ENV], environ["HTTP_HOST"]))
            return self.ok(environ, start_response)

        server, _ = self.start(app)
        for target in (b"//private/path?token=SECRET", b"/%2fprivate/%252f?raw=a%2Fb",
                       b"https://foreign.invalid/private"):
            sock = self.connect(server)
            sock.sendall(b"GET " + target + b" HTTP/1.1\r\nHost: original.example\r\n\r\n")
            self.assertIn(b"200 OK", self.read_all(sock))
        self.assertEqual([item[0] for item in seen], [
            "//private/path?token=SECRET", "/%2fprivate/%252f?raw=a%2Fb",
            "https://foreign.invalid/private"])
        self.assertEqual({item[1] for item in seen}, {"original.example"})

    def test_raw_header_and_body_limits_are_enforced_without_invoking_the_application(self):
        calls = []

        def app(environ, start_response):
            calls.append(environ)
            return self.ok(environ, start_response)

        server, _ = self.start(app)
        requests = (
            (431, b"GET / HTTP/1.1\r\nHost: x\r\nX-Private: " + b"a" * 8192 + b"\r\n\r\n"),
            (431, b"GET / HTTP/1.1\r\nHost: x\r\n" + b"".join(
                f"X-{index}: b\r\n".encode("ascii") for index in range(40)) + b"\r\n"),
            (413, b"POST /_relay/session HTTP/1.1\r\nHost: x\r\nContent-Length: 65537\r\n\r\n"),
        )
        for index, (status, raw) in enumerate(requests):
            with self.subTest(index=index, expected_status=status):
                sock = self.connect(server)
                sock.sendall(raw)
                reply = self.read_all(sock)
                self.assertTrue(reply.startswith(f"HTTP/1.1 {status}".encode("ascii")), reply[:80])
                self.assertIn(b"Cache-Control: private, no-store", reply)
        self.assertEqual(calls, [])

    def test_http_10_is_rejected_before_an_application_without_content_length_is_called(self):
        calls = []

        def app(environ, start_response):
            calls.append(environ)
            start_response("200 OK", [])
            return [b"would require chunk framing"]

        server, _ = self.start(app)
        sock = self.connect(server)
        sock.sendall(b"GET / HTTP/1.0\r\nHost: relay.example\r\n\r\n")
        reply = self.read_all(sock)
        self.assertTrue(reply.startswith(b"HTTP/1.1 400"), reply[:80])
        self.assertIn(b"Cache-Control: private, no-store", reply)
        self.assertNotIn(b"Transfer-Encoding:", reply)
        self.assertEqual(calls, [])

    def test_ambiguous_or_malformed_raw_headers_are_rejected_before_wsgi_combines_them(self):
        calls = []

        def app(environ, start_response):
            calls.append(environ)
            return self.ok(environ, start_response)

        server, _ = self.start(app)
        invalid_headers = (
            b"Cookie: first=a\r\ncOoKiE: second=b\r\n",
            b"Origin: https://one.example\r\norigin: https://two.example\r\n",
            b"Connection: keep-alive\r\nCONNECTION: close\r\n",
            b"Content-Length: 0\r\ncontent-length: 0\r\n",
            b"Content-Type: text/plain\r\ncontent-type: text/plain\r\n",
            b"X-Value: first\r\n second-line\r\n",
            b"X-Value: first\r\n\tsecond-line\r\n",
            b"X-Value: non-ascii-\xff\r\n",
            b"X-Value: zero-\x00-byte\r\n",
            b"X-Value: delete-\x7f-byte\r\n",
            b"Bad Name: value\r\n",
        )
        for headers in invalid_headers:
            with self.subTest(headers=headers):
                sock = self.connect(server)
                sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n" + headers + b"\r\n")
                reply = self.read_all(sock)
                self.assertTrue(reply.startswith(b"HTTP/1.1 400"), reply[:80])
                self.assertIn(b"Cache-Control: private, no-store", reply)
                self.assertIn(b"X-Content-Type-Options: nosniff", reply)
                self.assertIn(b"Referrer-Policy: no-referrer", reply)
                self.assertIn(b"Strict-Transport-Security:", reply)
        self.assertEqual(calls, [])

    def test_slow_headers_have_an_absolute_budget_and_free_the_worker(self):
        with patch.object(relay_http, "READ_TIMEOUT", .15), \
                patch.object(relay_http, "WATCH_INTERVAL", .01):
            server, _ = self.start(self.ok)
            sock = self.connect(server)
            sock.sendall(b"GET / HTTP/1.1\r\nHost: ")
            stopped = threading.Event()

            def drip_headers():
                while not stopped.wait(.03):
                    try:
                        sock.sendall(b"x")
                    except OSError:
                        return

            dripper = threading.Thread(target=drip_headers, daemon=True)
            dripper.start()
            started = time.monotonic()
            try:
                self.assertEqual(self.read_all(sock), b"")
                self.assertLess(time.monotonic() - started, .6)
            finally:
                stopped.set()
                dripper.join(1)
                self.assertFalse(dripper.is_alive())

    def test_tls_handshake_does_not_block_accepting_another_client(self):
        with patch.object(relay_http, "READ_TIMEOUT", .2):
            server, cert = self.start(self.ok, tls=True)
            stalled = self.connect(server)
            sock = self.connect(server, cert)
            sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
            self.assertIn(b"200 OK", self.read_all(sock))
            self.assertEqual(self.read_all(stalled), b"")

    def test_connection_capacity_counts_readers_and_refuses_an_extra_worker(self):
        with patch.object(relay_http, "MAX_CONNECTIONS", 2):
            server, _ = self.start(self.ok)
            first, second = self.connect(server), self.connect(server)
            deadline = time.monotonic() + 1
            while server.connection_count != 2 and time.monotonic() < deadline:
                threading.Event().wait(.005)
            third = self.connect(server)
            self.assertEqual(self.read_all(third), b"")
            self.assertEqual(server.worker_count, 2)
            first.close()
            second.close()

    def test_listener_can_be_closed_without_starting_serve_forever(self):
        server = relay_http.make_relay_server(self.ok, "127.0.0.1", 0)
        started = time.monotonic()
        server.server_close()
        server.server_close()
        self.assertLess(time.monotonic() - started, 1)
        self.assertFalse(server.watcher.is_alive())
        self.assertEqual(server.connection_count, 0)


class StreamWatchTests(RelayHTTPCase):
    def test_failed_stream_before_writing_can_still_return_an_http_error(self):
        stream = Stream()
        stream.failed = True

        def app(environ, start_response):
            transport = environ[TRANSPORT_ENV]
            transport.bind(stream)
            # Failure is already observable before a response is chosen. It
            # must not pre-empt the frontend's ordinary 502 response.
            self.assertFalse(stream.closed.wait(.06))
            start_response("502 Bad Gateway", [("Content-Length", "11")])
            return [b"unavailable"]

        with patch.object(relay_http, "WATCH_INTERVAL", .01):
            server, _ = self.start(app)
            sock = self.connect(server)
            sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
            self.assertTrue(self.read_all(sock).endswith(b"unavailable"))

    def test_admission_without_active_deadline_can_outlive_the_initial_read_budget(self):
        stream = Stream()

        def app(environ, start_response):
            environ[TRANSPORT_ENV].bind(stream)
            self.assertFalse(stream.closed.wait(.18))
            return self.ok(environ, start_response)

        with patch.object(relay_http, "READ_TIMEOUT", .08), \
                patch.object(relay_http, "WATCH_INTERVAL", .01):
            server, _ = self.start(app)
            sock = self.connect(server)
            sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
            self.assertTrue(self.read_all(sock).endswith(b"ok"))

    def test_failed_stream_in_writing_phase_interrupts_the_real_socket_and_closes_stream(self):
        stream = Stream()
        emitted = threading.Event()

        def app(environ, start_response):
            transport = environ[TRANSPORT_ENV]
            transport.bind(stream)
            transport.writing()
            writer = start_response("200 OK", [])
            writer(b"first")
            emitted.set()
            stream.closed.wait(1)
            return []

        with patch.object(relay_http, "WATCH_INTERVAL", .01):
            server, _ = self.start(app)
            sock = self.connect(server)
            sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
            self.assertTrue(emitted.wait(1))
            stream.failed = True
            self.assertTrue(stream.closed.wait(.5))
            self.read_all(sock)
            self.assertEqual(stream.closes, 1)

    def test_empty_flushes_do_not_reset_idle_and_unbind_does_not_stop_monitoring(self):
        stream = Stream()
        returned = threading.Event()

        def app(environ, start_response):
            transport = environ[TRANSPORT_ENV]
            transport.bind(stream)
            transport.writing()
            writer = start_response("200 OK", [])
            writer(b"first")
            transport.unbind()
            while not stream.closed.wait(.01):
                writer(b"")
            returned.set()
            return []

        with patch.object(relay_http, "IDLE_TIMEOUT", .12), \
                patch.object(relay_http, "WATCH_INTERVAL", .01):
            server, _ = self.start(app)
            sock = self.connect(server)
            sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
            self.assertTrue(returned.wait(.5))
            self.read_all(sock)

    def test_active_total_deadline_interrupts_a_stream_already_in_the_writing_phase(self):
        stream = Stream()
        emitted = threading.Event()

        def app(environ, start_response):
            transport = environ[TRANSPORT_ENV]
            transport.bind(stream)
            stream.deadline = time.monotonic() + .15
            transport.writing()
            writer = start_response("200 OK", [])
            writer(b"first")
            emitted.set()
            stream.closed.wait(1)
            return []

        with patch.object(relay_http, "WATCH_INTERVAL", .01):
            server, _ = self.start(app)
            sock = self.connect(server)
            sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
            self.assertTrue(emitted.wait(1))
            self.assertTrue(stream.closed.wait(.5))
            self.assertIn(b"first", self.read_all(sock))

    def test_expired_stream_deadline_before_headers_allows_the_frontend_error_response(self):
        for status in (502, 503):
            with self.subTest(status=status):
                stream = Stream()
                closed_before_response = []

                def app(environ, start_response):
                    environ[TRANSPORT_ENV].bind(stream)
                    stream.deadline = time.monotonic() - 1
                    # Let the watchdog observe the expired broker deadline.
                    # Until writing starts, wait_head/front owns the HTTP error.
                    stream.closed.wait(.06)
                    closed_before_response.append(stream.closed.is_set())
                    start_response(f"{status} Unavailable", [("Content-Length", "11")])
                    return [b"unavailable"]

                with patch.object(relay_http, "WATCH_INTERVAL", .01):
                    server, _ = self.start(app)
                    sock = self.connect(server)
                    sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
                    reply = self.read_all(sock)
                self.assertTrue(reply.startswith(f"HTTP/1.1 {status}".encode("ascii")), reply[:80])
                self.assertTrue(reply.endswith(b"unavailable"), reply[-80:])
                self.assertEqual(closed_before_response, [False])

    def test_shutdown_aborts_bound_stream_and_joins_every_worker(self):
        stream = Stream()
        entered = threading.Event()

        def app(environ, start_response):
            environ[TRANSPORT_ENV].bind(stream)
            entered.set()
            stream.closed.wait(2)
            return self.ok(environ, start_response)

        server, _ = self.start(app)
        sock = self.connect(server)
        sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
        self.assertTrue(entered.wait(1))
        server.shutdown()
        server.server_close()
        self.assertTrue(stream.closed.is_set())
        self.assertEqual(server.worker_count, 0)
        self.assertFalse(server.watcher.is_alive())

    def test_successful_nonempty_writes_reset_idle_until_the_handler_completes(self):
        stream = Stream()

        def app(environ, start_response):
            transport = environ[TRANSPORT_ENV]
            transport.bind(stream)
            transport.writing()
            writer = start_response("200 OK", [("Content-Length", "32")])
            for _ in range(8):
                writer(b"tick")
                if stream.closed.wait(.03):
                    break
            return []

        with patch.object(relay_http, "IDLE_TIMEOUT", .1), \
                patch.object(relay_http, "WATCH_INTERVAL", .01):
            server, _ = self.start(app)
            sock = self.connect(server)
            sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
            self.assertTrue(self.read_all(sock).endswith(b"tick" * 8))

    def test_nonreading_client_is_interrupted_while_a_real_write_is_blocked(self):
        stream = Stream()
        generator_closed = threading.Event()

        def app(environ, start_response):
            environ["werkzeug.socket"].setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 1024)
            transport = environ[TRANSPORT_ENV]
            transport.bind(stream)
            transport.writing()
            start_response("200 OK", [])

            def body():
                try:
                    while not stream.closed.is_set():
                        yield b"x" * 8192
                finally:
                    generator_closed.set()

            return body()

        with patch.object(relay_http, "IDLE_TIMEOUT", .15), \
                patch.object(relay_http, "WATCH_INTERVAL", .01):
            server, _ = self.start(app)
            sock = self.connect(server, receive_buffer=1024)
            sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
            self.assertTrue(stream.closed.wait(1), "watchdog did not interrupt the actual socket")
            self.assertTrue(generator_closed.wait(1), "WSGI generator remained blocked after shutdown")
            self.read_all(sock)

    def test_transport_methods_are_idempotent_and_stream_close_runs_outside_its_lock(self):
        stream = Stream()
        closed_outside_lock = threading.Event()
        callback_threads = []

        def app(environ, start_response):
            transport = environ[TRANSPORT_ENV]

            def close_stream():
                def unbind_from_another_thread():
                    # bind necessarily checks shared transport state; unbind
                    # may legitimately retain the same stream without a lock.
                    transport.bind(stream)
                    transport.unbind()
                    closed_outside_lock.set()

                callback = threading.Thread(target=unbind_from_another_thread, daemon=True)
                callback_threads.append(callback)
                callback.start()
                closed_outside_lock.wait(.5)
                Stream.close(stream)

            stream.close = close_stream
            transport.bind(stream)
            transport.bind(stream)
            transport.writing()
            transport.writing()
            start_response("200 OK", [])
            transport.abort()
            transport.abort()
            transport.unbind()
            return []

        server, _ = self.start(app)
        sock = self.connect(server)
        sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
        self.read_all(sock)
        # EOF follows SHUT_RDWR, before the close callback necessarily returns.
        self.assertTrue(stream.closed.wait(1))
        for callback in callback_threads:
            callback.join(1)
            self.assertFalse(callback.is_alive())
        self.assertTrue(closed_outside_lock.is_set())
        self.assertEqual(stream.closes, 1)


if __name__ == "__main__":
    unittest.main()
