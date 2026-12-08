"""Relay migration and constraints also hold with SQLite foreign keys disabled."""

import sqlite3
import stat
import tempfile
import unittest
from contextlib import closing, contextmanager
from pathlib import Path
from unittest.mock import patch

from display_control import schema


def contents(db):
    names = [row[0] for row in db.execute(
        "SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")]
    return {name: db.execute(f'SELECT * FROM "{name}" ORDER BY rowid').fetchall()
            for name in names}


class RelayMigrationTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.path = Path(temporary.name) / "controller.sqlite3"
        schema.migrate(self.path, steps=schema.STEPS[:7], clock=lambda: 1)
        with closing(sqlite3.connect(self.path)) as db, db:
            workspace = db.execute("SELECT id FROM workspaces").fetchone()[0]
            db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,"
                       "ticket,state,transport,workspace_id,revision,generation,restore_pending) "
                       "VALUES ('owner','','','HDMI-1','Salle','ticket','paired','remote',?,8,9,1)",
                       (workspace,))
            db.execute("INSERT INTO users (id,email,password_hash,totp_secret,created_at,workspace_id) "
                       "VALUES ('user','owner@example.test','scrypt:private',?,1,?)",
                       (b"sealed-totp", workspace))
            db.execute("INSERT INTO auth_sessions VALUES ('session','user',1,999)")
            db.execute("INSERT INTO auth_challenges VALUES ('challenge','user',999,2)")
            db.execute("INSERT INTO enrolment_tokens (id_hash,expires_at,workspace_id) "
                       "VALUES ('enrol',999,?)", (workspace,))
            db.execute("INSERT INTO workspace_plans (workspace_id,max_screens,source,updated_at,"
                       "period_end) VALUES (?,4,'manual',1,999)", (workspace,))
            db.execute("INSERT INTO email_tokens VALUES ('email','recovery','owner@example.test',"
                       "NULL,'user',999,NULL)")
            db.execute("INSERT INTO recovery_codes VALUES ('user','hmac',NULL)")
            db.execute("INSERT INTO reader_pairing_requests VALUES "
                       "('request','code','nonce',99,1,2,999,'192.0.2.1','Safari')")
            db.execute("INSERT INTO reader_pairings VALUES "
                       "('pair','owner',?,1,999,'192.0.2.1','Safari')", (workspace,))
            db.execute("INSERT INTO reader_sessions VALUES "
                       "('reader','owner',?,1,2,999,3,'current','previous',10,1,'192.0.2.1','Safari')",
                       (workspace,))
            db.execute("INSERT INTO reader_session_secrets VALUES ('secret','reader','owner',?)",
                       (workspace,))
            db.execute("INSERT INTO reader_revocations VALUES ('revoked','owner',?,1,999)",
                       (workspace,))
            db.execute("INSERT INTO reader_tickets VALUES ('ticket','reader','owner',?,9,1,999)",
                       (workspace,))
            db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,"
                       "target_revision,generation,instance,status,created_at,expires_at) "
                       "VALUES ('owner','command',?,'reload_content',8,9,'instance','received',1,999)",
                       (workspace,))

    def test_seven_to_eight_preserves_all_rows_and_takes_a_private_verified_copy(self):
        with closing(sqlite3.connect(self.path)) as db:
            before = contents(db)
        backup = schema.migrate(self.path, clock=lambda: 2)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 8)
            after = contents(db)
            self.assertEqual({name: after[name] for name in before}, before)
            self.assertEqual(after["relay_resources"], [])
            self.assertEqual(after["relay_assignments"], [])
        self.assertEqual(stat.S_IMODE(backup.stat().st_mode), 0o600)
        with closing(sqlite3.connect(backup)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 7)
            self.assertEqual(db.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
            self.assertEqual(contents(db), before)
        self.assertIsNone(schema.migrate(self.path))
        self.assertEqual(list(self.path.parent.glob("*.bak")), [backup])

    def test_unusable_backup_refuses_step_eight_without_changing_version_seven(self):
        with closing(sqlite3.connect(self.path)) as db:
            before = contents(db)
        with patch("display_control.schema._copy_problem", return_value="integrity_check failed"):
            with self.assertRaisesRegex(schema.SchemaError, "integrity_check"):
                schema.migrate(self.path)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 7)
            self.assertEqual(contents(db), before)
        self.assertEqual(list(self.path.parent.glob("*.bak")), [])

    def test_interrupted_step_eight_rolls_back_ddl_and_retries_from_seven(self):
        with closing(sqlite3.connect(self.path)) as db:
            before = contents(db)

        def interrupted(db, now):
            schema.STEPS[7](db, now)
            raise RuntimeError("stopped after relay DDL")

        with self.assertRaisesRegex(RuntimeError, "stopped after relay DDL"):
            schema.migrate(self.path, steps=schema.STEPS[:7] + (interrupted,), clock=lambda: 2)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 7)
            self.assertEqual(contents(db), before)
            self.assertEqual(db.execute("SELECT name FROM sqlite_master "
                                        "WHERE name LIKE 'relay_%'").fetchall(), [])
        schema.migrate(self.path, clock=lambda: 3)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 8)
            after = contents(db)
            self.assertEqual({name: after[name] for name in before}, before)


class RelayConstraintsTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        path = Path(temporary.name) / "controller.sqlite3"
        schema.migrate(path, clock=lambda: 1)
        self.db = sqlite3.connect(path, isolation_level=None)
        self.addCleanup(self.db.close)
        self.workspace = self.db.execute("SELECT id FROM workspaces").fetchone()[0]
        self.db.execute("INSERT INTO workspaces VALUES ('other',1,0)")
        for ident, transport, workspace in (("owner", "remote", self.workspace),
                                            ("owner-two", "remote", self.workspace),
                                            ("screen", "remote", self.workspace),
                                            ("other-screen", "remote", "other"),
                                            ("lan", "lan", self.workspace),
                                            ("web", "web", self.workspace)):
            self.db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,"
                            "label,ticket,state,transport,workspace_id) "
                            "VALUES (?,'','','HDMI-1','',?,'paired',?,?)",
                            (ident, f"ticket-{ident}", transport, workspace))

    def resource(self, *, replace=False, **changes):
        values = {"id": "resource", "workspace_id": self.workspace, "owner_id": "owner",
                  "resource_id": "grafana", "definition": '{"label":"État"}',
                  "announced_digest": "a" * 64, "host_label": "abcdefghijklmnop",
                  "created_at": 1, "updated_at": 2}
        values.update(changes)
        operation = "INSERT OR REPLACE" if replace else "INSERT"
        return self.db.execute(f"{operation} INTO relay_resources ({','.join(values)}) "
                               f"VALUES ({','.join('?' * len(values))})", tuple(values.values())).rowcount

    def assignment(self, **changes):
        values = {"workspace_id": self.workspace, "screen_id": "screen",
                  "resource_key": "resource", "nonce": bytes(range(32)), "created_at": 3}
        values.update(changes)
        self.db.execute(f"INSERT INTO relay_assignments ({','.join(values)}) "
                        f"VALUES ({','.join('?' * len(values))})", tuple(values.values()))

    @contextmanager
    def rollback_changes(self):
        self.db.execute("SAVEPOINT rejected_change")
        try:
            yield
        finally:
            self.db.execute("ROLLBACK TO rejected_change")
            self.db.execute("RELEASE rejected_change")

    def test_storage_contract_and_defaults_leave_a_new_resource_unapproved(self):
        self.assertEqual([row[1] for row in self.db.execute("PRAGMA table_info(relay_resources)")],
                         ["id", "workspace_id", "owner_id", "resource_id", "definition",
                          "announced_digest", "approved_digest", "enabled", "generation",
                          "host_label", "created_at", "updated_at"])
        self.assertEqual([row[1] for row in self.db.execute("PRAGMA table_info(relay_assignments)")],
                         ["workspace_id", "screen_id", "resource_key", "nonce", "created_at"])
        self.resource()
        self.assertEqual(self.db.execute("SELECT approved_digest,enabled,generation "
                                         "FROM relay_resources").fetchone(), ("", 0, 1))
        self.assignment()
        self.assertEqual(self.db.execute("SELECT typeof(nonce),length(nonce) "
                                         "FROM relay_assignments").fetchone(), ("blob", 32))
        self.assertEqual(self.db.execute("PRAGMA foreign_keys").fetchone()[0], 0)

    def test_resource_values_are_validated_on_insert_and_update(self):
        refused = (
            {"id": ""}, {"id": b"bytes"}, {"resource_id": ""},
            {"definition": ""}, {"definition": "not-json"}, {"definition": "[]"},
            {"definition": "null"}, {"definition": b'{"label":"private"}'},
            {"announced_digest": ""}, {"announced_digest": "a" * 63},
            {"announced_digest": "A" * 64}, {"announced_digest": "g" * 64},
            {"announced_digest": b"a" * 64}, {"announced_digest": "a" * 64 + "\0suffix"},
            {"approved_digest": "a" * 63},
            {"approved_digest": "A" * 64}, {"approved_digest": "z" * 64},
            {"approved_digest": b"a" * 64}, {"approved_digest": "a" * 64 + "\0suffix"},
            {"generation": 0}, {"generation": -1}, {"generation": 1.5},
            {"generation": 9_007_199_254_740_992}, {"generation": "many"},
            {"enabled": 2}, {"enabled": -1}, {"enabled": 0.5},
            {"enabled": "yes"}, {"enabled": 1},
            {"enabled": 1, "approved_digest": "b" * 64},
            {"host_label": "abcdefghijklmno"}, {"host_label": "abcdefghijklmnopq"},
            {"host_label": "Abcdefghijklmnop"}, {"host_label": "1bcdefghijklmnop"},
            {"host_label": "-bcdefghijklmnop"}, {"host_label": b"abcdefghijklmnop"},
            {"host_label": "abcdefghijklmnop\0suffix"},
            {"created_at": 1.5}, {"created_at": "today"}, {"updated_at": 1.5},
            {"updated_at": "later"},
        )
        for change in refused:
            with self.subTest(operation="insert", change=change), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.resource(**change)
        self.resource()
        for change in refused:
            with self.subTest(operation="update", change=change), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.db.execute("UPDATE relay_resources SET " +
                                    ",".join(f"{name}=?" for name in change) + " WHERE id='resource'",
                                    tuple(change.values()))
        self.db.execute("UPDATE relay_resources SET generation=9007199254740991,"
                        "approved_digest=announced_digest,enabled=1 WHERE id='resource'")
        self.assertEqual(self.db.execute("SELECT generation,enabled FROM relay_resources").fetchone(),
                         (9_007_199_254_740_991, 1))

    def test_same_resource_id_is_scoped_to_its_owner_but_host_labels_are_globally_unique(self):
        self.resource()
        with self.assertRaises(sqlite3.IntegrityError):
            self.resource(id="duplicate", host_label="qrstuvwxyz234567")
        self.assertEqual(self.resource(id="host-duplicate", owner_id="owner-two"), 0)
        self.resource(id="second", owner_id="owner-two", host_label="qrstuvwxyz234567")
        self.assertEqual(self.db.execute("SELECT id FROM relay_resources ORDER BY id").fetchall(),
                         [("resource",), ("second",)])

    def test_nonce_and_assignment_time_are_validated_on_insert_and_update(self):
        self.resource()
        refused = ({"nonce": b""}, {"nonce": b"a" * 31}, {"nonce": b"a" * 33},
                   {"nonce": "a" * 32}, {"nonce": 32}, {"created_at": 1.5},
                   {"created_at": "today"})
        for change in refused:
            with self.subTest(operation="insert", change=change), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.assignment(**change)
        self.assignment()
        for change in refused:
            with self.subTest(operation="update", change=change), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.db.execute("UPDATE relay_assignments SET " +
                                    ",".join(f"{name}=?" for name in change), tuple(change.values()))
        with self.assertRaises(sqlite3.IntegrityError):
            self.assignment(nonce=b"b" * 32)
        self.db.execute("UPDATE relay_assignments SET nonce=?,created_at=4", (b"b" * 32,))
        self.assertEqual(self.db.execute("SELECT nonce,created_at FROM relay_assignments").fetchone(),
                         (b"b" * 32, 4))

    def test_owner_must_exist_as_a_remote_display_in_the_resource_workspace(self):
        for change in ({"owner_id": "missing"}, {"owner_id": "lan"}, {"owner_id": "web"},
                       {"owner_id": "other-screen"}, {"workspace_id": "other"},
                       {"workspace_id": "missing"}):
            with self.subTest(change=change), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.resource(**change)
        self.resource(owner_id="other-screen", workspace_id="other")
        self.assertEqual(self.db.execute("SELECT owner_id,workspace_id FROM relay_resources")
                         .fetchone(), ("other-screen", "other"))

    def test_consumer_and_resource_must_exist_in_the_assignment_workspace(self):
        self.resource()
        for change in ({"screen_id": "missing"}, {"screen_id": "lan"}, {"screen_id": "web"},
                       {"screen_id": "other-screen"}, {"resource_key": "missing"},
                       {"workspace_id": "other"}, {"workspace_id": "missing"}):
            with self.subTest(change=change), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.assignment(**change)
        self.assignment()
        self.assertEqual(self.db.execute("SELECT screen_id FROM relay_assignments").fetchall(),
                         [("screen",)])

    def test_resource_identity_and_host_label_never_change(self):
        self.resource()
        for change in ({"id": "new"}, {"workspace_id": "other"}, {"owner_id": "owner-two"},
                       {"resource_id": "other"}, {"host_label": "qrstuvwxyz234567"}):
            with self.subTest(change=change), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.db.execute("UPDATE relay_resources SET " +
                                    ",".join(f"{name}=?" for name in change), tuple(change.values()))
        self.db.execute("UPDATE relay_resources SET id=id,workspace_id=workspace_id,"
                        "owner_id=owner_id,resource_id=resource_id,host_label=host_label")
        self.assertEqual(self.db.execute("SELECT id FROM relay_resources").fetchall(),
                         [("resource",)])

    def test_assignment_identity_never_changes_but_reassignment_can_replace_its_nonce(self):
        self.resource()
        self.resource(id="second", resource_id="other", host_label="qrstuvwxyz234567")
        self.assignment()
        for change in ({"workspace_id": "other"}, {"screen_id": "owner-two"},
                       {"resource_key": "second"}):
            with self.subTest(change=change), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.db.execute("UPDATE relay_assignments SET " +
                                    ",".join(f"{name}=?" for name in change), tuple(change.values()))
        self.db.execute("UPDATE relay_assignments SET workspace_id=workspace_id,"
                        "screen_id=screen_id,resource_key=resource_key,nonce=?", (b"c" * 32,))
        self.assertEqual(self.db.execute("SELECT nonce FROM relay_assignments").fetchone(),
                         (b"c" * 32,))

    def test_referenced_displays_cannot_change_transport_or_identity(self):
        self.resource()
        self.assignment()
        for ident in ("owner", "screen"):
            for column, value in (("id", "changed"), ("transport", "lan"),
                                  ("workspace_id", "other")):
                with self.subTest(ident=ident, column=column), self.rollback_changes():
                    with self.assertRaises(sqlite3.IntegrityError):
                        self.db.execute(f"UPDATE displays SET {column}=? WHERE id=?", (value, ident))
        self.db.execute("UPDATE displays SET transport=transport,id=id WHERE id='owner'")
        self.db.execute("UPDATE displays SET transport='lan' WHERE id='owner-two'")

    def test_dependants_are_removed_explicitly_without_cascading(self):
        self.resource()
        self.assignment()
        refused = ("DELETE FROM displays WHERE id='owner'",
                   "DELETE FROM displays WHERE id='screen'",
                   "DELETE FROM relay_resources WHERE id='resource'",
                   "DELETE FROM workspaces WHERE id=?")
        for statement in refused:
            with self.subTest(statement=statement), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.db.execute(statement, (self.workspace,) if "?" in statement else ())
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM relay_assignments").fetchone()[0], 1)
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM relay_resources").fetchone()[0], 1)
        self.db.execute("DELETE FROM relay_assignments WHERE resource_key='resource'")
        self.db.execute("DELETE FROM relay_resources WHERE id='resource'")
        self.db.execute("DELETE FROM displays WHERE id IN ('owner','screen')")
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM relay_resources").fetchone()[0], 0)

    def test_workspace_filters_have_composite_indexes_for_owner_and_resource(self):
        indexes = {}
        for table in ("relay_resources", "relay_assignments"):
            indexes[table] = {tuple(info[2] for info in self.db.execute(
                f'PRAGMA index_info("{row[1]}")')) for row in self.db.execute(
                    f'PRAGMA index_list("{table}")')}
        self.assertIn(("workspace_id", "owner_id"), indexes["relay_resources"])
        self.assertIn(("workspace_id", "resource_key"), indexes["relay_assignments"])

    def test_replace_cannot_move_or_implicitly_delete_resource_identity(self):
        self.resource()
        self.assignment()
        refused = ({"workspace_id": "other", "owner_id": "other-screen"},
                   {"owner_id": "owner-two"}, {"resource_id": "changed"},
                   {"host_label": "qrstuvwxyz234567"},
                   {"id": "new", "host_label": "qrstuvwxyz234567"})
        for change in refused:
            with self.subTest(change=change), self.rollback_changes():
                with self.assertRaises(sqlite3.IntegrityError):
                    self.resource(replace=True, **change)
        self.assertEqual(self.db.execute("SELECT id,owner_id FROM relay_resources").fetchall(),
                         [("resource", "owner")])
        self.assertEqual(self.db.execute("SELECT resource_key FROM relay_assignments").fetchall(),
                         [("resource",)])

    def test_host_collision_is_ignored_without_replacing_an_existing_resource(self):
        self.resource()
        self.assignment()
        result = self.db.execute("INSERT INTO relay_resources (id,workspace_id,owner_id,resource_id,"
                                 "definition,announced_digest,host_label,created_at,updated_at) "
                                 "VALUES ('new',?,'owner-two','other','{}',?,"
                                 "'abcdefghijklmnop',1,2) ON CONFLICT(host_label) DO NOTHING",
                                 (self.workspace, "b" * 64))
        self.assertEqual(result.rowcount, 0)
        self.resource(replace=True, id="new", owner_id="owner-two")
        self.assertEqual(self.db.execute("SELECT id,owner_id FROM relay_resources").fetchall(),
                         [("resource", "owner")])
        self.assertEqual(self.db.execute("SELECT resource_key FROM relay_assignments").fetchall(),
                         [("resource",)])

    def test_replace_cannot_invalidate_or_implicitly_delete_referenced_displays(self):
        self.resource()
        self.assignment()
        for ident in ("owner", "screen"):
            for replace_id, transport, workspace in ((ident, "lan", self.workspace),
                                                     (ident, "remote", "other"),
                                                     ("new", "remote", self.workspace)):
                with self.subTest(ident=ident, replace_id=replace_id, transport=transport,
                                  workspace=workspace), self.rollback_changes():
                    with self.assertRaises(sqlite3.IntegrityError):
                        self.db.execute("INSERT OR REPLACE INTO displays (id,agent_url,"
                                        "agent_fingerprint,display_id,label,ticket,state,transport,"
                                        "workspace_id) VALUES (?,'','','HDMI-1','',?,'paired',?,?)",
                                        (replace_id, f"ticket-{ident}", transport, workspace))

    def test_referenced_workspace_identity_cannot_change(self):
        self.resource()
        self.assignment()
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute("UPDATE workspaces SET id='changed' WHERE id=?", (self.workspace,))
        self.db.execute("UPDATE workspaces SET id=id WHERE id=?", (self.workspace,))


if __name__ == "__main__":
    unittest.main()
