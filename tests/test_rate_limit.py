"""Attempt limits on login and pairing, across real local HTTPS sockets."""

import re
import tempfile
import threading
import unittest
from pathlib import Path

from werkzeug.serving import make_server

from display_control.agent import AgentState, NullAdapter, create_agent_app
from display_control.common import ensure_certificate
from display_control.security import AttemptLimiter, parse_trusted_proxies
from display_control.server import Controller, create_server_app
from support import Clock, free_port, https_request

PASSWORD = "test-password"
HEADER = "CF-Connecting-IP"
# Spaces login attempts so the per-account delay (32 s at most here) has elapsed,
# while ten attempts stay inside the ten-minute per-IP window.
STEP = 50


class RateLimitIntegration(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.adapter = NullAdapter(["VGA-1"])
        self.agent = AgentState(self.root / "agent", self.adapter)
        cert, key, self.agent_fp = ensure_certificate(self.root / "agent", "agent", "127.0.0.1")
        self.agent_url = f"https://127.0.0.1:{free_port()}"
        self.agent.agent_url = self.agent_url
        self.agent.agent_fingerprint = self.agent_fp
        self.servers = []
        self._serve(create_agent_app(self.agent), int(self.agent_url.rsplit(":", 1)[1]),
                    cert, key)
        self.server_cert, self.server_key, server_fp = ensure_certificate(
            self.root / "server", "server", "127.0.0.1")
        self.controller = Controller(self.root / "server", "https://127.0.0.1:8780", server_fp)
        self.clock = Clock()

    def tearDown(self):
        for server, thread in self.servers:
            server.shutdown()
            thread.join(timeout=2)
        self.temporary.cleanup()

    def _serve(self, app, port, cert, key):
        server = make_server("127.0.0.1", port, app, threaded=True,
                             ssl_context=(str(cert), str(key)))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.servers.append((server, thread))

    def start_controller(self, trusted_proxies=""):
        self.port = free_port()
        app = create_server_app(self.controller, PASSWORD,
                                trusted_proxies=parse_trusted_proxies(trusted_proxies),
                                limiter=AttemptLimiter(clock=self.clock))
        self._serve(app, self.port, self.server_cert, self.server_key)

    def request(self, method, path, form=None, headers=None, cookie=""):
        headers = dict(headers or {})
        if cookie:
            headers["Cookie"] = cookie
        return https_request(self.port, method, path, form, headers)

    def post_login(self, password, headers=None):
        _, response_headers, page = self.request("GET", "/login")
        cookie = response_headers["Set-Cookie"].split(";", 1)[0]
        csrf = re.search(r'name=csrf value="([^"]+)"', page).group(1)
        return self.request("POST", "/login", {"csrf": csrf, "password": password}, headers,
                            cookie)

    def login(self, password, headers=None):
        result = self.post_login(password, headers)
        self.clock.now += STEP
        return result

    def test_ten_wrong_passwords_then_429_even_with_the_right_one(self):
        self.start_controller()
        for _ in range(10):
            self.assertEqual(self.login("wrong")[0], 401)
        status, headers, body = self.login(PASSWORD)
        self.assertEqual(status, 429)
        self.assertEqual(headers["Retry-After"], str(600 - 10 * STEP))
        self.assertIn("Trop de tentatives", body)
        self.assertNotIn("admin", body)

    def test_forged_client_ip_from_an_undeclared_peer_does_not_bypass_the_limit(self):
        self.start_controller()
        for index in range(10):
            self.assertEqual(self.login("wrong", {HEADER: f"203.0.113.{index}"})[0], 401)
        self.assertEqual(self.login("wrong", {HEADER: "198.51.100.77"})[0], 429)

    def test_client_ip_header_from_a_declared_proxy_separates_the_counters(self):
        self.start_controller(trusted_proxies="127.0.0.1/32")
        for _ in range(10):
            self.assertEqual(self.login("wrong", {HEADER: "203.0.113.1"})[0], 401)
        self.assertEqual(self.login(PASSWORD, {HEADER: "203.0.113.1"})[0], 429)
        self.assertEqual(self.login(PASSWORD, {HEADER: "203.0.113.2"})[0], 302)

    def test_failures_from_other_addresses_do_not_lock_the_owner_out(self):
        self.start_controller(trusted_proxies="127.0.0.1/32")
        for index in range(3):
            for _ in range(5):
                self.assertEqual(self.post_login("wrong", {HEADER: f"203.0.113.{index}"})[0],
                                 401)
        status, headers, _ = self.post_login(PASSWORD, {HEADER: "203.0.113.0"})
        self.assertEqual(status, 429)
        self.assertEqual(headers["Retry-After"], "1")
        self.assertEqual(self.post_login(PASSWORD, {HEADER: "198.51.100.1"})[0], 302)

    def test_correct_login_before_the_threshold_still_works(self):
        self.start_controller()
        for _ in range(4):
            self.assertEqual(self.post_login("wrong")[0], 401)
        self.assertEqual(self.post_login(PASSWORD)[0], 302)
        for _ in range(4):
            self.assertEqual(self.post_login("wrong")[0], 401)
        self.assertEqual(self.post_login(PASSWORD)[0], 302)

    def test_repeated_wrong_pairing_codes_are_blocked(self):
        self.start_controller()
        self.agent.pairing_code("VGA-1")
        status, headers, _ = self.post_login(PASSWORD)
        self.assertEqual(status, 302)
        _, headers, page = self.request("GET", "/", cookie=headers["Set-Cookie"].split(";", 1)[0])
        cookie = headers["Set-Cookie"].split(";", 1)[0]
        csrf = re.search(r'name=csrf value="([^"]+)"', page).group(1)
        form = {"csrf": csrf, "agent_url": self.agent_url, "agent_fingerprint": self.agent_fp,
                "display_id": "VGA-1", "code": "000000"}
        statuses = [self.request("POST", "/pair", form, cookie=cookie)[0] for _ in range(10)]
        self.assertEqual(statuses, [403] * 5 + [429] * 5)
        status, headers, body = self.request("POST", "/pair", form, cookie=cookie)
        self.assertEqual(status, 429)
        self.assertEqual(headers["Retry-After"], "600")
        self.assertIn("Trop de tentatives", body)
        self.assertEqual(self.controller.rows(self.controller.origin_workspace()), [])


if __name__ == "__main__":
    unittest.main()
