// SPDX-License-Identifier: AGPL-3.0-only

//! Workspace-scoped display records shared with the Python controller.

use std::path::PathBuf;

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ValueRef};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::updates::{ScopedUpdatePreference, UpdatePreference};

use super::connect;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("could not access display storage")]
    Database,
    #[error("unknown display")]
    UnknownDisplay,
    #[error("display already paired")]
    AlreadyPaired,
    #[error("LAN pairing is unavailable for this workspace")]
    LanUnavailable,
    #[error("the display revision changed")]
    RevisionChanged,
}

impl From<rusqlite::Error> for StoreError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Database
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Stable,
    Test,
}

impl UpdateChannel {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "stable" => Some(Self::Stable),
            "test" => Some(Self::Test),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Test => "test",
        }
    }
}

impl FromSql for UpdateChannel {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Self::parse(value.as_str()?)
            .ok_or_else(|| FromSqlError::Other("unknown update channel".into()))
    }
}

/// Dashboard data without the stored agent credentials or confirmation ticket.
pub struct Display {
    pub id: String,
    pub workspace_id: String,
    pub display_id: String,
    pub label: String,
    pub agent_url: String,
    pub state: String,
    pub url: String,
    pub power: String,
    pub revision: i64,
    pub last_error: String,
    pub transport: String,
    pub last_seen: Option<i64>,
    pub protocol_major: Option<i64>,
    pub capabilities: Option<String>,
    pub render_status: String,
    pub applied_revision: i64,
    pub restore_pending: bool,
    pub update_channel: UpdateChannel,
    pub update_channel_revision: i64,
}

impl Display {
    /// Whether it can be switched off and on again from here.
    pub fn switches_off(&self) -> bool {
        let capabilities = self.capabilities.as_deref().unwrap_or_default();
        self.transport != "web"
            && (self.protocol_major != Some(2)
                || ["\"display.power.off\"", "\"display.power.on\""]
                    .iter()
                    .all(|name| capabilities.contains(name)))
    }

    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            workspace_id: row.get("workspace_id")?,
            display_id: row.get("display_id")?,
            label: row.get("label")?,
            agent_url: row.get("agent_url")?,
            state: row.get("state")?,
            url: row.get("url")?,
            power: row.get("power")?,
            revision: row.get("revision")?,
            last_error: row.get("last_error")?,
            transport: row.get("transport")?,
            last_seen: row.get("last_seen")?,
            protocol_major: row.get("protocol_major")?,
            capabilities: row.get("capabilities")?,
            render_status: row.get("render_status")?,
            applied_revision: row.get("applied_revision")?,
            restore_pending: row.get("restore_pending")?,
            update_channel: row.get("update_channel")?,
            update_channel_revision: row.get("update_channel_revision")?,
        })
    }

    pub fn update_preference(&self) -> UpdatePreference {
        UpdatePreference {
            channel: self.update_channel,
            revision: self.update_channel_revision,
        }
    }
}

/// The public ticket reveals only the display label and confirmation state.
pub struct PairingScreen {
    pub label: String,
    pub paired: bool,
}

#[derive(Clone)]
pub struct DisplayStore {
    path: PathBuf,
}

pub(crate) struct DisplayControl {
    pub(crate) display: Display,
    pub(crate) agent_fingerprint: String,
    pub(crate) ticket: String,
    pub(crate) sealed_token: Option<Vec<u8>>,
    pub(crate) update_epoch: Uuid,
}

#[derive(Clone)]
pub(crate) struct PendingLan {
    pub(crate) id: String,
    pub(crate) workspace_id: String,
    pub(crate) agent_url: String,
    pub(crate) agent_fingerprint: String,
    pub(crate) display_id: String,
    pub(crate) label: String,
    pub(crate) ticket: String,
}

pub(crate) struct LanRevision {
    pub(crate) revision: i64,
    pub(crate) url: Option<String>,
    pub(crate) power: Option<String>,
    pub(crate) acknowledged: bool,
}

impl DisplayStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn list(&self, workspace_id: &str) -> Result<Vec<Display>, StoreError> {
        let db = self.read()?;
        let mut query =
            db.prepare("SELECT * FROM displays WHERE workspace_id = ? ORDER BY label")?;
        let rows = query.query_map([workspace_id], Display::from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, workspace_id: &str, id: &str) -> Result<Display, StoreError> {
        self.scoped_display(workspace_id, id, Display::from_row)
    }

