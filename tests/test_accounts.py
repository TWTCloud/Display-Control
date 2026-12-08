"""E-mail accounts, login form protection and the session cookie."""

import hashlib
import hmac
import io
import os
import re
import sqlite3
import tempfile
import unittest
from contextlib import closing, redirect_stdout
from datetime import datetime, timedelta, timezone
from email.utils import parsedate_to_datetime
from pathlib import Path
from unittest.mock import patch

from werkzeug.security import check_password_hash

from display_control.__main__ import main
from display_control.common import ensure_certificate
from display_control.security import AttemptLimiter, parse_session_hours, parse_trusted_proxies
from display_control.server import Controller, create_account, create_server_app
from support import ACCOUNT_PASSWORD, Clock, two_workspaces

EMAIL = "Demo@Example.test"
PASSWORD = "correct horse battery"
HEADER = "CF-Connecting-IP"


def csrf_token(client) -> str:
    page = client.get("/login").get_data(as_text=True)
    return re.search(r'name=csrf value="([^"]+)"', page).group(1)


def login(client, headers=None, **form):
    return client.post("/login", data={"csrf": csrf_token(client), **form}, headers=headers)


def session_cookie(response) -> str:
    cookies = [value for value in response.headers.getlist("Set-Cookie")
               if value.startswith("__Host-session=")]
    return cookies[0] if cookies else ""


