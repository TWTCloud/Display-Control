"""Workspaces (spec lot 5 §3.1 to §3.3): who owns the origin workspace, where rows land, and
how a session finds its account."""

import tempfile
import unittest
from pathlib import Path

from display_control import schema, totp
from display_control.schema import SchemaError
from display_control.server import Controller, create_account, create_server_app
from support import ACCOUNT_PASSWORD as PASSWORD, Clock, login_as


class WorkspaceCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.controller = Controller(Path(temporary.name), "https://10.0.0.1:8780", "00" * 32,
                                     clock=Clock(1000.0))
        self.origin = self.controller.origin_workspace()

    def users(self) -> dict[str, dict]:
        with self.controller._db() as db:
            return {row["email"]: dict(row) for row in db.execute("SELECT * FROM users")}

    def workspace_count(self) -> int:
        with self.controller._db() as db:
            return db.execute("SELECT COUNT(*) FROM workspaces").fetchone()[0]

    def lan_access(self, workspace: str) -> int:
        with self.controller._db() as db:
            return db.execute("SELECT lan_access FROM workspaces WHERE id = ?",
                              (workspace,)).fetchone()[0]


class OriginWorkspaceTests(WorkspaceCase):
    def test_the_account_created_by_the_setup_adopts_the_origin_workspace(self):
        self.controller.create_first_user("first@example.test", PASSWORD)
        user = self.users()["first@example.test"]
        self.assertEqual(user["workspace_id"], self.origin)
        self.assertEqual(user["config_managed"], 0)
        self.assertEqual(self.workspace_count(), 1)

    def test_the_configured_account_adopts_the_origin_workspace(self):
        create_server_app(self.controller, PASSWORD, admin_email="admin@example.test")
        user = self.users()["admin@example.test"]
        self.assertEqual(user["workspace_id"], self.origin)
        self.assertEqual(user["config_managed"], 1)

    def test_a_new_configured_address_takes_the_origin_workspace_over(self):
        create_server_app(self.controller, PASSWORD, admin_email="old@example.test")
        create_server_app(self.controller, PASSWORD, admin_email="new@example.test")
        self.assertEqual(list(self.users()), ["new@example.test"])
        self.assertEqual(self.users()["new@example.test"]["workspace_id"], self.origin)
        self.assertEqual(self.workspace_count(), 1)

    def test_the_password_only_mode_creates_no_account_and_no_workspace(self):
        create_server_app(self.controller, "short")
        self.assertEqual(self.users(), {})
        self.assertEqual(self.workspace_count(), 1)


class CreateAccountTests(WorkspaceCase):
    """The account made on the machine (spec §3.12), the way D2 and D5 get a second account."""

    def create(self, email: str, password: str = PASSWORD):
        return create_account(self.controller.directory, email, password)

    def test_the_first_account_adopts_the_origin_workspace(self):
        ident = self.create(" First@Example.test ")
        user = self.users()["first@example.test"]
        self.assertEqual((user["id"], user["workspace_id"], user["config_managed"]),
                         (ident, self.origin, 0))
        self.assertEqual(self.workspace_count(), 1)

    def test_a_further_account_gets_a_workspace_of_its_own_off_the_lan(self):
        self.controller.create_first_user("first@example.test", PASSWORD)
        self.create("second@example.test")
        second = self.users()["second@example.test"]["workspace_id"]
        self.assertNotEqual(second, self.origin)
        self.assertEqual(self.lan_access(second), 0)
        self.assertEqual(self.lan_access(self.origin), 1)

    def test_an_address_already_in_use_creates_nothing(self):
        self.assertIsNotNone(self.create("first@example.test"))
        self.assertIsNone(self.create(" FIRST@example.test "))
        self.assertEqual(list(self.users()), ["first@example.test"])
        self.assertEqual(self.workspace_count(), 1)

    def test_an_invalid_address_or_a_short_password_is_refused(self):
        for email, password in (("no-at-sign", PASSWORD), ("a b@example.test", PASSWORD),
                                ("x@example.test", "elevenchars")):
            with self.subTest(email=email), self.assertRaises(ValueError):
                self.create(email, password)
        self.assertEqual(self.users(), {})

    def test_a_missing_or_outdated_database_is_refused_and_never_created(self):
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(SchemaError):
                create_account(Path(directory), "first@example.test", PASSWORD)
            self.assertEqual(list(Path(directory).iterdir()), [])
            schema.migrate(Path(directory) / "controller.sqlite3", steps=schema.STEPS[:1])
            with self.assertRaises(SchemaError):
                create_account(Path(directory), "first@example.test", PASSWORD)


class SessionAccountTests(WorkspaceCase):
    """Spec §3.2, rule 1: the account, then its workspace, come from the session row alone."""

    def signed_in(self, app, email: str):
        client = app.test_client()
        self.assertEqual(login_as(client, email).status_code, 302)
        return client

    def session_accounts(self) -> list[str]:
        with self.controller._db() as db:
            return [row[0] for row in db.execute("SELECT account FROM auth_sessions")]

    def test_a_session_belongs_to_the_account_that_signed_in(self):
        self.controller.create_first_user("first@example.test", PASSWORD)
        second = create_account(self.controller.directory, "second@example.test", PASSWORD)
        self.signed_in(create_server_app(self.controller, ""), "second@example.test")
        self.assertEqual(self.session_accounts(), [second])

    def test_the_account_page_shows_the_account_of_the_session(self):
        first = self.controller.create_first_user("first@example.test", PASSWORD)
        create_account(self.controller.directory, "second@example.test", PASSWORD)
        self.controller.enable_totp(first, totp.generate_secret(), 0)
        client = self.signed_in(create_server_app(self.controller, ""), "second@example.test")
        self.assertIn("Le second facteur est désactivé", client.get("/account").get_data(as_text=True))

    def test_i04_a_session_ends_with_its_account(self):
        app = create_server_app(self.controller, PASSWORD, admin_email="admin@example.test")
        client = self.signed_in(app, "admin@example.test")
        self.assertEqual(client.get("/").status_code, 200)
        with self.controller._db() as db:
            db.execute("DELETE FROM users")
        self.assertEqual(client.get("/").status_code, 302)
        self.assertEqual(client.get("/account").status_code, 302)

    def test_only_the_configured_account_has_its_password_set_by_the_configuration(self):
        app = create_server_app(self.controller, PASSWORD, admin_email="admin@example.test")
        create_account(self.controller.directory, "second@example.test", PASSWORD)
        configured = self.signed_in(app, "admin@example.test").get("/account")
        other = self.signed_in(app, "second@example.test").get("/account")
        self.assertNotIn("/account/password", configured.get_data(as_text=True))
        self.assertIn('action="/account/password"', other.get_data(as_text=True))


if __name__ == "__main__":
    unittest.main()
