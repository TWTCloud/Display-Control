"""Récupération locale atomique : compte exact, accès invalidés, second facteur conservé."""

from __future__ import annotations

import io
import os
import sqlite3
import subprocess
import sys
import tempfile
import threading
import unittest
from contextlib import closing, redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

from werkzeug.security import check_password_hash, generate_password_hash

from display_control import schema

ROOT = Path(__file__).resolve().parents[1]
EMAIL_A = "account-a@example.test"
EMAIL_B = "account-b@example.test"
OLD_PASSWORD = "old-local-password-unique"
NEW_PASSWORD = "new-local-password-never-echo"
SECRET = "private-sqlite-data-never-echo"


def account_api():
    from display_control import account_commands

    return account_commands


class AccountCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="account-commands-")
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name) / f"copy ?mode=ro#{SECRET}"
        self.directory.mkdir()
        self.path = self.directory / "controller.sqlite3"
        schema.migrate(self.path)
        self.old_hash = generate_password_hash(OLD_PASSWORD)
        with closing(sqlite3.connect(self.path)) as db, db:
            origin = db.execute("SELECT id FROM workspaces").fetchone()[0]
            self.workspace_a = origin
            db.execute("INSERT INTO workspaces VALUES ('workspace-b', 1, 0)")
            for account, email, workspace in (("account-a", EMAIL_A, origin),
                                               ("account-b", EMAIL_B, "workspace-b")):
                db.execute("INSERT INTO users (id,email,password_hash,totp_secret,totp_last_step,"
                           "created_at,workspace_id,config_managed) VALUES (?,?,?,?,?,1,?,0)",
                           (account, email, self.old_hash, f"sealed-{account}".encode(), 77, workspace))
                for index in range(2):
                    db.execute("INSERT INTO auth_sessions VALUES (?,?,1,9999999999)",
                               (f"session-{account}-{index}", account))
                    db.execute("INSERT INTO auth_challenges VALUES (?,?,9999999999,0)",
                               (f"challenge-{account}-{index}", account))
                    db.execute("INSERT INTO email_tokens VALUES (?,'recovery',?,NULL,?,9999999999,?)",
                               (f"token-{account}-{index}", email, account, index or None))
                    db.execute("INSERT INTO recovery_codes VALUES (?,?,?)",
                               (account, f"code-hmac-{index}", index or None))
            db.execute("INSERT INTO email_tokens VALUES "
                       "('signup-a','signup',?,'pending-signup-hash',NULL,9999999999,NULL)", (EMAIL_A,))

    def rows(self, table):
        with closing(sqlite3.connect(self.path)) as db:
            return db.execute(f"SELECT * FROM {table} ORDER BY rowid").fetchall()

    def all_rows(self):
        return {table: self.rows(table) for table in
                ("users", "auth_sessions", "auth_challenges", "email_tokens", "recovery_codes")}

    def password_hash(self, account="account-a"):
        with closing(sqlite3.connect(self.path)) as db:
            return db.execute("SELECT password_hash FROM users WHERE id=?", (account,)).fetchone()[0]


