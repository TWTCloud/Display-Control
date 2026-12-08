"""Expiration 6b : périodes UTC, repli et grâce sur de vraies bases SQLite."""

from __future__ import annotations

import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

from display_control import entitlements as api
from display_control import schema
from display_control.entitlement_schema import migrate_plan_period

WORKSPACE = "00000000-0000-4000-8000-000000000001"
PERIOD_END = 1_728_864_000  # 2024-10-14 00:00:00 UTC, independent of the host timezone.
DAY = 86_400
LOGGER = "display_control.entitlements"


class Clock:
    def __init__(self, now=PERIOD_END):
        self.now = now

    def __call__(self):
        return self.now


class EntitlementsExpiryCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="entitlements-expiry-")
        self.addCleanup(temporary.cleanup)
        self.path = Path(temporary.name) / "controller.sqlite3"
        self.clock = Clock()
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
            migrate_plan_period(db, int(self.clock()))
            db.execute(f"PRAGMA user_version = {schema.LATEST}")
            db.execute("INSERT INTO workspaces VALUES (?)", (WORKSPACE,))

    def plan(self, limit=4, period_end=PERIOD_END):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("INSERT OR REPLACE INTO workspace_plans "
                       "(workspace_id, max_screens, source, updated_at, period_end) "
                       "VALUES (?, ?, 'manual', 1000, ?)", (WORKSPACE, limit, period_end))

    def screens(self, count):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.executemany("INSERT INTO displays VALUES (?, ?, 'remote', 'paired', 'on', 1000)",
                           [(f"screen-{index}", WORKSPACE) for index in range(count)])

    def engine(self, default=1, grace_days=14):
        return api.WorkspaceLimits(self.path, default, grace_days=grace_days, clock=self.clock)

    def decide(self, engine, adding=1, replacing=0):
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            return engine.decide_new_screens(WORKSPACE, adding, replacing, db=db)

    def stored(self):
        with closing(sqlite3.connect(self.path)) as db:
            return db.execute("SELECT * FROM workspace_plans").fetchall()


class CurrentSchemaTests(EntitlementsExpiryCase):
    def test_runtime_reads_the_current_schema_without_rejecting_new_milestones(self):
        result = api.WorkspaceLimits(self.path, 2).snapshot(WORKSPACE)
        self.assertEqual(result, api.Snapshot(2, 0, "active"))

    def test_operator_commands_accept_the_current_schema_without_migrating_it(self):
        result = api.set_plan(self.path, WORKSPACE, 2, clock=lambda: 1000)
        self.assertEqual(result, api.Snapshot(2, 0, "active"))
        self.assertEqual(api.show_plan(self.path, WORKSPACE), result)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], schema.LATEST)

    def test_operator_commands_refuse_older_and_future_schemas_without_migrating(self):
        for version in (0, 2, 3, schema.LATEST + 1):
            with self.subTest(version=version):
                with closing(sqlite3.connect(self.path)) as db:
                    db.execute(f"PRAGMA user_version = {version}")
                before = self.path.read_bytes()
                for action in (lambda: api.set_plan(self.path, WORKSPACE, 2),
                               lambda: api.show_plan(self.path, WORKSPACE)):
                    with self.assertRaises(api.PlanError):
                        action()
                self.assertEqual(self.path.read_bytes(), before)


