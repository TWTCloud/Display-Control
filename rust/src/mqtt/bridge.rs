// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeSet, HashSet};
use std::mem;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};

use crate::auth::secrets::Secrets;
use crate::controller::agent_http::{agent_url_host, observe_lan_display};
use crate::controller::displays::DisplayService;
use crate::storage::accounts::Accounts;
use crate::storage::displays::{Display, DisplayControl, DisplayStore, StoreError};

use super::config::{Host, KnownScreens, KnownScreensError, MqttConfig};
use super::discovery::{self, Publication};
use super::protocol::{
    ALL_AVAILABILITY, ALL_STATE, Action, Target, host_availability, host_state, host_url_state,
    parse_command, screen_availability, screen_key, screen_state, subscriptions,
};
use super::transport::{Broker, BrokerError, BrokerEvent, BrokerOptions};

const REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const AGENT_TIMEOUT: Duration = Duration::from_secs(3);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Error)]
pub enum BridgeError {
    #[error("could not find the origin workspace for MQTT")]
    OriginWorkspace,
    #[error(transparent)]
    SavedDiscovery(#[from] KnownScreensError),
}

pub struct MqttBridge {
    stop: Option<oneshot::Sender<()>>,
    worker: JoinHandle<()>,
}

impl MqttBridge {
    /// Start after the controller database is migrated, from the controller runtime.
    pub fn start(
        mut config: MqttConfig,
        directory: &Path,
        accounts: &Accounts,
        displays: Arc<DisplayService>,
        secrets: Arc<Secrets>,
    ) -> Result<Self, BridgeError> {
        let workspace = accounts
            .origin_workspace()
            .map_err(|_| BridgeError::OriginWorkspace)?;
        let known_screens = KnownScreens::load(directory)?;
        let subscriptions = subscriptions(&config);
        let options = BrokerOptions {
            host: mem::take(&mut config.broker),
            port: config.port,
            username: mem::take(&mut config.username),
            password: mem::take(&mut config.password),
            tls: None,
        };
        let (broker, events) = Broker::start(options, subscriptions);
        let (stop, stopping) = oneshot::channel();
        let mut bridge = BridgeWorker {
            config,
            workspace,
            displays,
            secrets,
            known_screens,
            published_screens: BTreeSet::new(),
        };
        let worker = tokio::spawn(async move {
            bridge.run(&broker, events, stopping).await;
            broker.shutdown().await;
        });
        Ok(Self {
            stop: Some(stop),
            worker,
        })
    }

    pub async fn shutdown(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if timeout(CLOSE_TIMEOUT, &mut self.worker).await.is_err() {
            self.worker.abort();
            let _ = (&mut self.worker).await;
        }
    }
}

impl Drop for MqttBridge {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

struct BridgeWorker {
    config: MqttConfig,
    workspace: String,
    displays: Arc<DisplayService>,
    secrets: Arc<Secrets>,
    known_screens: KnownScreens,
    published_screens: BTreeSet<String>,
}

impl BridgeWorker {
    async fn run(
        &mut self,
        broker: &Broker,
        mut events: mpsc::Receiver<BrokerEvent>,
        mut stopping: oneshot::Receiver<()>,
    ) {
        let mut refresh = interval_at(Instant::now() + REFRESH_INTERVAL, REFRESH_INTERVAL);
        refresh.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = &mut stopping => break,
                _ = refresh.tick() => self.refresh_states(broker).await,
                event = events.recv() => match event {
                    Some(BrokerEvent::Connected) => {
                        for item in discovery::host_discovery(&self.config) {
                            publish_item(broker, item).await;
                        }
                        self.published_screens.clear();
                        self.refresh_states(broker).await;
                    }
                    Some(BrokerEvent::Message { topic, payload }) => {
                        self.handle(broker, &topic, &payload).await;
                    }
                    None => break,
                },
            }
        }
    }

    async fn handle(&mut self, broker: &Broker, topic: &str, payload: &[u8]) {
        // The broker transport has already discarded retained commands.
        let Some(command) = parse_command(&self.config, topic, payload, false) else {
            return;
        };
        let Some(screens) = self.screens().await else {
            return;
        };
        let selected = targets(&self.config.hosts, &screens, command.target);
        let (action, value) = match &command.action {
            Action::Power(power) => (
                "power",
                power.resolve(
                    selected
                        .iter()
                        .any(|screen| screen.control.display.power == "on"),
                ),
            ),
            Action::Url(url) => ("url", url.as_str()),
        };
        for screen in selected {
            if let Err(error) = self
                .displays
                .command(
                    &self.secrets,
                    &self.workspace,
                    &screen.control.display.id,
                    action,
                    value,
                )
                .await
            {
                eprintln!("MQTT display command failed: {error}");
            }
        }
        self.refresh_states(broker).await;
    }

