"""Plafonds 6a : décisions, comptage et commandes opérateur sur bases synthétiques."""

from __future__ import annotations

import logging
import sqlite3
import tempfile
import threading
import unittest
from contextlib import closing, contextmanager
from dataclasses import FrozenInstanceError
from pathlib import Path
from unittest.mock import patch

from display_control import entitlements as api
from display_control import schema
from display_control.entitlement_schema import migrate_plan_period

WORKSPACE_A = "00000000-0000-4000-8000-000000000001"
WORKSPACE_B = "00000000-0000-4000-8000-000000000002"
UNKNOWN_WORKSPACE = "00000000-0000-4000-8000-000000000099"
SECRET = "do-not-disclose@example.test"
LOGGER = "display_control.entitlements"


@contextmanager
def no_entitlement_logs(test, level=logging.DEBUG):
    """Même contrat de silence sous Python 3.9, qui n'a pas assertNoLogs."""
    records = []

    class Capture(logging.Handler):
        def emit(self, record):
            records.append(record)

    logger = logging.getLogger(LOGGER)
    previous_level = logger.level
    handler = Capture(level)
    logger.addHandler(handler)
    logger.setLevel(level)
    try:
        yield
    finally:
        logger.setLevel(previous_level)
        logger.removeHandler(handler)
        handler.close()
    test.assertEqual(records, [])


class AllowAllTests(unittest.TestCase):
    def test_allow_all_permits_without_reading_or_logging(self):
        with closing(sqlite3.connect(":memory:")) as db:
            db.set_authorizer(lambda *_: sqlite3.SQLITE_DENY)
            with no_entitlement_logs(self):
                decision = api.AllowAll().decide_new_screens("workspace", 50, 0, db=db)
                snapshot = api.AllowAll().snapshot("workspace")
        self.assertTrue(decision.allowed)
        self.assertEqual((decision.code, decision.limit, decision.used), ("", None, None))
        self.assertEqual((snapshot.limit, snapshot.used, snapshot.state,
                          snapshot.period_end, snapshot.code),
                         (None, None, "unlimited", None, ""))

    def test_decisions_and_snapshots_cannot_be_modified(self):
        decision = api.AllowAll().decide_new_screens(WORKSPACE_A, 1, 0, db=None)
        snapshot = api.AllowAll().snapshot(WORKSPACE_A)
        with self.assertRaises(FrozenInstanceError):
            decision.allowed = False
        with self.assertRaises(FrozenInstanceError):
            snapshot.limit = 0


class EntitlementsCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="entitlements-")
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.path = self.directory / f"copy ?mode=ro#{SECRET}.sqlite3"
        self.sequence = 0
        with closing(sqlite3.connect(self.path)) as db, db:
            db.executescript("""
                CREATE TABLE workspaces (id TEXT PRIMARY KEY);
                CREATE TABLE displays (
                    id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, transport TEXT NOT NULL,
                    state TEXT NOT NULL, power TEXT NOT NULL, last_seen INTEGER);
                CREATE TABLE workspace_plans (
                    workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id),
                    max_screens INTEGER, source TEXT NOT NULL, updated_at INTEGER NOT NULL);
            """)
            migrate_plan_period(db, 1000)
            db.execute(f"PRAGMA user_version = {schema.LATEST}")
            db.executemany("INSERT INTO workspaces (id) VALUES (?)",
                           [(WORKSPACE_A,), (WORKSPACE_B,)])

    def screen(self, transport="remote", workspace=WORKSPACE_A, *, state="paired", power="on"):
        self.sequence += 1
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("INSERT INTO displays VALUES (?, ?, ?, ?, ?, ?)",
                       (f"screen-{self.sequence}", workspace, transport, state, power, 0))

    def plan(self, limit, workspace=WORKSPACE_A, source="manual"):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("INSERT OR REPLACE INTO workspace_plans "
                       "(workspace_id, max_screens, source, updated_at) VALUES (?, ?, ?, ?)",
                       (workspace, limit, source, 1000))

    def decide(self, engine, adding, replacing=0, workspace=WORKSPACE_A):
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            return engine.decide_new_screens(workspace, adding, replacing, db=db)

    def plan_row(self, workspace=WORKSPACE_A):
        with closing(sqlite3.connect(self.path)) as db:
            return db.execute("SELECT workspace_id, max_screens, source, updated_at "
                              "FROM workspace_plans WHERE workspace_id = ?",
                              (workspace,)).fetchone()