class PeriodStateTests(EntitlementsExpiryCase):
    def test_expiry_at_utc_midnight_and_grace_end_use_the_injected_clock(self):
        self.plan()
        engine = self.engine(grace_days=2)
        for now, state, limit in ((PERIOD_END - 1, "active", 4),
                                  (PERIOD_END, "grace", 4),
                                  (PERIOD_END + 2 * DAY - 1, "grace", 4),
                                  (PERIOD_END + 2 * DAY, "lapsed", 1)):
            with self.subTest(now=now):
                self.clock.now = now
                self.assertEqual(engine.snapshot(WORKSPACE),
                                 api.Snapshot(limit, 0, state, period_end=PERIOD_END))

    def test_zero_grace_lapses_at_the_exact_period_end(self):
        self.plan()
        engine = self.engine(grace_days=0)
        self.clock.now = PERIOD_END - 0.5
        self.assertEqual(engine.snapshot(WORKSPACE).state, "active")
        self.clock.now = PERIOD_END
        self.assertEqual(engine.snapshot(WORKSPACE),
                         api.Snapshot(1, 0, "lapsed", period_end=PERIOD_END))

    def test_clock_moving_back_recomputes_the_state_without_persisting_a_status(self):
        self.plan()
        before = self.path.read_bytes()
        engine = self.engine(grace_days=1)
        for now, expected in ((PERIOD_END + DAY, "lapsed"), (PERIOD_END, "grace"),
                              (PERIOD_END - 1, "active")):
            self.clock.now = now
            self.assertEqual(engine.snapshot(WORKSPACE).state, expected)
        self.assertEqual(self.path.read_bytes(), before)

    def test_no_period_retains_6a_behavior_for_limited_and_unlimited_plans(self):
        self.clock.now += 100 * DAY
        engine = self.engine()
        self.assertEqual(engine.snapshot(WORKSPACE), api.Snapshot(1, 0, "active"))
        for limit, state in ((4, "active"), (None, "unlimited")):
            self.plan(limit, None)
            self.assertEqual(engine.snapshot(WORKSPACE), api.Snapshot(limit, 0, state))
            self.assertTrue(self.decide(engine, 1).allowed)

    def test_unlimited_plan_keeps_its_full_rights_during_grace(self):
        self.plan(None)
        engine = self.engine(default=0, grace_days=2)
        self.clock.now = PERIOD_END + DAY
        self.assertEqual(engine.snapshot(WORKSPACE),
                         api.Snapshot(None, 0, "grace", period_end=PERIOD_END))
        self.assertEqual(self.decide(engine, 100), api.Decision(True, limit=None, used=0))

    def test_grace_still_enforces_the_original_quota(self):
        self.plan(1)
        self.screens(1)
        self.clock.now = PERIOD_END + 1
        self.assertEqual(self.decide(self.engine(default=5)),
                         api.Decision(False, "screen_limit_reached", 1, 1))

    def test_lapsed_plan_allows_growth_under_default_then_uses_the_lapsed_code(self):
        self.plan(20)
        self.screens(1)
        engine = self.engine(default=2, grace_days=0)
        self.assertEqual(self.decide(engine, 1), api.Decision(True, limit=2, used=1))
        self.assertEqual(self.decide(engine, 2),
                         api.Decision(False, "subscription_lapsed", 2, 1))

    def test_lapsed_read_and_refusal_preserve_all_screen_rows_and_the_plan(self):
        self.plan(10)
        self.screens(3)
        before = self.path.read_bytes()
        engine = self.engine(default=0, grace_days=0)
        self.assertEqual(engine.snapshot(WORKSPACE),
                         api.Snapshot(0, 3, "lapsed", period_end=PERIOD_END))
        self.assertEqual(self.decide(engine), api.Decision(False, "subscription_lapsed", 0, 3))
        self.assertEqual(self.path.read_bytes(), before)

    def test_repair_needs_no_plan_or_clock_even_after_expiry(self):
        engine = api.WorkspaceLimits(self.path, 0, grace_days=0,
                                     clock=lambda: self.fail("repair read the clock"))
        with closing(sqlite3.connect(":memory:")) as db:
            db.set_authorizer(lambda *_: sqlite3.SQLITE_DENY)
            for adding, replacing in ((0, 0), (1, 1), (1, 2)):
                self.assertEqual(engine.decide_new_screens(WORKSPACE, adding, replacing, db=db),
                                 api.Decision(True))

    def test_unreadable_period_refuses_only_growth(self):
        self.plan()
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("PRAGMA ignore_check_constraints = ON")
            db.execute("UPDATE workspace_plans SET period_end = 'unreadable'")
        engine = self.engine()
        with self.assertLogs(LOGGER, level="ERROR") as logs:
            self.assertEqual(self.decide(engine), api.Decision(False, "entitlements_unavailable"))
        self.assertNotIn("unreadable", "\n".join(logs.output))
        self.assertEqual(self.decide(engine, 1, 1), api.Decision(True))

    def test_allow_all_ignores_a_lapsed_plan_and_never_opens_sqlite(self):
        self.plan(0, 0)
        with patch.object(api.sqlite3, "connect", side_effect=AssertionError("read the plans")):
            self.assertEqual(api.AllowAll().snapshot(WORKSPACE), api.Snapshot(None, None, "unlimited"))
            self.assertEqual(api.AllowAll().decide_new_screens(WORKSPACE, 100, 0, db=None),
                             api.Decision(True))


