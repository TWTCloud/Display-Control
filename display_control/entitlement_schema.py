"""Migration additive 6b : échéance générique, sans état commercial stocké."""

from __future__ import annotations

import sqlite3

MAX_PERIOD_END = 253_402_300_799  # Last second representable as an ISO UTC year 9999.


def migrate_plan_period(db: sqlite3.Connection, now: int) -> None:
    """Add the optional UTC expiry within the schema runner's transaction."""
    db.execute("""ALTER TABLE workspace_plans ADD COLUMN period_end INTEGER
        CHECK (period_end IS NULL OR (typeof(period_end) = 'integer'
            AND period_end >= 0 AND period_end <= 253402300799))""")