    async fn refresh_states(&mut self, broker: &Broker) {
        let Some(screens) = self.screens().await else {
            return;
        };
        let mut any_online = false;
        let mut any_powered = false;
        let mut discovery_queued = true;
        let current_screens: BTreeSet<_> =
            screens.iter().map(|screen| screen.key.clone()).collect();

        for host in &self.config.hosts {
            let rows: Vec<_> = screens
                .iter()
                .filter(|screen| screen.address == host.address)
                .collect();
            let mut observed = Vec::with_capacity(rows.len());
            for screen in &rows {
                let key = &screen.key;
                if !self.published_screens.contains(key) {
                    let publication = discovery::screen_discovery(
                        &self.config.discovery_prefix,
                        &host.name,
                        &screen.control.display.display_id,
                        key,
                    );
                    if publish_item(broker, publication).await {
                        self.published_screens.insert(key.clone());
                    } else {
                        discovery_queued = false;
                    }
                }

                let observation = observe(&self.secrets, &screen.control).await;
                availability(broker, &screen_availability(key), observation.is_some()).await;
                if let Some(state) = observation {
                    publish(broker, &screen_state(key), state.power.as_bytes()).await;
                    observed.push(state);
                }
            }
            let state = complete_host_state(rows.len(), &observed);
            availability(broker, &host_availability(&host.name), state.is_some()).await;
            if let Some((powered, url)) = state {
                any_online = true;
                any_powered |= powered;
                publish(broker, &host_state(&host.name), power_payload(powered)).await;
                publish(broker, &host_url_state(&host.name), url.as_bytes()).await;
            }
        }
        if any_online {
            publish(broker, ALL_STATE, power_payload(any_powered)).await;
        }
        availability(broker, ALL_AVAILABILITY, any_online).await;

        for key in self.known_screens.keys().difference(&current_screens) {
            let removal = discovery::remove_screen_discovery(&self.config.discovery_prefix, key);
            let cleared = publish_item(broker, removal).await;
            let offline = availability(broker, &screen_availability(key), false).await;
            if cleared && offline {
                self.published_screens.remove(key);
            } else {
                discovery_queued = false;
            }
        }
        if discovery_queued && let Err(error) = self.known_screens.replace(current_screens) {
            eprintln!("MQTT discovery state could not be saved: {error}");
        }
    }

    async fn screens(&self) -> Option<Vec<Screen>> {
        let store = self.displays.store().clone();
        let workspace = self.workspace.clone();
        let hosts = self
            .config
            .hosts
            .iter()
            .map(|host| host.address.clone())
            .collect();
        let result =
            tokio::task::spawn_blocking(move || configured_screens(&store, &workspace, &hosts));
        match result.await {
            Ok(Ok(screens)) => Some(screens),
            _ => {
                eprintln!("MQTT could not read the origin workspace displays");
                None
            }
        }
    }
}

struct Screen {
    address: String,
    key: String,
    control: DisplayControl,
}

fn configured_screens(
    store: &DisplayStore,
    workspace: &str,
    hosts: &HashSet<String>,
) -> Result<Vec<Screen>, StoreError> {
    let mut screens = Vec::new();
    for row in store.list(workspace)? {
        if configured_lan_host(&row, hosts).is_none() {
            continue;
        }
        let control = match store.control(workspace, &row.id) {
            Ok(control) => control,
            Err(StoreError::UnknownDisplay) => continue,
            Err(error) => return Err(error),
        };
        let Some(address) = configured_lan_host(&control.display, hosts) else {
            continue;
        };
        if control.sealed_token.as_deref().is_none_or(<[u8]>::is_empty) {
            continue;
        }
        screens.push(Screen {
            address,
            key: screen_key(&control.display.id),
            control,
        });
    }
    Ok(screens)
}

fn configured_lan_host(display: &Display, hosts: &HashSet<String>) -> Option<String> {
    if display.state != "paired" || display.transport != "lan" {
        return None;
    }
    agent_url_host(&display.agent_url).filter(|address| hosts.contains(address))
}

fn targets<'a>(hosts: &[Host], screens: &'a [Screen], target: Target<'_>) -> Vec<&'a Screen> {
    let mut selected = Vec::new();
    for host in hosts {
        if matches!(target, Target::Host(name) if name != host.name) {
            continue;
        }
        selected.extend(screens.iter().filter(|screen| {
            screen.address == host.address
                && !matches!(target, Target::Screen(key) if key != screen.key)
        }));
    }
    selected
}

struct Observation {
    power: String,
    url: String,
}

impl Observation {
    fn from_reply(body: &Value) -> Self {
        Self {
            power: body
                .get("power")
                .and_then(Value::as_str)
                .unwrap_or("off")
                .to_owned(),
            url: body
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        }
    }
}

