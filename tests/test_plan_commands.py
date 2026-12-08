"""Operator plan commands and startup validation, without starting a service."""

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
from unittest.mock import patch

from display_control import schema

ROOT = Path(__file__).resolve().parents[1]
UNKNOWN_WORKSPACE = "9c922c05-ec25-485f-afdd-7604fda86769"
SECRET = "synthetic-plan-secret-never-disclose"


class PlanCommandsTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="plan-commands-")
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.path = self.directory / "controller.sqlite3"
        schema.migrate(self.path)
        with closing(sqlite3.connect(self.path)) as db, db:
            self.workspace = db.execute("SELECT id FROM workspaces").fetchone()[0]
            for index, transport in enumerate(("remote", "web", "lan", "lan")):
                db.execute("""INSERT INTO displays
                    (id, agent_url, agent_fingerprint, display_id, label, ticket,
                     state, transport, workspace_id) VALUES (?, '', '', ?, ?, ?, ?, ?, ?)""",
                           (f"display-{index}", f"HDMI-{index}", SECRET,
                            f"ticket-{index}", "paired", transport, self.workspace))
            db.execute("""INSERT INTO users
                (id, email, password_hash, created_at, workspace_id) VALUES (?, ?, ?, 1, ?)""",
                       ("account", f"{SECRET}@example.test", SECRET, self.workspace))

    def environment(self, **extra):
        environment = {key: value for key, value in os.environ.items()
                       if not key.startswith("DISPLAY_")}
        environment.update({"DISPLAY_DATA_DIR": str(self.directory),
                            "DISPLAY_ROLE": "invalid-role",
                            "DISPLAY_PUBLIC_URL": SECRET,
                            "DISPLAY_ADMIN_PASSWORD": SECRET})
        environment.update(extra)
        return environment

    def command(self, *arguments, environment=None):
        return subprocess.run([sys.executable, "-m", "display_control", *arguments],
                              cwd=ROOT, env=environment or self.environment(),
                              capture_output=True, text=True, timeout=10)

    def files(self):
        return {path.name: path.read_bytes() for path in self.directory.iterdir()
                if path.is_file()}

    def report(self, result):
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn(SECRET, result.stdout + result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        return json.loads(result.stdout)

    def assert_refused(self, result):
        self.assertNotEqual(result.returncode, 0)
        output = result.stdout + result.stderr
        self.assertNotIn(SECRET, output)
        self.assertNotIn(str(self.directory), output)
        self.assertNotIn("Traceback", output)
        self.assertNotIn("DISPLAY_ROLE", output)

    def test_set_and_show_run_before_role_certificate_and_setup(self):
        result = self.command("set-plan", self.workspace, "--max-screens", "2",
                              "--source", "manual.test")
        plan = self.report(result)
        self.assertEqual(plan, {
            "workspace_id": self.workspace, "mode": "allow_all", "max_screens": 2,
            "effective_max_screens": None, "used": 2, "state": "active",
            "period_end": None, "code": "",
        })
        before = self.files()
        shown = self.report(self.command("show-plan", self.workspace))
        self.assertEqual(shown, plan)
        self.assertEqual(self.files(), before)
        self.assertEqual(set(self.files()), {"controller.sqlite3"})

    def test_default_mode_does_not_enforce_a_stored_plan(self):
        self.report(self.command("set-plan", self.workspace, "--max-screens", "0"))
        plan = self.report(self.command("show-plan", self.workspace))
        self.assertEqual(plan["max_screens"], 0)
        self.assertIsNone(plan["effective_max_screens"])
        self.assertEqual(plan["mode"], "allow_all")
        self.assertEqual(plan["used"], 2)

    def test_limits_resolves_default_only_when_no_plan_is_stored(self):
        environment = self.environment(DISPLAY_ENTITLEMENTS="limits",
                                       DISPLAY_DEFAULT_MAX_SCREENS="3")
        default = self.report(self.command("show-plan", self.workspace,
                                           environment=environment))
        self.assertEqual(default["mode"], "limits")
        self.assertEqual(default["max_screens"], 3)
        self.assertEqual(default["effective_max_screens"], 3)
        self.assertEqual(default["used"], 2)
        self.report(self.command("set-plan", self.workspace, "--max-screens", "1"))
        plan = self.report(self.command("show-plan", self.workspace, environment=environment))
        self.assertEqual(plan["max_screens"], 1)
        self.assertEqual(plan["effective_max_screens"], 1)

    def test_empty_compose_default_is_absent_in_allow_all(self):
        environment = self.environment(DISPLAY_ENTITLEMENTS="allow_all",
                                       DISPLAY_DEFAULT_MAX_SCREENS="")
        plan = self.report(self.command("show-plan", self.workspace, environment=environment))
        self.assertIsNone(plan["max_screens"])
        self.assertIsNone(plan["effective_max_screens"])
        self.assertEqual(plan["state"], "unlimited")

    def test_zero_and_unlimited_plans_can_replace_each_other(self):
        environment = self.environment(DISPLAY_ENTITLEMENTS="limits",
                                       DISPLAY_DEFAULT_MAX_SCREENS="0")
        for value, limit, state in (("0", 0, "active"), ("unlimited", None, "unlimited")):
            with self.subTest(value=value):
                result = self.report(self.command("set-plan", self.workspace,
                                                   "--max-screens", value,
                                                   environment=environment))
                self.assertEqual(result["max_screens"], limit)
                self.assertEqual(result["effective_max_screens"], limit)
                self.assertEqual(result["state"], state)

    def test_repeating_a_plan_is_idempotent_and_lowering_keeps_screens(self):
        first = self.report(self.command("set-plan", self.workspace, "--max-screens", "1"))
        with closing(sqlite3.connect(self.path)) as db:
            before = db.execute("SELECT * FROM workspace_plans").fetchall()
            screens = db.execute("SELECT * FROM displays ORDER BY id").fetchall()
        self.assertEqual(self.report(self.command("set-plan", self.workspace,
                                                  "--max-screens", "1")), first)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("SELECT * FROM workspace_plans").fetchall(), before)
            self.assertEqual(db.execute("SELECT * FROM displays ORDER BY id").fetchall(), screens)

    def test_valid_sources_preserve_empty_and_the_64_character_boundary(self):
        for source in ("", "A" * 64):
            with self.subTest(source=source):
                self.report(self.command("set-plan", self.workspace, "--max-screens", "2",
                                         "--source", source))
                with closing(sqlite3.connect(self.path)) as db:
                    self.assertEqual(db.execute("SELECT source FROM workspace_plans WHERE "
                                                "workspace_id = ?", (self.workspace,)).fetchone(),
                                     (source,))

    def test_duplicate_write_options_are_refused_without_changing_plan(self):
        for options in (("--max-screens", "2", "--max-screens", "1"),
                        ("--max-screens", "2", "--source", "manual", "--source", "other"),
                        ("--max-screens", "2", "--period-end", "0", "--period-end", "none")):
            with self.subTest(options=options):
                before = self.files()
                self.assert_refused(self.command("set-plan", self.workspace, *options))
                self.assertEqual(self.files(), before)

    def test_invalid_values_arguments_and_unknown_workspaces_change_nothing(self):
        arguments = [
            ("set-plan", self.workspace),
            ("set-plan", self.workspace, "--max-screens", "-1"),
            ("set-plan", self.workspace, "--max-screens", "1.5"),
            ("set-plan", self.workspace, "--max-screens", "١"),
            ("set-plan", self.workspace, "--max-screens", "+1"),
            ("set-plan", self.workspace, "--max-screens", SECRET),
            ("set-plan", self.workspace, "--max-screen", "1"),
            ("set-plan", self.workspace, "--max-screens", "1", "--period-end", SECRET),
            ("set-plan", self.workspace, "--max-screens", "1", "--source", SECRET + "@"),
            ("set-plan", self.workspace, "--max-screens", "1", "--source", "é"),
            ("set-plan", self.workspace, "--max-screens", "1", "--source", "x" * 65),
            ("set-plan", f"{SECRET}@example.test", "--max-screens", "1"),
            ("set-plan", UNKNOWN_WORKSPACE, "--max-screens", "1"),
            ("show-plan", UNKNOWN_WORKSPACE),
            ("show-plan", self.workspace, SECRET),
            ("show-plan", f"{SECRET}@example.test"),
            ("show-plan",),
        ]
        before = self.files()
        for args in arguments:
            with self.subTest(arguments=args):
                self.assert_refused(self.command(*args))
                self.assertEqual(self.files(), before)

    def test_a_missing_database_or_directory_is_never_created(self):
        for directory in (self.directory / "missing", self.directory / "empty"):
            if directory.name == "empty":
                directory.mkdir()
            environment = self.environment(DISPLAY_DATA_DIR=str(directory))
            for arguments in (("set-plan", self.workspace, "--max-screens", "2"),
                              ("show-plan", self.workspace)):
                with self.subTest(directory=directory.name, command=arguments[0]):
                    self.assert_refused(self.command(*arguments, environment=environment))
                    self.assertFalse((directory / "controller.sqlite3").exists())
                    self.assertFalse((directory / "setup.code").exists())
                    if directory.name == "missing":
                        self.assertFalse(directory.exists())
                    else:
                        self.assertEqual(list(directory.iterdir()), [])

    def test_sqlite_failure_is_reported_without_exception_or_schema_data(self):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("DROP TABLE workspace_plans")
        before = self.files()
        self.assert_refused(self.command("set-plan", self.workspace, "--max-screens", "1"))
        self.assert_refused(self.command("show-plan", self.workspace))
        self.assertEqual(self.files(), before)

    def test_unsupported_schema_is_refused_without_migration(self):
        for version in (2, 4):
            with self.subTest(version=version):
                with closing(sqlite3.connect(self.path)) as db, db:
                    db.execute(f"PRAGMA user_version = {version}")
                before = self.files()
                self.assert_refused(self.command("set-plan", self.workspace,
                                                 "--max-screens", "1"))
                self.assert_refused(self.command("show-plan", self.workspace))
                self.assertEqual(self.files(), before)

    def test_epoch_and_iso_utc_periods_are_written_as_the_same_integer(self):
        for value, expected in (("2147483647", 2_147_483_647),
                                ("2038-01-19T03:14:07Z", 2_147_483_647),
                                ("0", 0),
                                ("9999-12-31T23:59:59Z", 253_402_300_799)):
            with self.subTest(period=value):
                plan = self.report(self.command("set-plan", self.workspace, "--max-screens", "7",
                                                "--period-end", value))
                self.assertEqual(plan["period_end"], expected)
                with closing(sqlite3.connect(self.path)) as db:
                    self.assertEqual(db.execute("SELECT period_end FROM workspace_plans "
                                                "WHERE workspace_id=?", (self.workspace,)).fetchone(),
                                     (expected,))

    def test_lapsed_command_resolves_the_default_without_changing_the_stored_limit(self):
        environment = self.environment(DISPLAY_ENTITLEMENTS="limits",
                                       DISPLAY_DEFAULT_MAX_SCREENS="1", DISPLAY_GRACE_DAYS="0")
        result = self.report(self.command("set-plan", self.workspace, "--max-screens", "7",
                                          "--period-end", "0", environment=environment))
        self.assertEqual((result["state"], result["max_screens"], result["effective_max_screens"],
                          result["period_end"], result["used"]), ("lapsed", 1, 1, 0, 2))
        self.assertEqual(self.report(self.command("show-plan", self.workspace,
                                                  environment=environment)), result)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("SELECT max_screens, period_end FROM workspace_plans "
                                        "WHERE workspace_id=?", (self.workspace,)).fetchone(), (7, 0))

    def test_command_honors_an_explicit_long_grace_for_set_and_show(self):
        environment = self.environment(DISPLAY_ENTITLEMENTS="limits",
                                       DISPLAY_DEFAULT_MAX_SCREENS="1", DISPLAY_GRACE_DAYS="1000000")
        result = self.report(self.command("set-plan", self.workspace, "--max-screens", "7",
                                          "--period-end", "0", environment=environment))
        self.assertEqual((result["state"], result["effective_max_screens"]), ("grace", 7))
        self.assertEqual(self.report(self.command("show-plan", self.workspace,
                                                  environment=environment)), result)

    def test_omitted_or_none_period_replaces_an_existing_expiry_with_no_deadline(self):
        for options in ((), ("--period-end", "none")):
            with self.subTest(options=options):
                self.report(self.command("set-plan", self.workspace, "--max-screens", "7",
                                         "--period-end", "0"))
                result = self.report(self.command("set-plan", self.workspace, "--max-screens", "3",
                                                   *options))
                self.assertEqual((result["state"], result["max_screens"], result["period_end"]),
                                 ("active", 3, None))

    def test_invalid_or_ambiguous_periods_do_not_write_or_disclose_input(self):
        before = self.files()
        for value in ("", SECRET, "-1", "+1", "1.5", "١", "253402300800",
                      "1969-12-31T23:59:59Z", "2026-02-30T00:00:00Z", "2026-10-22",
                      "2026-10-22T00:00:00", "2026-10-22T00:00:00+00:00",
                      "2026-10-22T00:00:00.5Z", "2026-10-22T00:00:00z",
                      "2026-1-2T00:00:00Z", "2026-10-22T00:00:60Z"):
            with self.subTest(period=value):
                self.assert_refused(self.command("set-plan", self.workspace, "--max-screens", "3",
                                                 "--period-end", value))
                self.assertEqual(self.files(), before)


