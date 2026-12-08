"""Diagnostic indépendant de la règle 7 du lot 5a, sur des copies synthétiques."""

from __future__ import annotations

import json
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from display_control import schema

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "check-workspace-integrity.py"
SECRET = "synthetic-secret-never-disclose"


class WorkspaceIntegrityAuditTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="workspace-audit-")
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.path = self.directory / f"{SECRET}.sqlite3"

    def migrated_copy(self, path: Path | None = None, *, version: int | None = None) -> Path:
        path = path or self.path
        if version is None:
            schema.migrate(path)
        else:
            schema.migrate(path, steps=schema.STEPS[:version])
        with closing(sqlite3.connect(path)) as db, db:
            origin = db.execute("SELECT id FROM workspaces").fetchone()[0]
            db.execute("""INSERT INTO displays
                (id, agent_url, agent_fingerprint, display_id, label, ticket, state,
                 workspace_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?)""",
                       (f"display-{SECRET}", "https://example.test/", SECRET, "HDMI-1",
                        SECRET, f"ticket-{SECRET}", "paired", origin))
            db.execute("""INSERT INTO enrolment_tokens
                (id_hash, expires_at, workspace_id) VALUES (?, ?, ?)""",
                       (f"enrolment-{SECRET}", 4000000000, origin))
            db.execute("""INSERT INTO users
                (id, email, password_hash, created_at, workspace_id)
                VALUES (?, ?, ?, ?, ?)""",
                       (f"user-{SECRET}", f"{SECRET}@example.test", SECRET, 1, origin))
        return path

    def run_audit(self, path: Path | None = None):
        return subprocess.run([sys.executable, str(SCRIPT), str(path or self.path)],
                              capture_output=True, text=True, timeout=10)

    def report(self, result) -> dict:
        self.assertEqual(result.stderr, "")
        self.assertNotIn(SECRET, result.stdout)
        self.assertNotIn(str(self.directory), result.stdout)
        return json.loads(result.stdout)

    def test_a_healthy_migrated_copy_reports_only_counts(self):
        self.migrated_copy()
        result = self.run_audit()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.report(result), {
            "status": "healthy",
            "tables": {
                "displays": {"rows": 1, "null_workspace_id": 0},
                "enrolment_tokens": {"rows": 1, "null_workspace_id": 0},
                "users": {"rows": 1, "null_workspace_id": 0},
            },
        })

    def test_empty_migrated_tables_are_healthy_with_zero_counts(self):
        schema.migrate(self.path)
        result = self.run_audit()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.report(result), {
            "status": "healthy",
            "tables": {
                "displays": {"rows": 0, "null_workspace_id": 0},
                "enrolment_tokens": {"rows": 0, "null_workspace_id": 0},
                "users": {"rows": 0, "null_workspace_id": 0},
            },
        })

    def test_schema_2_through_7_copies_remain_supported_without_relay_tables(self):
        for version in range(2, 8):
            with self.subTest(version=version):
                path = self.migrated_copy(self.directory / f"schema-{version}.sqlite3", version=version)
                before = self.files()
                result = self.run_audit(path)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.report(result)["tables"], {
                    "displays": {"rows": 1, "null_workspace_id": 0},
                    "enrolment_tokens": {"rows": 1, "null_workspace_id": 0},
                    "users": {"rows": 1, "null_workspace_id": 0},
                })
                self.assertEqual(self.files(), before)

    def test_schema_3_plans_do_not_change_the_three_null_workspace_counts(self):
        self.migrated_copy()
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("""INSERT INTO workspace_plans
                (workspace_id, max_screens, source, updated_at)
                SELECT id, 0, 'manual', 1 FROM workspaces""")
            db.execute("DROP TRIGGER users_workspace_update")
            db.execute("UPDATE users SET workspace_id = NULL")
        before = self.files()
        result = self.run_audit()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(self.report(result)["tables"], {
            "displays": {"rows": 1, "null_workspace_id": 0},
            "enrolment_tokens": {"rows": 1, "null_workspace_id": 0},
            "users": {"rows": 1, "null_workspace_id": 1},
        })
        self.assertEqual(self.files(), before)

    def relay_copy(self, path: Path | None = None) -> Path:
        path = self.migrated_copy(path)
        with closing(sqlite3.connect(path)) as db, db:
            workspace = db.execute("SELECT id FROM workspaces").fetchone()[0]
            db.execute("INSERT INTO workspaces (id,created_at) VALUES ('relay-foreign-workspace',1)")
            for ident, owner in (("relay-owner", workspace), ("relay-consumer", workspace),
                                 ("relay-foreign-owner", "relay-foreign-workspace"),
                                 ("relay-foreign-consumer", "relay-foreign-workspace")):
                db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,"
                           "state,transport,workspace_id) VALUES (?,'','','HDMI-1',?,?,'paired','remote',?)",
                           (ident, SECRET, "ticket-" + ident, owner))
            for ident, owner, provider, consumer, label in (
                    ("relay-resource", workspace, "relay-owner", "relay-consumer", "a" * 16),
                    ("relay-foreign-resource", "relay-foreign-workspace", "relay-foreign-owner",
                     "relay-foreign-consumer", "b" * 16)):
                db.execute("INSERT INTO relay_resources (id,workspace_id,owner_id,resource_id,definition,"
                           "announced_digest,host_label,created_at,updated_at) VALUES (?,?,?,?,?,?,?,?,?)",
                           (ident, owner, provider, "same-resource-id", json.dumps({"private": SECRET}),
                            "a" * 64, label, 1, 1))
                db.execute("INSERT INTO relay_assignments (workspace_id,screen_id,resource_key,nonce,created_at) "
                           "VALUES (?,?,?,?,1)", (owner, consumer, ident, b"private-nonce".ljust(32, b"-")))
        return path

    def drop_relay_guards(self, db):
        # A damaged offline copy can have lost its triggers. The diagnostic must
        # inspect its relationships rather than infer health from schema/version.
        names = [row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='trigger'")
                 if row[0].startswith("relay_")]
        for name in names:
            db.execute('DROP TRIGGER "' + name.replace('"', '""') + '"')

    def test_schema_8_healthy_relays_preserve_the_public_report_and_files(self):
        self.relay_copy()
        before = self.files()
        result = self.run_audit()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.report(result), {
            "status": "healthy",
            "tables": {
                "displays": {"rows": 5, "null_workspace_id": 0},
                "enrolment_tokens": {"rows": 1, "null_workspace_id": 0},
                "users": {"rows": 1, "null_workspace_id": 0},
            },
        })
        self.assertEqual(self.files(), before)

    def test_schema_8_relay_owners_must_exist_in_the_same_workspace_and_be_remote(self):
        mutations = (
            "UPDATE relay_resources SET owner_id='missing' WHERE id='relay-resource'",
            "UPDATE relay_resources SET owner_id='relay-foreign-owner',resource_id='other' WHERE id='relay-resource'",
            "UPDATE relay_resources SET workspace_id='missing' WHERE id='relay-resource'",
            "UPDATE displays SET transport='lan' WHERE id='relay-owner'",
            "UPDATE displays SET transport='web' WHERE id='relay-owner'",
        )
        for index, mutation in enumerate(mutations):
            with self.subTest(mutation=mutation):
                path = self.relay_copy(self.directory / f"owner-{index}.sqlite3")
                with closing(sqlite3.connect(path)) as db, db:
                    self.drop_relay_guards(db)
                    db.execute(mutation)
                before = self.files()
                result = self.run_audit(path)
                self.assertEqual(result.returncode, 1, result.stderr)
                report = self.report(result)
                self.assertEqual(report["status"], "anomalies")
                self.assertEqual(set(report), {"status", "tables"})
                self.assertEqual(set(report["tables"]), {"displays", "enrolment_tokens", "users"})
                self.assertEqual(self.files(), before)

    def test_schema_8_relay_assignments_cannot_reference_missing_or_foreign_targets(self):
        mutations = (
            "UPDATE relay_assignments SET screen_id='missing' WHERE resource_key='relay-resource'",
            "UPDATE relay_assignments SET screen_id='relay-foreign-consumer' WHERE resource_key='relay-resource'",
            "UPDATE relay_assignments SET resource_key='missing' WHERE screen_id='relay-consumer'",
            "UPDATE relay_assignments SET resource_key='relay-foreign-resource' WHERE screen_id='relay-consumer'",
            "UPDATE relay_assignments SET workspace_id='missing' WHERE screen_id='relay-consumer'",
            "UPDATE relay_assignments SET workspace_id='relay-foreign-workspace' WHERE screen_id='relay-consumer'",
            "UPDATE displays SET transport='lan' WHERE id='relay-consumer'",
            "UPDATE displays SET transport='web' WHERE id='relay-consumer'",
        )
        for index, mutation in enumerate(mutations):
            with self.subTest(mutation=mutation):
                path = self.relay_copy(self.directory / f"assignment-{index}.sqlite3")
                with closing(sqlite3.connect(path)) as db, db:
                    self.drop_relay_guards(db)
                    db.execute(mutation)
                before = self.files()
                result = self.run_audit(path)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertEqual(self.report(result)["status"], "anomalies")
                self.assertEqual(self.files(), before)

    def test_schema_8_relays_require_an_existing_workspace_even_when_all_rows_agree(self):
        self.relay_copy()
        with closing(sqlite3.connect(self.path)) as db, db:
            self.drop_relay_guards(db)
            db.execute("DELETE FROM workspaces WHERE id=(SELECT workspace_id FROM relay_resources "
                       "WHERE id='relay-resource')")
        before = self.files()
        result = self.run_audit()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(self.report(result)["status"], "anomalies")
        self.assertEqual(self.files(), before)

    def test_schema_8_requires_both_relay_tables_and_their_relationship_columns(self):
        for table, columns in (("relay_resources", ("id", "workspace_id", "owner_id")),
                               ("relay_assignments", ("workspace_id", "screen_id", "resource_key"))):
            for missing in (None, *columns):
                with self.subTest(table=table, missing=missing):
                    path = self.relay_copy(self.directory / f"without-{table}-{missing}.sqlite3")
                    with closing(sqlite3.connect(path)) as db, db:
                        self.drop_relay_guards(db)
                        db.execute(f"DROP TABLE {table}")
                        if missing is not None:
                            present = ",".join(f"{name} TEXT" for name in columns if name != missing)
                            db.execute(f"CREATE TABLE {table} ({present})")
                    before = self.files()
                    self.assert_impossible(self.run_audit(path))
                    self.assertEqual(self.files(), before)

    def test_null_rows_are_reported_for_each_table_and_exit_with_anomalies(self):
        self.migrated_copy()
        with closing(sqlite3.connect(self.path)) as db, db:
            for name in ("displays", "enrolment_tokens", "users"):
                db.execute(f"DROP TRIGGER {name}_workspace_update")
                db.execute(f"UPDATE {name} SET workspace_id = NULL")
            db.execute("DROP TRIGGER displays_workspace_insert")
            db.execute("""INSERT INTO displays
                (id, agent_url, agent_fingerprint, display_id, label, ticket, state)
                VALUES (?, ?, ?, ?, ?, ?, ?)""",
                       ("display-2", "", "", "HDMI-2", SECRET, "ticket-2", "paired"))
        result = self.run_audit()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(self.report(result), {
            "status": "anomalies",
            "tables": {
                "displays": {"rows": 2, "null_workspace_id": 2},
                "enrolment_tokens": {"rows": 1, "null_workspace_id": 1},
                "users": {"rows": 1, "null_workspace_id": 1},
            },
        })

    def assert_impossible(self, result):
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertEqual(self.report(result), {"status": "audit_impossible"})

    def test_unsupported_versions_are_refused_without_migration_or_backup(self):
        self.migrated_copy()
        for version in (0, 1, 9, 2147483647):
            with self.subTest(version=version):
                with closing(sqlite3.connect(self.path)) as db, db:
                    db.execute(f"PRAGMA user_version = {version}")
                before = self.path.read_bytes()
                files = list(self.directory.iterdir())
                self.assert_impossible(self.run_audit())
                self.assertEqual(self.path.read_bytes(), before)
                self.assertEqual(list(self.directory.iterdir()), files)

    def test_a_missing_copy_is_refused_without_creating_any_file(self):
        self.assert_impossible(self.run_audit())
        self.assertEqual(list(self.directory.iterdir()), [])

    def test_a_non_sqlite_file_is_refused_without_disclosing_its_contents(self):
        self.path.write_bytes(SECRET.encode())
        self.assert_impossible(self.run_audit())
        self.assertEqual(self.path.read_bytes(), SECRET.encode())

    def test_a_directory_is_refused_without_disclosing_its_path(self):
        self.assert_impossible(self.run_audit(self.directory))

    def test_a_symlink_loop_is_refused_without_disclosing_its_path(self):
        self.path.symlink_to(self.path.name)
        self.assert_impossible(self.run_audit())

    def files(self, directory: Path | None = None) -> dict[str, bytes]:
        return {path.name: path.read_bytes() for path in (directory or self.directory).iterdir()
                if path.is_file()}

    def test_a_wal_copy_without_shm_is_refused_without_creating_a_file(self):
        source = self.migrated_copy(self.directory / "source.sqlite3")
        with closing(sqlite3.connect(source)) as db:
            db.execute("PRAGMA journal_mode = WAL")
            db.execute("UPDATE workspaces SET created_at = 2")
            db.commit()
            shutil.copyfile(source, self.path)
            shutil.copyfile(Path(f"{source}-wal"), Path(f"{self.path}-wal"))
            before = self.files()
            self.assert_impossible(self.run_audit())
            self.assertEqual(self.files(), before)

    def test_wal_mode_without_sidecars_is_refused_without_creating_them(self):
        self.migrated_copy()
        with closing(sqlite3.connect(self.path)) as db:
            db.execute("PRAGMA journal_mode = WAL")
        self.assertFalse(Path(f"{self.path}-wal").exists())
        self.assertFalse(Path(f"{self.path}-shm").exists())
        before = self.files()
        self.assert_impossible(self.run_audit())
        self.assertEqual(self.files(), before)

    def test_any_sidecar_is_refused_without_reading_or_removing_it(self):
        self.migrated_copy()
        for suffix in ("-wal", "-shm", "-journal"):
            with self.subTest(suffix=suffix):
                sidecar = Path(f"{self.path}{suffix}")
                sidecar.write_bytes(SECRET.encode())
                before = self.files()
                self.assert_impossible(self.run_audit())
                self.assertEqual(self.files(), before)
                sidecar.unlink()

    def test_an_interrupted_write_journal_is_refused_without_recovery(self):
        self.migrated_copy()
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("UPDATE displays SET label = ?", ("before-" * 20000,))
        crash = """import os, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute('PRAGMA cache_size = 1')
db.execute('BEGIN IMMEDIATE')
db.execute('UPDATE displays SET label = ?', ('uncommitted-' * 20000,))
os._exit(0)
"""
        result = subprocess.run([sys.executable, "-c", crash, str(self.path)],
                                capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        journal = Path(f"{self.path}-journal").read_bytes()
        self.assertGreater(len(journal), 512)
        # After os._exit the journal header can remain zero on some SQLite
        # versions. The diagnostic refuses every journal, hot or otherwise.
        before = self.files()
        self.assert_impossible(self.run_audit())
        self.assertEqual(self.files(), before)

    def test_sidecars_at_the_symlink_target_refuse_the_audit(self):
        target_directory = self.directory / "target"
        target_directory.mkdir()
        target = self.migrated_copy(target_directory / "copy.sqlite3")
        self.path.symlink_to(target)
        for suffix in ("-wal", "-shm", "-journal"):
            with self.subTest(suffix=suffix):
                sidecar = Path(f"{target}{suffix}")
                sidecar.write_bytes(SECRET.encode())
                before = self.files(target_directory)
                self.assert_impossible(self.run_audit())
                self.assertEqual(self.files(target_directory), before)
                self.assertEqual(self.path.readlink(), target)
                sidecar.unlink()

    def test_a_standalone_api_backup_includes_committed_wal_rows(self):
        source = self.migrated_copy(self.directory / "source.sqlite3")
        prepared = self.directory / "prepared.sqlite3"
        with closing(sqlite3.connect(source)) as db:
            db.execute("PRAGMA journal_mode = WAL")
            db.execute("DROP TRIGGER displays_workspace_update")
            db.execute("UPDATE displays SET workspace_id = NULL")
            db.commit()
            self.assertGreater(Path(f"{source}-wal").stat().st_size, 32)
            with closing(sqlite3.connect(prepared)) as copy:
                db.backup(copy)
                self.assertEqual(copy.execute("PRAGMA journal_mode = DELETE").fetchone()[0],
                                 "delete")
                self.assertEqual(copy.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
                self.assertEqual(copy.execute(
                    "SELECT COUNT(*) FROM displays WHERE workspace_id IS NULL"
                ).fetchone()[0], 1)
        # Both connections are closed and DELETE has checkpointed the copied
        # WAL. Some SQLite versions leave a stale SHM beside this intermediate
        # file; copy only its now-autonomous main file, never an active WAL DB.
        self.assertEqual(prepared.read_bytes()[18:20], b"\x01\x01")
        self.assertFalse(Path(f"{prepared}-wal").exists())
        shutil.copyfile(prepared, self.path)
        self.assertEqual(self.path.read_bytes()[18:20], b"\x01\x01")
        before = self.files()
        result = self.run_audit()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(self.report(result)["tables"]["displays"],
                         {"rows": 1, "null_workspace_id": 1})
        self.assertEqual(self.files(), before)

    def test_a_missing_table_refuses_the_whole_audit(self):
        for table in ("workspaces", "displays", "enrolment_tokens", "users"):
            with self.subTest(table=table):
                path = self.migrated_copy(self.directory / f"without-{table}.sqlite3")
                with closing(sqlite3.connect(path)) as db, db:
                    db.execute(f"DROP TABLE {table}")
                self.assert_impossible(self.run_audit(path))

    def test_a_missing_required_column_refuses_the_whole_audit(self):
        for table, missing in (("workspaces", "id"), ("displays", "id"),
                               ("displays", "workspace_id"), ("users", "id"),
                               ("users", "workspace_id"), ("enrolment_tokens", "id_hash"),
                               ("enrolment_tokens", "workspace_id")):
            with self.subTest(table=table, missing=missing):
                path = self.migrated_copy(self.directory / f"without-{table}-{missing}.sqlite3")
                with closing(sqlite3.connect(path)) as db, db:
                    db.execute(f"DROP TABLE {table}")
                    key = "id_hash" if table == "enrolment_tokens" else "id"
                    columns = [f"{name} TEXT" for name in (key, "workspace_id")
                               if name != missing]
                    db.execute(f"CREATE TABLE {table} ({', '.join(columns)})")
                self.assert_impossible(self.run_audit(path))

    def test_a_view_with_matching_columns_is_not_accepted_as_a_table(self):
        self.migrated_copy()
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("DROP TABLE displays")
            db.execute("CREATE VIEW displays AS SELECT NULL AS id, NULL AS workspace_id")
        self.assert_impossible(self.run_audit())

    def test_reserved_uri_characters_are_part_of_the_filename(self):
        path = self.migrated_copy(self.directory / "copie ?mode=rw&cache=shared#% café.sqlite3")
        result = self.run_audit(path)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.report(result)["tables"]["displays"],
                         {"rows": 1, "null_workspace_id": 0})

    def test_successful_and_anomalous_audits_leave_every_file_unchanged(self):
        self.migrated_copy()
        for nulls in (False, True):
            with self.subTest(nulls=nulls):
                if nulls:
                    with closing(sqlite3.connect(self.path)) as db, db:
                        db.execute("DROP TRIGGER users_workspace_update")
                        db.execute("UPDATE users SET workspace_id = NULL")
                before = {path.name: path.read_bytes() for path in self.directory.iterdir()}
                result = self.run_audit()
                self.assertEqual(result.returncode, 1 if nulls else 0, result.stderr)
                self.report(result)
                self.assertEqual({path.name: path.read_bytes()
                                  for path in self.directory.iterdir()}, before)

    def test_invalid_argument_counts_reveal_no_argument(self):
        for arguments in ([], [str(self.path), SECRET]):
            with self.subTest(arguments=arguments):
                result = subprocess.run([sys.executable, str(SCRIPT), *arguments],
                                        capture_output=True, text=True, timeout=10)
                self.assert_impossible(result)


if __name__ == "__main__":
    unittest.main()
