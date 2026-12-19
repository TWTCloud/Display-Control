// SPDX-License-Identifier: AGPL-3.0-only

//! MQTT 3.1.1 transport for the controller's Home Assistant bridge.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rumqttc::{
    AsyncClient, ConnectionError, Event, EventLoop, Incoming, LastWill, MqttOptions, MqttState,
    Outgoing, Publish, QoS, Request, SubscribeFilter, TlsConfiguration, Transport,
};
use rustls::ClientConfig;
use thiserror::Error;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use super::protocol::BRIDGE_AVAILABILITY;

const CLIENT_ID: &str = "display-control-mqtt";
const KEEP_ALIVE: Duration = Duration::from_secs(60);
const QOS: QoS = QoS::AtLeastOnce;
const IN_FLIGHT: u16 = 1;
const CAPACITY: usize = 64;
const MAX_INCOMING_PACKET: usize = 64 * 1024;
const MAX_OUTGOING_PACKET: usize = 256 * 1024;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(120);
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) struct BrokerOptions {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    /// Optional client configuration with certificate and hostname verification.
    pub tls: Option<Arc<ClientConfig>>,
}

impl BrokerOptions {
    fn mqtt_options(self) -> MqttOptions {
        let mut options = MqttOptions::new(CLIENT_ID, self.host, self.port);
        options
            .set_clean_session(true)
            .set_keep_alive(KEEP_ALIVE)
            // Preserve retained publication order, including removals.
            .set_inflight(IN_FLIGHT)
            .set_max_packet_size(MAX_INCOMING_PACKET, MAX_OUTGOING_PACKET)
            .set_last_will(LastWill::new(
                BRIDGE_AVAILABILITY,
                b"offline".as_slice(),
                QOS,
                true,
            ));
        if !self.username.is_empty() {
            options.set_credentials(self.username, self.password);
        }
        if let Some(tls) = self.tls {
            options.set_transport(Transport::tls_with_config(TlsConfiguration::Rustls(tls)));
        }
        options
    }
}

pub(super) enum BrokerEvent {
    Connected,
    Message { topic: String, payload: Vec<u8> },
}

#[derive(Debug, Error)]
pub(super) enum BrokerError {
    #[error("MQTT broker is not connected")]
    Disconnected,
    #[error("MQTT publication could not be queued")]
    Publish,
}

#[derive(Default)]
struct Lifecycle {
    online: AtomicBool,
    stopping: AtomicBool,
}

pub(super) struct Broker {
    client: AsyncClient,
    lifecycle: Arc<Lifecycle>,
    worker: JoinHandle<()>,
}

impl Broker {
    pub fn start(
        options: BrokerOptions,
        subscriptions: Vec<String>,
    ) -> (Self, mpsc::Receiver<BrokerEvent>) {
        let (client, event_loop) = AsyncClient::new(options.mqtt_options(), CAPACITY);
        let (events, receiver) = mpsc::channel(CAPACITY);
        let lifecycle = Arc::new(Lifecycle::default());
        let subscriptions = subscriptions
            .into_iter()
            .map(|topic| SubscribeFilter::new(topic, QOS))
            .collect();
        let worker = tokio::spawn(
            BrokerWorker {
                client: client.clone(),
                event_loop,
                lifecycle: lifecycle.clone(),
                events,
                subscriptions,
                retry_publications: VecDeque::new(),
            }
            .run(),
        );
        (
            Self {
                client,
                lifecycle,
                worker,
            },
            receiver,
        )
    }

    pub async fn publish_retained(&self, topic: &str, payload: Vec<u8>) -> Result<(), BrokerError> {
        if self.lifecycle.stopping.load(Ordering::Acquire)
            || !self.lifecycle.online.load(Ordering::Acquire)
        {
            return Err(BrokerError::Disconnected);
        }
        if topic.len() > usize::from(u16::MAX)
            || topic.len().saturating_add(payload.len()).saturating_add(9) > MAX_OUTGOING_PACKET
        {
            return Err(BrokerError::Publish);
        }
        timeout(
            PUBLISH_TIMEOUT,
            self.client.publish(topic, QOS, true, payload),
        )
        .await
        .map_err(|_| BrokerError::Publish)?
        .map_err(|_| BrokerError::Publish)
    }

