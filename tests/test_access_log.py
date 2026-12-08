"""The access log of every HTTP server hides one-time codes and tickets (lot 2 spec, 5.3)."""

import http.client
import socket
import tempfile
import unittest
from pathlib import Path

from flask import Flask

from display_control.__main__ import serve
from display_control.common import ensure_certificate
from display_control.server import Controller, create_server_app
from support import free_port, unverified_context

SECRET = "SECRETVALUE"

# (target, fragments that must stay readable in the log)
HIDDEN_TARGETS = {
    "confirmation": ("/join?t=" + SECRET, ["/join?t=***"]),
    "recovery": ("/recover/confirm?token=" + SECRET, ["token=***"]),
    "ticket query": ("/v2/readers/ws?ticket=" + SECRET, ["ticket=***"]),
    "claim": ("/?claim=" + SECRET, ["GET /?claim=***"]),
    "pairing": ("/?pair=" + SECRET + "&agent_url=https://10.0.0.2:8781&display_id=HDMI-1",
                ["pair=***", "agent_url=https://10.0.0.2:8781", "display_id=HDMI-1"]),
    "repeated": ("/?claim=" + SECRET + "&x=1&claim=" + SECRET + "2", ["x=1"]),
    "case": ("/?CLAIM=" + SECRET + "&Pair=" + SECRET, ["CLAIM=***", "Pair=***"]),
    "encoded name": ("/?cl%61im=" + SECRET + "&p%61ir=" + SECRET, ["claim=***", "pair=***"]),
    "encoded value": ("/?claim=SECR%45TVALUE&x=1", ["x=1"]),
    "no value": ("/?claim&pair=&x=1", ["x=1"]),
    "malformed": ("/?claim=" + SECRET + "&&=&%ZZ=1&pair=SEC%ZZRET&x=1",
                  ["x=1", "%ZZ=1"]),
    "query fragment": ("/?x=1#claim=" + SECRET, ["x=1"]),
    "bare fragment": ("/#pair=" + SECRET, ["GET /"]),
    "ticket": ("/pairing/success/" + SECRET, ["GET /pairing/success/***"]),
    "encoded ticket": ("/pairing%2Fsuccess/" + SECRET, ["GET /pairing%2Fsuccess/***"]),
}


def request(port: int, target: str, tls: bool = False):
    if tls:
        connection = http.client.HTTPSConnection("127.0.0.1", port, timeout=10,
                                                 context=unverified_context())
    else:
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        connection.request("GET", target)
        response = connection.getresponse()
        response.read()
        return response
    finally:
        connection.close()


class AccessLogRedactionTest(unittest.TestCase):
    def setUp(self):
        app = Flask("access-log-test")

        @app.get("/")
        def index():
            return "ok"

        @app.get("/pairing/success/<ticket>")
        def success(ticket):
            return "ok"

        self.port = free_port()
        self.server = serve(app, "127.0.0.1", self.port)
        self.addCleanup(self.server.shutdown)

    def logged(self, action) -> str:
        with self.assertLogs("werkzeug", "INFO") as captured:
            action()
        return "\n".join(captured.output)

    def test_sensitive_values_never_reach_the_log(self):
        for name, (target, readable) in HIDDEN_TARGETS.items():
            with self.subTest(name):
                log = self.logged(lambda: request(self.port, target))
                self.assertNotIn(SECRET, log)
                self.assertNotIn("SECR%45TVALUE", log)
                self.assertNotIn("SEC%ZZRET", log)
                for fragment in readable:
                    self.assertIn(fragment, log)

    def test_unparsable_request_line_is_masked_too(self):
        def send_raw():
            with socket.create_connection(("127.0.0.1", self.port), timeout=10) as raw:
                raw.sendall(f"GET /?cl%61im={SECRET} HTTP/1.1 junk\r\n\r\n".encode())
                raw.recv(4096)

        log = self.logged(send_raw)
        self.assertNotIn(SECRET, log)
        self.assertIn("cl%61im=***", log)
        self.assertIn("400", log)

    def test_plain_requests_are_logged_untouched(self):
        log = self.logged(lambda: request(self.port, "/?display=HDMI-1&manual=1"))
        self.assertIn('GET /?display=HDMI-1&manual=1 HTTP/1.1', log)
        self.assertIn(" 200 ", log)


class ControllerPrefillTest(unittest.TestCase):
    def test_prefill_still_works_while_the_log_hides_the_code(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        cert, key, fingerprint = ensure_certificate(root, "server", "127.0.0.1")
        port = free_port()
        controller = Controller(root, f"https://127.0.0.1:{port}", fingerprint)
        server = serve(create_server_app(controller, "test-password"), "127.0.0.1", port, cert, key)
        self.addCleanup(server.shutdown)

        with self.assertLogs("werkzeug", "INFO") as captured:
            response = request(port, "/?claim=ABCD-EFGH", tls=True)

        self.assertEqual(response.status, 303)
        self.assertEqual(response.headers["Location"], "/")
        self.assertIn("session=", response.headers["Set-Cookie"])
        log = "\n".join(captured.output)
        self.assertNotIn("ABCD", log)
        self.assertIn("claim=***", log)


if __name__ == "__main__":
    unittest.main()