class WorkspaceLimitsTests(EntitlementsCase):
    def test_only_remote_and_web_rows_of_this_workspace_count_even_offline(self):
        self.screen("remote", state="offline", power="off")
        self.screen("web", state="offline", power="off")
        for transport in ("lan", "lan", "other"):
            self.screen(transport)
        self.screen("remote", WORKSPACE_B)
        engine = api.WorkspaceLimits(self.path, 3)
        self.assertEqual(engine.snapshot(WORKSPACE_A), api.Snapshot(3, 2, "active"))
        self.assertEqual(self.decide(engine, 1), api.Decision(True, limit=3, used=2))
        self.assertEqual(self.decide(engine, 2),
                         api.Decision(False, "screen_limit_reached", 3, 2))

    def test_zero_default_denies_positive_additions(self):
        engine = api.WorkspaceLimits(self.path, 0)
        self.assertEqual(self.decide(engine, 1),
                         api.Decision(False, "screen_limit_reached", 0, 0))

    def test_a_plan_overrides_the_default(self):
        self.screen()
        self.plan(1)
        engine = api.WorkspaceLimits(self.path, 20)
        self.assertEqual(self.decide(engine, 1),
                         api.Decision(False, "screen_limit_reached", 1, 1))

    def test_null_plan_means_unlimited_including_measured_usage(self):
        self.screen()
        self.screen("web")
        self.plan(None)
        engine = api.WorkspaceLimits(self.path, 0)
        self.assertEqual(engine.snapshot(WORKSPACE_A), api.Snapshot(None, 2, "unlimited"))
        self.assertEqual(self.decide(engine, 100), api.Decision(True, limit=None, used=2))

    def test_a_replacement_with_no_net_growth_needs_no_read_or_log(self):
        engine = api.WorkspaceLimits(self.path, 0)
        with no_entitlement_logs(self):
            for adding, replacing in ((1, 1), (1, 2), (0, 0)):
                self.assertEqual(engine.decide_new_screens(WORKSPACE_A, adding, replacing,
                                                           db=None), api.Decision(True))

    def test_a_replacement_is_permitted_above_the_limit(self):
        for _ in range(3):
            self.screen()
        engine = api.WorkspaceLimits(self.path, 1)
        self.assertTrue(self.decide(engine, 1, 1).allowed)
        self.assertFalse(self.decide(engine, 2, 1).allowed)

    def test_only_net_growth_is_charged(self):
        self.screen()
        engine = api.WorkspaceLimits(self.path, 2)
        self.assertTrue(self.decide(engine, 2, 1).allowed)
        self.assertFalse(self.decide(engine, 3, 1).allowed)

    def test_decision_reads_the_callers_uncommitted_transaction(self):
        missing = self.directory / "not-the-read-database.sqlite3"
        engine = api.WorkspaceLimits(missing, 20)
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            db.execute("INSERT INTO workspace_plans "
                       "(workspace_id, max_screens, source, updated_at) "
                       "VALUES (?, 0, 'manual', 1)", (WORKSPACE_A,))
            db.execute("INSERT INTO displays VALUES ('pending', ?, 'remote', 'offline', 'off', 0)",
                       (WORKSPACE_A,))
            result = engine.decide_new_screens(WORKSPACE_A, 1, 0, db=db)
            self.assertEqual(result, api.Decision(False, "screen_limit_reached", 0, 1))
            self.assertTrue(db.in_transaction)
        self.assertFalse(missing.exists())
        self.assertIsNone(self.plan_row())

    def test_a_missing_plan_table_refuses_and_logs_only_the_error_class(self):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("DROP TABLE workspace_plans")
        engine = api.WorkspaceLimits(self.path, 2)
        with self.assertLogs(LOGGER, level="ERROR") as logs:
            result = self.decide(engine, 1)
        self.assertEqual(result, api.Decision(False, "entitlements_unavailable"))
        message = "\n".join(logs.output)
        self.assertIn("event=entitlements_error", message)
        self.assertIn("error=OperationalError", message)
        self.assertNotIn("no such table", message)
        self.assertNotIn(SECRET, message)

    def test_invalid_plan_values_fail_closed(self):
        engine = api.WorkspaceLimits(self.path, 2)
        for limit in (-1, 1.5, "unreadable"):
            with self.subTest(limit=limit):
                self.plan(limit)
                with self.assertLogs(LOGGER, level="ERROR"):
                    self.assertEqual(self.decide(engine, 1),
                                     api.Decision(False, "entitlements_unavailable"))

    def test_unsupported_schema_versions_fail_closed(self):
        engine = api.WorkspaceLimits(self.path, 2)
        for version in (0, 2, 3, schema.LATEST + 1):
            with self.subTest(version=version):
                with closing(sqlite3.connect(self.path)) as db:
                    db.execute(f"PRAGMA user_version = {version}")
                with self.assertLogs(LOGGER, level="ERROR"):
                    self.assertEqual(self.decide(engine, 1),
                                     api.Decision(False, "entitlements_unavailable"))

    def test_snapshot_error_does_not_disguise_unknown_usage_as_zero(self):
        missing = self.directory / f"missing-{SECRET}.sqlite3"
        engine = api.WorkspaceLimits(missing, 2)
        with self.assertLogs(LOGGER, level="ERROR") as logs:
            result = engine.snapshot(WORKSPACE_A)
        self.assertEqual(result, api.Snapshot(None, None, "active",
                                              code="entitlements_unavailable"))
        self.assertFalse(missing.exists())
        self.assertNotIn(SECRET, "\n".join(logs.output))

    def test_each_snapshot_reads_fresh_plans_and_usage(self):
        engine = api.WorkspaceLimits(self.path, 2)
        self.assertEqual(engine.snapshot(WORKSPACE_A), api.Snapshot(2, 0, "active"))
        self.plan(5)
        self.screen()
        self.assertEqual(engine.snapshot(WORKSPACE_A), api.Snapshot(5, 1, "active"))
        self.plan(None)
        self.assertEqual(engine.snapshot(WORKSPACE_A), api.Snapshot(None, 1, "unlimited"))

    def test_unknown_workspace_is_not_authorized_for_growth(self):
        engine = api.WorkspaceLimits(self.path, 2)
        with self.assertLogs(LOGGER, level="ERROR"):
            result = self.decide(engine, 1, workspace=UNKNOWN_WORKSPACE)
        self.assertEqual(result, api.Decision(False, "entitlements_unavailable"))

    def test_snapshot_is_read_only(self):
        self.plan(2)
        self.screen()
        before = self.path.read_bytes()
        engine = api.WorkspaceLimits(self.path, 2)
        self.assertEqual(engine.snapshot(WORKSPACE_A), api.Snapshot(2, 1, "active"))
        self.assertEqual(self.path.read_bytes(), before)

    def test_a_locked_snapshot_fails_closed_and_logs_no_sqlite_message(self):
        engine = api.WorkspaceLimits(self.path, 2)
        real_connect = sqlite3.connect

        def short_wait(*args, **kwargs):
            kwargs["timeout"] = 0.02
            return real_connect(*args, **kwargs)

        with closing(real_connect(self.path, isolation_level=None)) as holder:
            holder.execute("BEGIN EXCLUSIVE")
            with patch.object(api.sqlite3, "connect", side_effect=short_wait):
                with self.assertLogs(LOGGER, level="ERROR") as logs:
                    result = engine.snapshot(WORKSPACE_A)
        self.assertEqual(result, api.Snapshot(None, None, "active",
                                              code="entitlements_unavailable"))
        message = "\n".join(logs.output)
        self.assertIn("error=OperationalError", message)
        self.assertNotIn("database is locked", message)
        self.assertNotIn(SECRET, message)

    def test_invalid_defaults_are_rejected(self):
        for limit in (-1, True, 1.5, "2", None):
            with self.subTest(limit=limit), self.assertRaises(ValueError):
                api.WorkspaceLimits(self.path, limit)

    def test_invalid_growth_arguments_are_not_authorized(self):
        engine = api.WorkspaceLimits(self.path, 2)
        for adding, replacing in ((-1, 0), (1, -1), (True, 0), ("1", 0), (1, None)):
            with self.subTest(adding=adding, replacing=replacing):
                with self.assertLogs(LOGGER, level="ERROR"):
                    self.assertEqual(engine.decide_new_screens(WORKSPACE_A, adding, replacing,
                                                               db=None),
                                     api.Decision(False, "entitlements_unavailable"))