class AccountTestCase(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        _, _, fingerprint = ensure_certificate(self.root / "server", "server", "127.0.0.1")
        self.controller = Controller(self.root / "server", "https://127.0.0.1:8780", fingerprint)
        self.clock = Clock()

    def tearDown(self):
        self.temporary.cleanup()

    def app(self, password=PASSWORD, email=EMAIL, **options):
        options.setdefault("limiter", AttemptLimiter(clock=self.clock))
        return create_server_app(self.controller, password, admin_email=email, **options)

    def user(self):
        with closing(sqlite3.connect(self.controller.db_path)) as db, db:
            db.row_factory = sqlite3.Row
            return dict(db.execute("SELECT * FROM users").fetchone())


class AdminAccountTests(AccountTestCase):
    def test_account_is_created_with_a_lowercase_email_and_a_scrypt_hash(self):
        self.app()
        user = self.user()
        self.assertEqual(user["email"], EMAIL.lower())
        self.assertTrue(user["password_hash"].startswith("scrypt:"))
        self.assertTrue(check_password_hash(user["password_hash"], PASSWORD))
        self.assertIsNone(user["totp_secret"])
        self.assertEqual(user["totp_last_step"], 0)
        self.assertIsInstance(user["created_at"], int)

    def test_changed_password_replaces_the_hash_and_keeps_the_totp_secret(self):
        self.app()
        first = self.user()
        with closing(sqlite3.connect(self.controller.db_path)) as db, db:
            db.execute("UPDATE users SET totp_secret=?, totp_last_step=42", (b"sealed",))
        self.app(password="another long passphrase")
        user = self.user()
        self.assertEqual(user["id"], first["id"])
        self.assertTrue(check_password_hash(user["password_hash"], "another long passphrase"))
        self.assertEqual(user["totp_secret"], b"sealed")
        self.assertEqual(user["totp_last_step"], 42)

    def test_unchanged_password_keeps_the_hash(self):
        self.app()
        before = self.user()["password_hash"]
        self.app()
        self.assertEqual(self.user()["password_hash"], before)

    def test_an_address_removed_from_the_configuration_can_no_longer_log_in(self):
        self.app(email="old@example.test")
        client = self.app().test_client()
        response = login(client, email="old@example.test", password=PASSWORD)
        self.assertEqual(response.status_code, 401)

    def test_accounts_removed_or_created_at_startup_are_logged_without_the_email(self):
        self.app(email="old@example.test")
        with self.assertLogs("display_control.auth", "INFO") as logs:
            self.app()
        output = "\n".join(logs.output)
        self.assertIn("auth event=account_removed user="
                      + self.controller.account_key("old@example.test"), output)
        self.assertIn("auth event=account_created user=" + self.controller.account_key(EMAIL),
                      output)
        self.assertNotIn("example.test", output.lower())

    def test_short_password_or_invalid_email_refuses_to_start(self):
        with self.assertRaises(ValueError):
            self.app(password="elevenchars")
        for email in ("no-at-sign", "a b@example.test", "x" * 250 + "@a.bc"):
            with self.assertRaises(ValueError):
                self.app(email=email)
        with closing(sqlite3.connect(self.controller.db_path)) as db, db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM users").fetchone()[0], 0)

    def test_legacy_mode_accepts_a_short_password_and_creates_no_account(self):
        create_server_app(self.controller, "short")
        with closing(sqlite3.connect(self.controller.db_path)) as db, db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM users").fetchone()[0], 0)


class ConfiguredAccountTests(AccountTestCase):
    """I21: the configuration only rules the accounts it made (spec lot 5 §3.3)."""

    def users(self) -> dict[str, dict]:
        with self.controller._db() as db:
            return {row["email"]: dict(row) for row in db.execute("SELECT * FROM users")}

    def test_existing_account_in_another_workspace_cannot_replace_configured_account(self):
        for address in ("b@example.test", "  B@EXAMPLE.TEST  "):
            with self.subTest(address=address):
                fixture = two_workspaces(self)
                self.assertEqual(fixture.controller.sync_admin(fixture.a.email,
                                                               ACCOUNT_PASSWORD),
                                 fixture.a.account)
                tables = ("users", "displays", "enrolment_tokens", "auth_sessions")
                with fixture.controller._db() as db:
                    before = {table: [tuple(row) for row in db.execute(f"SELECT * FROM {table}")]
                              for table in tables}
                with self.assertRaises(ValueError):
                    fixture.controller.sync_admin(address, ACCOUNT_PASSWORD)
                with fixture.controller._db() as db:
                    after = {table: [tuple(row) for row in db.execute(f"SELECT * FROM {table}")]
                             for table in tables}
                self.assertEqual(after, before)

    def test_i21_accounts_made_elsewhere_survive_a_restart_and_still_log_in(self):
        self.app()
        other = create_account(self.controller.directory, "other@example.test", PASSWORD)
        client = self.app().test_client()
        self.assertEqual(self.users()["other@example.test"]["id"], other)
        self.assertEqual(login(client, email="other@example.test", password=PASSWORD)
                         .status_code, 302)
        self.assertEqual(client.get("/").status_code, 200)

    def test_i21_the_previous_configured_address_goes_and_the_new_one_takes_its_workspace(self):
        self.app(email="old@example.test")
        origin = self.users()["old@example.test"]["workspace_id"]
        create_account(self.controller.directory, "other@example.test", PASSWORD)
        old_session = self.app(email="old@example.test").test_client()
        login(old_session, email="old@example.test", password=PASSWORD)
        self.app()
        self.assertEqual(sorted(self.users()), [EMAIL.lower(), "other@example.test"])
        self.assertEqual(self.users()[EMAIL.lower()]["workspace_id"], origin)
        self.assertEqual(old_session.get("/").status_code, 302)

    def test_a_configured_address_that_already_has_an_account_comes_under_the_configuration(self):
        ident = create_account(self.controller.directory, EMAIL, "another long passphrase")
        origin = self.controller.origin_workspace()
        self.app()
        user = self.users()[EMAIL.lower()]
        self.assertEqual((user["id"], user["config_managed"]), (ident, 1))
        self.assertEqual(user["workspace_id"], origin)
        self.assertTrue(check_password_hash(user["password_hash"], PASSWORD))


class CreateAccountCommandTests(unittest.TestCase):
    """`python3 -m display_control create-account <e-mail>`, run on the machine (spec §3.12)."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        Controller(self.directory, "https://127.0.0.1:8780", "0" * 64)

    def run_command(self, arguments, stdin=PASSWORD + "\n", environment=None):
        output = io.StringIO()
        with patch.dict(os.environ, {"DISPLAY_DATA_DIR": str(self.directory),
                                     **(environment or {})}, clear=True), \
                patch("sys.stdin", io.StringIO(stdin)), redirect_stdout(output):
            code = main(["create-account", *arguments])
        return code, output.getvalue()

    def emails(self) -> list[str]:
        with closing(sqlite3.connect(self.directory / "controller.sqlite3")) as db, db:
            return [row[0] for row in db.execute("SELECT email FROM users ORDER BY email")]

    def test_the_password_is_read_from_standard_input_and_never_printed(self):
        code, output = self.run_command([" New@Example.test "])
        self.assertEqual(code, 0)
        self.assertEqual(self.emails(), ["new@example.test"])
        self.assertNotIn(PASSWORD, output)

    def test_at_a_terminal_the_password_is_asked_twice(self):
        terminal = io.StringIO()
        terminal.isatty = lambda: True
        with patch.dict(os.environ, {"DISPLAY_DATA_DIR": str(self.directory)}, clear=True), \
                patch("sys.stdin", terminal), redirect_stdout(io.StringIO()), \
                patch("display_control.__main__.getpass.getpass",
                      side_effect=[PASSWORD, PASSWORD + "x"]) as asked:
            code = main(["create-account", "new@example.test"])
        self.assertEqual((code, asked.call_count), (1, 2))
        self.assertEqual(self.emails(), [])

    def test_a_used_address_a_short_password_or_a_bad_address_creates_nothing(self):
        self.assertEqual(self.run_command(["new@example.test"])[0], 0)
        for arguments, stdin in ((["new@example.test"], PASSWORD), (["x@example.test"], "short"),
                                 (["no-at-sign"], PASSWORD)):
            with self.subTest(arguments=arguments):
                self.assertEqual(self.run_command(arguments, stdin)[0], 1)
        self.assertEqual(self.emails(), ["new@example.test"])

    def test_without_a_database_nothing_is_created(self):
        with tempfile.TemporaryDirectory() as empty:
            output = io.StringIO()
            with patch.dict(os.environ, {"DISPLAY_DATA_DIR": empty}, clear=True), \
                    patch("sys.stdin", io.StringIO(PASSWORD)), redirect_stdout(output):
                self.assertEqual(main(["create-account", "new@example.test"]), 1)
            self.assertEqual(list(Path(empty).iterdir()), [])

    def test_i22_the_shared_password_mode_has_a_single_account(self):
        code, output = self.run_command(["new@example.test"],
                                        environment={"DISPLAY_ADMIN_PASSWORD": "short"})
        self.assertEqual(code, 1)
        self.assertIn("DISPLAY_ADMIN_EMAIL", output)
        self.assertEqual(self.emails(), [])

    def test_a_controller_waiting_for_its_setup_is_told_to_restart(self):
        (self.directory / "setup.code").write_text("0000-0000-0000-0000\n")
        code, output = self.run_command(["first@example.test"])
        self.assertEqual(code, 0)
        self.assertIn("redémarrez", output)

    def test_the_usage_is_shown_without_an_address(self):
        with self.assertRaises(SystemExit) as raised:
            main(["create-account"])
        self.assertIn("create-account <e-mail>", str(raised.exception))


class EmailLoginTests(AccountTestCase):
    def test_login_form_asks_for_email_and_password(self):
        page = self.app().test_client().get("/login").get_data(as_text=True)
        self.assertIn('name="email"', page)
        self.assertIn('autocomplete="username"', page)
        self.assertIn('autocomplete="current-password"', page)

    def test_correct_login_with_any_email_case(self):
        client = self.app().test_client()
        self.assertEqual(login(client, email="  Demo@example.TEST ", password=PASSWORD)
                         .status_code, 302)
        self.assertEqual(client.get("/").status_code, 200)

    def test_wrong_password_and_unknown_email_look_the_same(self):
        client = self.app().test_client()
        wrong = login(client, email=EMAIL, password="wrong password!")
        unknown = login(client, email="nobody@example.test", password=PASSWORD)
        self.assertEqual(wrong.status_code, 401)
        self.assertEqual(unknown.status_code, 401)
        # The submitted email is echoed into the field; the rest of the response
        # must remain the same for an unknown address and a wrong password.
        without_nonce = re.compile(rb'nonce="[^"]+"')
        without_email_value = re.compile(rb'(<input id="admin-email"[^>]*\bvalue=")[^"]*(")')
        wrong_response = without_email_value.sub(rb'\1\2', without_nonce.sub(b"", wrong.get_data()))
        unknown_response = without_email_value.sub(rb'\1\2', without_nonce.sub(b"", unknown.get_data()))
        self.assertEqual(wrong_response, unknown_response)
        self.assertIn("Adresse e-mail ou mot de passe incorrect", wrong.get_data(as_text=True))
        self.assertEqual(client.get("/").status_code, 302)

    def test_unknown_email_still_verifies_a_password_hash(self):
        client = self.app().test_client()
        user_hash = self.user()["password_hash"]
        with patch("display_control.server.check_password_hash",
                   wraps=check_password_hash) as checked:
            login(client, email="nobody@example.test", password=PASSWORD)
        self.assertEqual(checked.call_count, 1)
        dummy_hash = checked.call_args.args[0]
        self.assertTrue(dummy_hash.startswith("scrypt:"))
        self.assertNotEqual(dummy_hash, user_hash)

    def test_missing_or_wrong_csrf_is_refused_without_counting_as_a_failure(self):
        limiter = AttemptLimiter(clock=self.clock)
        client = self.app(limiter=limiter).test_client()
        client.get("/login")
        for form in ({}, {"csrf": "forged"}):
            response = client.post("/login", data={**form, "email": EMAIL, "password": PASSWORD})
            self.assertEqual(response.status_code, 403)
            self.assertIn("Session expirée", response.get_data(as_text=True))
        self.assertEqual(limiter.size(), 0)
        self.assertEqual(client.get("/").status_code, 302)

    def test_delay_is_keyed_on_the_account_and_address_pair(self):
        client = self.app(trusted_proxies=parse_trusted_proxies("127.0.0.1/32")).test_client()
        for index in range(3):
            for _ in range(5):
                self.assertEqual(login(client, {HEADER: f"203.0.113.{index}"},
                                       email=EMAIL.upper(), password="wrong password!")
                                 .status_code, 401)
        blocked = login(client, {HEADER: "203.0.113.0"}, email=EMAIL, password=PASSWORD)
        self.assertEqual(blocked.status_code, 429)
        self.assertEqual(blocked.headers["Retry-After"], "1")
        other = login(client, {HEADER: "203.0.113.0"}, email="other@example.test",
                      password=PASSWORD)
        self.assertEqual(other.status_code, 401)
        owner = login(client, {HEADER: "198.51.100.1"}, email=EMAIL, password=PASSWORD)
        self.assertEqual(owner.status_code, 302)

    def test_one_hundred_failures_on_the_account_delay_every_address(self):
        client = self.app(trusted_proxies=parse_trusted_proxies("127.0.0.1/32")).test_client()
        for index in range(100):
            login(client, {HEADER: f"203.0.{index // 4}.{index % 4}"}, email=EMAIL,
                  password="wrong password!")
        blocked = login(client, {HEADER: "198.51.100.1"}, email=EMAIL, password=PASSWORD)
        self.assertEqual(blocked.status_code, 429)
        self.assertEqual(blocked.headers["Retry-After"], "60")
        self.clock.now += 60
        owner = login(client, {HEADER: "198.51.100.1"}, email=EMAIL, password=PASSWORD)
        self.assertEqual(owner.status_code, 302)

    def test_logs_never_contain_the_email_or_the_password(self):
        client = self.app().test_client()
        with self.assertLogs("display_control.auth", "INFO") as logs:
            login(client, email=EMAIL, password="wrong password!")
            login(client, email="nobody@example.test", password=PASSWORD)
            login(client, email=EMAIL, password=PASSWORD)
        output = "\n".join(logs.output).lower()
        for secret in (EMAIL.lower(), "nobody@example.test", "example.test", PASSWORD,
                       "wrong password!"):
            self.assertNotIn(secret.lower(), output)
        user_key = self.controller.account_key(EMAIL)
        self.assertIn(f"event=login_ok ip=127.0.0.1 user={user_key}", "\n".join(logs.output))
        self.assertIn(f"event=login_failed ip=127.0.0.1 user={user_key}",
                      "\n".join(logs.output))


class AccountKeyTests(AccountTestCase):
    def test_account_key_is_an_hmac_keyed_by_the_session_secret(self):
        key = self.controller.account_key(EMAIL)
        secret = (self.controller.directory / "session.secret").read_bytes()
        self.assertEqual(key, hmac.new(secret, EMAIL.lower().encode(),
                                       hashlib.sha256).hexdigest()[:16])
        self.assertNotEqual(key, hashlib.sha256(EMAIL.lower().encode()).hexdigest()[:16])
        self.assertEqual(self.controller.account_key("  " + EMAIL.upper()), key)

    def test_controllers_with_different_secrets_give_different_keys(self):
        other = Controller(self.root / "other", "https://127.0.0.1:8780", "0" * 64)
        self.assertNotEqual(other.account_key(EMAIL), self.controller.account_key(EMAIL))
        again = Controller(self.root / "server", "https://127.0.0.1:8780", "0" * 64)
        self.assertEqual(again.account_key(EMAIL), self.controller.account_key(EMAIL))


class SessionCookieTests(AccountTestCase):
    def test_login_sets_a_host_prefixed_lax_cookie_that_expires(self):
        client = self.app(session_hours=3).test_client()
        response = login(client, email=EMAIL, password=PASSWORD)
        cookie = session_cookie(response)
        attributes = [part.strip().lower() for part in cookie.split(";")]
        self.assertIn("secure", attributes)
        self.assertIn("httponly", attributes)
        self.assertIn("samesite=lax", attributes)
        self.assertIn("path=/", attributes)
        self.assertFalse(any(part.startswith("domain=") for part in attributes))
        expires = next(part for part in cookie.split(";") if part.strip().lower()
                       .startswith("expires="))
        expiry = parsedate_to_datetime(expires.split("=", 1)[1])
        self.assertAlmostEqual(expiry.timestamp(),
                               (datetime.now(timezone.utc) + timedelta(hours=3)).timestamp(),
                               delta=60)

    def test_each_authenticated_request_refreshes_the_cookie(self):
        client = self.app().test_client()
        login(client, email=EMAIL, password=PASSWORD)
        client.get("/")
        for _ in range(2):
            response = client.get("/")
            self.assertEqual(response.status_code, 200)
            self.assertIn("Expires=", session_cookie(response))

    def test_legacy_mode_is_unchanged_but_uses_the_same_cookie(self):
        client = create_server_app(self.controller, "short").test_client()
        page = client.get("/login").get_data(as_text=True)
        self.assertNotIn('name="email"', page)
        self.assertIn('name="password"', page)
        failed = login(client, password="wrong")
        self.assertEqual(failed.status_code, 401)
        self.assertIn("Mot de passe incorrect", failed.get_data(as_text=True))
        response = login(client, password="short")
        self.assertEqual(response.status_code, 302)
        self.assertIn("SameSite=Lax", session_cookie(response))
        self.assertEqual(client.get("/").status_code, 200)

    def test_a_legacy_session_does_not_open_the_email_mode(self):
        legacy = create_server_app(self.controller, PASSWORD).test_client()
        login(legacy, password=PASSWORD)
        cookie = legacy.get_cookie("__Host-session")
        client = self.app().test_client()
        client.set_cookie("__Host-session", cookie.value)
        self.assertEqual(client.get("/").status_code, 302)


class ConfigurationTests(unittest.TestCase):
    def test_session_hours(self):
        self.assertEqual(parse_session_hours(""), 12)
        self.assertEqual(parse_session_hours(" 1 "), 1)
        self.assertEqual(parse_session_hours("168"), 168)
        for value in ("0", "169", "-1", "12h", "1.5"):
            with self.assertRaises(SystemExit) as raised:
                parse_session_hours(value)
            self.assertIn("DISPLAY_SESSION_HOURS", str(raised.exception))

    def test_short_password_in_email_mode_stops_the_controller_cleanly(self):
        with tempfile.TemporaryDirectory() as directory, patch.dict(os.environ, {
                "DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": directory,
                "DISPLAY_ADMIN_EMAIL": EMAIL, "DISPLAY_ADMIN_PASSWORD": "elevenchars"},
                clear=True), patch("display_control.__main__.serve",
                                   side_effect=AssertionError("controller started")):
            with self.assertRaises(SystemExit) as raised:
                main()
        self.assertIn("12", str(raised.exception))
        self.assertNotIn("elevenchars", str(raised.exception))


if __name__ == "__main__":
    unittest.main()
