// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::{env, fs};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use indexmap::IndexMap;
use tempfile::NamedTempFile;
use thiserror::Error;

const KNOWN_PATH: &str = "mqtt-screens.json";

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("{0} is not valid UTF-8")]
    Environment(&'static str),
    #[error("MQTT broker and at least one display host are required")]
    MissingBrokerOrHosts,
    #[error("invalid DISPLAY_MQTT_HOSTS entry")]
    Host,
    #[error("invalid DISPLAY_MQTT_PORT")]
    Port,
    #[error("invalid DISPLAY_MQTT_PASSWORD_B64")]
    Password,
    #[error("invalid DISPLAY_MQTT_DISCOVERY_PREFIX")]
    DiscoveryPrefix,
}

pub struct Host {
    pub name: String,
    pub address: String,
}

pub struct MqttConfig {
    pub broker: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub hosts: Vec<Host>,
    pub discovery_prefix: String,
}

impl MqttConfig {
    pub fn from_environment() -> Result<Option<Self>, ConfigError> {
        Self::from_lookup(|key| match env::var(key) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(env::VarError::NotUnicode(_)) => Err(ConfigError::Environment(key)),
        })
    }

    fn from_lookup(
        get: impl Fn(&'static str) -> Result<Option<String>, ConfigError>,
    ) -> Result<Option<Self>, ConfigError> {
        if !get("DISPLAY_MQTT_ENABLED")?.is_some_and(|value| value.eq_ignore_ascii_case("true")) {
            return Ok(None);
        }
        let hosts = parse_hosts(&get("DISPLAY_MQTT_HOSTS")?.unwrap_or_default())?;
        let encoded = get("DISPLAY_MQTT_PASSWORD_B64")?.unwrap_or_default();
        let password = STANDARD
            .decode(encoded)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or(ConfigError::Password)?;
        let broker = get("DISPLAY_MQTT_BROKER")?.unwrap_or_default();
        let port = get("DISPLAY_MQTT_PORT")?.map_or(Ok(1883), |value| {
            value.trim().parse().map_err(|_| ConfigError::Port)
        })?;
        let username = get("DISPLAY_MQTT_USERNAME")?.unwrap_or_default();
        let discovery_prefix =
            get("DISPLAY_MQTT_DISCOVERY_PREFIX")?.unwrap_or_else(|| "homeassistant".to_owned());
        let discovery_prefix = discovery_prefix.trim_matches('/');
        if discovery_prefix.contains(['+', '#', '\0']) {
            return Err(ConfigError::DiscoveryPrefix);
        }
        if broker.is_empty() || hosts.is_empty() {
            return Err(ConfigError::MissingBrokerOrHosts);
        }
        Ok(Some(Self {
            broker,
            port,
            username,
            password,
            hosts,
            discovery_prefix: discovery_prefix.to_owned(),
        }))
    }
}

fn parse_hosts(value: &str) -> Result<Vec<Host>, ConfigError> {
    let mut hosts = IndexMap::new();
    for entry in value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        let (name, address) = entry.split_once('=').ok_or(ConfigError::Host)?;
        let (name, address) = (name.trim(), address.trim());
        if !valid_topic_segment(name) || address.is_empty() {
            return Err(ConfigError::Host);
        }
        hosts.insert(name, address);
    }
    Ok(hosts
        .into_iter()
        .map(|(name, address)| Host {
            name: name.to_owned(),
            address: address.to_owned(),
        })
        .collect())
}

fn valid_topic_segment(value: &str) -> bool {
    !value.is_empty() && !value.contains(['/', '+', '#', '\0'])
}

#[derive(Debug, Error)]
pub enum KnownScreensError {
    #[error("could not access saved MQTT discovery state")]
    Io(#[from] io::Error),
    #[error("invalid saved MQTT discovery state")]
    Json(#[from] serde_json::Error),
    #[error("invalid MQTT discovery screen key")]
    InvalidKey,
}

pub struct KnownScreens {
    directory: PathBuf,
    keys: BTreeSet<String>,
}

impl KnownScreens {
    pub fn load(directory: &Path) -> Result<Self, KnownScreensError> {
        let keys = match fs::read(directory.join(KNOWN_PATH)) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeSet::new(),
            Err(error) => return Err(error.into()),
        };
        validate_keys(&keys)?;
        Ok(Self {
            directory: directory.to_path_buf(),
            keys,
        })
    }

    pub fn keys(&self) -> &BTreeSet<String> {
        &self.keys
    }

    pub fn replace(&mut self, keys: BTreeSet<String>) -> Result<(), KnownScreensError> {
        if self.keys == keys {
            return Ok(());
        }
        validate_keys(&keys)?;
        let mut file = NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer(&mut file, &keys)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join(KNOWN_PATH))
            .map_err(|error| error.error)?;
        self.keys = keys;
        Ok(())
    }
}

fn validate_keys(keys: &BTreeSet<String>) -> Result<(), KnownScreensError> {
    if keys.iter().all(|key| valid_topic_segment(key)) {
        Ok(())
    } else {
        Err(KnownScreensError::InvalidKey)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_preserves_host_order_when_replacing_an_alias() {
        let config = MqttConfig::from_lookup(|key| {
            let value = match key {
                "DISPLAY_MQTT_ENABLED" => "TrUe",
                "DISPLAY_MQTT_HOSTS" => " north = 192.0.2.10 , south=192.0.2.20,north=192.0.2.30,",
                "DISPLAY_MQTT_BROKER" => "broker.example.invalid",
                "DISPLAY_MQTT_DISCOVERY_PREFIX" => "/house/assistant/",
                _ => return Ok(None),
            };
            Ok(Some(value.to_owned()))
        })
        .unwrap()
        .unwrap();
        assert_eq!(config.port, 1883);
        assert_eq!(config.discovery_prefix, "house/assistant");
        assert_eq!(
            config
                .hosts
                .iter()
                .map(|host| (host.name.as_str(), host.address.as_str()))
                .collect::<Vec<_>>(),
            [("north", "192.0.2.30"), ("south", "192.0.2.20")],
        );
    }

    #[test]
    fn known_screens_reopen_the_python_array_and_store_the_new_set_sorted() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(KNOWN_PATH);
        fs::write(&path, br#"["firstscreen", "secondscreen"]"#).unwrap();
        let mut known = KnownScreens::load(directory.path()).unwrap();
        assert!(known.keys().contains("secondscreen"));

        let current = BTreeSet::from(["thirdscreen".to_owned(), "firstscreen".to_owned()]);
        known.replace(current.clone()).unwrap();
        assert_eq!(
            KnownScreens::load(directory.path()).unwrap().keys(),
            &current
        );
        let stored: Vec<String> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(stored, ["firstscreen", "thirdscreen"]);
    }
}