class PlanCommandsTests(EntitlementsCase):
    def test_set_plan_returns_the_measured_usage_and_written_limit(self):
        self.screen("remote")
        self.screen("web")
        self.screen("lan")
        result = api.set_plan(self.path, WORKSPACE_A, 2, source="operator", clock=lambda: 1000)
        self.assertEqual(result, api.Snapshot(2, 2, "active"))
        self.assertEqual(self.plan_row(), (WORKSPACE_A, 2, "operator", 1000))

    def test_setting_identical_values_twice_keeps_one_unchanged_row(self):
        first = api.set_plan(self.path, WORKSPACE_A, 2, clock=lambda: 1000)
        row = self.plan_row()
        second = api.set_plan(self.path, WORKSPACE_A, 2, clock=lambda: 2000)
        self.assertEqual(second, first)
        self.assertEqual(self.plan_row(), row)

    def test_null_limit_can_be_written_and_read_back_as_unlimited(self):
        self.screen()
        self.assertEqual(api.set_plan(self.path, WORKSPACE_A, None),
                         api.Snapshot(None, 1, "unlimited"))
        self.assertEqual(api.show_plan(self.path, WORKSPACE_A, default_max_screens=0),
                         api.Snapshot(None, 1, "unlimited"))

    def test_show_plan_resolves_an_absent_row_with_the_supplied_default(self):
        self.screen()
        self.assertEqual(api.show_plan(self.path, WORKSPACE_A, default_max_screens=2),
                         api.Snapshot(2, 1, "active"))
        self.assertEqual(api.show_plan(self.path, WORKSPACE_A),
                         api.Snapshot(None, 1, "unlimited"))

    def test_invalid_limits_are_rejected_before_any_file_can_be_created(self):
        missing = self.directory / "absent.sqlite3"
        for value in (-1, True, 1.5, "2"):
            with self.subTest(value=value), self.assertRaises(api.PlanError):
                api.set_plan(missing, WORKSPACE_A, value)
        self.assertFalse(missing.exists())

    def test_source_is_bounded_ascii_and_cannot_inject_log_lines(self):
        for source in ("", "a" * 64, "manual.batch_1-ok"):
            with self.subTest(source=source):
                api.set_plan(self.path, WORKSPACE_A, 1, source=source)
                self.assertEqual(self.plan_row()[2], source)
        for source in ("a" * 65, "é", "line\nnext", "line\rnext", SECRET, None):
            with self.subTest(source=source), self.assertRaises(api.PlanError) as caught:
                api.set_plan(self.path, WORKSPACE_A, 1, source=source)
            self.assertNotIn(SECRET, str(caught.exception))

    def test_unknown_workspaces_are_refused_without_creating_plans(self):
        for action in (lambda: api.set_plan(self.path, UNKNOWN_WORKSPACE, 2),
                       lambda: api.show_plan(self.path, UNKNOWN_WORKSPACE)):
            with self.assertRaises(api.PlanError) as caught:
                action()
            self.assertEqual(str(caught.exception), "Espace de travail inconnu.")
        self.assertIsNone(self.plan_row(UNKNOWN_WORKSPACE))

    def test_a_missing_database_is_never_created_by_either_command(self):
        missing = self.directory / "absent-directory" / f"{SECRET}.sqlite3"
        for action in (lambda: api.set_plan(missing, WORKSPACE_A, 2),
                       lambda: api.show_plan(missing, WORKSPACE_A)):
            with self.assertRaises(api.PlanError) as caught:
                action()
            self.assertNotIn(SECRET, str(caught.exception))
            self.assertNotIn(str(self.directory), str(caught.exception))
        self.assertFalse(missing.parent.exists())

    def test_commands_refuse_unsupported_schemas_without_migration(self):
        for version in (0, 2, 3, schema.LATEST + 1):
            with self.subTest(version=version):
                with closing(sqlite3.connect(self.path)) as db:
                    db.execute(f"PRAGMA user_version = {version}")
                before = self.path.read_bytes()
                for action in (lambda: api.set_plan(self.path, WORKSPACE_A, 2),
                               lambda: api.show_plan(self.path, WORKSPACE_A)):
                    with self.assertRaises(api.PlanError):
                        action()
                self.assertEqual(self.path.read_bytes(), before)

    def test_a_failed_usage_read_rolls_back_the_new_plan_and_logs_no_success(self):
        self.plan(5)
        before = self.plan_row()
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("DROP TABLE displays")
        with no_entitlement_logs(self, logging.INFO), self.assertRaises(api.PlanError):
            api.set_plan(self.path, WORKSPACE_A, 2)
        self.assertEqual(self.plan_row(), before)

    def test_a_read_only_database_cannot_be_changed(self):
        self.plan(5)
        before = self.path.read_bytes()
        self.path.chmod(0o444)
        with self.assertRaises(api.PlanError):
            api.set_plan(self.path, WORKSPACE_A, 2)
        self.assertEqual(self.path.read_bytes(), before)

    def test_an_operator_lock_timeout_changes_no_plan_and_logs_no_success(self):
        self.plan(5)
        before = self.plan_row()
        real_connect = sqlite3.connect

        def short_wait(*args, **kwargs):
            kwargs["timeout"] = 0.02
            return real_connect(*args, **kwargs)

        with closing(real_connect(self.path, isolation_level=None)) as holder:
            holder.execute("BEGIN IMMEDIATE")
            with patch.object(api.sqlite3, "connect", side_effect=short_wait):
                with no_entitlement_logs(self, logging.INFO), self.assertRaises(api.PlanError):
                    api.set_plan(self.path, WORKSPACE_A, 2)
        self.assertEqual(self.plan_row(), before)

    def test_lowering_a_limit_logs_overage_after_commit_without_removing_screens(self):
        for _ in range(3):
            self.screen()
        observed = []

        def log_after_commit(message, *args):
            # A separate reader must see the committed row before the success log.
            observed.append((message % args, self.plan_row()))

        with patch.object(api.LOG, "info", side_effect=log_after_commit):
            result = api.set_plan(self.path, WORKSPACE_A, 1, source="manual", clock=lambda: 1000)
        self.assertEqual(result, api.Snapshot(1, 3, "active"))
        self.assertEqual(observed[0][1], (WORKSPACE_A, 1, "manual", 1000))
        message = observed[0][0]
        self.assertIn("event=plan_set", message)
        self.assertIn("over=1", message)
        self.assertNotIn(SECRET, message)
        self.assertEqual(api.show_plan(self.path, WORKSPACE_A).used, 3)

    def test_successive_decisions_see_a_plan_changed_by_the_operator(self):
        self.screen()
        engine = api.WorkspaceLimits(self.path, 1)
        self.assertFalse(self.decide(engine, 1).allowed)
        api.set_plan(self.path, WORKSPACE_A, 2)
        self.assertTrue(self.decide(engine, 1).allowed)
        api.set_plan(self.path, WORKSPACE_A, 0)
        self.assertFalse(self.decide(engine, 1).allowed)

    def test_set_plan_waits_for_the_existing_writer_transaction(self):
        entered = threading.Event()
        finished = threading.Event()
        results, errors = [], []
        real_connect = sqlite3.connect

        def traced_connect(*args, **kwargs):
            db = real_connect(*args, **kwargs)
            db.set_trace_callback(lambda sql: entered.set() if sql == "BEGIN IMMEDIATE" else None)
            return db

        def write_plan():
            try:
                results.append(api.set_plan(self.path, WORKSPACE_A, 1))
            except Exception as error:
                errors.append(error)
            finally:
                finished.set()

        with closing(real_connect(self.path, isolation_level=None)) as holder:
            holder.execute("BEGIN IMMEDIATE")
            holder.execute("INSERT INTO displays VALUES ('pending', ?, 'remote', 'offline', 'off', 0)",
                           (WORKSPACE_A,))
            with patch.object(api.sqlite3, "connect", side_effect=traced_connect):
                worker = threading.Thread(target=write_plan)
                worker.start()
                try:
                    self.assertTrue(entered.wait(2))
                    self.assertFalse(finished.wait(0.05))
                    holder.execute("COMMIT")
                finally:
                    if holder.in_transaction:
                        holder.execute("ROLLBACK")
                    worker.join(timeout=3)
        self.assertFalse(worker.is_alive())
        self.assertEqual(errors, [])
        self.assertEqual(results, [api.Snapshot(1, 1, "active")])


if __name__ == "__main__":
    unittest.main()