async fn observe(secrets: &Secrets, screen: &DisplayControl) -> Option<Observation> {
    let token = String::from_utf8(secrets.unseal(screen.sealed_token.as_deref()?)?).ok()?;
    if token.is_empty() {
        return None;
    }
    let (status, body) = observe_lan_display(
        &screen.display.agent_url,
        &screen.agent_fingerprint,
        &screen.display.display_id,
        &token,
        AGENT_TIMEOUT,
    )
    .await
    .ok()?;
    (status == 200).then(|| Observation::from_reply(&body))
}

fn complete_host_state(expected: usize, observed: &[Observation]) -> Option<(bool, &str)> {
    let first = observed.first()?;
    if observed.len() != expected {
        return None;
    }
    let powered = observed.iter().any(|state| state.power == "on");
    let state_url = if observed.iter().all(|state| state.url == first.url) {
        first.url.as_str()
    } else {
        ""
    };
    Some((powered, state_url))
}

fn power_payload(powered: bool) -> &'static [u8] {
    if powered { b"on" } else { b"off" }
}

async fn availability(broker: &Broker, topic: &str, online: bool) -> bool {
    let payload: &[u8] = if online { b"online" } else { b"offline" };
    publish(broker, topic, payload).await
}

async fn publish(broker: &Broker, topic: &str, payload: &[u8]) -> bool {
    match broker.publish_retained(topic, payload.to_vec()).await {
        Ok(()) => true,
        Err(BrokerError::Disconnected) => false,
        Err(error) => {
            eprintln!("MQTT publication failed: {error}");
            false
        }
    }
}

async fn publish_item(broker: &Broker, item: Publication) -> bool {
    publish(broker, &item.topic, item.payload.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, params};
    use serde_json::json;

    use super::*;
    use crate::storage::{DATABASE_NAME, schema};

    #[test]
    fn commands_see_only_paired_lan_displays_in_the_origin_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, 100).unwrap();
        let origin = Accounts::new(path.clone()).origin_workspace().unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute(
            "INSERT INTO workspaces (id, created_at) VALUES ('other-fixture', 100)",
            [],
        )
        .unwrap();
        let first = "https://192.0.2.11:8781";
        let second = "https://Controller.Example.Test:8781";
        let token = Some(b"sealed-fixture".as_slice());
        for (id, workspace, url, transport, state, sealed) in [
            ("screen-a", origin.as_str(), first, "lan", "paired", token),
            ("screen-b", origin.as_str(), second, "lan", "paired", token),
            ("pending", origin.as_str(), first, "lan", "pending", token),
            ("no-token", origin.as_str(), first, "lan", "paired", None),
            (
                "other-workspace",
                "other-fixture",
                first,
                "lan",
                "paired",
                token,
            ),
            ("web", origin.as_str(), first, "web", "paired", token),
        ] {
            db.execute(
                "INSERT INTO displays
                 (id, workspace_id, agent_url, agent_fingerprint, display_id, label, ticket,
                  transport, state, token)
                 VALUES (?, ?, ?, '', ?, ?, ?, ?, ?, ?)",
                params![id, workspace, url, id, id, id, transport, state, sealed],
            )
            .unwrap();
        }
        let hosts = [
            Host {
                name: "master".to_owned(),
                address: "controller.example.test".to_owned(),
            },
            Host {
                name: "hall".to_owned(),
                address: "192.0.2.11".to_owned(),
            },
        ];
        let addresses = hosts.iter().map(|host| host.address.clone()).collect();
        let screens = configured_screens(&DisplayStore::new(path), &origin, &addresses).unwrap();
        assert_eq!(screens.len(), 2);
        let all: Vec<_> = targets(&hosts, &screens, Target::All)
            .into_iter()
            .map(|screen| screen.key.as_str())
            .collect();
        assert_eq!(all, ["screenb", "screena"]);
        let hall = targets(&hosts, &screens, Target::Host("hall"));
        assert_eq!(hall.len(), 1);
        assert_eq!(hall[0].key, "screena");
        let individual = targets(&hosts, &screens, Target::Screen("screenb"));
        assert_eq!(individual.len(), 1);
        assert_eq!(individual[0].key, "screenb");
        assert!(targets(&hosts, &screens, Target::Screen("otherworkspace")).is_empty());
    }

    #[test]
    fn host_availability_and_url_require_complete_observations() {
        let url = "https://page.example.test";
        let state = |power, url| Observation::from_reply(&json!({"power": power, "url": url}));
        assert_eq!(complete_host_state(0, &[]), None);
        assert_eq!(complete_host_state(2, &[state("on", url)]), None);
        assert_eq!(
            complete_host_state(2, &[state("off", url), state("on", url)]),
            Some((true, url))
        );
        assert_eq!(
            complete_host_state(2, &[state("off", url), state("off", "")]),
            Some((false, ""))
        );
    }
}