    pub(crate) fn set_update_channel(
        &self,
        workspace_id: &str,
        id: &str,
        channel: UpdateChannel,
    ) -> Result<String, StoreError> {
        self.write()?
            .query_row(
                "UPDATE displays SET update_channel_revision = update_channel_revision
                    + CASE WHEN update_channel <> ?1 THEN 1 ELSE 0 END,
                    update_channel = ?1 \
                 WHERE workspace_id = ?2 AND id = ?3 AND state = 'paired' \
                   AND transport IN ('lan', 'remote') RETURNING label",
                params![channel.as_str(), workspace_id, id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::UnknownDisplay)
    }

    /// The loopback metric counts every transport and workspace.
    pub fn count(&self) -> Result<i64, StoreError> {
        Ok(self
            .read()?
            .query_row("SELECT COUNT(*) FROM displays", [], |row| row.get(0))?)
    }

    pub fn view_ticket(&self, ticket: &str) -> Result<Option<PairingScreen>, StoreError> {
        let screen = self
            .read()?
            .query_row(
                "SELECT label, state = 'paired' FROM displays WHERE ticket = ?",
                [ticket],
                |row| {
                    Ok(PairingScreen {
                        label: row.get(0)?,
                        paired: row.get(1)?,
                    })
                },
            )
            .optional()?;
        let screen = match screen {
            Some(screen) if screen.paired => screen,
            other => return Ok(other),
        };
        let changed = self.write()?.execute(
            "UPDATE displays SET success_views = success_views + 1 \
             WHERE ticket = ? AND state = 'paired'",
            [ticket],
        )?;
        Ok((changed == 1).then_some(screen))
    }

    pub(crate) fn lan_access(&self, workspace_id: &str) -> Result<bool, StoreError> {
        Ok(workspace_has_lan(&self.read()?, workspace_id)?)
    }

    pub(crate) fn control(
        &self,
        workspace_id: &str,
        id: &str,
    ) -> Result<DisplayControl, StoreError> {
        self.scoped_display(workspace_id, id, |row| {
            Ok(DisplayControl {
                display: Display::from_row(row)?,
                agent_fingerprint: row.get("agent_fingerprint")?,
                ticket: row.get("ticket")?,
                sealed_token: row.get("token")?,
                update_epoch: parse_update_epoch(row)?,
            })
        })
    }

    pub(crate) fn lan_update_preference(
        &self,
        ticket: &str,
    ) -> Result<Option<(Vec<u8>, ScopedUpdatePreference)>, StoreError> {
        Ok(self
            .read()?
            .query_row(
                "SELECT token, update_channel, update_channel_revision, epoch AS update_epoch
             FROM displays JOIN update_preference_epoch ON singleton=1
             WHERE ticket=? AND transport='lan' AND state='paired' AND token IS NOT NULL",
                [ticket],
                |row| {
                    Ok((
                        row.get(0)?,
                        ScopedUpdatePreference {
                            epoch: parse_update_epoch(row)?,
                            channel: row.get("update_channel")?,
                            revision: row.get("update_channel_revision")?,
                        },
                    ))
                },
            )
            .optional()?)
    }

    pub(crate) fn reserve_lan(&self, pending: &PendingLan) -> Result<(), StoreError> {
        let mut db = self.write()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !workspace_has_lan(&tx, &pending.workspace_id)? {
            return Err(StoreError::LanUnavailable);
        }
        if !pending.display_id.is_empty() {
            let duplicate: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM displays WHERE workspace_id = ? AND agent_url = ? \
                 AND display_id = ? AND transport = 'lan' AND state = 'paired')",
                params![pending.workspace_id, pending.agent_url, pending.display_id],
                |row| row.get(0),
            )?;
            if duplicate {
                return Err(StoreError::AlreadyPaired);
            }
        }
        tx.execute(
            "INSERT INTO displays \
             (id, workspace_id, agent_url, agent_fingerprint, display_id, label, ticket, \
              transport, state) \
             VALUES (?, ?, ?, ?, ?, ?, ?, 'lan', 'pending')",
            params![
                pending.id,
                pending.workspace_id,
                pending.agent_url,
                pending.agent_fingerprint,
                pending.display_id,
                pending.label,
                pending.ticket
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn finish_lan(
        &self,
        pending: &PendingLan,
        display_id: &str,
        default_label: &str,
        sealed_token: &[u8],
    ) -> Result<Display, StoreError> {
        let mut db = self.write()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let display = tx
            .query_row(
                "UPDATE displays SET token = ?, state = 'paired', display_id = ?, \
                 label = CASE WHEN label = '' THEN ? ELSE label END \
                 WHERE workspace_id = ? AND id = ? AND transport = 'lan' AND state = 'pending' \
                 RETURNING *",
                params![
                    sealed_token,
                    display_id,
                    default_label,
                    pending.workspace_id,
                    pending.id
                ],
                Display::from_row,
            )
            .optional()?
            .ok_or(StoreError::UnknownDisplay)?;
        tx.commit()?;
        Ok(display)
    }

    pub(crate) fn cancel_lan(&self, pending: &PendingLan) -> Result<(), StoreError> {
        self.write()?.execute(
            "DELETE FROM displays WHERE workspace_id = ? AND id = ? \
             AND transport = 'lan' AND state = 'pending'",
            params![pending.workspace_id, pending.id],
        )?;
        Ok(())
    }

    pub(crate) fn update_lan_revision(
        &self,
        workspace_id: &str,
        id: &str,
        previous: i64,
        change: LanRevision,
    ) -> Result<(), StoreError> {
        if change.revision <= previous {
            return Err(StoreError::RevisionChanged);
        }
        let mut db = self.write()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE displays SET revision = ?, url = COALESCE(?, url), power = COALESCE(?, power), \
             last_error = CASE WHEN ? THEN '' ELSE last_error END \
             WHERE workspace_id = ? AND id = ? AND revision = ? \
             AND transport = 'lan' AND state = 'paired'",
            params![
                change.revision,
                change.url,
                change.power,
                change.acknowledged,
                workspace_id,
                id,
                previous
            ],
        )?;
        if changed != 1 {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM displays WHERE workspace_id = ? AND id = ? \
                 AND transport = 'lan' AND state = 'paired')",
                params![workspace_id, id],
                |row| row.get(0),
            )?;
            return Err(if exists {
                StoreError::RevisionChanged
            } else {
                StoreError::UnknownDisplay
            });
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn remove_lan(&self, workspace_id: &str, id: &str) -> Result<(), StoreError> {
        self.write()?.execute(
            "DELETE FROM displays WHERE workspace_id = ? AND id = ? AND transport = 'lan'",
            params![workspace_id, id],
        )?;
        Ok(())
    }

    fn scoped_display<T>(
        &self,
        workspace_id: &str,
        id: &str,
        project: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, StoreError> {
        self.read()?
            .query_row(
                "SELECT displays.*, epoch AS update_epoch FROM displays
                 JOIN update_preference_epoch ON singleton=1 WHERE workspace_id = ? AND id = ?",
                params![workspace_id, id],
                project,
            )
            .optional()?
            .ok_or(StoreError::UnknownDisplay)
    }

    fn read(&self) -> Result<Connection, StoreError> {
        Ok(connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
    }

    fn write(&self) -> Result<Connection, StoreError> {
        Ok(connect(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE)?)
    }
}

pub(crate) fn parse_update_epoch(row: &Row<'_>) -> rusqlite::Result<Uuid> {
    row.get::<_, String>("update_epoch")?
        .parse()
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
}

fn workspace_has_lan(db: &Connection, workspace_id: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = ? AND lan_access != 0)",
        [workspace_id],
        |row| row.get(0),
    )
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;
    use crate::storage::{DATABASE_NAME, schema};

    #[test]
    fn the_controller_exposes_a_lan_preference_only_to_its_current_pair() {
        use crate::auth::secrets::Secrets;
        use crate::controller::displays::DisplayService;

        let directory = tempdir().unwrap();
        let database = directory.path().join(DATABASE_NAME);
        schema::migrate(&database, 1_000).unwrap();
        let service = DisplayService::new(
            database,
            "https://controller.example.invalid".into(),
            "".into(),
            8781,
        );
        let secrets = Secrets::load(directory.path()).unwrap();
        let db = service.store().write().unwrap();
        let fixture = |id, ticket, transport, token: &str| {
            db.execute(
                "INSERT INTO displays
                    (id,agent_url,agent_fingerprint,display_id,label,ticket,state,workspace_id,transport,token)
                 SELECT ?1,'','','HDMI-1','Display',?2,'paired',id,?3,?4 FROM workspaces WHERE lan_access=1",
                params![id,ticket,transport,secrets.seal(token.as_bytes())],
            ).unwrap();
        };
        fixture("lan1", "ticket-lan1", "lan", "first-token");
        fixture("lan2", "ticket-lan2", "lan", "second-token");
        fixture("remote", "ticket-remote", "remote", "remote-token");
        let read = |ticket, token| {
            service
                .current_lan_update_preference(&secrets, ticket, token)
                .unwrap()
        };
        let first = read("ticket-lan1", "first-token").unwrap();
        assert_eq!(first.channel, UpdateChannel::Stable);
        assert_eq!(first.revision, 0);
        assert_eq!(read("ticket-lan1", "second-token"), None);
        assert_eq!(read("ticket-lan2", "first-token"), None);
        assert_eq!(read("ticket-remote", "remote-token"), None);
        db.execute("DELETE FROM displays WHERE id='lan1'", [])
            .unwrap();
        assert_eq!(read("ticket-lan1", "first-token"), None);
    }

    #[test]
    fn saving_the_same_channel_does_not_increment_the_preference_revision() {
        let directory = tempdir().unwrap();
        let database = directory.path().join(DATABASE_NAME);
        schema::migrate(&database, 1_000).unwrap();
        let store = DisplayStore::new(database);
        let db = store.write().unwrap();
        db.execute_batch(
            "INSERT INTO displays
                (id,agent_url,agent_fingerprint,display_id,label,ticket,state,revision,workspace_id)
             SELECT 'fixture','','','HDMI-1','Display','fixture-ticket','paired',7,id
             FROM workspaces WHERE lan_access=1;",
        )
        .unwrap();
        let workspace: String = db
            .query_row("SELECT id FROM workspaces WHERE lan_access=1", [], |row| {
                row.get(0)
            })
            .unwrap();
        drop(db);

        for (channel, revision) in [
            (UpdateChannel::Stable, 0),
            (UpdateChannel::Test, 1),
            (UpdateChannel::Test, 1),
            (UpdateChannel::Stable, 2),
        ] {
            store
                .set_update_channel(&workspace, "fixture", channel)
                .unwrap();
            let display = store.get(&workspace, "fixture").unwrap();
            assert_eq!(
                display.update_preference(),
                UpdatePreference { channel, revision }
            );
            assert_eq!(display.revision, 7);
        }
    }

    #[test]
    fn late_lan_command_cannot_replace_a_newer_observation() {
        let directory = tempdir().unwrap();
        let database = directory.path().join(DATABASE_NAME);
        schema::migrate(&database, 1_000).unwrap();
        let store = DisplayStore::new(database);
        let workspace_id = store
            .read()
            .unwrap()
            .query_row(
                "SELECT id FROM workspaces WHERE lan_access = 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        let pending = PendingLan {
            id: "fixture-display".to_owned(),
            workspace_id,
            agent_url: "https://agent.example.test:8781".to_owned(),
            agent_fingerprint: "a".repeat(64),
            display_id: "HDMI-1".to_owned(),
            label: String::new(),
            ticket: "fixture-ticket".to_owned(),
        };
        store.reserve_lan(&pending).unwrap();
        assert!(!store.view_ticket(&pending.ticket).unwrap().unwrap().paired);
        store
            .finish_lan(&pending, "HDMI-1", "Fixture screen", b"fixture-ciphertext")
            .unwrap();
        assert!(store.view_ticket(&pending.ticket).unwrap().unwrap().paired);

        let change = LanRevision {
            revision: 5,
            url: Some("https://content.example.test/next".to_owned()),
            power: Some("off".to_owned()),
            acknowledged: false,
        };
        store
            .update_lan_revision(&pending.workspace_id, &pending.id, 0, change)
            .unwrap();
        let late_command = LanRevision {
            revision: 1,
            url: None,
            power: Some("on".to_owned()),
            acknowledged: true,
        };
        assert!(matches!(
            store.update_lan_revision(&pending.workspace_id, &pending.id, 0, late_command),
            Err(StoreError::RevisionChanged)
        ));
        let stored = store.get(&pending.workspace_id, &pending.id).unwrap();
        assert_eq!(stored.revision, 5);
        assert_eq!(stored.power, "off");
        assert_eq!(stored.url, "https://content.example.test/next");
        let views: i64 = store
            .read()
            .unwrap()
            .query_row(
                "SELECT success_views FROM displays WHERE id = ?",
                [&pending.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(views, 1);
    }
}
