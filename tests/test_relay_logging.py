"""S32: capture every logger at the dedicated relay's real HTTP boundary."""

import logging
import re
import threading

from test_relay_http import RAW_TARGET_ENV, RelayHTTPCase


SECRET = "TRANSPORT_SECRET"
CLOSED_LINE = re.compile(r"(?:relay )?method=(?:GET|HEAD|POST|OTHER|INVALID) "
                         r"status=[0-9]{3} ms=[0-9]+\Z")


class Capture(logging.Handler):
    def __init__(self):
        super().__init__()
        self.records = []
        self.emitted = threading.Event()

    def emit(self, record):
        self.records.append(record)
        self.emitted.set()


class RelayLoggingTests(RelayHTTPCase):
    def setUp(self):
        super().setUp()
        self.capture = Capture()
        self.root_logger = logging.getLogger()
        previous_level = self.root_logger.level
        self.root_logger.setLevel(logging.DEBUG)
        self.root_logger.addHandler(self.capture)
        self.addCleanup(self.root_logger.setLevel, previous_level)
        self.addCleanup(self.root_logger.removeHandler, self.capture)

    def assert_closed_logs(self):
        self.assertTrue(self.capture.records, "No access/error log was exercised")
        formatter = logging.Formatter("%(message)s")
        for record in self.capture.records:
            rendered = formatter.format(record)
            self.assertNotIn(SECRET, rendered)
            self.assertIsNone(record.exc_info, "Raw traceback escaped the dedicated logger")
            self.assertIsNone(record.stack_info)
            self.assertRegex(record.getMessage(), CLOSED_LINE)

    def test_paths_queries_cookies_headers_and_session_body_never_enter_any_logger(self):
        bodies = []

        def app(environ, start_response):
            length = int(environ.get("CONTENT_LENGTH") or 0)
            bodies.append(environ["wsgi.input"].read(length) if length else b"")
            return self.ok(environ, start_response)

        server, _ = self.start(app)
        for path in (f"/?api_key={SECRET}", f"/?token={SECRET}", f"/hook/{SECRET}"):
            sock = self.connect(server)
            sock.sendall((f"GET {path} HTTP/1.1\r\nHost: label-{SECRET}.example\r\n"
                          f"Cookie: __Host-relay={SECRET}\r\nX-Private: {SECRET}\r\n\r\n").encode())
            self.assertIn(b"200 OK", self.read_all(sock))
        body = f"capability={SECRET}".encode()
        sock = self.connect(server)
        sock.sendall((f"POST /_relay/session HTTP/1.1\r\nHost: relay.example\r\n"
                      f"Content-Length: {len(body)}\r\n\r\n").encode() + body)
        self.assertIn(b"200 OK", self.read_all(sock))
        self.assertEqual(bodies[-1], body)
        self.assert_closed_logs()

    def test_malformed_request_and_raw_send_error_never_echo_the_rejected_values(self):
        server, _ = self.start(self.ok)
        for line in (f"GET /?api_key={SECRET} HTTP/1.1 junk",
                     f"{SECRET} /hook/{SECRET} HTTP/1.1",
                     f"GET / HTTP/{SECRET}"):
            sock = self.connect(server)
            sock.sendall((line + f"\r\nHost: private-{SECRET}.example\r\n\r\n").encode())
            reply = self.read_all(sock)
            self.assertNotIn(SECRET.encode(), reply)
            self.assertIn(b"Cache-Control: private, no-store", reply)
        self.assert_closed_logs()

    def test_unhandled_application_exception_has_no_path_or_traceback_in_logs(self):
        def app(environ, start_response):
            raise RuntimeError(SECRET + environ[RAW_TARGET_ENV])

        server, _ = self.start(app)
        sock = self.connect(server)
        sock.sendall((f"GET /hook/{SECRET}?token={SECRET} HTTP/1.1\r\n"
                      "Host: relay.example\r\n\r\n").encode())
        reply = self.read_all(sock)
        self.assertIn(b"500", reply)
        self.assertNotIn(SECRET.encode(), reply)
        self.assert_closed_logs()

    def test_iterator_exception_after_headers_does_not_append_a_second_error_response(self):
        ended = threading.Event()

        def app(environ, start_response):
            start_response("200 OK", [])

            def body():
                try:
                    yield b"visible-prefix"
                    raise RuntimeError(SECRET + environ[RAW_TARGET_ENV])
                finally:
                    ended.set()

            return body()

        server, _ = self.start(app)
        sock = self.connect(server)
        sock.sendall((f"GET /hook/{SECRET} HTTP/1.1\r\nHost: relay.example\r\n\r\n").encode())
        reply = self.read_all(sock)
        self.assertIn(b"visible-prefix", reply)
        self.assertEqual(reply.count(b"HTTP/1.1"), 1)
        self.assertNotIn(b"Internal Server Error", reply)
        self.assertNotIn(SECRET.encode(), reply)
        self.assertTrue(ended.wait(1))
        # The abort shuts the socket down, so the client reaches EOF before the
        # handler has emitted its access line: wait for that emission itself.
        self.assertTrue(self.capture.emitted.wait(2))
        self.assert_closed_logs()

    def test_wsgi_errors_discards_arbitrary_text_including_partial_writes(self):
        def app(environ, start_response):
            errors = environ["wsgi.errors"]
            errors.write(SECRET[:6])
            errors.write(SECRET[6:] + "\n")
            errors.writelines([SECRET, "\r\n", f"/hook/{SECRET}"])
            errors.flush()
            return self.ok(environ, start_response)

        server, _ = self.start(app)
        sock = self.connect(server)
        sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
        self.assertIn(b"200 OK", self.read_all(sock))
        self.assert_closed_logs()

    def test_server_log_handle_error_and_handler_log_discard_their_arguments(self):
        server, _ = self.start(self.ok)
        server.log("error", SECRET + " %s", SECRET)
        try:
            raise RuntimeError(SECRET)
        except RuntimeError:
            server.handle_error(None, (SECRET, 1234))
        handler = object.__new__(server.RequestHandlerClass)
        handler.command = SECRET
        handler.requestline = f"{SECRET} /hook/{SECRET} HTTP/1.1"
        handler.log("error", SECRET + " %s", SECRET)
        self.assert_closed_logs()

    def test_access_duration_includes_the_response_body_iteration(self):
        def app(environ, start_response):
            start_response("200 OK", [("Content-Length", "2")])

            def body():
                yield b"o"
                threading.Event().wait(.04)
                yield b"k"

            return body()

        server, _ = self.start(app)
        sock = self.connect(server)
        sock.sendall(b"GET / HTTP/1.1\r\nHost: relay.example\r\n\r\n")
        self.assertTrue(self.read_all(sock).endswith(b"ok"))
        self.assertTrue(self.capture.emitted.wait(1))
        self.assert_closed_logs()
        durations = [int(record.getMessage().rsplit("ms=", 1)[1]) for record in self.capture.records]
        self.assertGreaterEqual(max(durations), 30)
