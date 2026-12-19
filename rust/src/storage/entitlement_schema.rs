// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::Connection;

pub(super) fn migrate(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        r"ALTER TABLE workspace_plans ADD COLUMN period_end INTEGER
        CHECK (period_end IS NULL OR (typeof(period_end) = 'integer'
            AND period_end >= 0 AND period_end <= 253402300799));",
    )
}