class ResetPasswordTests(AccountCase):
    def test_resets_only_the_normalized_exact_account_and_preserves_the_other_workspace(self):
        api = account_api()
        other_before = self.rows("users")[1]
        self.assertTrue(api.reset_password(self.directory, " Account-A@Example.Test ", NEW_PASSWORD))
        self.assertTrue(check_password_hash(self.password_hash(), NEW_PASSWORD))
        self.assertFalse(check_password_hash(self.password_hash(), OLD_PASSWORD))
        self.assertEqual(self.rows("users")[1], other_before)
        self.assertNotIn(NEW_PASSWORD.encode(), self.path.read_bytes())

    def test_invalidates_all_target_sessions_challenges_and_recovery_tokens_in_one_operation(self):
        api = account_api()
        api.reset_password(self.directory, EMAIL_A, NEW_PASSWORD)
        self.assertEqual([row[1] for row in self.rows("auth_sessions")], ["account-b", "account-b"])
        self.assertEqual([row[1] for row in self.rows("auth_challenges")], ["account-b", "account-b"])
        tokens = self.rows("email_tokens")
        self.assertEqual([row[0] for row in tokens], ["token-account-b-0", "token-account-b-1", "signup-a"])
        self.assertEqual([row[4] for row in tokens], ["account-b", "account-b", None])

    def test_totp_secret_replay_counter_and_used_or_unused_backup_codes_are_preserved(self):
        api = account_api()
        users_before = [(row[0], row[3], row[4]) for row in self.rows("users")]
        codes_before = self.rows("recovery_codes")
        api.reset_password(self.directory, EMAIL_A, NEW_PASSWORD)
        self.assertEqual([(row[0], row[3], row[4]) for row in self.rows("users")], users_before)
        self.assertEqual(self.rows("recovery_codes"), codes_before)

    def test_an_unknown_account_returns_false_without_changing_the_database(self):
        api = account_api()
        before = self.path.read_bytes()
        self.assertFalse(api.reset_password(self.directory, "unknown@example.test", NEW_PASSWORD))
        self.assertEqual(self.path.read_bytes(), before)

    def test_configuration_managed_accounts_are_refused_without_any_invalidation(self):
        api = account_api()
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("UPDATE users SET config_managed=1 WHERE id='account-a'")
        before = self.all_rows()
        with self.assertRaises(ValueError) as caught:
            api.reset_password(self.directory, EMAIL_A, NEW_PASSWORD)
        self.assertIn("configuration", str(caught.exception))
        self.assertEqual(self.all_rows(), before)

    def test_a_failure_after_password_and_session_changes_rolls_back_everything(self):
        api = account_api()
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("CREATE TRIGGER fail_challenge BEFORE DELETE ON auth_challenges "
                       "WHEN OLD.account='account-a' "
                       f"BEGIN SELECT RAISE(ABORT, '{SECRET}'); END")
        before = self.all_rows()
        with self.assertRaises(ValueError) as caught:
            api.reset_password(self.directory, EMAIL_A, NEW_PASSWORD)
        self.assertNotIn(SECRET, str(caught.exception))
        self.assertNotIn(NEW_PASSWORD, str(caught.exception))
        self.assertEqual(self.all_rows(), before)

    def test_password_hashing_does_not_hold_a_sqlite_writer_transaction(self):
        api = account_api()
        real_hash = api.generate_password_hash

        def hash_while_an_independent_writer_can_enter(password):
            with closing(sqlite3.connect(self.path, timeout=0.02, isolation_level=None)) as db:
                db.execute("BEGIN IMMEDIATE")
                db.rollback()
            return real_hash(password)

        with patch.object(api, "generate_password_hash", side_effect=hash_while_an_independent_writer_can_enter):
            self.assertTrue(api.reset_password(self.directory, EMAIL_A, NEW_PASSWORD))

    def test_missing_database_and_parent_directory_are_never_created(self):
        api = account_api()
        for directory in (self.directory / "missing", self.directory / "empty"):
            if directory.name == "empty":
                directory.mkdir()
            with self.subTest(directory=directory.name), self.assertRaises(ValueError) as caught:
                api.reset_password(directory, EMAIL_A, NEW_PASSWORD)
            self.assertNotIn(str(directory), str(caught.exception))
            self.assertFalse((directory / "controller.sqlite3").exists())
            self.assertEqual(list(directory.iterdir()) if directory.exists() else [], [])

    def test_older_and_future_versions_are_refused_without_migration_or_changes(self):
        api = account_api()
        for version in (0, 3, schema.LATEST - 1, schema.LATEST + 1):
            with self.subTest(version=version):
                with closing(sqlite3.connect(self.path)) as db:
                    db.execute(f"PRAGMA user_version={version}")
                before = self.path.read_bytes()
                with self.assertRaises(ValueError):
                    api.reset_password(self.directory, EMAIL_A, NEW_PASSWORD)
                self.assertEqual(self.path.read_bytes(), before)
        self.assertEqual([path.name for path in self.directory.iterdir()], ["controller.sqlite3"])

    def test_short_or_non_text_passwords_and_invalid_addresses_are_refused_before_opening_a_file(self):
        api = account_api()
        missing = self.directory / "must-not-exist"
        for email, password in ((EMAIL_A, "short"), (EMAIL_A, "x" * 11),
                                 (EMAIL_A, None), (EMAIL_A, True), ("bad-address", NEW_PASSWORD)):
            with self.subTest(email=email, password_type=type(password).__name__), self.assertRaises(ValueError):
                api.reset_password(missing, email, password)
        self.assertFalse(missing.exists())

    def test_exactly_twelve_characters_are_accepted(self):
        api = account_api()
        self.assertTrue(api.reset_password(self.directory, EMAIL_A, "Abcdef123456"))
        self.assertTrue(check_password_hash(self.password_hash(), "Abcdef123456"))

    def test_a_writer_lock_failure_leaves_all_data_unchanged_without_sqlite_details(self):
        api = account_api()
        real_connect = sqlite3.connect

        def short_wait(*arguments, **keywords):
            keywords["timeout"] = 0.02
            return real_connect(*arguments, **keywords)

        before = self.all_rows()
        with closing(real_connect(self.path, isolation_level=None)) as holder:
            holder.execute("BEGIN IMMEDIATE")
            with patch.object(api.sqlite3, "connect", side_effect=short_wait):
                with self.assertRaises(ValueError) as caught:
                    api.reset_password(self.directory, EMAIL_A, NEW_PASSWORD)
            self.assertNotIn("locked", str(caught.exception))
            self.assertNotIn(SECRET, str(caught.exception))
        self.assertEqual(self.all_rows(), before)


