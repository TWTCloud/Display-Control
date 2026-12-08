"""Photographie opérateur en lecture seule : usage compté et plans résolus sans donnée privée."""

from __future__ import annotations

import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from display_control import schema

ROOT = Path(__file__).resolve().parents[1]
A = "00000000-0000-4000-8000-000000000001"
B = "00000000-0000-4000-8000-000000000002"
C = "00000000-0000-4000-8000-000000000003"
D = "00000000-0000-4000-8000-000000000004"
E = "00000000-0000-4000-8000-000000000005"
NOW = 1_700_000_000
DAY = 86400
SECRET = "usage-report-private-data-never-echo"


def usage_api():
    from display_control import usage

    return usage


class UsageCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="usage-report-")
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name) / f"private ?mode=ro#{SECRET}"
        self.directory.mkdir()
        self.path = self.directory / "controller.sqlite3"
        schema.migrate(self.path)
        self.sequence = 0
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("UPDATE workspaces SET id=?", (A,))
            db.execute("INSERT INTO workspaces VALUES (?,1,0)", (B,))
            db.execute("INSERT INTO users (id,email,password_hash,created_at,workspace_id) "
                       "VALUES ('account',?,?,1,?)", (f"{SECRET}@example.test", SECRET, A))

    def workspace(self, workspace):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("INSERT INTO workspaces VALUES (?,1,0)", (workspace,))

    def screen(self, transport="remote", workspace=A, state="paired"):
        self.sequence += 1
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,"
                       "token,state,url,power,transport,workspace_id,last_seen) "
                       "VALUES (?,?,?,?,?,?,?,?,?,'off',?,?,0)",
                       (f"screen-{self.sequence}", f"https://{SECRET}.example.test", SECRET,
                        SECRET, SECRET, f"ticket-{self.sequence}", SECRET.encode(), state,
                        f"https://{SECRET}.example.test/content", transport, workspace))

    def plan(self, maximum, workspace=A, period_end=None):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("INSERT OR REPLACE INTO workspace_plans "
                       "(workspace_id,max_screens,source,updated_at,period_end) VALUES (?,?,?,1,?)",
                       (workspace, maximum, SECRET, period_end))

    def report(self, **options):
        config = {"mode": "limits", "default_max_screens": 2, "grace_days": 2, "clock": lambda: NOW}
        config.update(options)
        return usage_api().usage_report(self.path, **config)

    def files(self):
        return {path.name: (path.read_bytes(), path.stat().st_mtime_ns)
                for path in self.directory.iterdir() if path.is_file()}


