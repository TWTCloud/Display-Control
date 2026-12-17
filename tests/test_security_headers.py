"""Security headers, the nonce CSP and the clean pairing prefill redirect."""

import re
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from urllib.parse import urlencode

from display_control.common import ensure_certificate
from display_control.discovery import DiscoveredDisplay
from display_control.security import AttemptLimiter
from display_control.server import Controller, create_server_app
from support import csrf_of

PASSWORD = "correct horse battery"
EMAIL = "admin@example.test"
FINGERPRINT = "ab" * 32
TICKET = "ticket-for-tests"
PREFILL = {"pair": "123456", "agent_url": "https://10.0.0.2:8781",
           "agent_fingerprint": FINGERPRINT, "display_id": "VGA-1"}
COMMON_HEADERS = {"Strict-Transport-Security": "max-age=31536000",
                  "X-Content-Type-Options": "nosniff",
                  "X-Frame-Options": "DENY",
                  "Referrer-Policy": "no-referrer"}
CSP = ("default-src 'none'; style-src 'unsafe-inline'; img-src 'self' data:; "
       "form-action 'self'; base-uri 'none'; frame-ancestors 'none'; script-src 'nonce-{}'; "
       "connect-src 'self'")
INLINE_HANDLER = re.compile(r"\son[a-z]+\s*=", re.IGNORECASE)


def csp_nonce(response) -> str:
    match = re.fullmatch(re.escape(CSP).replace(r"\{\}", "([A-Za-z0-9_-]+)"),
                         response.headers.get("Content-Security-Policy", ""))
    return match.group(1) if match else ""


class BlockingLimiter(AttemptLimiter):
    def retry_after(self, ip, account=None):
        return 30


class FakeDiscovery:
    def __init__(self):
        self.display = DiscoveredDisplay("agent-key", "https://10.0.0.3:8781", FINGERPRINT,
                                         "HDMI-1", "salon")

    def snapshot(self):
        return [self.display]

    def get(self, key):
        return self.display if key == self.display.key else None


class HeaderTestCase(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        root = Path(self.temporary.name)
        _, _, fingerprint = ensure_certificate(root / "server", "server", "127.0.0.1")
        self.controller = Controller(root / "server", "https://127.0.0.1:8780", fingerprint)
        with closing(sqlite3.connect(self.controller.db_path)) as db, db:
            db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,"
                       "ticket,token,state,workspace_id) VALUES ('d1','https://10.0.0.2:8781',?,"
                       "'VGA-1','Principal',?,?,'paired',?)",
                       (FINGERPRINT, TICKET, b"sealed", self.controller.origin_workspace()))

    def tearDown(self):
        self.temporary.cleanup()

    def app(self, **options):
        return create_server_app(self.controller, PASSWORD, **options)

    def login(self, client, email=None):
        form = {"csrf": csrf_of(client.get("/login").get_data(as_text=True)),
                "password": PASSWORD}
        if email:
            form["email"] = email
        response = client.post("/login", data=form)
        self.assertEqual(response.status_code, 302)
        return response

    def assert_common_headers(self, response):
        for name, value in COMMON_HEADERS.items():
            self.assertEqual(response.headers.get(name), value, name)


class SecurityHeaderTests(HeaderTestCase):
    def test_every_response_carries_the_common_headers(self):
        client = self.app().test_client()
        responses = {"login": client.get("/login"),
                     "index before login": client.get("/"),
                     "error": client.post("/login"),
                     "health": client.get("/v1/health")}
        self.assertEqual(responses["error"].status_code, 403)
        self.login(client)
        responses["index"] = client.get("/")
        for name, response in responses.items():
            with self.subTest(name):
                self.assert_common_headers(response)

    def test_interface_pages_are_not_cached_but_health_may_be(self):
        client = self.app().test_client()
        for response in (client.get("/login"), client.post("/login")):
            self.assertEqual(response.headers.get("Cache-Control"), "no-store")
        self.login(client)
        self.assertEqual(client.get("/").headers.get("Cache-Control"), "no-store")
        self.assertNotIn("no-store", client.get("/v1/health").headers.get("Cache-Control", ""))

    def test_protected_form_without_a_session_redirects_to_login(self):
        response = self.app().test_client().post("/pair")
        self.assertEqual(response.status_code, 303)
        self.assertEqual(response.headers["Location"], "/login")
        self.assert_common_headers(response)

    def test_interface_pages_carry_a_fresh_nonce_matching_the_single_script(self):
        client = self.app().test_client()
        nonces = []
        for _ in range(2):
            response = client.get("/login")
            nonce = csp_nonce(response)
            self.assertTrue(nonce, response.headers.get("Content-Security-Policy"))
            page = response.get_data(as_text=True)
            self.assertEqual(re.findall(r"<script[^>]*>", page), [f'<script nonce="{nonce}">'])
            nonces.append(nonce)
        self.assertNotEqual(nonces[0], nonces[1])
        self.assertTrue(csp_nonce(client.post("/login")))

    def test_pairing_success_screen_keeps_its_clock_script_with_a_nonce_and_anti_embedding(self):
        response = self.app().test_client().get(f"/pairing/success/{TICKET}")
        self.assertEqual(response.status_code, 200)
        nonce = csp_nonce(response)
        self.assertTrue(nonce)
        self.assertIn(f'<script nonce="{nonce}">', response.get_data(as_text=True))
        self.assertIn("frame-ancestors 'none'", response.headers["Content-Security-Policy"])
        self.assert_common_headers(response)
        unknown = self.app().test_client().get("/pairing/success/unknown")
        self.assertEqual(unknown.status_code, 404)
        self.assertTrue(csp_nonce(unknown))
        self.assert_common_headers(unknown)


