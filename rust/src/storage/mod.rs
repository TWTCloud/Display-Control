// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, Error, OpenFlags};

pub mod account_commands;
pub mod account_sessions;
pub mod accounts;
pub mod api_tokens;
pub mod audit;
mod backup;
pub mod displays;
mod entitlement_schema;
mod reader_schema;
mod relay_schema;
pub mod restore;
mod restore_schema;
pub mod schedules;
pub mod schema;
pub mod sessions;

pub const DATABASE_NAME: &str = "controller.sqlite3";

pub(crate) fn connect(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    let path = std::path::absolute(path).map_err(|_| Error::InvalidPath(path.to_path_buf()))?;
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(Duration::from_secs(10))?;
    // The existing schema enforces these relationships through triggers and explicit writes.
    connection.pragma_update(None, "foreign_keys", false)?;
    connection.pragma_update(None, "recursive_triggers", false)?;
    Ok(connection)
}

pub(crate) fn version(connection: &Connection) -> rusqlite::Result<i64> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}