class UsageReportTests(UsageCase):
    def test_counts_remote_and_web_per_workspace_even_offline_without_exporting_private_fields(self):
        self.screen("remote", state="offline")
        self.screen("web", state="offline")
        self.screen("lan")
        self.screen("unknown-transport")
        self.screen("remote", B)
        report = self.report()
        self.assertEqual(report, {"generated_at": NOW, "mode": "limits", "workspaces": [
            {"workspace_id": A, "remote_screens": 1, "web_screens": 1, "used": 2,
             "plan_present": False, "stored_max_screens": None, "effective_max_screens": 2,
             "state": "active", "period_end": None, "over_limit": False},
            {"workspace_id": B, "remote_screens": 1, "web_screens": 0, "used": 1,
             "plan_present": False, "stored_max_screens": None, "effective_max_screens": 2,
             "state": "active", "period_end": None, "over_limit": False},
        ]})
        self.assertNotIn(SECRET, json.dumps(report))

    def test_default_overage_unlimited_grace_and_lapsed_plans_use_the_existing_resolution(self):
        for workspace in (C, D, E):
            self.workspace(workspace)
        self.plan(1, B)
        self.plan(None, C)
        self.plan(5, D, NOW - 1)
        self.plan(9, E, NOW - 3 * DAY)
        for workspace, count in ((B, 2), (C, 2), (D, 1), (E, 3)):
            for _ in range(count):
                self.screen("remote", workspace)
        rows = {row["workspace_id"]: row for row in self.report()["workspaces"]}
        for workspace, expected in (
            (A, (False, None, 2, "active", None, False, 0)),
            (B, (True, 1, 1, "active", None, True, 2)),
            (C, (True, None, None, "unlimited", None, False, 2)),
            (D, (True, 5, 5, "grace", NOW - 1, False, 1)),
            (E, (True, 9, 2, "lapsed", NOW - 3 * DAY, True, 3)),
        ):
            with self.subTest(workspace=workspace):
                row = rows[workspace]
                self.assertEqual(tuple(row[key] for key in ("plan_present", "stored_max_screens",
                    "effective_max_screens", "state", "period_end", "over_limit", "used")), expected)

    def test_allow_all_counts_explicitly_but_reports_no_effective_limit_or_overage(self):
        self.screen()
        self.screen("web")
        self.plan(0, period_end=0)
        row = self.report(mode="allow_all", default_max_screens=None, grace_days=0)["workspaces"][0]
        self.assertEqual((row["used"], row["stored_max_screens"], row["state"], row["period_end"]),
                         (2, 0, "lapsed", 0))
        self.assertIsNone(row["effective_max_screens"])
        self.assertFalse(row["over_limit"])

    def test_empty_workspace_set_returns_an_empty_snapshot(self):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("DELETE FROM users")
            db.execute("DELETE FROM workspaces")
        self.assertEqual(self.report(), {"generated_at": NOW, "mode": "limits", "workspaces": []})

    def test_readonly_snapshot_creates_no_journal_backup_or_other_file_and_changes_no_database_bytes(self):
        self.screen()
        self.plan(1)
        before = self.files()
        self.path.chmod(0o444)
        try:
            self.assertEqual(self.report()["workspaces"][0]["used"], 1)
            self.assertEqual(self.files(), before)
        finally:
            self.path.chmod(0o600)

    def test_uncommitted_changes_in_another_connection_are_never_reported(self):
        self.screen()
        self.plan(2)
        with closing(sqlite3.connect(self.path, isolation_level=None)) as writer:
            writer.execute("BEGIN IMMEDIATE")
            writer.execute("UPDATE workspace_plans SET max_screens=0 WHERE workspace_id=?", (A,))
            writer.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,state,transport,workspace_id) "
                           "VALUES ('pending','','','web','private','pending','paired','web',?)", (A,))
            row = self.report()["workspaces"][0]
            self.assertEqual((row["stored_max_screens"], row["effective_max_screens"], row["used"]), (2, 2, 1))
            writer.rollback()

    def test_wal_snapshot_keeps_plans_and_counts_consistent_when_a_writer_commits_mid_report(self):
        self.screen()
        self.plan(2)
        calls = []
        with closing(sqlite3.connect(self.path, isolation_level=None)) as writer:
            self.assertEqual(writer.execute("PRAGMA journal_mode=WAL").fetchone()[0], "wal")

            def clock_after_snapshot_starts():
                calls.append(1)
                writer.execute("BEGIN IMMEDIATE")
                writer.execute("UPDATE workspace_plans SET max_screens=9 WHERE workspace_id=?", (A,))
                writer.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,state,transport,workspace_id) "
                               "VALUES ('concurrent','','','web','private','concurrent','paired','web',?)", (A,))
                writer.commit()
                return NOW

            report = self.report(clock=clock_after_snapshot_starts)
            row = report["workspaces"][0]
            self.assertEqual((row["stored_max_screens"], row["effective_max_screens"], row["used"]), (2, 2, 1))
            self.assertEqual(writer.execute("SELECT max_screens FROM workspace_plans WHERE workspace_id=?", (A,)).fetchone(), (9,))
            self.assertEqual(writer.execute("SELECT COUNT(*) FROM displays WHERE workspace_id=?", (A,)).fetchone(), (2,))
        self.assertEqual(calls, [1])
        self.assertEqual(report["generated_at"], NOW)

    def test_older_and_future_schemas_are_refused_without_migration_or_mutation(self):
        for version in (0, schema.LATEST - 1, schema.LATEST + 1):
            with self.subTest(version=version):
                with closing(sqlite3.connect(self.path)) as db:
                    db.execute(f"PRAGMA user_version={version}")
                before = self.files()
                with self.assertRaises(ValueError) as caught:
                    self.report()
                self.assertNotIn(SECRET, str(caught.exception))
                self.assertEqual(self.files(), before)

    def test_corrupt_plan_and_non_uuid_workspace_fail_without_exporting_private_data(self):
        self.plan(2)
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("PRAGMA ignore_check_constraints=ON")
            db.execute("UPDATE workspace_plans SET max_screens=? WHERE workspace_id=?", (SECRET, A))
        with self.assertRaises(ValueError) as caught:
            self.report()
        self.assertNotIn(SECRET, str(caught.exception))
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("UPDATE workspace_plans SET max_screens=2 WHERE workspace_id=?", (A,))
            db.execute("INSERT INTO workspaces VALUES (?,1,0)", (f"{SECRET}@example.test",))
        with self.assertRaises(ValueError) as caught:
            self.report()
        self.assertNotIn(SECRET, str(caught.exception))

    def test_missing_tables_and_database_are_reported_without_sqlite_details_or_file_creation(self):
        missing = self.directory / "missing" / "controller.sqlite3"
        with self.assertRaises(ValueError) as caught:
            usage_api().usage_report(missing, mode="limits", default_max_screens=2)
        self.assertNotIn(str(self.directory), str(caught.exception))
        self.assertFalse(missing.parent.exists())
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("DROP TABLE displays")
        with self.assertRaises(ValueError) as caught:
            self.report()
        self.assertNotIn("no such table", str(caught.exception))

    def test_invalid_mode_defaults_grace_or_clock_are_refused_without_creating_a_file(self):
        missing = self.directory / "missing.sqlite3"
        for options in ({"mode": SECRET}, {"default_max_screens": None},
                        {"default_max_screens": True}, {"default_max_screens": -1},
                        {"grace_days": True}, {"grace_days": -1},
                        {"clock": lambda: float("nan")}):
            config = {"mode": "limits", "default_max_screens": 2, "clock": lambda: NOW}
            config.update(options)
            with self.subTest(fields=tuple(options)), self.assertRaises(ValueError) as caught:
                usage_api().usage_report(missing, **config)
            self.assertNotIn(SECRET, str(caught.exception))
        self.assertFalse(missing.exists())


