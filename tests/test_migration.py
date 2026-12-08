"""Numbered migrations: version, verified copy before the first step, transactions, refusals."""

import os
import re
import sqlite3
import stat
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

from display_control import schema
from display_control.__main__ import main
from display_control.schema import LATEST, SchemaError, migrate
from display_control.server import Controller

# Schemas as released, rebuilt from history (lot 1: before ef240a4; lot 2: beta aa8aae2).
LOT1_SCHEMA = (
    """CREATE TABLE displays (
        id TEXT PRIMARY KEY, agent_url TEXT NOT NULL, agent_fingerprint TEXT NOT NULL,
        display_id TEXT NOT NULL, label TEXT NOT NULL, ticket TEXT NOT NULL UNIQUE,
        token BLOB, state TEXT NOT NULL, url TEXT NOT NULL DEFAULT '',
        power TEXT NOT NULL DEFAULT 'on', revision INTEGER NOT NULL DEFAULT 0,
        last_error TEXT NOT NULL DEFAULT '', success_views INTEGER NOT NULL DEFAULT 0)""",
    """CREATE TABLE users (
        id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL,
        totp_secret BLOB, totp_last_step INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL)""",
    """CREATE TABLE auth_sessions (
        id_hash TEXT PRIMARY KEY, account TEXT NOT NULL,
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL)""",
    """CREATE TABLE auth_challenges (
        id_hash TEXT PRIMARY KEY, account TEXT NOT NULL, expires_at INTEGER NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0)""",
)
LOT2_SCHEMA = LOT1_SCHEMA + (
    "ALTER TABLE displays ADD COLUMN transport TEXT NOT NULL DEFAULT 'lan'",
    "ALTER TABLE displays ADD COLUMN screen_token_hash TEXT",
    "ALTER TABLE displays ADD COLUMN agent_id TEXT",
    "ALTER TABLE displays ADD COLUMN last_seen INTEGER",
    """CREATE TABLE enrolment_tokens (
        id_hash TEXT PRIMARY KEY, expires_at INTEGER NOT NULL, used_at INTEGER)""",
)
FAR_FUTURE = 4_000_000_000


def build(path: Path, statements, rows) -> None:
    with closing(sqlite3.connect(path)) as db, db:
        for statement in statements:
            db.execute(statement)
        for table, values in rows:
            marks = ",".join("?" * len(values))
            db.execute(f"INSERT INTO {table} ({','.join(values)}) VALUES ({marks})",
                       tuple(values.values()))


LAN_ROW = {"id": "lan-1", "agent_url": "https://192.0.2.11:8781", "agent_fingerprint": "a" * 64,
           "display_id": "VGA-1", "label": "salon · VGA-1", "ticket": "ticket-lan",
           "token": b"sealed", "state": "paired", "url": "https://example.org/", "power": "off",
           "revision": 3}
USER_ROW = {"id": "user-1", "email": "owner@example.test", "password_hash": "scrypt:fake",
            "created_at": 1}
SESSION_ROW = {"id_hash": "h" * 64, "account": "user-1", "created_at": 1,
               "expires_at": FAR_FUTURE}
REMOTE_ROW = {"id": "remote-1", "agent_url": "", "agent_fingerprint": "", "display_id": "HDMI-1",
              "label": "cuisine · HDMI-1", "ticket": "ticket-remote", "state": "paired",
              "transport": "remote", "screen_token_hash": "s" * 64,
              "agent_id": "00000000-0000-4000-8000-000000000001", "last_seen": 5}
TOKEN_ROW = {"id_hash": "t" * 64, "expires_at": FAR_FUTURE}


def table(path: Path, name: str) -> list[dict]:
    db = sqlite3.connect(path)
    db.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in db.execute(f"SELECT * FROM {name} ORDER BY rowid")]
    finally:
        db.close()


def version(path: Path) -> int:
    db = sqlite3.connect(path)
    try:
        return db.execute("PRAGMA user_version").fetchone()[0]
    finally:
        db.close()


class MigrationCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.path = self.directory / "controller.sqlite3"

    def backups(self) -> list[Path]:
        return sorted(self.directory.glob("controller.sqlite3.v*.bak"))

    def lot1(self):
        build(self.path, LOT1_SCHEMA, [("displays", LAN_ROW), ("users", USER_ROW),
                                       ("auth_sessions", SESSION_ROW)])

    def lot2(self):
        build(self.path, LOT2_SCHEMA, [("displays", LAN_ROW), ("displays", REMOTE_ROW),
                                       ("users", USER_ROW), ("auth_sessions", SESSION_ROW),
                                       ("enrolment_tokens", TOKEN_ROW)])


class ExecutorTests(MigrationCase):
    def test_a_new_database_reaches_the_last_version_without_a_copy(self):
        self.assertIsNone(migrate(self.path))
        self.assertEqual(version(self.path), LATEST)
        self.assertEqual(self.backups(), [])

    def test_a_lot_1_copy_keeps_every_value_and_gains_the_remote_schema(self):
        self.lot1()
        migrate(self.path)
        self.assertEqual(version(self.path), LATEST)
        (display,) = table(self.path, "displays")
        self.assertEqual({key: display[key] for key in LAN_ROW}, LAN_ROW)
        self.assertEqual(display["transport"], "lan")
        self.assertEqual({key: table(self.path, "users")[0][key] for key in USER_ROW}, USER_ROW)
        self.assertEqual(table(self.path, "auth_sessions"), [SESSION_ROW])
        self.assertEqual(table(self.path, "enrolment_tokens"), [])

    def test_a_lot_2_copy_keeps_every_value(self):
        self.lot2()
        migrate(self.path)
        lan, remote = table(self.path, "displays")
        self.assertEqual({key: lan[key] for key in LAN_ROW}, LAN_ROW)
        self.assertEqual({key: remote[key] for key in REMOTE_ROW}, REMOTE_ROW)
        self.assertEqual([{key: row[key] for key in TOKEN_ROW}
                          for row in table(self.path, "enrolment_tokens")], [TOKEN_ROW])

    def test_a_verified_private_copy_is_taken_before_the_first_step(self):
        self.lot2()
        before = {name: table(self.path, name) for name in ("displays", "users",
                                                             "enrolment_tokens")}
        copy = migrate(self.path, clock=lambda: 86400.0)
        self.assertEqual(self.backups(), [copy])
        self.assertEqual(copy.name, "controller.sqlite3.v0-19700102T000000Z.bak")
        self.assertEqual(stat.S_IMODE(copy.stat().st_mode), 0o600)
        self.assertEqual(version(copy), 0)
        for name, rows in before.items():
            self.assertEqual(table(copy, name), rows, name)

    def test_running_again_changes_nothing_and_takes_no_copy(self):
        self.lot2()
        migrate(self.path)
        after = {name: table(self.path, name) for name in ("displays", "users")}
        self.assertIsNone(migrate(self.path))
        self.assertEqual(len(self.backups()), 1)
        self.assertEqual({name: table(self.path, name) for name in after}, after)

    def test_a_failing_step_is_rolled_back_whole_and_replays_later(self):
        self.lot2()

        def half_done(db, now):
            db.execute("ALTER TABLE displays ADD COLUMN half TEXT")
            raise RuntimeError("stopped in the middle")

        def complete(db, now):
            db.execute("ALTER TABLE displays ADD COLUMN half TEXT")

        steps = schema.STEPS
        with self.assertRaisesRegex(RuntimeError, "stopped"):
            migrate(self.path, steps=steps + (half_done,))
        self.assertEqual(version(self.path), LATEST)
        self.assertNotIn("half", table(self.path, "displays")[0])
        migrate(self.path, steps=steps + (complete,))
        self.assertEqual(version(self.path), LATEST + 1)
        self.assertIn("half", table(self.path, "displays")[0])

    def test_a_copy_that_fails_its_check_stops_the_migration(self):
        self.lot2()
        with patch("display_control.schema._copy_problem", return_value="integrity_check"):
            with self.assertRaisesRegex(SchemaError, "integrity_check"):
                migrate(self.path)
        self.assertEqual(version(self.path), 0)
        self.assertEqual(self.backups(), [])

    def test_a_copy_that_cannot_be_written_stops_the_migration(self):
        self.lot2()
        with patch("display_control.schema.os.open", side_effect=OSError("disk full")):
            with self.assertRaisesRegex(SchemaError, "disk full"):
                migrate(self.path)
        self.assertEqual(version(self.path), 0)

    def test_the_copy_check_sees_a_missing_table_or_another_version(self):
        self.lot2()
        source = sqlite3.connect(self.path)
        other = self.directory / "other.sqlite3"
        build(other, LOT1_SCHEMA, [])
        copy = sqlite3.connect(other)
        try:
            self.assertIn("schema", schema._copy_problem(source, copy, 0))
            self.assertIn("version", schema._copy_problem(source, copy, 1))
            self.assertEqual(schema._copy_problem(source, source, 0), "")
        finally:
            source.close()
            copy.close()

    def test_a_newer_database_is_refused_untouched(self):
        self.lot2()
        db = sqlite3.connect(self.path)
        db.execute(f"PRAGMA user_version = {LATEST + 1}")
        db.close()
        before = table(self.path, "displays")
        with self.assertRaisesRegex(SchemaError, "newer"):
            migrate(self.path)
        self.assertEqual(table(self.path, "displays"), before)
        self.assertEqual(self.backups(), [])


