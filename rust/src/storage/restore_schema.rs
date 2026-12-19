// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::Connection;

pub(super) fn migrate(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        r"ALTER TABLE displays ADD COLUMN restore_pending INTEGER NOT NULL DEFAULT 0
        CHECK (restore_pending IN (0, 1));",
    )
}
