"""CLI d'invalidation après restauration : instance existante arrêtée, rapport sans secrets."""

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
SECRET = "restore-cli-private-value-never-echo"


class RestoreCLITests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="restore-cli-")
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name) / f"private ?mode=ro#{SECRET}"
        self.directory.mkdir()
        self.path = self.directory / "controller.sqlite3"
        schema.migrate(self.path)
        with closing(sqlite3.connect(self.path)) as db, db:
            workspace = db.execute("SELECT id FROM workspaces").fetchone()[0]
            db.execute("INSERT INTO users (id,email,password_hash,created_at,workspace_id) "
                       "VALUES ('account',?,?,1,?)", (f"{SECRET}@example.test", SECRET, workspace))
            db.execute("INSERT INTO auth_sessions VALUES ('session','account',1,9999999999)")
            db.execute("INSERT INTO auth_challenges VALUES ('challenge','account',9999999999,0)")
            db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,"
                       "state,transport,workspace_id,generation) VALUES ('web','','','web',?,?,'paired','web',?,2)",
                       (SECRET, SECRET, workspace))
            db.execute("INSERT INTO reader_sessions (id,surface_id,workspace_id,created_at,refreshed_at,"
                       "expires_at,rotated_at,current_secret_hash,ip,browser_family) "
                       "VALUES ('reader','web',?,1,1,9999999999,1,?,'192.0.2.1','Chrome')", (workspace, SECRET))
            db.execute("INSERT INTO reader_session_secrets VALUES (?,'reader','web',?)", (SECRET, workspace))
            db.execute("INSERT INTO reader_tickets VALUES ('ticket','reader','web',?,2,1,9999999999)", (workspace,))
            db.execute("INSERT INTO reader_pairings VALUES ('pairing','web',?,1,9999999999,'192.0.2.1','Chrome')", (workspace,))
            db.execute("INSERT INTO reader_pairing_requests VALUES "
                       "('anonymous','code','nonce',9999999999,1,1,9999999999,'192.0.2.1','Chrome')")
            for status in ("pending", "received", "applied"):
                db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,"
                           "generation,status,created_at,expires_at) VALUES ('web',?,?,'refresh',1,2,?,1,9999999999)",
                           (status, workspace, status))

    def command(self, *arguments, directory=None):
        environment = {key: value for key, value in os.environ.items() if not key.startswith("DISPLAY_")}
        environment.update({"DISPLAY_DATA_DIR": str(directory or self.directory),
                            "DISPLAY_ROLE": "invalid-role", "DISPLAY_ENTITLEMENTS": "invalid-mode",
                            "DISPLAY_PUBLIC_URL": SECRET, "DISPLAY_READER_URL": SECRET,
                            "DISPLAY_SMTP_PASSWORD": SECRET})
        return subprocess.run([sys.executable, "-m", "display_control", "restore-invalidate", *arguments],
                              cwd=ROOT, env=environment, capture_output=True, text=True, timeout=10)

    def assert_private(self, result):
        output = result.stdout + result.stderr
        for value in (SECRET, str(self.directory), "Traceback", "DISPLAY_"):
            self.assertNotIn(value, output)

    def test_latest_database_is_invalidated_and_reports_only_json_counts_and_backup_name(self):
        result = self.command()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_private(result)
        report = json.loads(result.stdout)
        self.assertEqual(report["schema_version"], schema.LATEST)
        self.assertEqual(report["surfaces"], 1)
        self.assertEqual(report["commands"], {"expired": 1, "unknown": 1})
        self.assertEqual(report["invalidated"], {
            "auth_sessions": 1, "auth_challenges": 1, "reader_sessions": 1,
            "reader_session_secrets": 1, "reader_tickets": 1,
            "reader_pairings": 1, "reader_pairing_requests": 1,
            "email_tokens": 0, "enrolment_tokens": 0, "recovery_codes": 0,
        })
        self.assertEqual(Path(report["backup"]).name, report["backup"])
        self.assertTrue((self.directory / report["backup"]).is_file())
        self.assertEqual({path.name for path in self.directory.iterdir()},
                         {"controller.sqlite3", report["backup"]})
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("SELECT generation FROM displays WHERE id='web'").fetchone(), (3,))
            self.assertEqual(db.execute("SELECT COUNT(*) FROM auth_sessions").fetchone(), (0,))
            self.assertEqual(db.execute("SELECT COUNT(*) FROM users").fetchone(), (1,))

    def test_missing_instance_is_refused_without_creating_a_directory_database_or_certificate(self):
        for directory in (self.directory / "missing", self.directory / "empty"):
            if directory.name == "empty":
                directory.mkdir()
            with self.subTest(directory=directory.name):
                result = self.command(directory=directory)
                self.assertEqual(result.returncode, 1)
                self.assert_private(result)
                self.assertEqual(result.stdout, "")
                self.assertFalse((directory / "controller.sqlite3").exists())
                self.assertEqual(list(directory.iterdir()) if directory.exists() else [], [])

    def test_arguments_are_refused_with_exit_two_before_instance_creation(self):
        missing = self.directory / "missing"
        for arguments in ((SECRET,), ("--directory", SECRET)):
            with self.subTest(arguments_count=len(arguments)):
                result = self.command(*arguments, directory=missing)
                self.assertEqual(result.returncode, 2)
                self.assert_private(result)
                self.assertFalse(missing.exists())

    def test_incompatible_schema_is_refused_without_a_backup_or_mutation(self):
        for version in (schema.LATEST - 1, schema.LATEST + 1):
            with self.subTest(version=version):
                with closing(sqlite3.connect(self.path)) as db:
                    db.execute(f"PRAGMA user_version={version}")
                before = self.path.read_bytes()
                result = self.command()
                self.assertEqual(result.returncode, 1)
                self.assert_private(result)
                self.assertEqual(self.path.read_bytes(), before)
                self.assertEqual([path.name for path in self.directory.iterdir()], ["controller.sqlite3"])


if __name__ == "__main__":
    unittest.main()