def workspaces(path: Path) -> list[dict]:
    return table(path, "workspaces")


class WorkspaceStepTests(MigrationCase):
    """Spec lot 5 §3.13 and I15: one origin workspace holds everything that existed."""

    def test_a_new_database_gets_a_single_origin_workspace_with_lan_access(self):
        migrate(self.path)
        (origin,) = workspaces(self.path)
        self.assertEqual(origin["lan_access"], 1)
        self.assertEqual(len(origin["id"]), 36)

    def test_every_row_of_a_lot_2_copy_lands_in_the_origin_workspace_unchanged(self):
        self.lot2()
        migrate(self.path)
        (origin,) = workspaces(self.path)
        lan, remote = table(self.path, "displays")
        self.assertEqual({key: lan[key] for key in LAN_ROW}, LAN_ROW)
        self.assertEqual({key: remote[key] for key in REMOTE_ROW}, REMOTE_ROW)
        (token,) = table(self.path, "enrolment_tokens")
        (user,) = table(self.path, "users")
        for row in (lan, remote, token, user):
            self.assertEqual(row["workspace_id"], origin["id"])
        self.assertEqual(table(self.path, "auth_sessions"), [SESSION_ROW])

    def test_the_account_that_existed_stays_under_the_configuration_rules_it_had(self):
        # Before this release sync_admin rewrote or removed any account: keeping that power
        # over the existing one keeps a changed DISPLAY_ADMIN_EMAIL from leaving it usable.
        self.lot2()
        migrate(self.path)
        self.assertEqual(table(self.path, "users")[0]["config_managed"], 1)

    def test_a_row_without_workspace_or_moved_to_another_one_is_refused(self):
        self.lot2()
        migrate(self.path)
        (origin,) = workspaces(self.path)
        db = sqlite3.connect(self.path)
        self.addCleanup(db.close)
        db.execute("INSERT INTO workspaces (id, created_at) VALUES ('other', 1)")
        refused = (
            ("INSERT INTO displays (id, agent_url, agent_fingerprint, display_id, label, ticket, "
             "state) VALUES ('new', '', '', 'VGA-9', '', 'ticket-new', 'paired')", ()),
            ("INSERT INTO enrolment_tokens (id_hash, expires_at) VALUES ('x', 1)", ()),
            ("INSERT INTO users (id, email, password_hash, created_at) "
             "VALUES ('u2', 'second@example.test', 'h', 1)", ()),
            ("UPDATE displays SET workspace_id = NULL WHERE id = 'lan-1'", ()),
            ("UPDATE displays SET workspace_id = 'other' WHERE id = 'lan-1'", ()),
            ("UPDATE enrolment_tokens SET workspace_id = 'other'", ()),
            ("UPDATE users SET workspace_id = NULL", ()),
        )
        for statement, values in refused:
            with self.subTest(statement=statement), self.assertRaises(sqlite3.IntegrityError):
                db.execute(statement, values)
        lan = table(self.path, "displays")[0]
        self.assertEqual(lan["workspace_id"], origin["id"])

    def test_one_account_per_workspace(self):
        self.lot2()
        migrate(self.path)
        (origin,) = workspaces(self.path)
        db = sqlite3.connect(self.path)
        self.addCleanup(db.close)
        with self.assertRaises(sqlite3.IntegrityError):
            db.execute("INSERT INTO users (id, email, password_hash, created_at, workspace_id) "
                       "VALUES ('u2', 'second@example.test', 'h', 1, ?)", (origin["id"],))

    def test_the_copy_taken_before_this_step_opens_with_the_previous_release(self):
        self.lot2()
        migrate(self.path, steps=schema.STEPS[:1])
        before = {name: table(self.path, name) for name in ("displays", "users",
                                                             "enrolment_tokens")}
        copy = migrate(self.path)
        self.assertEqual(version(copy), 1)
        # The previous release has one step: it opens the copy as it is and refuses the
        # migrated database, so the way back is restoring the copy (spec §3.13, R7).
        self.assertIsNone(migrate(copy, steps=schema.STEPS[:1]))
        for name, rows in before.items():
            self.assertEqual(table(copy, name), rows, name)
        with self.assertRaisesRegex(SchemaError, "newer"):
            migrate(self.path, steps=schema.STEPS[:1])