class InlineScriptTests(HeaderTestCase):
    def assert_clean(self, name, response):
        with self.subTest(name):
            page = response.get_data(as_text=True)
            self.assertIn("<html", page)
            self.assertIsNone(INLINE_HANDLER.search(page), INLINE_HANDLER.search(page))
            nonce = csp_nonce(response)
            self.assertTrue(nonce)
            self.assertEqual(re.findall(r"<script[^>]*>", page), [f'<script nonce="{nonce}">'])

    def test_password_mode_pages(self):
        client = self.app(discovery=FakeDiscovery()).test_client()
        self.assert_clean("login", client.get("/login"))
        self.assert_clean("error", client.post("/login"))
        self.login(client)
        index = client.get("/")
        page = index.get_data(as_text=True)
        self.assertIn("Principal", page)
        self.assertIn("salon", page)
        self.assertIn('data-confirm="Dissocier « Principal » ? Pour piloter de nouveau cet écran, '
                      'il faudra l’appairer avec le code affiché dessus."', page)
        self.assert_clean("index", index)
        blocked = self.app(limiter=BlockingLimiter()).test_client()
        response = blocked.post("/login", data={
            "csrf": csrf_of(blocked.get("/login").get_data(as_text=True)),
            "password": PASSWORD})
        self.assertEqual(response.status_code, 429)
        self.assert_clean("429", response)

    def test_email_mode_pages(self):
        client = self.app(admin_email=EMAIL).test_client()
        self.login(client, EMAIL)
        self.assert_clean("account", client.get("/account"))
        csrf = csrf_of(client.get("/account").get_data(as_text=True))
        client.post("/account/totp/start", data={"csrf": csrf})
        setup = client.get("/account")
        self.assertIn("totp-qr", setup.get_data(as_text=True))
        self.assert_clean("account setup", setup)
        user = self.controller.user_by_email(EMAIL)
        self.controller.enable_totp(user["id"], "JBSWY3DPEHPK3PXP", 0)
        self.assert_clean("account enabled", client.get("/account"))
        second = self.app(admin_email=EMAIL).test_client()
        self.login(second, EMAIL)
        self.assert_clean("totp login", second.get("/login/totp"))


class PrefillRedirectTests(HeaderTestCase):
    def test_qr_link_before_login_redirects_to_a_clean_url_and_keeps_the_prefill(self):
        client = self.app().test_client()
        response = client.get("/?" + urlencode(PREFILL))
        self.assertEqual(response.status_code, 303)
        self.assertEqual(response.headers["Location"], "/")
        self.assertIn("__Host-session=", response.headers.get("Set-Cookie", ""))
        self.assertEqual(client.get("/").headers["Location"], "/login")
        self.login(client)
        page = client.get("/").get_data(as_text=True)
        self.assertIn("name=code value='123456'", page)
        self.assertIn(f"name=agent_fingerprint value='{FINGERPRINT}'", page)

    def test_qr_link_when_logged_in_redirects_then_shows_the_prefilled_form(self):
        client = self.app().test_client()
        self.login(client)
        response = client.get("/?" + urlencode(PREFILL))
        self.assertEqual(response.status_code, 303)
        self.assertEqual(response.headers["Location"], "/")
        page = client.get("/").get_data(as_text=True)
        self.assertIn("name=code value='123456'", page)
        self.assertIn("Informations récupérées depuis le QR code", page)

    def test_invalid_or_partial_prefill_is_dropped_but_still_redirected(self):
        for query in ({**PREFILL, "pair": "12"}, {"pair": "123456"},
                      {"agent_url": "https://10.0.0.2:8781"}, {"display_id": "VGA-1"},
                      {"agent_fingerprint": FINGERPRINT}):
            with self.subTest(query):
                client = self.app().test_client()
                response = client.get("/?" + urlencode(query))
                self.assertEqual(response.status_code, 303)
                self.assertEqual(response.headers["Location"], "/")
                self.login(client)
                page = client.get("/").get_data(as_text=True)
                self.assertNotIn("Informations récupérées depuis le QR code", page)
                self.assertNotIn("123456", page)

    def test_index_without_prefill_parameters_is_not_redirected(self):
        client = self.app().test_client()
        self.login(client)
        self.assertEqual(client.get("/?other=1").status_code, 200)


if __name__ == "__main__":
    unittest.main()
