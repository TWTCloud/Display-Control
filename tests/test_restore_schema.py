"""Migration 7 reserves one restoration reconciliation without rewriting schema 6."""

import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from display_control import schema


class RestoreSchemaTest(unittest.TestCase):
    def test_schema_six_data_is_preserved_and_old_surfaces_start_without_restore_permission(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        path = Path(temporary.name) / "controller.sqlite3"
        schema.migrate(path, steps=schema.STEPS[:6], clock=lambda: 1)
        with closing(sqlite3.connect(path)) as db, db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 6)
            workspace = db.execute("SELECT id FROM workspaces").fetchone()[0]
            db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,"
                       "state,transport,url,revision,generation,workspace_id) "
                       "VALUES ('existing','','','web','Salle','test-ticket','paired','web',"
                       "'https://content.example.test/',17,8,?)", (workspace,))
            old_columns = [row[1] for row in db.execute("PRAGMA table_info(displays)")]
            before = db.execute("SELECT * FROM displays").fetchall()
        backup = schema.migrate(path, steps=schema.STEPS[:7], clock=lambda: 2)
        with closing(sqlite3.connect(path)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 7)
            self.assertEqual(db.execute(f"SELECT {','.join(old_columns)} FROM displays").fetchall(), before)
            self.assertEqual(db.execute("SELECT restore_pending FROM displays").fetchone(), (0,))
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute("UPDATE displays SET restore_pending=2")
        with closing(sqlite3.connect(backup)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 6)
            self.assertEqual(db.execute("SELECT * FROM displays").fetchall(), before)


if __name__ == "__main__":
    unittest.main()