class ControllerStartupTests(MigrationCase):
    def test_the_controller_opens_a_lot_2_copy(self):
        self.lot2()
        controller = Controller(self.directory, "https://127.0.0.1:8780", "0" * 64)
        self.assertEqual(version(controller.db_path), LATEST)
        self.assertEqual(len(self.backups()), 1)

    def test_a_newer_database_stops_the_controller_with_a_clear_message(self):
        self.lot2()
        db = sqlite3.connect(self.path)
        db.execute(f"PRAGMA user_version = {LATEST + 1}")
        db.close()
        environment = {"DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": str(self.directory)}
        with patch.dict(os.environ, environment, clear=True), patch(
                "display_control.__main__.serve",
                side_effect=AssertionError("controller started")):
            with self.assertRaises(SystemExit) as raised:
                main([])
        self.assertRegex(str(raised.exception), re.compile("newer", re.I))




class PlanMigrationTests(unittest.TestCase):
    def test_v2_copy_is_preserved_before_adding_the_generic_plan_table(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "controller.sqlite3"
            migrate(path, steps=schema.STEPS[:2])
            before = {name: table(path, name) for name in
                      ("workspaces", "displays", "users", "enrolment_tokens")}
            copy = migrate(path, steps=schema.STEPS[:3])
            self.assertIsNotNone(copy)
            self.assertEqual(version(copy), 2)
            self.assertEqual(version(path), 3)
            for name, expected in before.items():
                self.assertEqual(table(path, name), expected)
            self.assertEqual(table(path, "workspace_plans"), [])
            with closing(sqlite3.connect(path)) as db:
                columns = {row[1] for row in db.execute("PRAGMA table_info(workspace_plans)")}
            self.assertEqual(columns, {"workspace_id", "max_screens", "source", "updated_at"})


if __name__ == "__main__":
    unittest.main()