class ResetPasswordCommandTests(AccountCase):
    def command(self, *arguments, password=NEW_PASSWORD, directory=None):
        environment = {key: value for key, value in os.environ.items() if not key.startswith("DISPLAY_")}
        environment.update({"DISPLAY_DATA_DIR": str(directory or self.directory),
                            "DISPLAY_ROLE": "invalid-role", "DISPLAY_ENTITLEMENTS": "invalid-mode",
                            "DISPLAY_PUBLIC_URL": SECRET, "DISPLAY_READER_URL": SECRET,
                            "DISPLAY_SMTP_PASSWORD": SECRET})
        return subprocess.run([sys.executable, "-m", "display_control", "reset-password", *arguments],
                              input=password + "\n", text=True, capture_output=True,
                              env=environment, cwd=ROOT, timeout=10)

    def assert_private_output(self, output):
        for value in (NEW_PASSWORD, OLD_PASSWORD, SECRET, EMAIL_A, str(self.directory), "Traceback"):
            self.assertNotIn(value, output)

    def test_reads_stdin_and_runs_before_all_startup_configuration(self):
        result = self.command(EMAIL_A)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(check_password_hash(self.password_hash(), NEW_PASSWORD))
        self.assert_private_output(result.stdout + result.stderr)
        self.assertEqual([path.name for path in self.directory.iterdir()], ["controller.sqlite3"])

    def test_unknown_account_and_short_password_return_one_without_leaking_input(self):
        for email, password in (("unknown@example.test", NEW_PASSWORD), (EMAIL_A, "short")):
            with self.subTest(email=email):
                before = self.path.read_bytes()
                result = self.command(email, password=password)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assert_private_output(result.stdout + result.stderr)
                self.assertNotIn("DISPLAY_", result.stdout + result.stderr)
                self.assertEqual(self.path.read_bytes(), before)

    def test_password_cannot_be_passed_as_an_argument_and_usage_returns_two(self):
        for arguments in ((), (EMAIL_A, NEW_PASSWORD), (EMAIL_A, "--password", NEW_PASSWORD)):
            with self.subTest(arguments_count=len(arguments)):
                result = self.command(*arguments)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assert_private_output(result.stdout + result.stderr)

    def test_missing_instance_is_reported_without_creating_its_directory(self):
        missing = self.directory / "missing-instance"
        result = self.command(EMAIL_A, directory=missing)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assert_private_output(result.stdout + result.stderr)
        self.assertFalse(missing.exists())

    def test_terminal_confirmation_is_required_and_mismatch_changes_nothing(self):
        from display_control import __main__ as launcher

        terminal, output = io.StringIO(), io.StringIO()
        terminal.isatty = lambda: True
        before = self.path.read_bytes()
        with patch.dict(os.environ, {"DISPLAY_DATA_DIR": str(self.directory)}, clear=True), \
                patch.object(launcher.sys, "stdin", terminal), \
                patch.object(launcher, "data_dir", side_effect=AssertionError("startup was attempted")), \
                patch.object(launcher.getpass, "getpass", side_effect=[NEW_PASSWORD, NEW_PASSWORD + "x"]), \
                redirect_stdout(output), redirect_stderr(output):
            code = launcher.main(["reset-password", EMAIL_A])
        self.assertEqual(code, 1)
        self.assertEqual(self.path.read_bytes(), before)
        self.assert_private_output(output.getvalue())


