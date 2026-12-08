"""Explicit SaaS registration: new personal spaces, never a claim on the controller."""

import os
import re
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import patch

from werkzeug.security import check_password_hash

from display_control.__main__ import main
from display_control.server import Controller, create_server_app
from support import Clock, csrf_of, login_as
from test_email_accounts import Outbox, PUBLIC_URL

PASSWORD = "correct horse battery"
EMAIL = "alice@example.test"
OTHER_EMAIL = "bob@example.test"
OUTSIDE = {"REMOTE_ADDR": "203.0.113.20"}


class SignupTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        self.clock = Clock()
        self.outbox = Outbox()
        self.controller = Controller(self.directory, "https://controller.example.test", "00" * 32,
                                     clock=self.clock)

    def app(self, **options):
        options.setdefault("signup_enabled", True)
        options.setdefault("mailer", self.outbox)
        options.setdefault("public_url", PUBLIC_URL)
        return create_server_app(self.controller, "", clock=self.clock, **options)

    def signup(self, client, email=EMAIL, password=PASSWORD, *, environ=None, **extra):
        page = client.get("/signup", environ_overrides=environ or OUTSIDE)
        before = len(self.outbox.messages)
        response = client.post("/signup", data={"csrf": csrf_of(page.get_data(as_text=True)),
                                                "email": email, "password": password, **extra},
                               environ_overrides=environ or OUTSIDE)
        # These legacy isolation cases exercise a verified account; pending state has its
        # own route tests. Follow only the proof captured in this test's synthetic outbox.
        if response.status_code == 202 and len(self.outbox.messages) > before:
            body = self.outbox.messages[-1][2]
            match = re.search(r'/join#t=([A-Za-z0-9_-]+)', body)
            if match:
                token = csrf_of(client.get("/join").get_data(as_text=True))
                return client.post("/join", data={"csrf": token, "token": match.group(1), "password": password},
                                   environ_overrides=environ or OUTSIDE)
        return response

    def counts(self):
        with self.controller._db() as db:
            return tuple(db.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]
                         for table in ("users", "workspaces", "auth_sessions"))

    def add_display(self, workspace, ident):
        with self.controller._db() as db:
            db.execute("INSERT INTO displays (id, agent_url, agent_fingerprint, display_id, "
                       "label, ticket, state, workspace_id) "
                       "VALUES (?, 'https://192.0.2.10:8781', 'fingerprint', 'HDMI-1', ?, ?, "
                       "'paired', ?)", (ident, f"private-{ident}", f"ticket-{ident}", workspace))

    def test_signup_is_closed_by_default_and_local_setup_keeps_its_code(self):
        client = self.app(signup_enabled=False).test_client()
        self.assertEqual(client.get("/signup").status_code, 404)
        code = self.controller.setup_code
        self.assertIsNotNone(code)
        page = client.get("/setup", environ_overrides=OUTSIDE).get_data(as_text=True)
        self.assertIn('name="setup_code"', page)
        response = client.post("/setup", data={"csrf": csrf_of(page), "email": EMAIL,
                                               "password": PASSWORD, "confirmation": PASSWORD},
                               environ_overrides=OUTSIDE)
        self.assertEqual(response.status_code, 401)
        self.assertEqual(self.controller.user_count(), 0)

    def test_signup_form_asks_only_for_email_and_password(self):
        page = self.app().test_client().get("/signup")
        self.assertEqual(page.status_code, 200)
        body = page.get_data(as_text=True)
        self.assertEqual(set(re.findall(r'<input\b[^>]*\bname=["\']?([\w-]+)', body)),
                         {"csrf", "email", "password"})
        for absent in ('id="clock"', 'id="date"', 'setup.code', 'setup_code',
                       'configuration initiale', 'administrateur'):
            self.assertNotIn(absent, body.lower())
        self.assertIn('href="/login"', body)
        self.assertIsNone(self.controller.setup_code)
        self.assertFalse((self.directory / "setup.code").exists())

    def test_setup_redirects_to_signup_and_cannot_claim_the_origin(self):
        self.controller.prepare_setup_code()
        app = self.app()
        client = app.test_client()
        answer = client.get("/setup")
        self.assertEqual(answer.status_code, 303)
        self.assertEqual(answer.location, "/signup")
        self.assertFalse((self.directory / "setup.code").exists())
        self.assertEqual(client.post("/setup", data={}).status_code, 404)
        self.signup(client)
        self.assertEqual(app.test_client().get("/setup").location, "/signup")

    def test_first_signup_gets_its_own_space_without_lan_or_origin_screens(self):
        origin = self.controller.origin_workspace()
        self.add_display(origin, "origin-private")
        client = self.app().test_client()
        answer = self.signup(client, email="ALICE@Example.Test", workspace_id=origin,
                             account="admin", next="https://elsewhere.example.test")
        self.assertEqual(answer.status_code, 303)
        self.assertEqual(answer.location, "/")
        user = self.controller.user_by_email(EMAIL)
        self.assertEqual(user["email"], EMAIL)
        self.assertTrue(check_password_hash(user["password_hash"], PASSWORD))
        self.assertEqual(user["config_managed"], 0)
        self.assertNotEqual(user["workspace_id"], origin)
        self.assertFalse(self.controller.lan_access(user["workspace_id"]))
        self.assertEqual(self.controller.rows(user["workspace_id"]), [])
        self.assertEqual(len(self.controller.rows(origin)), 1)
        page = client.get("/")
        self.assertEqual(page.status_code, 200)
        self.assertNotIn("private-origin-private", page.get_data(as_text=True))
        with client.session_transaction() as state:
            sid = state["sid"]
        self.assertEqual(self.controller.session_account(sid, 3600), user["id"])

    def test_two_signup_accounts_cannot_see_each_others_screens(self):
        app = self.app()
        clients = [app.test_client(), app.test_client()]
        for client, email in zip(clients, (EMAIL, OTHER_EMAIL)):
            self.assertEqual(self.signup(client, email=email).status_code, 303)
        first = self.controller.user_by_email(EMAIL)
        second = self.controller.user_by_email(OTHER_EMAIL)
        self.assertNotEqual(first["workspace_id"], second["workspace_id"])
        self.add_display(first["workspace_id"], "alice-screen")
        self.assertIn("private-alice-screen", clients[0].get("/").get_data(as_text=True))
        self.assertNotIn("private-alice-screen", clients[1].get("/").get_data(as_text=True))
        self.assertFalse(self.controller.lan_access(second["workspace_id"]))

    def test_signup_never_reuses_a_deleted_accounts_orphaned_space(self):
        app = self.app()
        self.signup(app.test_client())
        first = self.controller.user_by_email(EMAIL)
        self.add_display(first["workspace_id"], "abandoned-screen")
        with self.controller._db() as db:
            db.execute("DELETE FROM users WHERE id = ?", (first["id"],))
        other = app.test_client()
        self.assertEqual(self.signup(other, email=OTHER_EMAIL).status_code, 303)
        user = self.controller.user_by_email(OTHER_EMAIL)
        self.assertNotEqual(user["workspace_id"], first["workspace_id"])
        self.assertNotIn("private-abandoned-screen", other.get("/").get_data(as_text=True))

    def test_missing_or_wrong_csrf_creates_nothing(self):
        app = self.app()
        client = app.test_client()
        client.get("/signup")
        for data in ({}, {"csrf": "incorrect"}):
            reply = client.post("/signup", data={"email": EMAIL, "password": PASSWORD, **data})
            self.assertEqual(reply.status_code, 403)
        self.assertEqual(self.counts(), (0, 1, 0))

    def test_invalid_credentials_leave_the_database_unchanged(self):
        client = self.app().test_client()
        for email, password in (("invalid", PASSWORD), (EMAIL, "short"),
                                ("x" * 250 + "@example.test", PASSWORD)):
            with self.subTest(email=email):
                self.assertEqual(self.signup(client, email, password).status_code, 400)
                self.assertEqual(self.counts(), (0, 1, 0))

    def test_duplicate_email_changes_neither_credentials_nor_sessions(self):
        app = self.app()
        self.signup(app.test_client())
        before = dict(self.controller.user_by_email(EMAIL))
        counts = self.counts()
        attacker = app.test_client()
        reply = self.signup(attacker, email="ALICE@EXAMPLE.TEST", password="another password!")
        self.assertEqual(reply.status_code, 202)
        self.assertEqual(dict(self.controller.user_by_email(EMAIL)), before)
        self.assertEqual(self.counts(), counts)
        with attacker.session_transaction() as state:
            self.assertNotIn("sid", state)
        self.assertEqual(attacker.get("/").location, "/login")

    def test_a_signed_in_visitor_cannot_register_another_account(self):
        client = self.app().test_client()
        self.signup(client)
        self.assertEqual(client.get("/signup").location, "/")
        before = self.counts()
        answer = client.post("/signup", data={"email": OTHER_EMAIL, "password": PASSWORD})
        self.assertEqual(answer.location, "/")
        self.assertEqual(self.counts(), before)

    def test_success_rotates_the_session_and_preserves_the_screen_claim(self):
        client = self.app().test_client()
        with client.session_transaction() as state:
            state["sid"] = "planted-session"
            state["unrelated"] = "discard-me"
            state["claim_prefill"] = "ABCDEFGH"
        self.assertEqual(self.signup(client).status_code, 303)
        with client.session_transaction() as state:
            self.assertNotEqual(state["sid"], "planted-session")
            self.assertNotIn("unrelated", state)
            self.assertEqual(state["claim_prefill"], "ABCDEFGH")

    def concurrent_signup(self, emails):
        barrier = threading.Barrier(len(emails))
        issued = threading.Barrier(len(emails))
        outboxes = [Outbox() for _ in emails]
        apps = [create_server_app(
            Controller(self.directory, "https://controller.example.test", "00" * 32,
                       clock=self.clock), "", signup_enabled=True, clock=self.clock,
                       mailer=outbox, public_url=PUBLIC_URL)
                for outbox in outboxes]

        def submit(pair):
            app, email, outbox = pair
            client = app.test_client()
            token = csrf_of(client.get("/signup").get_data(as_text=True))
            barrier.wait()
            request = client.post("/signup", data={"csrf": token, "email": email,
                                                   "password": PASSWORD})
            issued.wait()
            if request.status_code != 202:
                return request.status_code
            proof = re.search(r'/join#t=([A-Za-z0-9_-]+)', outbox.messages[-1][2]).group(1)
            token = csrf_of(client.get("/join").get_data(as_text=True))
            return client.post("/join", data={"csrf": token, "token": proof, "password": PASSWORD}).status_code

        with ThreadPoolExecutor(max_workers=len(emails)) as pool:
            return list(pool.map(submit, zip(apps, emails, outboxes)))

    def test_concurrent_duplicate_signup_creates_one_account_and_one_space(self):
        statuses = self.concurrent_signup([EMAIL, EMAIL.upper(), EMAIL, EMAIL.upper()])
        self.assertEqual(sorted(statuses), [303, 400, 400, 400])
        self.assertEqual(self.counts(), (1, 2, 1))

    def test_concurrent_new_accounts_get_distinct_spaces_across_controller_locks(self):
        emails = [f"user{i}@example.test" for i in range(4)]
        self.assertEqual(self.concurrent_signup(emails), [303] * 4)
        users = [self.controller.user_by_email(email) for email in emails]
        self.assertEqual(len({user["workspace_id"] for user in users}), 4)
        self.assertTrue(all(not self.controller.lan_access(user["workspace_id"]) for user in users))
        self.assertEqual(self.counts(), (4, 5, 4))

    def test_failed_user_insert_rolls_back_the_workspace_and_hides_sql(self):
        app = self.app()
        with self.controller._db() as db:
            db.execute("CREATE TRIGGER fail_signup BEFORE INSERT ON users "
                       "BEGIN SELECT RAISE(ABORT, 'private-schema-detail'); END")
        reply = self.signup(app.test_client())
        self.assertEqual(reply.status_code, 503)
        self.assertNotIn("private-schema-detail", reply.get_data(as_text=True))
        self.assertEqual(self.counts(), (0, 1, 0))

    def test_successful_signups_also_exhaust_the_ip_budget_without_blocking_login(self):
        app = self.app()
        for i in range(5):
            answer = self.signup(app.test_client(), email=f"user{i}@example.test")
            self.assertEqual(answer.status_code, 303)
        denied = self.signup(app.test_client(), email=EMAIL)
        self.assertEqual(denied.status_code, 429)
        self.assertGreater(int(denied.headers["Retry-After"]), 0)
        self.assertEqual(self.controller.user_count(), 5)
        login_client = app.test_client()
        csrf = csrf_of(login_client.get("/login", environ_overrides=OUTSIDE).get_data(as_text=True))
        self.assertEqual(login_client.post("/login", environ_overrides=OUTSIDE,
                         data={"csrf": csrf, "email": "user0@example.test", "password": PASSWORD})
                         .status_code, 302)
        self.clock.now += 3601
        self.assertEqual(self.signup(app.test_client()).status_code, 303)

    def test_another_ip_is_not_blocked_by_bad_signup_attempts(self):
        app = self.app()
        for i in range(5):
            self.assertEqual(self.signup(app.test_client(), email=f"invalid{i}").status_code, 400)
        self.assertEqual(self.signup(app.test_client()).status_code, 429)
        self.assertEqual(self.signup(app.test_client(), environ={"REMOTE_ADDR": "203.0.113.21"})
                         .status_code, 303)

    def test_the_signup_body_is_bounded_before_hashing_or_database_writes(self):
        client = self.app().test_client()
        self.assertEqual(self.signup(client, password="x" * 20000).status_code, 413)
        self.assertEqual(self.counts(), (0, 1, 0))

    def test_signup_is_not_combined_with_the_legacy_shared_password(self):
        with self.assertRaises(ValueError):
            create_server_app(self.controller, PASSWORD, signup_enabled=True)
        self.assertEqual(self.counts(), (0, 1, 0))

    def test_configured_operator_and_registered_accounts_keep_their_own_spaces(self):
        app = create_server_app(self.controller, PASSWORD, admin_email="operator@example.test",
                                signup_enabled=True, clock=self.clock,
                                mailer=self.outbox, public_url=PUBLIC_URL)
        operator = self.controller.user_by_email("operator@example.test")
        self.assertTrue(self.controller.lan_access(operator["workspace_id"]))
        self.signup(app.test_client())
        self.assertFalse(self.controller.lan_access(self.controller.user_by_email(EMAIL)["workspace_id"]))
        restarted = create_server_app(self.controller, PASSWORD, admin_email="operator@example.test",
                                      signup_enabled=True, clock=self.clock,
                                      mailer=self.outbox, public_url=PUBLIC_URL)
        self.assertEqual(login_as(restarted.test_client(), EMAIL, PASSWORD).status_code, 302)

    def test_logs_do_not_hold_email_password_session_or_sql(self):
        app = self.app()
        with self.assertLogs("display_control.auth", "INFO") as capture:
            self.signup(app.test_client())
            self.signup(app.test_client(), email=EMAIL.upper())
        text = "\n".join(capture.output)
        self.assertIn("signup_confirmed", text)
        for secret in (EMAIL, EMAIL.upper(), PASSWORD, "INSERT", "SELECT"):
            self.assertNotIn(secret, text)

    def test_login_and_signup_are_linked_only_when_registration_is_enabled(self):
        app = self.app()
        self.assertIn('href="/signup"', app.test_client().get("/login").get_data(as_text=True))
        self.signup(app.test_client())
        closed = create_server_app(self.controller, "")
        self.assertNotIn('href="/signup"', closed.test_client().get("/login").get_data(as_text=True))


