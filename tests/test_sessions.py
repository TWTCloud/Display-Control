"""Server-side sessions: revocation, sliding expiry and what the database keeps."""

import hashlib
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from display_control.common import ensure_certificate
from display_control.security import AttemptLimiter
from display_control.server import Controller, create_server_app
from support import Clock, csrf_of

EMAIL = "Demo@Example.test"
PASSWORD = "correct horse battery"
LEGACY_PASSWORD = "short"
HOUR = 3600


class SessionTestCase(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        _, _, self.fingerprint = ensure_certificate(self.root / "server", "server", "127.0.0.1")
        self.clock = Clock(1_700_000_000.0)
        self.controller = self.new_controller()

    def tearDown(self):
        self.temporary.cleanup()

    def new_controller(self):
        return Controller(self.root / "server", "https://127.0.0.1:8780", self.fingerprint,
                          clock=self.clock)

    def app(self, password=PASSWORD, email=EMAIL, controller=None, **options):
        options.setdefault("limiter", AttemptLimiter(clock=self.clock))
        return create_server_app(controller or self.controller, password, admin_email=email,
                                 clock=self.clock, **options)

    def legacy_app(self):
        return self.app(password=LEGACY_PASSWORD, email="")

    def login(self, client, password=PASSWORD, email=EMAIL):
        form = {"csrf": csrf_of(client.get("/login").get_data(as_text=True)),
                "password": password}
        if email:
            form["email"] = email
        response = client.post("/login", data=form)
        self.assertEqual(response.headers["Location"], "/")
        return response

    def csrf(self, client) -> str:
        return csrf_of(client.get("/").get_data(as_text=True))

    def sid(self, client) -> str:
        with client.session_transaction() as session:
            return session["sid"]

    def sessions(self):
        with closing(sqlite3.connect(self.controller.db_path)) as db, db:
            db.row_factory = sqlite3.Row
            return [dict(row) for row in db.execute("SELECT * FROM auth_sessions")]


class RevocationTests(SessionTestCase):
    def test_cookie_replayed_after_logout_is_refused(self):
        client = self.app().test_client()
        self.login(client)
        csrf = self.csrf(client)
        stolen = client.get_cookie("__Host-session").value
        self.assertEqual(client.post("/logout", data={"csrf": csrf}).headers["Location"],
                         "/login")
        client.set_cookie("__Host-session", stolen)
        self.assertEqual(client.get("/").headers["Location"], "/login")
        replayed = client.post("/displays/x/refresh", data={"csrf": csrf})
        self.assertEqual(replayed.status_code, 303)
        self.assertEqual(replayed.headers["Location"], "/login")
        self.assertEqual(self.sessions(), [])

    def test_logout_ends_only_the_current_device(self):
        app = self.legacy_app()
        phone, kiosk = app.test_client(), app.test_client()
        self.login(phone, LEGACY_PASSWORD, email="")
        self.login(kiosk, LEGACY_PASSWORD, email="")
        phone.post("/logout", data={"csrf": self.csrf(phone)})
        self.assertEqual(phone.get("/").headers["Location"], "/login")
        self.assertEqual(kiosk.get("/").status_code, 200)

    def test_cookie_carries_the_session_id_only(self):
        client = self.app().test_client()
        self.login(client)
        with client.session_transaction() as session:
            self.assertEqual(set(session) - {"csrf", "_permanent"}, {"sid"})

    def test_database_keeps_only_a_hash_of_the_session_id(self):
        client = self.app().test_client()
        self.login(client)
        sid = self.sid(client)
        [row] = self.sessions()
        self.assertEqual(row["id_hash"], hashlib.sha256(sid.encode()).hexdigest())
        self.assertEqual(row["account"], self.controller.user_by_email(EMAIL)["id"])
        with open(self.controller.db_path, "rb") as database:
            self.assertNotIn(sid.encode(), database.read())

    def test_changed_password_ends_every_session_but_a_restart_keeps_them(self):
        client = self.app().test_client()
        self.login(client)
        cookie = client.get_cookie("__Host-session").value
        restarted = self.app(controller=self.new_controller()).test_client()
        restarted.set_cookie("__Host-session", cookie)
        self.assertEqual(restarted.get("/").status_code, 200)
        changed = self.app(password="another long passphrase",
                           controller=self.new_controller()).test_client()
        changed.set_cookie("__Host-session", cookie)
        self.assertEqual(changed.get("/").headers["Location"], "/login")
        self.assertEqual(client.get("/").headers["Location"], "/login")
        self.assertEqual(self.sessions(), [])


class ExpiryTests(SessionTestCase):
    def test_session_expires_after_inactivity_and_slides_with_activity(self):
        client = self.app(session_hours=1).test_client()
        self.login(client)
        self.clock.now += HOUR - 100
        self.assertEqual(client.get("/").status_code, 200)
        self.clock.now += HOUR - 100
        self.assertEqual(client.get("/").status_code, 200)
        self.clock.now += HOUR
        self.assertEqual(client.get("/").headers["Location"], "/login")

    def test_sliding_expiry_is_written_at_most_once_a_minute(self):
        client = self.app(session_hours=1).test_client()
        self.login(client)
        created = self.sessions()[0]["expires_at"]
        self.assertEqual(created, int(self.clock.now) + HOUR)
        self.clock.now += 60
        client.get("/")
        self.assertEqual(self.sessions()[0]["expires_at"], created)
        self.clock.now += 1
        client.get("/")
        self.assertEqual(self.sessions()[0]["expires_at"], int(self.clock.now) + HOUR)

    def test_expired_session_posting_a_form_is_sent_to_the_login_page(self):
        client = self.app(session_hours=1).test_client()
        self.login(client)
        csrf = self.csrf(client)
        self.clock.now += HOUR
        response = client.post("/displays/x/refresh", data={"csrf": csrf})
        self.assertEqual(response.status_code, 303)
        self.assertEqual(response.headers["Location"], "/login")

    def test_email_mode_lasts_session_hours_and_password_mode_thirty_one_days(self):
        email_app = self.app(session_hours=3)
        self.login(email_app.test_client())
        [row] = self.sessions()
        self.assertEqual(row["expires_at"] - row["created_at"], 3 * HOUR)
        self.assertEqual(email_app.permanent_session_lifetime.total_seconds(), 3 * HOUR)
        legacy_app = self.legacy_app()
        self.login(legacy_app.test_client(), LEGACY_PASSWORD, email="")
        row = next(row for row in self.sessions() if row["account"] == "admin")
        self.assertEqual(row["expires_at"] - row["created_at"], 31 * 24 * HOUR)
        self.assertEqual(legacy_app.permanent_session_lifetime.total_seconds(),
                         31 * 24 * HOUR)

    def test_expired_sessions_are_purged_at_startup_and_at_each_login(self):
        client = self.app(session_hours=1).test_client()
        self.login(client)
        self.clock.now += HOUR
        self.new_controller()
        self.assertEqual(self.sessions(), [])
        self.login(client)
        self.clock.now += HOUR
        self.login(self.app(session_hours=1).test_client())
        self.assertEqual(len(self.sessions()), 1)


if __name__ == "__main__":
    unittest.main()