NOW = 1_700_000_000
THIRTY_DAYS = 30 * 86400
WORKSPACE_TABLES = ("displays", "workspace_plans", "enrolment_tokens", "reader_pairings",
                    "reader_sessions", "reader_session_secrets", "reader_revocations",
                    "reader_tickets", "commands")


class DeletionCase(AccountCase):
    def setUp(self):
        super().setUp()
        with closing(sqlite3.connect(self.path)) as db, db:
            self.assertEqual(db.execute("PRAGMA foreign_keys").fetchone()[0], 0)
            for suffix, workspace, email in (("a", self.workspace_a, EMAIL_A),
                                              ("b", "workspace-b", EMAIL_B)):
                for transport in ("remote", "web") + (("lan",) if suffix == "a" else ()):
                    ident = f"{transport}-{suffix}"
                    db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,"
                               "ticket,token,state,transport,workspace_id) VALUES (?,?,?,?,?,?,?,'paired',?,?)",
                               (ident, "https://192.0.2.1:8781", "fingerprint", ident, ident,
                                f"screen-ticket-{ident}", b"sealed-agent-token", transport, workspace))
                db.execute("INSERT INTO workspace_plans (workspace_id,max_screens,source,updated_at) "
                           "VALUES (?,5,'manual',1)", (workspace,))
                db.execute("INSERT INTO enrolment_tokens VALUES (?,9999999999,NULL,?)",
                           (f"enrolment-{suffix}", workspace))
                db.execute("INSERT INTO reader_sessions (id,surface_id,workspace_id,created_at,refreshed_at,"
                           "expires_at,rotated_at,current_secret_hash,previous_secret_hash,previous_until,"
                           "ip,browser_family) VALUES (?,?,?,1,1,9999999999,1,?,?,9999999999,'192.0.2.1','Chrome')",
                           (f"reader-{suffix}", f"web-{suffix}", workspace,
                            f"current-{suffix}", f"previous-{suffix}"))
                for secret in (f"current-{suffix}", f"previous-{suffix}"):
                    db.execute("INSERT INTO reader_session_secrets VALUES (?,?,?,?)",
                               (secret, f"reader-{suffix}", f"web-{suffix}", workspace))
                db.execute("INSERT INTO reader_pairings VALUES (?,?,?,1,9999999999,'192.0.2.1','Chrome')",
                           (f"pairing-{suffix}", f"web-{suffix}", workspace))
                db.execute("INSERT INTO reader_tickets VALUES (?,?,?,?,1,1,9999999999)",
                           (f"reader-ticket-{suffix}", f"reader-{suffix}", f"web-{suffix}", workspace))
                db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,"
                           "generation,status,created_at,expires_at) VALUES (?,?,?,'refresh',1,1,'pending',1,9999999999)",
                           (f"web-{suffix}", f"command-{suffix}", workspace))
                for status, expires in (("expired", NOW - 1), ("valid", NOW + 86400)):
                    db.execute("INSERT INTO reader_revocations VALUES (?,?,?,?,?)",
                               (f"revoked-{status}-{suffix}", f"web-{suffix}", workspace, NOW - THIRTY_DAYS, expires))
            db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,"
                       "generation,status,created_at,expires_at) VALUES ('orphan-a','orphan',?,'refresh',1,1,'pending',1,9999999999)",
                       (self.workspace_a,))
            db.execute("INSERT INTO email_tokens VALUES "
                       "('signup-b','signup',?,'pending-signup-hash',NULL,9999999999,NULL)", (EMAIL_B,))
            db.execute("INSERT INTO email_tokens VALUES "
                       "('old-address-a','recovery','previous-address@example.test',NULL,'account-a',9999999999,NULL)")
            db.execute("INSERT INTO reader_pairing_requests VALUES "
                       "('anonymous','anonymous-code','nonce',9999999999,1,1,9999999999,'192.0.2.1','Chrome')")

    def all_deletion_rows(self):
        return {table: self.rows(table) for table in WORKSPACE_TABLES +
                ("users", "workspaces", "auth_sessions", "auth_challenges", "email_tokens",
                 "recovery_codes", "reader_pairing_requests")}

    def other_workspace_rows(self):
        with closing(sqlite3.connect(self.path)) as db:
            values = {table: db.execute(f"SELECT * FROM {table} WHERE workspace_id='workspace-b' "
                                        "ORDER BY rowid").fetchall() for table in WORKSPACE_TABLES}
            values["users"] = db.execute("SELECT * FROM users WHERE id='account-b'").fetchall()
            values["workspaces"] = db.execute("SELECT * FROM workspaces WHERE id='workspace-b'").fetchall()
            for table in ("auth_sessions", "auth_challenges"):
                values[table] = db.execute(f"SELECT * FROM {table} WHERE account='account-b' ORDER BY rowid").fetchall()
            values["email_tokens"] = db.execute("SELECT * FROM email_tokens WHERE user_id='account-b' "
                                                "OR email=? ORDER BY rowid", (EMAIL_B,)).fetchall()
            values["recovery_codes"] = db.execute("SELECT * FROM recovery_codes WHERE user_id='account-b' ORDER BY rowid").fetchall()
            return values

    def delete_rows(self, user="account-a"):
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("PRAGMA foreign_keys=OFF")
            db.execute("BEGIN IMMEDIATE")
            result = account_api().delete_account_rows(db, user, now=NOW)
            self.assertTrue(db.in_transaction)
            db.execute("COMMIT")
            return result


