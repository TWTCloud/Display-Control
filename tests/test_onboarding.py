"""First-run onboarding: the first account is created from the web page, guarded by a setup code."""

import re
import sqlite3
import stat
import tempfile
import threading
import os
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

import segno
from werkzeug.security import check_password_hash

from display_control.__main__ import main
from display_control.common import ensure_certificate
from display_control.security import AttemptLimiter, parse_trusted_proxies
from display_control.server import Controller, create_server_app, valid_email
from support import Clock

EMAIL = "Demo@Example.test"
PASSWORD = "correct horse battery"


class ControllerAccountTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        root = Path(self.temporary.name)
        _, _, fingerprint = ensure_certificate(root / "server", "server", "127.0.0.1")
        self.controller = Controller(root / "server", "https://127.0.0.1:8780", fingerprint)

    def tearDown(self):
        self.temporary.cleanup()

    def test_a_new_database_has_no_account(self):
        self.assertEqual(self.controller.user_count(), 0)
        self.assertIsNone(self.controller.only_user_id())

    def test_first_user_is_stored_with_a_lowercase_email_and_a_scrypt_hash(self):
        ident = self.controller.create_first_user(EMAIL, PASSWORD)
        user = self.controller.user(ident)
        self.assertEqual(user["email"], EMAIL.lower())
        self.assertTrue(user["password_hash"].startswith("scrypt:"))
        self.assertTrue(check_password_hash(user["password_hash"], PASSWORD))
        self.assertEqual(self.controller.only_user_id(), ident)

    def test_a_second_account_is_refused(self):
        self.assertIsNotNone(self.controller.create_first_user(EMAIL, PASSWORD))
        self.assertIsNone(self.controller.create_first_user("other@example.test", PASSWORD))
        self.assertEqual(self.controller.user_count(), 1)

    def test_simultaneous_creations_leave_a_single_account(self):
        results = []
        barrier = threading.Barrier(8)

        def create(number: int):
            barrier.wait()
            results.append(self.controller.create_first_user(f"user{number}@example.test",
                                                             PASSWORD))

        threads = [threading.Thread(target=create, args=(number,)) for number in range(8)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual(len([result for result in results if result]), 1)
        with closing(sqlite3.connect(self.controller.db_path)) as db, db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM users").fetchone()[0], 1)

    def test_change_password_replaces_the_hash(self):
        ident = self.controller.create_first_user(EMAIL, PASSWORD)
        self.controller.change_password(ident, "another long passphrase")
        hashed = self.controller.user(ident)["password_hash"]
        self.assertTrue(check_password_hash(hashed, "another long passphrase"))
        self.assertFalse(check_password_hash(hashed, PASSWORD))


class EmailValidationTests(unittest.TestCase):
    def test_accepts_one_plain_address_and_refuses_the_rest(self):
        self.assertTrue(valid_email("demo@example.test"))
        for email in ("", "no-at-sign", "a b@example.test", "x" * 250 + "@a.bc"):
            self.assertFalse(valid_email(email), email)


def page_csrf(client, path: str) -> str:
    return re.search(r'name=csrf value="([^"]+)"', client.get(path).get_data(as_text=True)).group(1)


class OnboardingTestCase(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        _, _, fingerprint = ensure_certificate(self.root / "server", "server", "127.0.0.1")
        self.controller = Controller(self.root / "server", "https://127.0.0.1:8780", fingerprint)
        self.clock = Clock()

    def tearDown(self):
        self.temporary.cleanup()

    def app(self, password="", email="", **options):
        options.setdefault("limiter", AttemptLimiter(clock=self.clock))
        return create_server_app(self.controller, password, admin_email=email, **options)

    @property
    def code_file(self) -> Path:
        return self.root / "server" / "setup.code"

    def setup(self, client, **overrides):
        form = {"setup_code": self.controller.setup_code, "email": EMAIL, "password": PASSWORD,
                "confirmation": PASSWORD, **overrides}
        return client.post("/setup", data={"csrf": page_csrf(client, "/setup?manual=1"), **form})


class SetupCodeTests(OnboardingTestCase):
    def test_a_code_is_written_to_a_private_file_and_kept_in_memory(self):
        self.app()
        code = self.controller.setup_code
        self.assertRegex(code, r"^[0-9a-f]{4}(-[0-9a-f]{4}){3}$")
        self.assertEqual(self.code_file.read_text().strip(), code)
        self.assertEqual(stat.S_IMODE(self.code_file.stat().st_mode), 0o600)

    def test_the_code_changes_at_each_start_while_no_account_exists(self):
        self.app()
        first = self.controller.setup_code
        self.app()
        self.assertNotEqual(self.controller.setup_code, first)
        self.assertEqual(self.code_file.read_text().strip(), self.controller.setup_code)

    def test_a_stale_code_file_is_removed_once_an_account_exists(self):
        self.controller.create_first_user(EMAIL, PASSWORD)
        self.code_file.write_text("left-over")
        self.app()
        self.assertIsNone(self.controller.setup_code)
        self.assertFalse(self.code_file.exists())

    def test_the_password_and_email_modes_create_no_code(self):
        create_server_app(self.controller, "short")
        self.assertIsNone(self.controller.setup_code)
        self.app(password=PASSWORD, email=EMAIL)
        self.assertIsNone(self.controller.setup_code)
        self.assertFalse(self.code_file.exists())

    def test_an_email_without_password_refuses_to_start(self):
        with self.assertRaises(ValueError):
            self.app(email=EMAIL)

    def test_the_code_is_never_logged(self):
        with self.assertLogs("display_control.auth", "INFO") as logs:
            client = self.app().test_client()
            self.setup(client, setup_code="0000-0000-0000-0000")
            self.setup(client)
        self.assertIn("setup_pending", "\n".join(logs.output))
        self.assertNotIn(self.controller.setup_code or "?", "\n".join(logs.output))
        self.assertNotIn("0000-0000-0000-0000", "\n".join(logs.output))


class SetupPageTests(OnboardingTestCase):
    def test_every_entry_point_leads_to_the_setup_page(self):
        client = self.app().test_client()
        for path in ("/", "/login"):
            response = client.get(path, follow_redirects=True)
            self.assertEqual(response.request.path, "/setup", path)
        page = client.get("/setup", environ_overrides=OUTSIDE).get_data(as_text=True)
        for name in ("setup_code", "email", "password", "confirmation"):
            self.assertIn(f'name="{name}"', page)
        self.assertIn('autocomplete="new-password"', page)

    def test_a_head_request_gets_the_page_headers_not_a_csrf_refusal(self):
        response = self.app().test_client().head("/setup")
        self.assertEqual(response.status_code, 200)
        self.assertEqual(self.controller.user_count(), 0)

    def test_a_wrong_code_is_refused_and_creates_nothing(self):
        client = self.app().test_client()
        response = self.setup(client, setup_code="0000-0000-0000-0000")
        self.assertEqual(response.status_code, 401)
        self.assertIn("Code d’installation incorrect", response.get_data(as_text=True))
        self.assertEqual(self.controller.user_count(), 0)

    def test_repeated_wrong_codes_are_slowed_down(self):
        client = self.app().test_client()
        statuses = [self.setup(client, setup_code="0000-0000-0000-0000").status_code
                    for _ in range(8)]
        self.assertEqual(statuses[0], 401)
        self.assertEqual(statuses[-1], 429)
        blocked = self.setup(client)
        self.assertEqual(blocked.status_code, 429)
        self.assertIn("Retry-After", blocked.headers)
        self.assertEqual(self.controller.user_count(), 0)

    def test_the_form_is_refused_without_the_csrf_token(self):
        client = self.app().test_client()
        response = client.post("/setup", data={
            "setup_code": self.controller.setup_code, "email": EMAIL, "password": PASSWORD,
            "confirmation": PASSWORD})
        self.assertEqual(response.status_code, 403)
        self.assertEqual(self.controller.user_count(), 0)

    def test_weak_input_is_refused_and_keeps_the_code_valid(self):
        client = self.app().test_client()
        for overrides, message in (
                ({"password": "short", "confirmation": "short"}, "12 caractères"),
                ({"confirmation": PASSWORD + "x"}, "ne correspondent pas"),
                ({"email": "no-at-sign"}, "e-mail")):
            response = self.setup(client, **overrides)
            self.assertEqual(response.status_code, 400, overrides)
            self.assertIn(message, response.get_data(as_text=True))
        self.assertEqual(self.controller.user_count(), 0)
        self.assertTrue(self.code_file.exists())
        self.assertEqual(self.setup(client).status_code, 302)

    def test_creation_opens_no_session_and_asks_to_sign_in(self):
        client = self.app().test_client()
        response = self.setup(client, setup_code=f"  {self.controller.setup_code.upper()} ",
                              email=f" {EMAIL} ")
        self.assertEqual(response.status_code, 302)
        self.assertEqual(response.headers["Location"], "/login")
        user = self.controller.user(self.controller.only_user_id())
        self.assertEqual(user["email"], EMAIL.lower())
        # Whoever holds the setup code does not get the account: the credentials are asked.
        self.assertEqual(client.get("/").status_code, 302)
        with self.controller._db() as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM auth_sessions").fetchone()[0], 0)
        page = client.get("/login").get_data(as_text=True)
        self.assertIn("Compte créé", page)
        self.assertIn('name="email"', page)
        self.assertNotIn("Compte créé", client.get("/login").get_data(as_text=True))

    def test_the_setup_closes_for_good_and_leads_to_the_login(self):
        client = self.app().test_client()
        self.setup(client)
        for method in ("get", "head"):
            response = getattr(client, method)("/setup")
            self.assertEqual(response.status_code, 303, method)
            self.assertEqual(response.headers["Location"], "/login")
        self.assertEqual(client.post("/setup", data={}).status_code, 404)
        self.assertIsNone(self.controller.setup_code)
        self.assertFalse(self.code_file.exists())

    def test_the_setup_page_does_not_exist_in_the_password_only_mode(self):
        client = create_server_app(self.controller, "short").test_client()
        self.assertEqual(client.get("/setup").status_code, 404)

    def test_the_machine_screen_watches_for_the_end_of_the_setup(self):
        page = self.app().test_client().get("/setup").get_data(as_text=True)
        script = re.search(r'<script nonce="[^"]+">([^<]*fetch[^<]*)</script>', page)
        self.assertIsNotNone(script)
        self.assertIn('"/setup"', script.group(1))
        self.assertIn("HEAD", script.group(1))
        self.assertIn("location.reload", script.group(1))
        # A form being filled in must not be reloaded under the keyboard.
        manual = self.app().test_client().get("/setup?manual=1").get_data(as_text=True)
        self.assertNotIn("location.reload", manual)

    def test_the_created_account_logs_in_after_a_restart_without_any_setting(self):
        self.setup(self.app().test_client())
        client = self.app().test_client()
        self.assertEqual(client.get("/setup").status_code, 303)
        self.assertEqual(client.get("/login").status_code, 200)
        response = client.post("/login", data={"csrf": page_csrf(client, "/login"),
                                                "email": EMAIL, "password": PASSWORD})
        self.assertEqual(response.status_code, 302)
        self.assertEqual(client.get("/").status_code, 200)
        self.assertFalse(self.code_file.exists())

    def test_the_pairing_link_survives_the_setup(self):
        client = self.app().test_client()
        fingerprint = "a" * 64
        query = (f"/?pair=123456&agent_url=https://10.0.0.2:8781&agent_fingerprint={fingerprint}"
                 "&display_id=HDMI-1")
        client.get(query, follow_redirects=True)
        self.setup(client)
        client.post("/login", data={"csrf": page_csrf(client, "/login"),
                                    "email": EMAIL, "password": PASSWORD})
        self.assertIn("value='123456'", client.get("/").get_data(as_text=True))


PUBLIC_URL = "https://display.example.org"
HOST_ADDRESS = "10.0.0.5"
OUTSIDE = {"REMOTE_ADDR": "203.0.113.9"}


class LocalDisplayTests(OnboardingTestCase):
    """The machine's own screen shows the code and a QR; everyone else gets the form."""

    def page(self, path="/setup", environ=None, headers=None, **options):
        client = self.app(**options).test_client()
        return client.get(path, environ_overrides=environ or {},
                          headers=headers or {}).get_data(as_text=True)

    def expected_qr(self) -> str:
        return segno.make_qr(f"{PUBLIC_URL}/setup#code={self.controller.setup_code}",
                             error="M").png_data_uri(scale=10, border=4)

    def test_the_machine_itself_sees_the_code_and_a_qr_to_the_public_page(self):
        page = self.page(public_url=PUBLIC_URL)
        self.assertIn(self.controller.setup_code, page)
        self.assertIn(self.expected_qr(), page)
        self.assertIn(f"{PUBLIC_URL}/setup", page)

    def test_the_machine_screen_shows_no_form_but_a_button_to_configure_by_hand(self):
        page = self.page(public_url=PUBLIC_URL)
        for name in ("setup_code", "email", "password", "confirmation"):
            self.assertNotIn(f'name="{name}"', page)
        self.assertRegex(page, r'<a class="button" href="/setup\?manual=1">Configurer manuellement</a>')

    def test_without_a_public_url_the_address_of_the_controller_replaces_the_qr(self):
        page = self.page()
        self.assertIn(self.controller.setup_code, page)
        self.assertNotIn("data:image/png", page)
        self.assertIn("https://127.0.0.1:8780/setup", page)

    def test_the_host_address_counts_as_the_machine(self):
        page = self.page(environ={"REMOTE_ADDR": HOST_ADDRESS}, public_url=PUBLIC_URL,
                         local_addresses=("127.0.0.1", HOST_ADDRESS))
        self.assertIn(self.controller.setup_code, page)

    def test_any_other_address_gets_the_form_and_neither_the_code_nor_the_qr(self):
        page = self.page(environ=OUTSIDE, public_url=PUBLIC_URL,
                         local_addresses=("127.0.0.1", HOST_ADDRESS))
        self.assertNotIn(self.controller.setup_code, page)
        self.assertNotIn("data:image/png", page)
        self.assertNotIn("manual=1", page)
        self.assertIn('name="setup_code"', page)

    def test_a_request_relayed_by_a_proxy_on_the_machine_sees_nothing(self):
        for header in ("CF-Connecting-IP", "X-Forwarded-For", "X-Real-IP", "Forwarded"):
            page = self.page(headers={header: "203.0.113.9"}, public_url=PUBLIC_URL)
            self.assertNotIn(self.controller.setup_code, page, header)
            self.assertIn('name="setup_code"', page, header)
        page = self.page(public_url=PUBLIC_URL,
                         trusted_proxies=parse_trusted_proxies("127.0.0.1/32"))
        self.assertNotIn(self.controller.setup_code, page)

    def test_manual_configuration_on_the_machine_prefills_the_code_and_focuses_the_email(self):
        page = self.page("/setup?manual=1", public_url=PUBLIC_URL)
        self.assertIn(f'name="setup_code" value="{self.controller.setup_code}"', page)
        self.assertIn('href="/setup"', page)
        self.assertNotIn("autofocus", page.split('id="setup-code"')[1].split(">")[0])
        self.assertIn("autofocus", page.split('id="setup-email"')[1].split(">")[0])
        self.assertNotIn("data:image/png", page)

    def test_the_manual_parameter_gives_nothing_to_an_outside_visitor(self):
        page = self.page("/setup?manual=1", environ=OUTSIDE, public_url=PUBLIC_URL)
        self.assertNotIn(self.controller.setup_code, page)
        self.assertIn("autofocus", page.split('id="setup-code"')[1].split(">")[0])

    def test_the_code_stays_prefilled_on_the_machine_after_a_refused_form(self):
        client = self.app(public_url=PUBLIC_URL).test_client()
        response = self.setup(client, setup_code="0000-0000-0000-0000")
        self.assertEqual(response.status_code, 401)
        self.assertIn(self.controller.setup_code, response.get_data(as_text=True))

    def test_the_fragment_fills_the_code_field_then_leaves_the_address_bar(self):
        page = self.page(environ=OUTSIDE, public_url=PUBLIC_URL)
        script = re.search(r'<script nonce="[^"]+">([^<]*location\.hash[^<]*)</script>', page)
        self.assertIsNotNone(script)
        self.assertIn("replaceState", script.group(1))
        self.assertIn("setup-code", script.group(1))
        self.assertNotIn(self.controller.setup_code, script.group(1))

    def test_a_code_sent_as_a_query_is_never_used_to_fill_the_field(self):
        page = self.page(f"/setup?code={self.controller.setup_code}", environ=OUTSIDE,
                         public_url=PUBLIC_URL)
        self.assertNotIn(self.controller.setup_code, page)


class StartupWiringTests(unittest.TestCase):
    def test_the_controller_receives_the_configured_public_url_and_its_own_host_address(self):
        with tempfile.TemporaryDirectory() as directory, patch.dict(os.environ, {
                "DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": directory,
                "DISPLAY_PUBLIC_HOST": HOST_ADDRESS, "DISPLAY_SERVER_PORT": "8780",
                "DISPLAY_PUBLIC_URL": PUBLIC_URL + "/"}, clear=True), patch(
                "display_control.__main__.create_server_app",
                side_effect=ValueError("stop here")) as create:
            with self.assertRaises(SystemExit):
                main()
        options = create.call_args.kwargs
        # Not the LAN address of the controller, which the agents use: the QR is for a phone.
        self.assertEqual(options["public_url"], PUBLIC_URL)
        self.assertIn(HOST_ADDRESS, options["local_addresses"])
        self.assertIn("127.0.0.1", options["local_addresses"])


NEW_PASSWORD = "another long passphrase"


class PasswordChangeTests(OnboardingTestCase):
    def signed_in(self, app=None):
        client = (app or self.app()).test_client()
        if self.controller.user_count() == 0:
            self.setup(client)
        client.post("/login", data={"csrf": page_csrf(client, "/login"),
                                    "email": EMAIL, "password": PASSWORD})
        return client

    def change(self, client, **overrides):
        form = {"current": PASSWORD, "password": NEW_PASSWORD, "confirmation": NEW_PASSWORD,
                **overrides}
        return client.post("/account/password",
                           data={"csrf": page_csrf(client, "/account"), **form})

    def stored_hash(self) -> str:
        return self.controller.user(self.controller.only_user_id())["password_hash"]

    def test_the_account_page_offers_the_form(self):
        page = self.signed_in().get("/account").get_data(as_text=True)
        for name in ("current", "password", "confirmation"):
            self.assertIn(f'name="{name}"', page)
        self.assertIn('action="/account/password"', page)

    def test_the_new_password_replaces_the_old_one_for_the_next_login(self):
        client = self.signed_in()
        response = self.change(client)
        self.assertEqual(response.status_code, 302)
        self.assertTrue(check_password_hash(self.stored_hash(), NEW_PASSWORD))
        self.assertEqual(client.get("/").status_code, 200)
        other = self.app().test_client()
        for password, expected in ((PASSWORD, 401), (NEW_PASSWORD, 302)):
            answer = other.post("/login", data={"csrf": page_csrf(other, "/login"),
                                                "email": EMAIL, "password": password})
            self.assertEqual(answer.status_code, expected, password)

    def test_the_other_sessions_are_closed_and_this_one_stays_open(self):
        app = self.app()
        client = self.signed_in(app)
        other = self.signed_in(app)
        self.assertEqual(other.get("/").status_code, 200)
        self.change(client)
        self.assertEqual(client.get("/").status_code, 200)
        self.assertEqual(other.get("/").status_code, 302)

    def test_a_wrong_current_password_changes_nothing_and_is_counted(self):
        client = self.signed_in()
        before = self.stored_hash()
        statuses = [self.change(client, current="not the password").status_code
                    for _ in range(8)]
        self.assertEqual(statuses[0], 401)
        self.assertEqual(statuses[-1], 429)
        self.assertEqual(self.stored_hash(), before)

    def test_a_weak_or_unconfirmed_new_password_is_refused(self):
        client = self.signed_in()
        before = self.stored_hash()
        for overrides, message in (
                ({"password": "short", "confirmation": "short"}, "12 caractères"),
                ({"confirmation": NEW_PASSWORD + "x"}, "ne correspondent pas")):
            response = self.change(client, **overrides)
            self.assertEqual(response.status_code, 400, overrides)
            self.assertIn(message, response.get_data(as_text=True))
        self.assertEqual(self.stored_hash(), before)

    def test_a_password_set_by_the_configuration_cannot_be_changed_here(self):
        client = self.signed_in(self.app(password=PASSWORD, email=EMAIL))
        page = client.get("/account").get_data(as_text=True)
        self.assertNotIn("/account/password", page)
        self.assertIn("configuration", page)
        response = client.post("/account/password", data={
            "csrf": page_csrf(client, "/account"), "current": PASSWORD,
            "password": NEW_PASSWORD, "confirmation": NEW_PASSWORD})
        self.assertEqual(response.status_code, 404)

    def test_the_change_is_logged_without_any_password(self):
        client = self.signed_in()
        with self.assertLogs("display_control.auth", "INFO") as logs:
            self.change(client)
        joined = "\n".join(logs.output)
        self.assertIn("password_changed", joined)
        self.assertNotIn(NEW_PASSWORD, joined)
        self.assertNotIn(EMAIL.lower(), joined.lower())


if __name__ == "__main__":
    unittest.main()