class PeriodCommandTests(EntitlementsExpiryCase):
    def test_set_and_show_plan_read_the_same_expiry_and_effective_limit(self):
        self.clock.now += DAY
        result = api.set_plan(self.path, WORKSPACE, 10, period_end=PERIOD_END,
                              default_max_screens=1, grace_days=0, clock=self.clock)
        self.assertEqual(result, api.Snapshot(1, 0, "lapsed", period_end=PERIOD_END))
        self.assertEqual(api.show_plan(self.path, WORKSPACE, default_max_screens=1,
                                       grace_days=0, clock=self.clock), result)
        self.assertEqual(self.stored(), [(WORKSPACE, 10, "manual", PERIOD_END + DAY, PERIOD_END)])

    def test_changing_only_expiry_is_written_and_identical_repeat_is_idempotent(self):
        api.set_plan(self.path, WORKSPACE, 10, period_end=PERIOD_END, clock=self.clock)
        self.clock.now += DAY
        api.set_plan(self.path, WORKSPACE, 10, period_end=PERIOD_END + 2 * DAY, clock=self.clock)
        before = self.stored()
        self.clock.now += DAY
        api.set_plan(self.path, WORKSPACE, 10, period_end=PERIOD_END + 2 * DAY, clock=self.clock)
        self.assertEqual(before, [(WORKSPACE, 10, "manual", PERIOD_END + DAY, PERIOD_END + 2 * DAY)])
        self.assertEqual(self.stored(), before)

    def test_none_clears_the_period_without_restarting_existing_engine(self):
        self.plan(10)
        engine = self.engine(default=0, grace_days=0)
        self.assertFalse(self.decide(engine).allowed)
        result = api.set_plan(self.path, WORKSPACE, 10, period_end=None, clock=self.clock)
        self.assertEqual(result, api.Snapshot(10, 0, "active"))
        self.assertTrue(self.decide(engine).allowed)

    def test_period_values_are_strict_bounded_utc_integers_before_opening_a_file(self):
        missing = self.path.with_name("must-not-exist.sqlite3")
        for value in (True, False, -1, 1.5, "1728864000", 253_402_300_800, float("inf")):
            with self.subTest(value=value), self.assertRaises(api.PlanError):
                api.set_plan(missing, WORKSPACE, 1, period_end=value)
        self.assertFalse(missing.exists())

    def test_epoch_zero_and_last_representable_utc_second_are_accepted(self):
        for value in (0, 253_402_300_799):
            with self.subTest(value=value):
                result = api.set_plan(self.path, WORKSPACE, 1, period_end=value, clock=self.clock)
                self.assertEqual(result.period_end, value)

    def test_invalid_grace_is_rejected_by_runtime_and_commands_before_opening_a_file(self):
        missing = self.path.with_name("must-not-exist.sqlite3")
        for value in (True, False, -1, 1.5, "14", None):
            with self.subTest(value=value):
                for action in (lambda: api.WorkspaceLimits(missing, 1, grace_days=value),
                               lambda: api.set_plan(missing, WORKSPACE, 1, grace_days=value),
                               lambda: api.show_plan(missing, WORKSPACE, grace_days=value)):
                    with self.assertRaises(ValueError):
                        action()
        self.assertFalse(missing.exists())


class PeriodMigrationTests(unittest.TestCase):
    def test_migration_adds_nullable_period_without_changing_existing_plans_or_other_tables(self):
        with closing(sqlite3.connect(":memory:")) as db:
            db.executescript("""
                CREATE TABLE workspace_plans (
                    workspace_id TEXT PRIMARY KEY, max_screens INTEGER,
                    source TEXT NOT NULL, updated_at INTEGER NOT NULL);
                CREATE TABLE displays (id TEXT PRIMARY KEY, token TEXT);
                INSERT INTO workspace_plans VALUES ('existing', NULL, 'manual', 1000);
                INSERT INTO displays VALUES ('screen', 'preserved');
            """)
            db.execute("BEGIN IMMEDIATE")
            migrate_plan_period(db, PERIOD_END)
            self.assertTrue(db.in_transaction)
            self.assertEqual(db.execute("SELECT * FROM workspace_plans").fetchall(),
                             [("existing", None, "manual", 1000, None)])
            self.assertEqual(db.execute("SELECT * FROM displays").fetchall(),
                             [("screen", "preserved")])
            for value in (-1, 1.5, "unreadable", 253_402_300_800):
                with self.subTest(value=value), self.assertRaises(sqlite3.IntegrityError):
                    db.execute("UPDATE workspace_plans SET period_end = ?", (value,))
            db.rollback()
            columns = {row[1] for row in db.execute("PRAGMA table_info(workspace_plans)")}
            self.assertNotIn("period_end", columns)


if __name__ == "__main__":
    unittest.main()