class DeleteAccountRowsTests(DeletionCase):
    def test_deletes_every_owned_row_with_foreign_keys_off_and_preserves_other_workspace(self):
        other_before = self.other_workspace_rows()
        requests_before = self.rows("reader_pairing_requests")
        result = self.delete_rows()
        self.assertTrue(result.deleted)
        self.assertEqual(result.workspace_id, self.workspace_a)
        self.assertEqual(self.other_workspace_rows(), other_before)
        self.assertEqual(self.rows("reader_pairing_requests"), requests_before)
        with closing(sqlite3.connect(self.path)) as db:
            for table in WORKSPACE_TABLES:
                if table != "reader_revocations":
                    self.assertEqual(db.execute(f"SELECT COUNT(*) FROM {table} WHERE workspace_id=?",
                                                (self.workspace_a,)).fetchone()[0], 0, table)
            self.assertIsNone(db.execute("SELECT 1 FROM users WHERE id='account-a'").fetchone())
            self.assertEqual(db.execute("SELECT COUNT(*) FROM email_tokens WHERE user_id='account-a' OR email=?",
                                        (EMAIL_A,)).fetchone()[0], 0)
            self.assertEqual(db.execute("SELECT COUNT(*) FROM recovery_codes WHERE user_id='account-a'").fetchone()[0], 0)
            for table in ("auth_sessions", "auth_challenges"):
                self.assertEqual(db.execute(f"SELECT COUNT(*) FROM {table} WHERE account='account-a'").fetchone()[0], 0)

    def test_returns_complete_screen_snapshots_without_any_network_operation(self):
        with closing(sqlite3.connect(self.path)) as db:
            db.row_factory = sqlite3.Row
            before = tuple(dict(row) for row in db.execute("SELECT * FROM displays WHERE workspace_id=? ORDER BY id",
                                                           (self.workspace_a,)))
        result = self.delete_rows()
        self.assertEqual(result.displays, before)
        self.assertEqual({row["transport"] for row in result.displays}, {"remote", "web", "lan"})
        self.assertTrue(all(row["token"] == b"sealed-agent-token" for row in result.displays))

    def test_reader_secret_tombstones_last_thirty_days_and_expired_target_rows_are_cleaned(self):
        self.delete_rows()
        with closing(sqlite3.connect(self.path)) as db:
            rows = db.execute("SELECT id_hash,revoked_at,expires_at FROM reader_revocations WHERE workspace_id=? ORDER BY id_hash",
                              (self.workspace_a,)).fetchall()
        self.assertEqual(rows, [("current-a", NOW, NOW + THIRTY_DAYS),
                                ("previous-a", NOW, NOW + THIRTY_DAYS),
                                ("revoked-valid-a", NOW - THIRTY_DAYS, NOW + 86400)])

    def test_origin_is_replaced_by_a_new_empty_uuid_without_adopting_old_data(self):
        result = self.delete_rows()
        self.assertIsNotNone(result.replacement_origin_id)
        self.assertNotEqual(result.replacement_origin_id, self.workspace_a)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("SELECT id,created_at FROM workspaces WHERE lan_access=1").fetchall(),
                             [(result.replacement_origin_id, NOW)])
            self.assertIsNone(db.execute("SELECT 1 FROM workspaces WHERE id=?", (self.workspace_a,)).fetchone())
            for table in ("users", *WORKSPACE_TABLES):
                self.assertEqual(db.execute(f"SELECT COUNT(*) FROM {table} WHERE workspace_id=?",
                                            (result.replacement_origin_id,)).fetchone()[0], 0)

    def test_deleting_a_non_origin_workspace_keeps_the_existing_origin_uuid(self):
        result = self.delete_rows("account-b")
        self.assertIsNone(result.replacement_origin_id)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("SELECT id FROM workspaces WHERE lan_access=1").fetchall(), [(self.workspace_a,)])

    def test_caller_rollback_restores_deleted_rows_and_removes_the_replacement_origin(self):
        before = self.all_deletion_rows()
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            account_api().delete_account_rows(db, "account-a", now=NOW)
            self.assertTrue(db.in_transaction)
            db.rollback()
        self.assertEqual(self.all_deletion_rows(), before)

    def test_trigger_failure_rolls_back_the_operation_even_if_caller_catches_and_commits(self):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("CREATE TRIGGER refuse_workspace_delete BEFORE DELETE ON workspaces "
                       f"WHEN OLD.id='{self.workspace_a}' BEGIN SELECT RAISE(ABORT, '{SECRET}'); END")
        before = self.all_deletion_rows()
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            with self.assertRaises(ValueError) as caught:
                account_api().delete_account_rows(db, "account-a", now=NOW)
            self.assertNotIn(SECRET, str(caught.exception))
            self.assertTrue(db.in_transaction)
            db.commit()
        self.assertEqual(self.all_deletion_rows(), before)

    def test_requires_an_open_transaction_and_a_valid_integer_clock(self):
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            with self.assertRaises(ValueError):
                account_api().delete_account_rows(db, "account-a", now=NOW)
            db.execute("BEGIN IMMEDIATE")
            for now in (True, -1, 1.5, "1700000000", 2 ** 63 - 1):
                with self.subTest(now=now), self.assertRaises(ValueError):
                    account_api().delete_account_rows(db, "account-a", now=now)
            db.rollback()
        self.assertEqual(len(self.rows("users")), 2)

    def test_managed_account_refusal_and_unknown_id_do_not_change_any_data(self):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("UPDATE users SET config_managed=1 WHERE id='account-a'")
        before = self.all_deletion_rows()
        with self.assertRaises(ValueError):
            self.delete_rows()
        self.assertFalse(self.delete_rows("unknown-account").deleted)
        self.assertEqual(self.all_deletion_rows(), before)

    def test_replayed_deletion_does_not_rotate_origin_or_touch_other_data(self):
        self.delete_rows()
        before = self.all_deletion_rows()
        result = self.delete_rows()
        self.assertFalse(result.deleted)
        self.assertEqual(result.displays, ())
        self.assertEqual(self.all_deletion_rows(), before)

    def test_signup_after_waiting_for_deletion_gets_a_fresh_workspace_and_preserves_b(self):
        from display_control.server import Controller

        controller = Controller(self.directory, "https://display.example.test", "a" * 64)
        other_before = self.other_workspace_rows()
        entered, done, results, errors = threading.Event(), threading.Event(), [], []

        def register():
            entered.set()
            try:
                results.append(controller.signup_user(EMAIL_A, NEW_PASSWORD))
            except BaseException as error:
                errors.append(error)
            finally:
                done.set()

        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            result = account_api().delete_account_rows(db, "account-a", now=NOW)
            worker = threading.Thread(target=register)
            worker.start()
            self.assertTrue(entered.wait(2))
            self.assertFalse(done.wait(0.1))
            db.commit()
            worker.join(3)
        self.assertFalse(worker.is_alive())
        self.assertEqual(errors, [])
        self.assertEqual(len(results), 1)
        with closing(sqlite3.connect(self.path)) as db:
            new_workspace = db.execute("SELECT workspace_id FROM users WHERE id=?", (results[0],)).fetchone()[0]
            self.assertNotIn(new_workspace, (self.workspace_a, result.replacement_origin_id, "workspace-b"))
            self.assertEqual(db.execute("SELECT COUNT(*) FROM displays WHERE workspace_id=?", (new_workspace,)).fetchone()[0], 0)
        self.assertEqual(self.other_workspace_rows(), other_before)


