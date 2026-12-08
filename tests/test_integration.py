"""Exercise pairing and commands across real local HTTPS sockets."""

import html
import re
import uuid
import tempfile
import threading
import unittest
from pathlib import Path
from urllib.parse import parse_qs, urlsplit
from unittest.mock import patch

import segno

from werkzeug.serving import make_server

from display_control import RELEASE_LABEL
from display_control.agent import AgentState, NullAdapter, create_agent_app
from display_control.common import DisplayError, ensure_certificate
from display_control.server import Controller, create_server_app
from display_control.discovery import DiscoveredDisplay
from support import free_port, https_request


def login(client, password):
    page = client.get("/login").get_data(as_text=True)
    csrf = re.search(r'name=csrf value="([^"]+)"', page).group(1)
    return client.post("/login", data={"csrf": csrf, "password": password})


class DisplayIntegration(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        root = Path(self.temporary.name)
        self.adapter = NullAdapter(["VGA-1"])
        self.agent = AgentState(root / "agent", self.adapter)
        self.agent_cert, self.agent_key, self.agent_fp = ensure_certificate(
            root / "agent", "agent", "127.0.0.1")
        self.agent_port = free_port()
        self.agent_url = f"https://127.0.0.1:{self.agent_port}"
        self.agent_server = make_server("127.0.0.1", self.agent_port,
                                        create_agent_app(self.agent), threaded=True,
                                        ssl_context=(str(self.agent_cert), str(self.agent_key)))
        self.agent_thread = threading.Thread(target=self.agent_server.serve_forever, daemon=True)
        self.agent_thread.start()
        self.server_cert, self.server_key, self.server_fp = ensure_certificate(
            root / "server", "server", "127.0.0.1")
        self.server_port = free_port()
        self.controller = Controller(root / "server",
                                     f"https://127.0.0.1:{self.server_port}",
                                     self.server_fp)
        self.origin = self.controller.origin_workspace()
        self.server_app = create_server_app(self.controller, "test-password")
        self.server = make_server("127.0.0.1", self.server_port, self.server_app,
                                  threaded=True,
                                  ssl_context=(str(self.server_cert), str(self.server_key)))
        self.server_thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.server_thread.start()
        self.agent.agent_url = self.agent_url
        self.agent.agent_fingerprint = self.agent_fp
        self.agent.controller_url = self.controller.public_url
        self.cookie = ""

    def tearDown(self):
        self.server.shutdown()
        self.agent_server.shutdown()
        self.server_thread.join(timeout=2)
        self.agent_thread.join(timeout=2)
        self.temporary.cleanup()

    def https(self, method, path, form=None):
        status, headers, body = https_request(
            self.server_port, method, path, form,
            {"Cookie": self.cookie} if self.cookie else {})
        set_cookie = headers.get("Set-Cookie", "")
        if set_cookie:
            self.assertTrue(set_cookie.startswith("__Host-session="))
            self.cookie = set_cookie.split(";", 1)[0]
        return status, headers, body

    def pair(self):
        code, _ = self.agent.pairing_code("VGA-1")
        return self.controller.pair(self.origin, self.agent_url, self.agent_fp, "VGA-1",
                                    code, "Principal VGA")

    def test_qr_scan_prefills_pairing_after_login(self):
        code, _ = self.agent.pairing_code("VGA-1")
        with patch("display_control.agent.segno.make_qr", wraps=segno.make_qr) as make_qr:
            screen = self.agent.pairing_html("VGA-1", self.agent_url)
        scan_url = make_qr.call_args.args[0]
        self.assertEqual(parse_qs(urlsplit(scan_url).query),
                         {"pair": [code], "display": ["VGA-1"]})
        self.assertIn(self.agent_url, scan_url)
        self.assertIn('src="data:image/png;base64,', screen)
        self.assertIn(RELEASE_LABEL, screen)

        with create_agent_app(self.agent).test_client() as agent_client:
            landing = agent_client.get(urlsplit(scan_url).path + "?" + urlsplit(scan_url).query)
            self.assertEqual(landing.status_code, 200)
            self.assertEqual(landing.headers["Cache-Control"], "no-store")
            self.assertIn(RELEASE_LABEL, landing.get_data(as_text=True))
            match = re.search(r'href="([^"]+)"', landing.get_data(as_text=True))
            self.assertIsNotNone(match)
            controller_link = html.unescape(match.group(1))
            self.assertEqual(urlsplit(controller_link).netloc,
                             urlsplit(self.controller.public_url).netloc)

            self.agent._codes["VGA-1"]["expires_at"] = 0
            self.assertEqual(agent_client.get(urlsplit(scan_url).path + "?" +
                                              urlsplit(scan_url).query).status_code, 410)

        with self.server_app.test_client() as browser:
            self.assertEqual(browser.get(urlsplit(controller_link).path + "?" +
                                         urlsplit(controller_link).query).status_code, 303)
            self.assertEqual(login(browser, "test-password").status_code, 302)
            form = browser.get("/").get_data(as_text=True)
            self.assertIn(f'name=code value=\'{code}\'', form)
            self.assertIn(f'name=agent_fingerprint value=\'{self.agent_fp}\'', form)
            self.assertIn("name=display_id value='VGA-1'", form)
            self.assertIn(RELEASE_LABEL, form)

    def test_public_qr_scan_prefills_pairing_after_login(self):
        self.agent.public_url = "https://display.example.test"
        code, _ = self.agent.pairing_code("VGA-1")
        with patch("display_control.agent.segno.make_qr", wraps=segno.make_qr) as make_qr:
            self.agent.pairing_html("VGA-1", self.agent_url)
        scan_url = urlsplit(make_qr.call_args.args[0])
        self.assertEqual(f"{scan_url.scheme}://{scan_url.netloc}", "https://display.example.test")

        # Real HTTPS socket and a one-cookie jar: the session set on the 303 must come back.
        status, headers, _ = self.https("GET", scan_url.path + "?" + scan_url.query)
        self.assertEqual((status, headers["Location"]), (303, "/"))
        self.assertIn("Secure", headers["Set-Cookie"])
        self.assertIn("SameSite=Lax", headers["Set-Cookie"])
        status, headers, _ = self.https("GET", "/")
        self.assertEqual((status, headers["Location"]), (302, "/login"))
        _, _, page = self.https("GET", "/login")
        csrf = re.search(r'name=csrf value="([^"]+)"', page).group(1)
        status, _, _ = self.https("POST", "/login", {"csrf": csrf, "password": "test-password"})
        self.assertEqual(status, 302)
        status, _, form = self.https("GET", "/")
        self.assertEqual(status, 200)
        self.assertIn(f'name=code value=\'{code}\'', form)
        self.assertIn(f'name=agent_fingerprint value=\'{self.agent_fp}\'', form)
        self.assertIn("name=display_id value='VGA-1'", form)
        self.assertIn(html.escape(self.agent_url, quote=True), form)

    def test_view_shows_the_current_local_pairing_page(self):
        with create_agent_app(self.agent).test_client() as client:
            preview = client.get("/view", environ_base={"REMOTE_ADDR": "127.0.0.1"})

        page = preview.get_data(as_text=True)
        self.assertEqual(preview.status_code, 200)
        self.assertEqual(preview.headers["Cache-Control"], "no-store")
        self.assertIn("SCANNEZ POUR APPAIRER", page)
        self.assertIn("VGA-1", page)

    def test_pair_control_offline_recovery_and_revoke(self):
        row = self.pair()
        self.assertEqual(row["state"], "paired")
        self.assertTrue(any(event[1] == "navigate" and
                            "/pairing/success/" in event[2]
                            for event in self.adapter.events))
        with self.server_app.test_client() as client:
            ticket = row["ticket"]
            self.assertIn("appairé", client.get(f"/pairing/success/{ticket}").get_data(as_text=True))
        self.assertEqual(self.controller.row(self.origin, row["id"])["success_views"], 1)
        self.controller.command(self.origin, row["id"], "url", "https://example.org/dashboard")
        self.assertEqual(self.agent.public_display("VGA-1")["url"],
                         "https://example.org/dashboard")
        self.controller.command(self.origin, row["id"], "refresh")
        self.assertIn(("VGA-1", "refresh", None), self.adapter.events)
        self.controller.command(self.origin, row["id"], "power", "off")
        self.assertEqual(self.agent.public_display("VGA-1")["power"], "off")
        with patch("display_control.agent.pinned_request", side_effect=OSError("down")):
            for _ in range(3):
                self.agent.health_check("VGA-1")
        self.assertFalse(self.agent.public_display("VGA-1")["server_online"])
        self.assertNotIn(("VGA-1", "offline", None), self.adapter.events)
        self.controller.command(self.origin, row["id"], "power", "on")
        self.assertEqual(self.adapter.events[-1], ("VGA-1", "offline", None))
        self.agent.health_check("VGA-1")
        self.agent.health_check("VGA-1")
        self.assertEqual(self.adapter.events[-1],
                         ("VGA-1", "navigate", "https://example.org/dashboard"))
        self.controller.revoke(self.origin, row["id"])
        self.assertFalse(self.agent.public_display("VGA-1")["paired"])
        self.assertEqual(self.adapter.events[-1], ("VGA-1", "pairing", None))

    def test_bad_code_and_unauthorized_command(self):
        with self.assertRaises(DisplayError) as raised:
            self.controller.pair(self.origin, self.agent_url, self.agent_fp, "VGA-1", "000000",
                                 "VGA")
        self.assertEqual(raised.exception.status, 403)
        self.assertEqual(self.controller.rows(self.origin), [])
        row = self.pair()
        with self.assertRaises(DisplayError):
            self.agent.command("VGA-1", "power", {"command_id": "not-a-uuid",
                                                    "desired_revision": 1, "power": "off"},
                               "Bearer wrong")
        self.assertEqual(self.controller.row(self.origin, row["id"])["power"], "on")

    def test_discovered_screen_pairs_with_the_code_alone(self):
        code, _ = self.agent.pairing_code("VGA-1")
        display = DiscoveredDisplay("screen-1-vga", self.agent_url, self.agent_fp,
                                    "VGA-1", "screen-1")

        class Discovery:
            def snapshot(self):
                return [display]

            def get(self, key):
                return display if key == display.key else None

        app = create_server_app(self.controller, "test-password", Discovery())
        with app.test_client() as client:
            login(client, "test-password")
            page = client.get("/").get_data(as_text=True)
            self.assertIn("screen-1 · VGA-1", page)
            self.assertNotIn("fingerprint_verified", page)
            csrf = re.search(r'name=csrf value="([^"]+)"', page).group(1)
            form = {"csrf": csrf, "service": display.key, "code": code}
            self.assertEqual(client.post("/pair/discovered", data=form).status_code, 302)
            self.assertEqual(self.controller.rows(self.origin)[0]["display_id"], "VGA-1")

    def test_already_paired_discovery_cannot_start_pairing(self):
        display = DiscoveredDisplay("screen-1-vga", self.agent_url, self.agent_fp,
                                    "VGA-1", "screen-1", paired=True)

        class Discovery:
            def snapshot(self):
                return [display]

            def get(self, key):
                return display if key == display.key else None

        app = create_server_app(self.controller, "test-password", Discovery())
        with app.test_client() as client:
            login(client, "test-password")
            page = client.get("/").get_data(as_text=True)
            self.assertIn("déjà appairé à un contrôleur", page)
            self.assertNotIn('action="/pair/discovered"', page)
            csrf = re.search(r'name=csrf value="([^"]+)"', page).group(1)
            response = client.post("/pair/discovered", data={
                "csrf": csrf, "service": display.key, "code": "123456"})
            self.assertEqual(response.status_code, 409)

    def test_code_and_address_are_enough_to_pair(self):
        code, _ = self.agent.pairing_code("VGA-1")
        row = self.controller.pair(self.origin, f"127.0.0.1:{self.agent_port}", "", "", code, "")
        self.assertEqual(row["state"], "paired")
        self.assertEqual(row["display_id"], "VGA-1")
        self.assertEqual(row["agent_url"], self.agent_url)
        self.assertEqual(row["agent_fingerprint"], self.agent_fp)
        self.assertEqual(row["label"], "127.0.0.1 · VGA-1")

    def test_manual_form_asks_only_for_address_and_code(self):
        with self.server_app.test_client() as client:
            login(client, "test-password")
            page = client.get("/").get_data(as_text=True)
            self.assertIn('name=agent_url', page)
            self.assertIn('name=code', page)
            self.assertNotIn('id="pair-fingerprint"', page)
            self.assertNotIn('id="pair-display-id"', page)
            self.assertNotIn('id="pair-label"', page)
            csrf = re.search(r'name=csrf value="([^"]+)"', page).group(1)
            code, _ = self.agent.pairing_code("VGA-1")
            response = client.post("/pair", data={
                "csrf": csrf, "agent_url": f"127.0.0.1:{self.agent_port}", "code": code})
            self.assertEqual(response.status_code, 302)
            self.assertEqual(self.controller.rows(self.origin)[0]["display_id"], "VGA-1")

    def test_five_wrong_codes_block_the_sending_address_even_with_the_right_code(self):
        for _ in range(5):
            with self.assertRaises(DisplayError) as raised:
                self.controller.pair(self.origin, self.agent_url, "", "", "000000", "")
            self.assertEqual(raised.exception.status, 403)
        code, _ = self.agent.pairing_code("VGA-1")
        with self.assertRaises(DisplayError) as raised:
            self.controller.pair(self.origin, self.agent_url, "", "", code, "")
        self.assertEqual(raised.exception.status, 429)
        self.assertEqual(self.controller.rows(self.origin), [])

    def test_admin_login_and_csrf(self):
        with self.server_app.test_client() as client:
            self.assertEqual(client.get("/").status_code, 302)
            self.assertEqual(client.post("/login", data={"password": "test-password"})
                             .status_code, 403)
            self.assertEqual(login(client, "wrong").status_code, 401)
            self.assertEqual(login(client, "test-password").status_code, 302)
            self.assertIn("Appairer un écran", client.get("/").get_data(as_text=True))
            self.assertEqual(client.post("/pair", data={}).status_code, 403)

    def test_failed_output_command_does_not_advance_state(self):
        row = self.pair()
        token = self.controller.cipher.decrypt(row["token"]).decode()
        with patch.object(self.adapter, "apply", side_effect=OSError("xrandr failed")):
            with self.assertRaises(DisplayError) as raised:
                self.agent.command("VGA-1", "power", {
                    "command_id": str(uuid.uuid4()), "desired_revision": 1,
                    "power": "off"}, "Bearer " + token)
        self.assertEqual(raised.exception.status, 503)
        self.assertEqual(self.agent.public_display("VGA-1")["power"], "on")
        self.assertEqual(self.agent.public_display("VGA-1")["revision"], 0)


if __name__ == "__main__":
    unittest.main()
