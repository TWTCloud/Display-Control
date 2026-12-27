// SPDX-License-Identifier: AGPL-3.0-only

//! The one way to send an order to a screen, whatever its kind and whoever asks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use jiff::Timestamp;
use tokio::sync::OwnedMutexGuard;

use crate::auth::secrets::Secrets;
use crate::reader::hub::{ReaderHub, UserAction};
use crate::remote::{hub::RemoteHub, store::StoreError as RemoteError};
use crate::storage::displays::StoreError;
use crate::storage::schedules::{ScheduleError, ScheduleStore, Screen};
use crate::surfaces::SurfaceError;

use super::displays::{DisplayError, DisplayService, storage};

pub struct ScreenOrders {
    pub displays: Arc<DisplayService>,
    pub remote: Arc<RemoteHub>,
    pub reader: Option<Arc<ReaderHub>>,
    pub secrets: Arc<Secrets>,
    pub schedules: ScheduleStore,
    pub turns: Arc<Turns>,
}

/// One order at a time for each screen: the schedule must not take over between
/// an order and the record that someone gave it.
#[derive(Default)]
pub struct Turns(Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>);

impl Turns {
    pub async fn take(&self, display_id: &str) -> OwnedMutexGuard<()> {
        self.of(display_id).lock_owned().await
    }

    pub fn take_blocking(&self, display_id: &str) -> OwnedMutexGuard<()> {
        self.of(display_id).blocking_lock_owned()
    }

    fn of(&self, display_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut turns = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(turns.entry(display_id.to_owned()).or_default())
    }
}

pub struct Order {
    pub workspace: String,
    pub display_id: String,
    pub action: String,
    pub value: String,
}

pub struct Delivery {
    pub label: String,
    /// The screen is away and gets the order when it comes back.
    pub queued: bool,
}

impl ScreenOrders {
    /// An order someone gave, from the console, MQTT or an API token.
    pub async fn send(&self, order: Order) -> Result<Delivery, DisplayError> {
        let (workspace, id) = (order.workspace.clone(), order.display_id.clone());
        let screen = Screen {
            workspace: workspace.clone(),
            id: id.clone(),
        };
        let display = storage(self.displays.store(), move |store| {
            store.get(&workspace, &id)
        })
        .await?;
        // A slot may start while the screen is busy: this order came before it.
        let now = Timestamp::now();
        let _turn = self.turns.take(&screen.id).await;
        let (action, value) = (order.action.clone(), order.value.clone());
        let queued = self.deliver(order, &display.transport).await?;
        let schedules = self.schedules.clone();
        blocking(move || {
            match action.as_str() {
                "url" | "reset" => schedules.page_chosen(&screen, now)?,
                "refresh" => schedules.page_loaded(&screen, now)?,
                "power" => schedules.power_chosen(&screen, &value, now)?,
                _ => {}
            }
            Ok(())
        })
        .await?;
        Ok(Delivery {
            label: display.label,
            queued,
        })
    }

    /// Whoever calls it has taken the turn of the screen.
    pub(super) async fn deliver(
        &self,
        order: Order,
        transport: &str,
    ) -> Result<bool, DisplayError> {
        Ok(match transport {
            "web" => {
                let reader = self
                    .reader
                    .clone()
                    .ok_or_else(|| DisplayError::new("reader_unavailable", 503))?;
                blocking(move || order.to_reader(&reader)).await?
            }
            "remote" => {
                let remote = Arc::clone(&self.remote);
                blocking(move || order.to_remote(&remote)).await?
            }
            _ => {
                order.to_lan(&self.displays, &self.secrets).await?;
                false
            }
        })
    }
}

impl Order {
    async fn to_lan(
        &self,
        displays: &DisplayService,
        secrets: &Secrets,
    ) -> Result<(), DisplayError> {
        let (workspace, id) = (&self.workspace, &self.display_id);
        if self.action == "revoke" {
            return displays.revoke(secrets, workspace, id).await;
        }
        displays
            .command(secrets, workspace, id, &self.action, &self.value)
            .await
            .map(|_| ())
    }

    fn to_remote(&self, remote: &RemoteHub) -> Result<bool, DisplayError> {
        let (workspace, id) = (&self.workspace, &self.display_id);
        if self.action == "revoke" {
            remote.revoke(workspace, id)?;
            return Ok(false);
        }
        let result = remote.command(workspace, id, &self.action, &self.value, epoch_seconds())?;
        Ok(result["status"] == "queued")
    }

    fn to_reader(&self, reader: &ReaderHub) -> Result<bool, DisplayError> {
        let (workspace, id) = (&self.workspace, &self.display_id);
        if self.action == "revoke" {
            reader.revoke(workspace, id, epoch_seconds())?;
            return Ok(false);
        }
        let action = UserAction {
            action: &self.action,
            value: Some(&self.value),
            command_id: None,
            expected_revision: None,
        };
        reader.command(workspace, id, action, epoch_seconds())?;
        let observation = reader.observation(workspace, id, epoch_seconds())?;
        Ok(observation.presence != "online")
    }
}

impl From<RemoteError> for DisplayError {
    fn from(error: RemoteError) -> Self {
        Self::new(error.code, error.status)
    }
}

impl From<SurfaceError> for DisplayError {
    fn from(error: SurfaceError) -> Self {
        Self::new(error.code, error.status)
    }
}

impl From<ScheduleError> for DisplayError {
    fn from(error: ScheduleError) -> Self {
        match error {
            ScheduleError::UnknownDisplay => StoreError::UnknownDisplay.into(),
            _ => StoreError::Database.into(),
        }
    }
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, DisplayError> + Send + 'static,
) -> Result<T, DisplayError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| DisplayError::from(StoreError::Database))?
}

fn epoch_seconds() -> i64 {
    Timestamp::now().as_second()
}