class DeleteAccountOfflineTests(DeletionCase):
    def test_offline_deletion_uses_normalized_email_and_returns_false_for_replay(self):
        self.assertTrue(account_api().delete_account(self.directory, " Account-A@Example.Test "))
        self.assertFalse(account_api().delete_account(self.directory, EMAIL_A))
        self.assertEqual([row[1] for row in self.rows("users")], [EMAIL_B])

    def test_missing_database_and_incompatible_versions_are_unchanged(self):
        missing = self.directory / "missing"
        with self.assertRaises(ValueError):
            account_api().delete_account(missing, EMAIL_A)
        self.assertFalse(missing.exists())
        for version in (0, schema.LATEST - 1, schema.LATEST + 1):
            with self.subTest(version=version):
                with closing(sqlite3.connect(self.path)) as db:
                    db.execute(f"PRAGMA user_version={version}")
                before = self.path.read_bytes()
                with self.assertRaises(ValueError):
                    account_api().delete_account(self.directory, EMAIL_A)
                self.assertEqual(self.path.read_bytes(), before)

    def test_cli_runs_before_startup_and_reports_process_local_link_limitation(self):
        environment = {key: value for key, value in os.environ.items() if not key.startswith("DISPLAY_")}
        environment.update({"DISPLAY_DATA_DIR": str(self.directory), "DISPLAY_ENTITLEMENTS": "invalid",
                            "DISPLAY_ROLE": "invalid", "DISPLAY_PUBLIC_URL": SECRET})
        for arguments, status in (((EMAIL_A,), 0), ((EMAIL_A,), 1), ((), 2), ((EMAIL_B, SECRET), 2)):
            with self.subTest(argument_count=len(arguments), status=status):
                result = subprocess.run([sys.executable, "-m", "display_control", "delete-account", *arguments],
                                        cwd=ROOT, env=environment, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, status, result.stderr)
                output = result.stdout + result.stderr
                for private in (EMAIL_A, EMAIL_B, SECRET, NEW_PASSWORD, str(self.directory), "Traceback"):
                    self.assertNotIn(private, output)
                if status == 0:
                    self.assertIn("redémarrage", output)
        self.assertEqual([row[1] for row in self.rows("users")], [EMAIL_B])


if __name__ == "__main__":
    unittest.main()