class SignupConfigurationTests(unittest.TestCase):
    def startup_app(self, directory, value=None):
        environment = {"DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": str(directory)}
        if value is not None:
            environment["DISPLAY_SIGNUP_ENABLED"] = value
        if value and value.strip().lower() == "true":
            environment.update(DISPLAY_PUBLIC_URL=PUBLIC_URL,
                               DISPLAY_SMTP_HOST="smtp.example.test",
                               DISPLAY_MAIL_FROM="noreply@example.test")
        captured = []

        class StartupStopped(Exception):
            pass

        def stop_before_listening(app, *args, **kwargs):
            captured.append(app)
            raise StartupStopped

        with patch.dict(os.environ, environment, clear=True), patch(
                "display_control.__main__.serve", side_effect=stop_before_listening):
            with self.assertRaises(StartupStopped):
                main([])
        return captured[0]

    def test_cli_enables_the_actual_signup_route_only_with_an_explicit_true(self):
        for value, status in ((None, 404), ("false", 404), ("", 404), ("true", 200),
                              (" TRUE ", 200)):
            with self.subTest(value=value), tempfile.TemporaryDirectory() as directory:
                app = self.startup_app(Path(directory), value)
                self.assertEqual(app.test_client().get("/signup").status_code, status)

    def test_an_unknown_flag_is_refused_before_creating_data(self):
        for value in ("yes", "1", "private-unexpected-value"):
            with self.subTest(value=value), tempfile.TemporaryDirectory() as directory:
                target = Path(directory) / "untouched"
                with patch.dict(os.environ, {"DISPLAY_ROLE": "server",
                                             "DISPLAY_DATA_DIR": str(target),
                                             "DISPLAY_SIGNUP_ENABLED": value}, clear=True):
                    with self.assertRaises(SystemExit) as error:
                        main([])
                self.assertNotIn(value, str(error.exception))
                self.assertFalse(target.exists())


if __name__ == "__main__":
    unittest.main()
