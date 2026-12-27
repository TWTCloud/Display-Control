// SPDX-License-Identifier: AGPL-3.0-only

//! The controller's view of agent announcements on the configured LAN.

use std::io;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use ipnet::IpNet;
use mdns_sd::{
    DaemonStatus, IfKind, MDNS_PORT, Receiver, RecvTimeoutError, ResolvedService, ServiceDaemon,
    ServiceEvent,
};
use thiserror::Error;

use crate::relay::dashboard_ui::clean_display_text;

pub(crate) const SERVICE_TYPE: &str = "_display-control._tcp.local.";
const DAEMON_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Error)]
pub enum DiscoveryError {
    #[error("DISPLAY_DISCOVERY_CIDR does not identify a network")]
    InvalidNetwork,
    #[error("DISPLAY_PUBLIC_HOST must be an interface IP address for discovery")]
    InvalidInterface,
    #[error("DISPLAY_AGENT_PORT must be a valid port")]
    InvalidPort,
    #[error("mDNS is unavailable on the configured interface")]
    UnavailableInterface,
    #[error("mDNS did not report its interface status")]
    DaemonTimeout,
    #[error("mDNS: {0}")]
    Daemon(#[from] mdns_sd::Error),
    #[error("could not start the mDNS listener: {0}")]
    Listener(#[source] io::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredDisplay {
    pub key: String,
    pub agent_url: String,
    pub fingerprint: String,
    pub display_id: String,
    pub host_name: String,
    pub paired: bool,
}

impl DiscoveredDisplay {
    pub fn label(&self) -> String {
        format!("{} · {}", self.host_name, self.display_id)
    }
}

type Cache = IndexMap<String, DiscoveredDisplay>;

pub struct DisplayDiscovery {
    daemon: ServiceDaemon,
    cache: Arc<Mutex<Cache>>,
    stopping: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl DisplayDiscovery {
    pub fn start(
        network: &str,
        public_host: &str,
        agent_port: &str,
    ) -> Result<Option<Self>, DiscoveryError> {
        let network = network.trim();
        if network.is_empty() {
            return Ok(None);
        }
        let network = parse_network(network).ok_or(DiscoveryError::InvalidNetwork)?;
        let port = agent_port
            .trim()
            .parse::<u16>()
            .map_err(|_| DiscoveryError::InvalidPort)?;
        let interface = discovery_interface(public_host)?;

        let mut discovery = Self {
            daemon: ServiceDaemon::new()?,
            cache: Arc::new(Mutex::new(Cache::new())),
            stopping: Arc::new(AtomicBool::new(false)),
            listener: None,
        };
        discovery.daemon.disable_interface(IfKind::All)?;
        discovery.daemon.enable_interface(IfKind::Addr(interface))?;
        check_interface(&discovery.daemon, interface)?;
        let events = discovery.daemon.browse(SERVICE_TYPE)?;
        let daemon = discovery.daemon.clone();
        let cache = Arc::clone(&discovery.cache);
        let stopping = Arc::clone(&discovery.stopping);
        let listener = thread::Builder::new()
            .name("display-discovery".to_owned())
            .spawn(move || receive_events(events, &daemon, &cache, &stopping, network, port))
            .map_err(DiscoveryError::Listener)?;
        discovery.listener = Some(listener);
        Ok(Some(discovery))
    }

    /// Displays already discovered, by a daemon that uses neither the mDNS port nor an interface.
    #[cfg(test)]
    pub(crate) fn fixture(displays: Vec<DiscoveredDisplay>) -> Self {
        let daemon = ServiceDaemon::new_with_port(0).unwrap();
        daemon.disable_interface(IfKind::All).unwrap();
        let displays = displays.into_iter().map(|row| (row.key.clone(), row));
        Self {
            daemon,
            cache: Arc::new(Mutex::new(displays.collect())),
            stopping: Arc::new(AtomicBool::new(false)),
            listener: None,
        }
    }

    pub fn snapshot(&self) -> Vec<DiscoveredDisplay> {
        let mut displays: Vec<_> = self
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        displays.sort_by(|left, right| {
            (&left.host_name, &left.display_id).cmp(&(&right.host_name, &right.display_id))
        });
        displays
    }

    pub fn get(&self, key: &str) -> Option<DiscoveredDisplay> {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned()
    }
}

impl Drop for DisplayDiscovery {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        let _ = self.daemon.stop_browse(SERVICE_TYPE);
        stop_daemon(&self.daemon);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

pub(crate) fn stop_daemon(daemon: &ServiceDaemon) {
    let start = Instant::now();
    loop {
        match daemon.shutdown() {
            Ok(status) => {
                let _ = status.recv_timeout(DAEMON_TIMEOUT);
                break;
            }
            Err(mdns_sd::Error::Again) if start.elapsed() < DAEMON_TIMEOUT => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
}

fn parse_network(value: &str) -> Option<IpNet> {
    value
        .parse::<IpNet>()
        .ok()
        .or_else(|| value.parse::<IpAddr>().ok().map(IpNet::from))
        .or_else(|| {
            let (ip, mask) = value.split_once('/')?;
            let ip = ip.parse::<Ipv4Addr>().ok()?.into();
            let mask = mask.parse::<Ipv4Addr>().ok()?;
            IpNet::with_netmask(ip, mask.into())
                .or_else(|_| IpNet::with_netmask(ip, Ipv4Addr::from(!u32::from(mask)).into()))
                .ok()
        })
        .map(|network| network.trunc())
}

fn discovery_interface(host: &str) -> Result<IpAddr, DiscoveryError> {
    let address = host.parse().map_err(|_| DiscoveryError::InvalidInterface)?;
    if address != IpAddr::V4(Ipv4Addr::UNSPECIFIED) {
        return Ok(address);
    }
    // Let the OS select the default IPv4 multicast interface. This socket sends no packets.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .map_err(|_| DiscoveryError::UnavailableInterface)?;
    socket
        .connect((Ipv4Addr::new(224, 0, 0, 251), MDNS_PORT))
        .and_then(|()| socket.local_addr())
        .map(|local| local.ip())
        .map_err(|_| DiscoveryError::UnavailableInterface)
}

pub(crate) fn check_interface(
    daemon: &ServiceDaemon,
    address: IpAddr,
) -> Result<(), DiscoveryError> {
    let status = daemon
        .status()?
        .recv_timeout(DAEMON_TIMEOUT)
        .map_err(|_| DiscoveryError::DaemonTimeout)?;
    let DaemonStatus::Running(status) = status else {
        return Err(DiscoveryError::UnavailableInterface);
    };
    let usable = status.enabled_intfs().iter().any(|interface| {
        let membership = match address {
            IpAddr::V4(_) => interface.ipv4(),
            IpAddr::V6(_) => interface.ipv6(),
        };
        membership.is_some_and(|group| group.is_joined() && group.addrs().contains(&address))
    });
    if usable {
        Ok(())
    } else {
        Err(DiscoveryError::UnavailableInterface)
    }
}

fn receive_events(
    mut events: Receiver<ServiceEvent>,
    daemon: &ServiceDaemon,
    cache: &Mutex<Cache>,
    stopping: &AtomicBool,
    network: IpNet,
    port: u16,
) {
    while !stopping.load(Ordering::Relaxed) {
        match events.recv_timeout(DAEMON_TIMEOUT) {
            Ok(ServiceEvent::ServiceResolved(service)) => {
                let display = read_service(&service, network, port);
                let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(display) = display {
                    cache.insert(display.key.clone(), display);
                } else {
                    cache.shift_remove(service.get_fullname());
                }
            }
            Ok(ServiceEvent::ServiceRemoved(_, key)) => {
                cache
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .shift_remove(&key);
            }
            Ok(ServiceEvent::SearchStopped(_)) => break,
            Err(RecvTimeoutError::Disconnected) => {
                // A burst can close the daemon's event channel. Browse again with an empty cache
                // so a missed removal cannot leave a stale pairing choice.
                cache.lock().unwrap_or_else(PoisonError::into_inner).clear();
                thread::sleep(Duration::from_millis(100));
                if stopping.load(Ordering::Relaxed) {
                    break;
                }
                match daemon.browse(SERVICE_TYPE) {
                    Ok(subscription) => events = subscription,
                    Err(mdns_sd::Error::Again) => {}
                    Err(_) => break,
                }
            }
            _ => {}
        }
    }
    cache.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

fn read_service(service: &ResolvedService, network: IpNet, port: u16) -> Option<DiscoveredDisplay> {
    if service.get_port() != port {
        return None;
    }
    let display_id = property(service, "display_id")?;
    let fingerprint = property(service, "fingerprint")?;
    // Anyone on the LAN can announce a name: it is only shown, never used to identify a display.
    let host_name = clean_display_text(property(service, "host_name")?);
    let host_name = host_name.trim();
    let paired = match property(service, "paired")? {
        "true" => true,
        "false" => false,
        _ => return None,
    };
    if !(1..=100).contains(&display_id.chars().count())
        || clean_display_text(display_id) != display_id
        || !(1..=100).contains(&host_name.chars().count())
        || fingerprint.len() != 64
        || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    // Agent announcements carry one IPv4 address. A stable choice also works for a set of A records.
    let ip = service
        .get_addresses_v4()
        .into_iter()
        .filter(|ip| !ip.is_loopback() && network.contains(&IpAddr::V4(*ip)))
        .min()?;
    Some(DiscoveredDisplay {
        key: service.get_fullname().to_owned(),
        agent_url: format!("https://{ip}:{port}"),
        fingerprint: fingerprint.to_ascii_lowercase(),
        display_id: display_id.to_owned(),
        host_name: host_name.to_owned(),
        paired,
    })
}

fn property<'a>(service: &'a ResolvedService, key: &str) -> Option<&'a str> {
    let property = service
        .get_properties()
        .iter()
        .find(|value| value.key() == key)?;
    str::from_utf8(property.val()?).ok()
}

#[cfg(test)]
mod tests {
    use mdns_sd::ServiceInfo;

    use super::*;

    const FINGERPRINT: &str = "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789";

    fn service(addresses: &str, port: u16, fingerprint: &str, paired: &str) -> ResolvedService {
        announcement(addresses, port, fingerprint, paired, "HDMI-1", "écran")
    }

    fn announcement(
        addresses: &str,
        port: u16,
        fingerprint: &str,
        paired: &str,
        display_id: &str,
        host_name: &str,
    ) -> ResolvedService {
        ServiceInfo::new(
            SERVICE_TYPE,
            "fixture",
            "fixture.local.",
            addresses,
            port,
            &[
                ("display_id", display_id),
                ("fingerprint", fingerprint),
                ("host_name", host_name),
                ("paired", paired),
            ][..],
        )
        .unwrap()
        .as_resolved_service()
    }

    #[test]
    fn discovery_uses_only_admissible_addresses_and_normalizes_the_fingerprint() {
        let network = parse_network("192.0.2.11/24").unwrap();
        let info = service(
            "192.0.2.12,192.0.2.11,198.51.100.10,2001:db8::11",
            8781,
            FINGERPRINT,
            "true",
        );
        let display = read_service(&info, network, 8781).unwrap();
        assert_eq!(display.key, format!("fixture.{SERVICE_TYPE}"));
        assert_eq!(display.agent_url, "https://192.0.2.11:8781");
        assert_eq!(display.fingerprint, FINGERPRINT.to_ascii_lowercase());
        assert_eq!(display.display_id, "HDMI-1");
        assert_eq!(display.host_name, "écran");
        assert!(display.paired);
    }

    #[test]
    fn discovery_rejects_an_inadmissible_address_port_or_property() {
        let network = parse_network("0.0.0.0/0").unwrap();
        let info = service("127.0.0.1,2001:db8::11", 8781, FINGERPRINT, "false");
        assert!(read_service(&info, network, 8781).is_none());
        let network = parse_network("192.0.2.0/24").unwrap();
        for info in [
            service("198.51.100.10", 8781, FINGERPRINT, "false"),
            service("192.0.2.11", 8780, FINGERPRINT, "false"),
            service("192.0.2.11", 8781, "invalid", "false"),
            service("192.0.2.11", 8781, FINGERPRINT, "yes"),
        ] {
            assert!(read_service(&info, network, 8781).is_none());
        }
    }
    #[test]
    fn an_announced_name_loses_its_invisible_characters_but_an_identifier_is_never_changed() {
        let network = parse_network("192.0.2.0/24").unwrap();
        let read = |display_id: &str, host_name: &str| {
            let info = announcement(
                "192.0.2.11",
                8781,
                FINGERPRINT,
                "false",
                display_id,
                host_name,
            );
            read_service(&info, network, 8781)
        };
        let display = read("HDMI-1", " Écran\u{202e} du\u{200b} hall\u{7} ").unwrap();
        assert_eq!(display.host_name, "Écran du hall");
        assert_eq!(display.label(), "Écran du hall · HDMI-1");
        assert!(read("HDMI-1", "\u{202e}\u{200b}").is_none());
        assert!(read("HDMI\u{202e}-1", "hall").is_none());
        assert!(read("HDMI\u{200b}-1", "hall").is_none());
    }
}
