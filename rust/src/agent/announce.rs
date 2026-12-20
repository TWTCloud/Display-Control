// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};

use data_encoding::HEXLOWER;
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use sha2::{Digest, Sha256};

use crate::discovery::{DiscoveryError, SERVICE_TYPE, check_interface, stop_daemon};

use super::state::AgentState;

pub(super) struct AgentAnnouncement {
    daemon: ServiceDaemon,
    names: BTreeMap<String, ServiceRecord>,
    agent_id: String,
    address: Ipv4Addr,
    port: u16,
    fingerprint: String,
    host_name: String,
}

struct ServiceRecord {
    fullname: String,
    paired: bool,
}

impl AgentAnnouncement {
    pub fn start(
        state: &AgentState,
        host: &str,
        port: u16,
        label: &str,
        hostname: &str,
    ) -> Result<Self, DiscoveryError> {
        let address: Ipv4Addr = host.parse().map_err(|_| DiscoveryError::InvalidInterface)?;
        let host_name = if label.is_empty() {
            hostname.split('.').next().unwrap_or_default()
        } else {
            label
        };
        let daemon = ServiceDaemon::new()?;
        let mut announcement = Self {
            daemon,
            names: BTreeMap::new(),
            agent_id: state.agent_id().to_owned(),
            address,
            port,
            fingerprint: state.addresses().agent_fingerprint.clone(),
            host_name: host_name.to_owned(),
        };
        announcement.daemon.disable_interface(IfKind::All)?;
        announcement
            .daemon
            .enable_interface(IfKind::Addr(IpAddr::V4(address)))?;
        check_interface(&announcement.daemon, IpAddr::V4(address))?;
        announcement.refresh(state)?;
        Ok(announcement)
    }

    pub fn refresh(&mut self, state: &AgentState) -> Result<(), DiscoveryError> {
        let statuses = state
            .statuses()
            .map_err(|_| DiscoveryError::UnavailableInterface)?;
        let mut connected = BTreeSet::new();
        for (output, status) in &statuses {
            if !status.connected {
                continue;
            }
            connected.insert(output);
            if self
                .names
                .get(output)
                .is_some_and(|entry| entry.paired == status.paired)
            {
                continue;
            }
            let suffix = HEXLOWER.encode(&Sha256::digest(output.as_bytes())[..6]);
            let entry = ServiceInfo::new(
                SERVICE_TYPE,
                &format!("{}-{suffix}", self.agent_id),
                &format!("display-{}.local.", self.agent_id),
                self.address.to_string().as_str(),
                self.port,
                &[
                    ("display_id", output.as_str()),
                    ("fingerprint", self.fingerprint.as_str()),
                    ("host_name", self.host_name.as_str()),
                    ("paired", if status.paired { "true" } else { "false" }),
                ][..],
            )?;
            let fullname = entry.get_fullname().to_owned();
            self.daemon.register(entry)?;
            self.names.insert(
                output.clone(),
                ServiceRecord {
                    fullname,
                    paired: status.paired,
                },
            );
        }
        self.names.retain(|name, record| {
            connected.contains(name) || self.daemon.unregister(&record.fullname).is_err()
        });
        Ok(())
    }
}

impl Drop for AgentAnnouncement {
    fn drop(&mut self) {
        for record in self.names.values() {
            let _ = self.daemon.unregister(&record.fullname);
        }
        stop_daemon(&self.daemon);
    }
}