class EntitlementsStartupTests(unittest.TestCase):
    def test_startup_applies_the_selected_mode_to_the_real_controller(self):
        from display_control import __main__ as launcher

        class StartupCaptured(Exception):
            pass

        for extra, limit in (({}, None), ({"DISPLAY_ENTITLEMENTS": "allow_all",
                                         "DISPLAY_DEFAULT_MAX_SCREENS": ""}, None),
                             ({"DISPLAY_ENTITLEMENTS": "allow_all", "DISPLAY_GRACE_DAYS": "14"},
                              None),
                             ({"DISPLAY_ENTITLEMENTS": "limits",
                               "DISPLAY_DEFAULT_MAX_SCREENS": "0"}, 0),
                             ({"DISPLAY_ENTITLEMENTS": "limits",
                               "DISPLAY_DEFAULT_MAX_SCREENS": "3"}, 3)):
            with self.subTest(configuration=extra), tempfile.TemporaryDirectory() as directory:
                environment = {"DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": directory,
                               "DISPLAY_ADMIN_PASSWORD": "local-test-password"}
                environment.update(extra)
                controllers = []
                real_controller = launcher.Controller

                def capture_controller(*arguments, **keywords):
                    controller = real_controller(*arguments, **keywords)
                    controllers.append(controller)
                    return controller

                with patch.dict(os.environ, environment, clear=True), \
                        patch.object(launcher, "Controller", side_effect=capture_controller), \
                        patch.object(launcher, "ensure_certificate", return_value=(
                            Path(directory) / "server.pem", Path(directory) / "server.key", "a" * 64)), \
                        patch.object(launcher, "serve", side_effect=StartupCaptured):
                    with self.assertRaises(StartupCaptured):
                        launcher.main([])
                controller = controllers[0]
                with closing(sqlite3.connect(controller.db_path)) as db:
                    workspace = db.execute("SELECT id FROM workspaces").fetchone()[0]
                snapshot = controller.remote.entitlements.snapshot(workspace)
                self.assertEqual(snapshot.limit, limit)
                self.assertEqual(snapshot.state, "unlimited" if limit is None else "active")
                self.assertFalse((Path(directory) / "server.pem").exists())
                self.assertFalse((Path(directory) / "server.key").exists())
                self.assertFalse((Path(directory) / "setup.code").exists())

    def test_startup_uses_controller_clock_and_default_or_configured_grace(self):
        from display_control import __main__ as launcher

        class StartupCaptured(Exception):
            pass

        for extra, grace_days in (({}, 14), ({"DISPLAY_GRACE_DAYS": "0"}, 0),
                                  ({"DISPLAY_GRACE_DAYS": "2"}, 2)):
            with self.subTest(configuration=extra), tempfile.TemporaryDirectory() as directory:
                environment = {"DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": directory,
                               "DISPLAY_ADMIN_PASSWORD": "local-test-password",
                               "DISPLAY_ENTITLEMENTS": "limits", "DISPLAY_DEFAULT_MAX_SCREENS": "1"}
                environment.update(extra)
                now, controllers = [1000], []
                def clock():
                    return now[0]
                real_controller = launcher.Controller

                def capture_controller(*arguments, **keywords):
                    controller = real_controller(*arguments, **keywords, clock=clock)
                    controllers.append(controller)
                    launcher.set_plan(controller.db_path, controller.origin_workspace(), 5,
                                      period_end=1000, clock=clock)
                    return controller

                with patch.dict(os.environ, environment, clear=True), \
                        patch.object(launcher, "Controller", side_effect=capture_controller), \
                        patch.object(launcher, "ensure_certificate", return_value=(None, None, "a" * 64)), \
                        patch.object(launcher, "serve", side_effect=StartupCaptured):
                    with self.assertRaises(StartupCaptured):
                        launcher.main([])
                controller = controllers[0]
                policy = controller.remote.entitlements
                workspace = controller.origin_workspace()
                if grace_days:
                    now[0] = 1000 + grace_days * 86400 - 1
                    self.assertEqual((policy.snapshot(workspace).state,
                                      policy.snapshot(workspace).limit), ("grace", 5))
                now[0] = 1000 + grace_days * 86400
                self.assertEqual((policy.snapshot(workspace).state,
                                  policy.snapshot(workspace).limit), ("lapsed", 1))
                now[0] = 999
                self.assertEqual((policy.snapshot(workspace).state,
                                  policy.snapshot(workspace).limit), ("active", 5))

    def test_bad_configuration_is_refused_before_certificate_or_database(self):
        # Only the certificate operation is replaced. It otherwise writes files and
        # precedes the database/server creation, so this also bounds startup effects.
        script = """import sys
from unittest.mock import patch
from display_control.__main__ import main
with patch('display_control.__main__.ensure_certificate',
           side_effect=RuntimeError('certificate creation attempted')):
    try:
        main([])
    except SystemExit as error:
        print(str(error), file=sys.stderr)
        sys.exit(2)
    except RuntimeError as error:
        print(str(error), file=sys.stderr)
        sys.exit(3)
"""
        cases = (
            ({"DISPLAY_ENTITLEMENTS": "unknown"}, "DISPLAY_ENTITLEMENTS"),
            ({"DISPLAY_ENTITLEMENTS": "limits"}, "DISPLAY_DEFAULT_MAX_SCREENS"),
            ({"DISPLAY_ENTITLEMENTS": "limits", "DISPLAY_DEFAULT_MAX_SCREENS": ""},
             "DISPLAY_DEFAULT_MAX_SCREENS"),
            ({"DISPLAY_DEFAULT_MAX_SCREENS": "1"}, "DISPLAY_DEFAULT_MAX_SCREENS"),
            ({"DISPLAY_ENTITLEMENTS": "allow_all", "DISPLAY_DEFAULT_MAX_SCREENS": "0"},
             "DISPLAY_DEFAULT_MAX_SCREENS"),
        )
        cases += tuple(({"DISPLAY_ENTITLEMENTS": "limits",
                         "DISPLAY_DEFAULT_MAX_SCREENS": value}, "DISPLAY_DEFAULT_MAX_SCREENS")
                       for value in ("-1", "+1", "1.5", "١", "unlimited", SECRET))
        cases += tuple(({"DISPLAY_ENTITLEMENTS": mode,
                         "DISPLAY_DEFAULT_MAX_SCREENS": "1" if mode == "limits" else "",
                         "DISPLAY_GRACE_DAYS": value}, "DISPLAY_GRACE_DAYS")
                       for mode in ("limits", "allow_all")
                       for value in ("-1", "+1", "1.5", "١", "unlimited", SECRET))
        cases += (
            ({"DISPLAY_READER_URL": "https://reader.example.test"}, "DISPLAY_PUBLIC_URL"),
            ({"DISPLAY_PUBLIC_URL": "https://display.example.test",
              "DISPLAY_READER_URL": "https://display.example.test:9443"}, "DISPLAY_READER_URL"),
            ({"DISPLAY_PUBLIC_URL": "https://display.example.test",
              "DISPLAY_READER_URL": "https://DISPLAY.EXAMPLE.TEST./"}, "DISPLAY_READER_URL"),
        )
        cases += tuple(({"DISPLAY_PUBLIC_URL": "https://display.example.test",
                         "DISPLAY_READER_URL": value}, "DISPLAY_READER_URL")
                       for value in ("http://reader.example.test", "https://reader.example.test/path",
                                     "https://reader.example.test/?query=1",
                                     "https://reader.example.test/#fragment"))
        cases += tuple(({"DISPLAY_PUBLIC_URL": "https://display.example.test",
                         "DISPLAY_READER_URL": "https://reader.example.test",
                         "DISPLAY_READER_MAX_DAYS": value}, "DISPLAY_READER_MAX_DAYS")
                       for value in ("0", "-1", "+1", "1.5", "١", "unlimited", SECRET))
        for extra, field in cases:
            with self.subTest(configuration=extra), tempfile.TemporaryDirectory() as directory:
                environment = {key: value for key, value in os.environ.items()
                               if not key.startswith("DISPLAY_")}
                environment.update({"DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": directory})
                environment.update(extra)
                result = subprocess.run([sys.executable, "-c", script], cwd=ROOT,
                                        env=environment, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(field, result.stderr)
                self.assertNotIn(SECRET, result.stdout + result.stderr)
                self.assertNotIn("Traceback", result.stderr)
                self.assertEqual(list(Path(directory).iterdir()), [])


class ReaderStartupTests(unittest.TestCase):
    def test_browser_equivalent_reader_hosts_are_refused_before_instance_creation(self):
        from display_control import __main__ as launcher

        cases = (("https://éxample.test", "https://xn--xample-9ua.test"),
                 ("https://display.example.test", "https://%64isplay.example.test"))
        for public_url, reader_url in cases:
            with self.subTest(reader=reader_url), tempfile.TemporaryDirectory() as temporary:
                directory = Path(temporary) / "must-not-exist"
                environment = {"DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": str(directory),
                               "DISPLAY_PUBLIC_URL": public_url, "DISPLAY_READER_URL": reader_url}
                error = None
                with patch.dict(os.environ, environment, clear=True), \
                        patch.object(launcher, "data_dir", side_effect=AssertionError("instance creation attempted")):
                    try:
                        launcher.main([])
                    except BaseException as caught:
                        error = caught
                self.assertIsInstance(error, SystemExit)
                self.assertIn("DISPLAY_READER_URL", str(error))
                self.assertFalse(directory.exists())

    def test_valid_reader_origin_and_lifetime_reach_the_server_app(self):
        from display_control import __main__ as launcher

        class StartupCaptured(Exception):
            pass

        cases = (("https://reader.example.test/", "https://reader.example.test", "", None),
                 ("https://reader.example.test/", "https://reader.example.test", "31", 31),
                 ("https://BÜCHER.example.test:443/", "https://xn--bcher-kva.example.test", "", None))
        for reader_url, expected_url, days, expected in cases:
            with self.subTest(reader=reader_url, days=days), tempfile.TemporaryDirectory() as directory:
                environment = {"DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": directory,
                               "DISPLAY_ADMIN_PASSWORD": "local-test-password",
                               "DISPLAY_PUBLIC_URL": "https://display.example.test/",
                               "DISPLAY_READER_URL": reader_url,
                               "DISPLAY_READER_MAX_DAYS": days}
                observed = []

                def capture_app(*arguments, **keywords):
                    observed.append(keywords)
                    raise StartupCaptured()

                with patch.dict(os.environ, environment, clear=True), \
                        patch.object(launcher, "ensure_certificate", return_value=(None, None, "a" * 64)), \
                        patch.object(launcher, "create_server_app", side_effect=capture_app):
                    with self.assertRaises(StartupCaptured):
                        launcher.main([])
                self.assertEqual(observed[0].get("reader_url"), expected_url)
                self.assertEqual(observed[0].get("reader_max_days"), expected)

    def test_agent_does_not_consume_controller_reader_settings(self):
        from display_control import __main__ as launcher

        class StartupCaptured(Exception):
            pass

        environment = {"DISPLAY_ROLE": "client", "DISPLAY_READER_URL": SECRET,
                       "DISPLAY_READER_MAX_DAYS": "invalid"}
        with patch.dict(os.environ, environment, clear=True), \
                patch.object(launcher, "data_dir", side_effect=StartupCaptured):
            with self.assertRaises(StartupCaptured):
                launcher.main([])


if __name__ == "__main__":
    unittest.main()
