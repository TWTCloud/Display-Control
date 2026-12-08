"""Optional TOTP second factor: activation, two-step login, replay, reset."""

import hashlib
import io
import os
import re
import sqlite3
import tempfile
import unittest
from contextlib import closing, redirect_stdout
from pathlib import Path
from unittest.mock import patch

from display_control import totp
from display_control.__main__ import main
from display_control.common import ensure_certificate
from display_control.security import AttemptLimiter
from display_control.server import Controller, create_server_app, reset_totp
from support import Clock, csrf_of

EMAIL = "Demo@Example.test"
PASSWORD = "correct horse battery"


class TotpTestCase(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        _, _, fingerprint = ensure_certificate(self.root / "server", "server", "127.0.0.1")
        self.clock = Clock(1_700_000_000.0)
        self.controller = Controller(self.root / "server", "https://127.0.0.1:8780", fingerprint,
                                     clock=self.clock)
        self.limiter_clock = Clock(1000.0)
        self.limiter = AttemptLimiter(clock=self.limiter_clock)
        self.flask_app = create_server_app(self.controller, PASSWORD, admin_email=EMAIL,
                                           limiter=self.limiter, clock=self.clock)
        self.user_id = self.controller.user_by_email(EMAIL)["id"]
        self.user_key = self.controller.account_key(EMAIL)
        self.secret = ""

    def tearDown(self):
        self.temporary.cleanup()

    def client(self):
        return self.flask_app.test_client()

    def code(self, offset: int = 0) -> str:
        return totp.code_at(self.secret, int(self.clock.now // 30) + offset)

    def next_step(self):
        self.clock.now += 30

    def enable(self):
        self.secret = totp.generate_secret()
        self.controller.enable_totp(self.user_id, self.secret, 0)

    def password(self, client, password=PASSWORD):
        page = client.get("/login").get_data(as_text=True)
        return client.post("/login", data={"csrf": csrf_of(page), "email": EMAIL,
                                           "password": password})

    def second_step(self, client, code):
        page = client.get("/login/totp")
        if page.status_code != 200:
            page = client.get("/login")
        return client.post("/login/totp", data={"csrf": csrf_of(page.get_data(as_text=True)),
                                                "code": code})

    def login(self, client):
        self.assertEqual(self.password(client).headers["Location"], "/login/totp")
        self.assertEqual(self.second_step(client, self.code()).headers["Location"], "/")

    def account_post(self, client, path, **form):
        page = client.get("/account").get_data(as_text=True)
        return client.post(path, data={"csrf": csrf_of(page), **form})

    def challenges(self):
        with closing(sqlite3.connect(self.controller.db_path)) as db, db:
            db.row_factory = sqlite3.Row
            return [dict(row) for row in db.execute("SELECT * FROM auth_challenges")]

    def stored(self):
        with closing(sqlite3.connect(self.controller.db_path)) as db, db:
            return db.execute("SELECT totp_secret, totp_last_step FROM users").fetchone()


class ActivationTests(TotpTestCase):
    def test_full_flow_activation_logout_and_two_step_login(self):
        client = self.client()
        self.assertEqual(self.password(client).headers["Location"], "/")
        self.assertIn('href="/account"', client.get("/").get_data(as_text=True))
        page = client.get("/account").get_data(as_text=True)
        self.assertIn("désactivé", page)
        self.assertIn('action="/account/totp/start"', page)

        with self.assertLogs("display_control.auth", "INFO") as logs:
            self.assertEqual(self.account_post(client, "/account/totp/start").status_code, 302)
            page = client.get("/account").get_data(as_text=True)
            self.assertIn('src="data:image/png;base64,', page)
            self.secret = re.search(r'<code class="totp-secret">([A-Z2-7]+)</code>', page).group(1)
            self.assertIn('action="/account/totp/enable"', page)
            self.assertIn('autocomplete="one-time-code"', page)
            wrong = f"{(int(self.code()) + 1) % 1_000_000:06d}"
            refused = self.account_post(client, "/account/totp/enable", code=wrong)
            self.assertEqual(refused.status_code, 400)
            self.assertIsNone(self.stored()[0])
            enabled = self.account_post(client, "/account/totp/enable", code=self.code())
            self.assertEqual(enabled.headers["Location"], "/account")
            self.assertEqual(self.stored()[1], int(self.clock.now // 30))
            page = client.get("/account").get_data(as_text=True)
            self.assertIn("activé", page)
            self.assertIn('action="/account/totp/disable"', page)
            self.assertNotIn(self.secret, page)

            self.account_post(client, "/logout")
            self.assertEqual(self.password(client).headers["Location"], "/login/totp")
            self.assertEqual(client.get("/").headers["Location"], "/login")
            form = client.get("/login/totp").get_data(as_text=True)
            self.assertIn('name="code"', form)
            self.assertIn('inputmode="text"', form)
            self.assertIn('code de secours', form)
            self.assertIn('autocomplete="one-time-code"', form)
            self.assertEqual(self.second_step(client, self.code()).status_code, 401)
            self.next_step()
            self.assertEqual(self.second_step(client, self.code()).headers["Location"], "/")
            self.assertEqual(client.get("/").status_code, 200)
        output = "\n".join(logs.output)
        self.assertIn(f"auth event=totp_enabled ip=127.0.0.1 user={self.user_key}", output)
        self.assertIn(f"auth event=totp_failed ip=127.0.0.1 user={self.user_key}", output)
        self.assertIn(f"auth event=totp_ok ip=127.0.0.1 user={self.user_key}", output)
        for secret in (self.secret, self.code(), self.code(-1), EMAIL.lower(), PASSWORD):
            self.assertNotIn(secret.lower(), output.lower())

    def test_secret_is_stored_encrypted(self):
        client = self.client()
        self.password(client)
        self.account_post(client, "/account/totp/start")
        page = client.get("/account").get_data(as_text=True)
        self.secret = re.search(r'<code class="totp-secret">([A-Z2-7]+)</code>', page).group(1)
        session_cookie = client.get_cookie("__Host-session").value
        self.assertNotIn(self.secret, session_cookie)
        self.account_post(client, "/account/totp/enable", code=self.code())
        raw = self.stored()[0]
        self.assertIsInstance(raw, bytes)
        self.assertNotIn(self.secret.encode(), raw)
        self.assertEqual(self.controller.cipher.decrypt(raw).decode(), self.secret)
        with open(self.controller.db_path, "rb") as database:
            self.assertNotIn(self.secret.encode(), database.read())

    def test_enabling_ends_the_other_sessions_but_not_the_current_one(self):
        client, other = self.client(), self.client()
        self.password(client)
        self.password(other)
        self.account_post(client, "/account/totp/start")
        page = client.get("/account").get_data(as_text=True)
        self.secret = re.search(r'<code class="totp-secret">([A-Z2-7]+)</code>', page).group(1)
        self.account_post(client, "/account/totp/enable", code=self.code())
        self.assertEqual(other.get("/").headers["Location"], "/login")
        self.assertEqual(client.get("/").status_code, 200)

    def test_stale_setup_in_the_session_cannot_replace_an_active_secret(self):
        client = self.client()
        self.password(client)
        self.account_post(client, "/account/totp/start")
        page = client.get("/account").get_data(as_text=True)
        pending = re.search(r'<code class="totp-secret">([A-Z2-7]+)</code>', page).group(1)
        self.enable()
        before = self.stored()
        response = client.post("/account/totp/enable", data={
            "csrf": csrf_of(page), "code": totp.code_at(pending, int(self.clock.now // 30))})
        self.assertEqual(response.headers["Location"], "/account")
        self.assertEqual(self.stored(), before)

    def test_account_forms_require_the_csrf_token(self):
        client = self.client()
        self.password(client)
        for path in ("/account/totp/start", "/account/totp/enable", "/account/totp/disable"):
            self.assertEqual(client.post(path, data={"code": "123456"}).status_code, 403, path)


class TwoStepLoginTests(TotpTestCase):
    def setUp(self):
        super().setUp()
        self.enable()

    def test_password_alone_opens_nothing(self):
        client = self.client()
        self.assertEqual(self.password(client).headers["Location"], "/login/totp")
        self.assertEqual(client.get("/").headers["Location"], "/login")
        self.assertEqual(client.get("/account").headers["Location"], "/login")
        page = client.get("/login/totp").get_data(as_text=True)
        for path in ("/pair", "/displays/x/refresh", "/account/totp/disable", "/logout"):
            response = client.post(path, data={"csrf": csrf_of(page), "password": PASSWORD,
                                               "code": self.code()})
            self.assertEqual(response.status_code, 303, path)
            self.assertEqual(response.headers["Location"], "/login", path)

    def test_login_totp_without_a_password_step_goes_back_to_login(self):
        client = self.client()
        self.assertEqual(client.get("/login/totp").headers["Location"], "/login")
        page = client.get("/login").get_data(as_text=True)
        response = client.post("/login/totp", data={"csrf": csrf_of(page), "code": self.code()})
        self.assertEqual(response.headers["Location"], "/login")
        self.assertEqual(client.get("/").headers["Location"], "/login")

    def test_login_totp_requires_the_csrf_token(self):
        client = self.client()
        self.password(client)
        self.assertEqual(client.post("/login/totp", data={"code": self.code()}).status_code, 403)

    def test_wrong_code_is_refused_generically_and_counted_by_the_limiter(self):
        client = self.client()
        self.password(client)
        for _ in range(9):
            self.limiter.record_failure("127.0.0.1")
        wrong = f"{(int(self.code()) + 1) % 1_000_000:06d}"
        refused = self.second_step(client, wrong)
        self.assertEqual(refused.status_code, 401)
        self.assertIn("Code incorrect", refused.get_data(as_text=True))
        blocked = self.second_step(client, self.code())
        self.assertEqual(blocked.status_code, 429)
        self.assertEqual(blocked.headers["Retry-After"], "600")
        self.assertEqual(client.get("/").headers["Location"], "/login")

    def test_pending_state_expires_after_five_minutes(self):
        client = self.client()
        self.password(client)
        csrf = csrf_of(client.get("/login/totp").get_data(as_text=True))
        self.clock.now += 300
        expired = client.post("/login/totp", data={"csrf": csrf, "code": self.code()})
        self.assertEqual(expired.headers["Location"], "/login")
        self.assertEqual(self.challenges(), [])
        self.assertEqual(client.get("/login/totp").headers["Location"], "/login")
        self.assertEqual(client.get("/").headers["Location"], "/login")

    def test_pending_state_still_valid_just_before_five_minutes(self):
        client = self.client()
        self.password(client)
        self.clock.now += 299
        self.assertEqual(self.second_step(client, self.code()).headers["Location"], "/")

    def test_five_wrong_codes_end_the_pending_state(self):
        client = self.client()
        self.password(client)
        wrong = f"{(int(self.code()) + 1) % 1_000_000:06d}"
        for _ in range(4):
            self.assertEqual(self.second_step(client, wrong).status_code, 401)
        self.assertEqual(self.second_step(client, wrong).headers["Location"], "/login")
        self.assertEqual(self.second_step(client, self.code()).headers["Location"], "/login")
        self.assertEqual(client.get("/").headers["Location"], "/login")
        blocked = self.password(client)
        self.assertEqual(blocked.status_code, 429)
        self.assertIn("Retry-After", blocked.headers)

    def test_replaying_an_earlier_cookie_does_not_reset_the_attempt_count(self):
        client = self.client()
        self.password(client)
        csrf = csrf_of(client.get("/login/totp").get_data(as_text=True))
        earlier = client.get_cookie("__Host-session").value
        wrong = f"{(int(self.code()) + 1) % 1_000_000:06d}"
        answers = []
        for attempt in range(8):
            client.set_cookie("__Host-session", earlier)
            response = client.post("/login/totp", data={"csrf": csrf, "code": wrong})
            answers.append(response.status_code)
            if attempt < 4:
                self.assertEqual(self.challenges()[0]["attempts"], attempt + 1)
            else:
                self.assertEqual(response.headers["Location"], "/login")
                self.assertEqual(self.challenges(), [])
            # Keeps the per-address delay out of the way: only the challenge is tested.
            self.limiter_clock.now += 61
        self.assertEqual(answers, [401] * 4 + [302] * 4)
        client.set_cookie("__Host-session", earlier)
        right = client.post("/login/totp", data={"csrf": csrf, "code": self.code()})
        self.assertEqual(right.headers["Location"], "/login")
        self.assertEqual(client.get("/").headers["Location"], "/login")

    def test_challenge_is_kept_hashed_on_the_server_and_ended_by_success(self):
        client = self.client()
        self.password(client)
        with client.session_transaction() as session:
            challenge = session["challenge"]
            self.assertNotIn("totp_pending", session)
        [row] = self.challenges()
        self.assertEqual(row["id_hash"], hashlib.sha256(challenge.encode()).hexdigest())
        self.assertEqual(row["account"], self.user_id)
        self.assertEqual(row["expires_at"], int(self.clock.now) + 300)
        with open(self.controller.db_path, "rb") as database:
            self.assertNotIn(challenge.encode(), database.read())
        self.assertEqual(self.second_step(client, self.code()).headers["Location"], "/")
        self.assertEqual(self.challenges(), [])

    def test_a_used_code_cannot_be_replayed(self):
        first = self.client()
        self.login(first)
        second = self.client()
        self.password(second)
        self.assertEqual(self.second_step(second, self.code()).status_code, 401)
        self.assertEqual(self.second_step(second, self.code(-1)).status_code, 401)
        self.assertEqual(second.get("/").headers["Location"], "/login")

    def test_two_clients_racing_with_the_same_code_only_one_wins(self):
        clients = [self.client(), self.client()]
        for client in clients:
            self.password(client)
        code = self.code()
        statuses = [self.second_step(client, code).status_code for client in clients]
        self.assertEqual(statuses, [302, 401])

    def test_concurrent_checks_that_read_the_same_state_accept_a_code_once(self):
        stale = self.controller.user(self.user_id)
        with patch.object(self.controller, "user", return_value=stale):
            results = [self.controller.check_totp(self.user_id, self.code(), now=self.clock.now)
                       for _ in range(2)]
        self.assertEqual(results, [True, False])

    def test_prefill_survives_the_second_step(self):
        client = self.client()
        with client.session_transaction() as session:
            session["pair_prefill"] = {"code": "123456", "agent_url": "https://10.0.0.2:8781",
                                       "agent_fingerprint": "a" * 64, "display_id": "VGA-1"}
        self.login(client)
        self.assertIn("name=code value='123456'", client.get("/").get_data(as_text=True))


class DisableTests(TotpTestCase):
    def setUp(self):
        super().setUp()
        self.enable()
        self.browser = self.client()
        self.login(self.browser)
        self.next_step()

    def disable(self, password, code):
        return self.account_post(self.browser, "/account/totp/disable",
                                 password=password, code=code)

    def test_disable_requires_the_password_and_a_code(self):
        wrong = f"{(int(self.code()) + 1) % 1_000_000:06d}"
        with self.assertLogs("display_control.auth", "INFO") as logs:
            self.assertEqual(self.disable("wrong password!", self.code()).status_code, 401)
            self.assertEqual(self.disable(PASSWORD, wrong).status_code, 401)
            self.assertEqual(self.disable(PASSWORD, "").status_code, 401)
            self.assertIsNotNone(self.stored()[0])
            self.assertEqual(self.disable(PASSWORD, self.code()).headers["Location"], "/account")
        self.assertIsNone(self.stored()[0])
        self.assertIn(f"auth event=totp_disabled ip=127.0.0.1 user={self.user_key}",
                      "\n".join(logs.output))
        self.assertIn("désactivé", self.browser.get("/account").get_data(as_text=True))
        self.account_post(self.browser, "/logout")
        self.assertEqual(self.password(self.browser).headers["Location"], "/")

    def test_disabling_ends_the_other_sessions_but_not_the_current_one(self):
        other = self.client()
        self.login(other)
        self.next_step()
        self.assertEqual(self.disable(PASSWORD, self.code()).headers["Location"], "/account")
        self.assertEqual(other.get("/").headers["Location"], "/login")
        self.assertEqual(self.browser.get("/").status_code, 200)

    def test_failed_disables_are_limited(self):
        for _ in range(9):
            self.limiter.record_failure("127.0.0.1")
        self.assertEqual(self.disable("wrong password!", self.code()).status_code, 401)
        blocked = self.disable(PASSWORD, self.code())
        self.assertEqual(blocked.status_code, 429)
        self.assertIn("Retry-After", blocked.headers)
        self.assertIsNotNone(self.stored()[0])


class ResetTests(TotpTestCase):
    def test_reset_then_login_in_one_step(self):
        self.enable()
        self.assertTrue(reset_totp(self.controller.directory, "  " + EMAIL.upper()))
        self.assertEqual(self.stored(), (None, 0))
        client = self.client()
        self.assertEqual(self.password(client).headers["Location"], "/")
        self.assertEqual(client.get("/").status_code, 200)

    def test_unknown_account_or_missing_database(self):
        self.assertFalse(reset_totp(self.controller.directory, "nobody@example.test"))
        empty = self.root / "empty"
        empty.mkdir()
        self.assertFalse(reset_totp(empty, EMAIL))
        self.assertEqual(list(empty.iterdir()), [])

    def test_command_line_resets_without_starting_anything(self):
        self.enable()
        environment = {"DISPLAY_DATA_DIR": str(self.controller.directory)}
        with patch.dict(os.environ, environment, clear=True), \
                patch("display_control.__main__.serve",
                      side_effect=AssertionError("server started")):
            output = io.StringIO()
            with redirect_stdout(output):
                self.assertEqual(main(["reset-totp", EMAIL]), 0)
            self.assertIn("TOTP réinitialisé", output.getvalue())
            output = io.StringIO()
            with redirect_stdout(output):
                self.assertEqual(main(["reset-totp", "nobody@example.test"]), 1)
            self.assertIn("introuvable", output.getvalue())
        self.assertEqual(self.stored(), (None, 0))


class ModeTests(TotpTestCase):
    def test_without_totp_login_stays_in_one_step(self):
        client = self.client()
        self.assertEqual(self.password(client).headers["Location"], "/")
        self.assertEqual(client.get("/").status_code, 200)

    def test_password_only_mode_has_no_totp_routes(self):
        client = create_server_app(self.controller, "short").test_client()
        page = client.get("/login").get_data(as_text=True)
        client.post("/login", data={"csrf": csrf_of(page), "password": "short"})
        self.assertEqual(client.get("/").status_code, 200)
        self.assertNotIn('href="/account"', client.get("/").get_data(as_text=True))
        for path in ("/account", "/login/totp"):
            self.assertEqual(client.get(path).status_code, 404, path)
        for path in ("/login/totp", "/account/totp/start", "/account/totp/enable",
                     "/account/totp/disable"):
            self.assertEqual(client.post(path).status_code, 404, path)


if __name__ == "__main__":
    unittest.main()