    pub async fn shutdown(mut self) {
        self.lifecycle.stopping.store(true, Ordering::Release);
        if self.lifecycle.online.swap(false, Ordering::AcqRel) {
            let finish = async {
                self.client
                    .publish(BRIDGE_AVAILABILITY, QOS, true, b"offline".as_slice())
                    .await?;
                self.client.disconnect().await?;
                let _ = (&mut self.worker).await;
                Ok::<_, rumqttc::ClientError>(())
            };
            if matches!(timeout(CLOSE_TIMEOUT, finish).await, Ok(Ok(()))) {
                return;
            }
        }
        // An ungraceful socket close makes the broker publish the registered last will.
        self.worker.abort();
        let _ = (&mut self.worker).await;
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

struct BrokerWorker {
    client: AsyncClient,
    event_loop: EventLoop,
    lifecycle: Arc<Lifecycle>,
    events: mpsc::Sender<BrokerEvent>,
    subscriptions: Vec<SubscribeFilter>,
    retry_publications: VecDeque<Publish>,
}

impl BrokerWorker {
    async fn run(mut self) {
        let mut backoff = RETRY_FIRST;
        let mut announce_connect = false;
        loop {
            if announce_connect {
                self.enqueue_retries();
                if self.retry_publications.is_empty() {
                    if self.lifecycle.stopping.load(Ordering::Acquire) {
                        break;
                    }
                    self.lifecycle.online.store(true, Ordering::Release);
                    announce_connect = false;
                    if self.events.send(BrokerEvent::Connected).await.is_err() {
                        break;
                    }
                }
            }
            match self.event_loop.poll().await {
                Ok(Event::Incoming(Incoming::ConnAck(_))) => {
                    if self.lifecycle.stopping.load(Ordering::Acquire) {
                        break;
                    }
                    if !self.enqueue_connection_setup() {
                        eprintln!("MQTT subscriptions or availability could not be queued");
                        break;
                    }
                    announce_connect = true;
                    backoff = RETRY_FIRST;
                }
                Ok(Event::Incoming(Incoming::Publish(publication))) if !publication.retain => {
                    let event = BrokerEvent::Message {
                        topic: publication.topic,
                        payload: publication.payload.to_vec(),
                    };
                    if !self.lifecycle.stopping.load(Ordering::Acquire)
                        && self.events.send(event).await.is_err()
                    {
                        break;
                    }
                }
                Ok(Event::Outgoing(Outgoing::Disconnect)) => break,
                Ok(_) => {}
                Err(error) => {
                    self.lifecycle.online.store(false, Ordering::Release);
                    if self.lifecycle.stopping.load(Ordering::Acquire) || self.events.is_closed() {
                        break;
                    }
                    match error {
                        ConnectionError::ConnectionRefused(reason) => {
                            eprintln!("MQTT connection rejected: {reason:?}");
                        }
                        _ => eprintln!("MQTT connection unavailable"),
                    }
                    self.collect_pending_publications();
                    announce_connect = false;
                    sleep(backoff).await;
                    backoff = (backoff * 2).min(RETRY_MAX);
                }
            }
        }
        self.lifecycle.online.store(false, Ordering::Release);
    }

    fn enqueue_connection_setup(&self) -> bool {
        self.subscriptions
            .iter()
            .all(|filter| filter.path.len() <= usize::from(u16::MAX))
            && (self.subscriptions.is_empty()
                || self
                    .client
                    .try_subscribe_many(self.subscriptions.iter().cloned())
                    .is_ok())
            && self
                .client
                .try_publish(BRIDGE_AVAILABILITY, QOS, true, b"online".as_slice())
                .is_ok()
    }

    fn collect_pending_publications(&mut self) {
        // A clean broker session drops rumqttc's pending list. Retry accepted, unacknowledged
        // application publications before exposing the new connection to the bridge.
        let mut pending = self
            .event_loop
            .pending
            .drain(..)
            .filter_map(|request| match request {
                Request::Publish(publication) if publication.topic != BRIDGE_AVAILABILITY => {
                    Some(publication)
                }
                _ => None,
            })
            .collect::<VecDeque<_>>();
        pending.append(&mut self.retry_publications);
        self.retry_publications = pending;
        self.event_loop.state = MqttState::new(IN_FLIGHT, false);
    }

    fn enqueue_retries(&mut self) {
        while let Some(publication) = self.retry_publications.front() {
            if self
                .client
                .try_publish(
                    publication.topic.as_str(),
                    QOS,
                    true,
                    publication.payload.to_vec(),
                )
                .is_err()
            {
                break;
            }
            self.retry_publications.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_options() -> BrokerOptions {
        BrokerOptions {
            host: "broker.example.test".to_owned(),
            port: 1883,
            username: "fixture-user".to_owned(),
            password: "fixture-password".to_owned(),
            tls: None,
        }
    }

    #[test]
    fn options_preserve_the_mqtt_session_and_last_will() {
        let options = test_options().mqtt_options();
        assert_eq!(options.client_id(), "display-control-mqtt");
        assert_eq!(options.keep_alive(), Duration::from_secs(60));
        assert!(options.clean_session());
        assert!(matches!(options.transport(), Transport::Tcp));
        let credentials = options.credentials().unwrap();
        assert_eq!(credentials.username, "fixture-user");
        assert_eq!(credentials.password, "fixture-password");
        let will = options.last_will().unwrap();
        assert_eq!(will.topic, BRIDGE_AVAILABILITY);
        assert_eq!(will.message.as_ref(), b"offline");
        assert_eq!(will.qos, QoS::AtLeastOnce);
        assert!(will.retain);

        let mut settings = test_options();
        settings.username.clear();
        assert!(settings.mqtt_options().credentials().is_none());
    }

    #[test]
    fn explicit_tls_uses_the_supplied_rustls_configuration() {
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let tls = Arc::new(
            ClientConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth(),
        );
        let mut settings = test_options();
        settings.tls = Some(tls.clone());
        assert!(matches!(
            settings.mqtt_options().transport(),
            Transport::Tls(TlsConfiguration::Rustls(config)) if Arc::ptr_eq(&config, &tls)
        ));
    }

    #[test]
    fn reconnect_preserves_pending_retained_removals_in_order() {
        let (client, event_loop) = AsyncClient::new(test_options().mqtt_options(), CAPACITY);
        let (events, _receiver) = mpsc::channel(CAPACITY);
        let topic = "homeassistant/switch/display_control_fixture/config";
        let mut publication = Publish::new(topic, QOS, b"fixture-config".as_slice());
        publication.retain = true;
        let mut removal = Publish::new(topic, QOS, Vec::new());
        removal.retain = true;
        let stale_availability = Publish::new(BRIDGE_AVAILABILITY, QOS, b"online".as_slice());
        let mut worker = BrokerWorker {
            client,
            event_loop,
            lifecycle: Arc::new(Lifecycle::default()),
            events,
            subscriptions: Vec::new(),
            retry_publications: VecDeque::from([removal.clone()]),
        };
        worker.event_loop.pending.extend([
            Request::Publish(stale_availability),
            Request::Publish(publication.clone()),
        ]);
        worker.collect_pending_publications();
        assert_eq!(
            worker.retry_publications,
            VecDeque::from([publication, removal])
        );
        assert!(worker.event_loop.pending.is_empty());
    }
}
