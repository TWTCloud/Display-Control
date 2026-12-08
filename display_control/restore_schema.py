"""Schema 7: grant revision reconciliation only after an explicit restoration."""

from __future__ import annotations

import sqlite3


def migrate_restore_state(db: sqlite3.Connection, now: int) -> None:
    """Existing and newly created surfaces have no restoration permission."""
    db.execute("""ALTER TABLE displays ADD COLUMN restore_pending INTEGER NOT NULL DEFAULT 0
        CHECK (restore_pending IN (0, 1))""")
