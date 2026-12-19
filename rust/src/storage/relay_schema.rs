// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::Connection;

pub(super) fn migrate(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("relay_schema.sql"))
}
