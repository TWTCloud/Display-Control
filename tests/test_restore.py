"""Offline restore invalidation preserves configuration and retires every old session."""

import json
import secrets
import shutil
import sqlite3
import stat
import tempfile
import unittest
import uuid
from contextlib import closing
from functools import partial
from pathlib import Path
from unittest.mock import patch

from werkzeug.security import generate_password_hash

from display_control import schema
from display_control.common import DisplayError
from display_control.email_accounts import EmailAccounts, EmailTokenError
from display_control.reader_protocol import MAX_SAFE_INTEGER
from display_control.reader_service import ReaderService
from display_control.recovery_codes import consume_code, replace_codes
from display_control.remote_hub import Link, RemoteHub
from display_control.restore import RestoreError, restore_invalidate
from display_control.security import token_hash
from display_control.server import Controller, insert_account
from support import Clock


ORIGIN = "https://reader.example.test"
ADMIN = "https://admin.example.test"
AUTH_TABLES = ("auth_sessions", "auth_challenges", "reader_sessions", "reader_session_secrets",
               "reader_tickets", "reader_pairings", "reader_pairing_requests",
               "email_tokens", "enrolment_tokens", "recovery_codes")
PASSWORD = "correct horse battery"


class RestoreTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "instance"
        self.clock = Clock(1_700_000_000)
        self.controller = Controller(self.root, ADMIN, "unused", clock=self.clock)
        self.workspace = self.controller.origin_workspace()
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces VALUES ('other',1,0)")
            for account, workspace in (("owner", self.workspace), ("second", "other")):
                db.execute("INSERT INTO users (id,email,password_hash,created_at,workspace_id) "
                           "VALUES (?,?,?,1,?)", (account, account + "@example.test", "test-hash", workspace))
            db.execute("INSERT INTO workspace_plans (workspace_id,max_screens,source,updated_at) "
                       "VALUES ('other',5,'manual',1)")
        self.admin_cookie = self.controller.create_session("owner", 3600)
        self.controller.create_challenge("owner", 300)
        self.service = ReaderService(self.controller, ORIGIN, ADMIN)
        self.email_proofs = {purpose: secrets.token_urlsafe(32) for purpose in ("signup", "recovery")}
        self.remote = RemoteHub(self.controller, ADMIN)
        self.enrolment = self.remote.create_enrolment_token(self.workspace)
        with self.controller._write() as db:
            self.backup_codes = replace_codes(db, "owner", self.controller.session_secret, now=int(self.clock()))
            db.execute("UPDATE users SET totp_secret=?,totp_last_step=4 WHERE id='owner'",
                       (self.controller.cipher.encrypt(b"test-only-totp-material"),))
            for purpose, token in self.email_proofs.items():
                db.execute("INSERT INTO email_tokens (id_hash,purpose,email,password_hash,user_id,expires_at) "
                           "VALUES (?,?,?,?,?,?)", (token_hash(token), purpose,
                            "signup@example.test" if purpose == "signup" else "owner@example.test",
                            generate_password_hash(PASSWORD, method="pbkdf2:sha256:1000"),
                            None if purpose == "signup" else "owner", int(self.clock()) + 3600))
        self.display, self.reader, self.ticket = self.paired(self.workspace)
        self.other, self.other_reader, _ = self.paired("other")
        self.pending = self.service.pairing(origin=ORIGIN, ip="192.0.2.3")
        claimed = self.service.pairing(origin=ORIGIN, ip="192.0.2.4")
        self.service.claim(self.workspace, claimed.payload["code"], "À échanger")
        with self.controller._write() as db:
            db.execute("UPDATE displays SET url=?,revision=17,applied_revision=16 WHERE id=? AND workspace_id=?",
                       ("https://content.example.test/?private=fixture-only", self.other["id"], "other"))
            for workspace, surface in ((self.workspace, self.display), ("other", self.other)):
                for status in ("pending", "received", "applied", "failed", "expired", "unknown"):
                    db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,"
                               "generation,instance,status,created_at,expires_at,received_at) "
                               "VALUES (?,?,?,'reload_content',0,1,'test-instance',?,?,?,?)",
                               (surface["id"], str(uuid.uuid4()), workspace, status, int(self.clock()),
                                int(self.clock()) + 90, int(self.clock()) if status == "received" else None))

    def paired(self, workspace):
        pending = self.service.pairing(origin=ORIGIN, ip="192.0.2.1")
        display = self.service.claim(workspace, pending.payload["code"], "Salle")
        credentials = self.service.pairing(pairing_cookie=pending.pairing_cookie,
            csrf_token=pending.payload["csrf_token"], origin=ORIGIN)
        ticket = self.service.ticket(credentials.reader_cookie, credentials.payload["csrf_token"], ORIGIN)
        return display, credentials, ticket.payload["ticket"]

    def rows(self, table):
        with self.controller._db() as db:
            return [dict(row) for row in db.execute(f"SELECT * FROM {table} ORDER BY rowid")]

    def snapshot(self):
        with self.controller._db() as db:
            tables = [row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")]
        return {table: self.rows(table) for table in tables}

    def restore(self):
        return restore_invalidate(self.root, clock=self.clock)

    def test_restore_invalidates_sessions_and_tickets_in_both_workspaces(self):
        report = self.restore()
        self.assertEqual(report["schema_version"], schema.LATEST)
        for table in AUTH_TABLES:
            self.assertEqual(self.rows(table), [], table)
            self.assertGreater(report["invalidated"][table], 0, table)
        self.assertIsNone(self.controller.session_account(self.admin_cookie, 3600))
        for cookie in (self.reader.reader_cookie, self.other_reader.reader_cookie):
            with self.assertRaises(DisplayError) as raised:
                self.service.authenticate(cookie)
            self.assertEqual(raised.exception.code, "session_expired")
        with self.assertRaises(DisplayError):
            self.service.consume_ticket(self.reader.reader_cookie, self.ticket)

    def test_restore_preserves_both_workspaces_and_config_but_advances_generations(self):
        before = self.snapshot()
        report = self.restore()
        for table in ("users", "workspaces", "workspace_plans"):
            self.assertEqual(self.rows(table), before[table], table)
        after = self.rows("displays")
        self.assertEqual(report["surfaces"], len(after))
        for old, new in zip(before["displays"], after):
            self.assertEqual(new["generation"], old["generation"] + 1)
            self.assertEqual(new["restore_pending"], 1)
            self.assertEqual({key: value for key, value in new.items() if key not in ("generation", "restore_pending")},
                             {key: value for key, value in old.items() if key not in ("generation", "restore_pending")})
        self.assertEqual(self.controller.row("other", self.other["id"])["revision"], 17)

    def test_restore_marks_only_unfinished_commands_and_never_claims_applied(self):
        before = self.rows("commands")
        report = self.restore()
        after = self.rows("commands")
        self.assertEqual(report["commands"], {"expired": 2, "unknown": 2})
        for old, new in zip(before, after):
            expected = {"pending": "expired", "received": "unknown"}.get(old["status"], old["status"])
            self.assertEqual(new["status"], expected)

    def test_verified_backup_is_private_and_contains_the_complete_pre_mutation_state(self):
        before = self.snapshot()
        report = self.restore()
        backup = self.root / report["backup"]
        self.assertEqual(backup.parent, self.root)
        self.assertEqual(stat.S_IMODE(backup.stat().st_mode), 0o600)
        with closing(sqlite3.connect(backup)) as db:
            self.assertEqual(db.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], schema.LATEST)
            db.row_factory = sqlite3.Row
            for table, rows in before.items():
                self.assertEqual([dict(row) for row in db.execute(f"SELECT * FROM {table} ORDER BY rowid")], rows)
        serialized = json.dumps(report)
        for private in (self.admin_cookie, self.reader.reader_cookie, self.ticket,
                        self.pending.payload["code"], "fixture-only", "owner@example.test", str(self.root)):
            self.assertNotIn(private, serialized)

    def test_restoring_earlier_backup_cannot_resurrect_a_revoked_reader(self):
        saved = self.root.parent / "saved.sqlite3"
        with self.controller._db() as db, closing(sqlite3.connect(saved)) as destination:
            db.backup(destination)
        self.service.revoke(self.workspace, self.display["id"])
        shutil.copyfile(saved, self.controller.db_path)
        self.restore()
        with self.assertRaises(DisplayError) as raised:
            self.service.authenticate(self.reader.reader_cookie)
        self.assertEqual(raised.exception.code, "session_expired")
        self.assertEqual(self.controller.row("other", self.other["id"])["revision"], 17)

    def test_failure_during_last_update_rolls_back_all_invalidation(self):
        with self.controller._write() as db:
            db.execute("CREATE TRIGGER refuse_generation BEFORE UPDATE OF generation ON displays "
                       "BEGIN SELECT RAISE(ABORT,'test rollback'); END")
        before = self.snapshot()
        with self.assertRaises(RestoreError):
            self.restore()
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(self.service.authenticate(self.reader.reader_cookie).surface_id, self.display["id"])

    def test_failed_backup_leaves_every_row_unchanged_and_error_has_no_path(self):
        before = self.snapshot()
        with patch("display_control.schema._back_up", side_effect=schema.SchemaError("private/path")):
            with self.assertRaises(RestoreError) as raised:
                self.restore()
        self.assertNotIn("private", str(raised.exception))
        self.assertEqual(self.snapshot(), before)

    def test_generation_overflow_refuses_whole_operation_without_mutating_data(self):
        with self.controller._write() as db:
            db.execute("UPDATE displays SET generation=? WHERE workspace_id=? AND id=?",
                       (MAX_SAFE_INTEGER, self.workspace, self.display["id"]))
        before = self.snapshot()
        with self.assertRaises(RestoreError):
            self.restore()
        self.assertEqual(self.snapshot(), before)

    def test_verified_backup_runs_while_other_writers_are_excluded(self):
        locked = []
        real_backup = schema._back_up
        def backup(source, path, version, clock):
            with closing(sqlite3.connect(path, timeout=0, isolation_level=None)) as competing:
                try:
                    competing.execute("BEGIN IMMEDIATE")
                except sqlite3.OperationalError as error:
                    locked.append("locked" in str(error))
                else:
                    competing.rollback()
                    locked.append(False)
            return real_backup(source, path, version, clock)
        with patch("display_control.schema._back_up", side_effect=backup):
            self.restore()
        self.assertEqual(locked, [True])

    def test_failed_backup_integrity_check_refuses_invalidation_and_removes_bad_copy(self):
        before = self.snapshot()
        with patch("display_control.schema._copy_problem", return_value="test integrity failure"):
            with self.assertRaises(RestoreError):
                self.restore()
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.root.glob("*.bak")), [])

    def test_wal_database_is_backed_up_through_sqlite_and_can_be_invalidated(self):
        with self.controller._db() as db:
            self.assertEqual(db.execute("PRAGMA journal_mode=WAL").fetchone()[0], "wal")
        report = self.restore()
        with closing(sqlite3.connect(self.root / report["backup"])) as db:
            self.assertEqual(db.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
            self.assertGreater(db.execute("SELECT COUNT(*) FROM reader_sessions").fetchone()[0], 0)
        self.assertEqual(self.rows("reader_sessions"), [])

    def test_operation_uses_no_migration_or_controller_initialization(self):
        with patch("display_control.schema.migrate", side_effect=AssertionError("no migration")), \
                patch.object(Controller, "__init__", side_effect=AssertionError("no controller initialization")):
            self.restore()
        self.assertEqual(self.rows("auth_sessions"), [])

    def test_incompatible_schema_is_neither_migrated_nor_changed(self):
        for version in (schema.LATEST - 1, schema.LATEST + 1):
            with self.subTest(version=version):
                with self.controller._write() as db:
                    db.execute(f"PRAGMA user_version={version}")
                before = self.snapshot()
                with self.assertRaises(RestoreError):
                    self.restore()
                self.assertEqual(self.snapshot(), before)
                with self.controller._db() as db:
                    self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], version)

    def test_missing_database_does_not_create_directories_database_or_keys(self):
        missing = self.root.parent / "missing"
        with self.assertRaises(RestoreError):
            restore_invalidate(missing)
        self.assertFalse(missing.exists())
        empty = self.root.parent / "empty"
        empty.mkdir()
        with self.assertRaises(RestoreError):
            restore_invalidate(empty)
        self.assertEqual(list(empty.iterdir()), [])

    def test_restore_marks_only_web_and_remote_v2_for_one_time_revision_reconciliation(self):
        with self.controller._write() as db:
            for ident, transport, protocol in (("lan", "lan", None), ("remote-v1", "remote", None),
                                                ("remote-v2", "remote", 2)):
                db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,"
                           "state,transport,protocol_major,workspace_id) VALUES (?,'','','HDMI-1',?,?,'paired',?,?,?)",
                           (ident, ident, ident, transport, protocol, self.workspace))
        self.restore()
        for ident, expected in ((self.display["id"], 1), ("lan", 0), ("remote-v1", 0), ("remote-v2", 1)):
            self.assertEqual(self.controller.row(self.workspace, ident)["restore_pending"], expected, ident)

    def test_restore_never_resurrects_email_enrolment_or_recovery_proofs_consumed_after_backup(self):
        mail = EmailAccounts(self.controller.db_path, ADMIN, object(), secret=self.controller.session_secret,
                             create_user=partial(insert_account, adopt_ownerless=False), clock=self.clock)
        saved = self.root.parent / "before-consumption.sqlite3"
        with self.controller._db() as db, closing(sqlite3.connect(saved)) as destination:
            db.backup(destination)
        mail.confirm_signup(self.email_proofs["signup"], PASSWORD)
        mail.confirm_recovery(self.email_proofs["recovery"], "another correct horse battery")
        with self.controller._write() as db:
            self.assertTrue(consume_code(db, "owner", self.controller.session_secret,
                                         self.backup_codes[0], now=int(self.clock())))
            db.execute("UPDATE enrolment_tokens SET used_at=? WHERE id_hash=? AND workspace_id=?",
                       (int(self.clock()), token_hash(self.enrolment), self.workspace))
        shutil.copyfile(saved, self.controller.db_path)
        report = self.restore()
        for method, proof in ((mail.confirm_signup, self.email_proofs["signup"]),
                              (mail.confirm_recovery, self.email_proofs["recovery"])):
            with self.assertRaises(EmailTokenError):
                method(proof, PASSWORD)
        with self.controller._write() as db:
            self.assertFalse(consume_code(db, "owner", self.controller.session_secret,
                                          self.backup_codes[0], now=int(self.clock())))
            self.assertIsNone(self.remote._enrolment_workspace(Link(), self.enrolment, db=db))
        for table in ("email_tokens", "enrolment_tokens", "recovery_codes"):
            self.assertGreater(report["invalidated"][table], 0, table)


if __name__ == "__main__":
    unittest.main()