class UsageReportCommandTests(UsageCase):
    def command(self, *arguments, directory=None):
        environment = {key: value for key, value in os.environ.items() if not key.startswith("DISPLAY_")}
        environment.update({"DISPLAY_DATA_DIR": str(directory or self.directory), "DISPLAY_ROLE": "invalid",
                            "DISPLAY_ENTITLEMENTS": "limits", "DISPLAY_DEFAULT_MAX_SCREENS": "2",
                            "DISPLAY_GRACE_DAYS": "0", "DISPLAY_SIGNUP_ENABLED": SECRET,
                            "DISPLAY_PUBLIC_URL": SECRET, "DISPLAY_READER_URL": SECRET,
                            "DISPLAY_SMTP_PASSWORD": SECRET})
        return subprocess.run([sys.executable, "-m", "display_control", "usage-report", *arguments],
                              cwd=ROOT, env=environment, text=True, capture_output=True, timeout=10)

    def test_cli_emits_json_without_startup_effects_or_personal_data(self):
        self.screen("web", state="offline")
        self.plan(7, period_end=0)
        before = self.files()
        result = self.command()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn(SECRET, result.stdout + result.stderr)
        report = json.loads(result.stdout)
        self.assertIs(type(report["generated_at"]), int)
        self.assertEqual(report["mode"], "limits")
        row = report["workspaces"][0]
        self.assertEqual((row["workspace_id"], row["used"], row["stored_max_screens"],
                          row["effective_max_screens"], row["state"]), (A, 1, 7, 2, "lapsed"))
        self.assertEqual(self.files(), before)

    def test_cli_rejects_arguments_including_month_and_never_creates_a_missing_instance(self):
        missing = self.directory / "missing"
        for arguments in ((SECRET,), ("--month", "2026-10")):
            with self.subTest(argument_count=len(arguments)):
                result = self.command(*arguments, directory=missing)
                self.assertEqual(result.returncode, 2)
                self.assertNotIn(SECRET, result.stdout + result.stderr)
                self.assertFalse(missing.exists())

    def test_cli_missing_database_returns_one_with_static_stderr_and_no_startup(self):
        missing = self.directory / "missing"
        result = self.command(directory=missing)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        for value in (SECRET, str(self.directory), "DISPLAY_ROLE", "Traceback"):
            self.assertNotIn(value, result.stderr)
        self.assertFalse(missing.exists())


if __name__ == "__main__":
    unittest.main()
