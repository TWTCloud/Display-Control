// SPDX-License-Identifier: AGPL-3.0-only

//! The operator-owned agent relay catalogue.

use std::ffi::OsString;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use rustix::fs::{Mode, OFlags, open};
use rustix::io::Errno;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use super::catalogue::{MAX_RESOURCES, ResourceAnnouncement, announce_catalogue, parse_catalogue};
use super::policy::{Resource, control_ports, parse_resource};

pub const MAX_CONFIGURATION_BYTES: usize = 64 * 1024;
const FILE_NAME: &str = "relay.json";

#[derive(Default)]
pub struct RelayConfiguration {
    pub configured: bool,
    pub resources: Vec<Resource>,
    pub announcements: Vec<ResourceAnnouncement>,
    pub error: &'static str,
}

#[derive(Clone, Copy)]
enum ConfigurationError {
    Unreadable,
    Invalid,
}

impl ConfigurationError {
    fn code(self) -> &'static str {
        match self {
            Self::Unreadable => "config_unreadable",
            Self::Invalid => "config_invalid",
        }
    }
}

pub fn load_configuration(directory: &Path) -> RelayConfiguration {
    load_configuration_with(directory, |key| std::env::var_os(key))
}

pub fn load_configuration_with(
    directory: &Path,
    environ: impl FnMut(&str) -> Option<OsString>,
) -> RelayConfiguration {
    match load(directory, environ) {
        Ok(Some(configuration)) => configuration,
        Ok(None) => RelayConfiguration::default(),
        Err(error) => RelayConfiguration {
            error: error.code(),
            ..RelayConfiguration::default()
        },
    }
}

fn load(
    directory: &Path,
    environ: impl FnMut(&str) -> Option<OsString>,
) -> Result<Option<RelayConfiguration>, ConfigurationError> {
    let Some(raw) = read_configuration(directory)? else {
        return Ok(None);
    };
    let ConfigurationFile { resources } =
        serde_json::from_slice(&raw).map_err(|_| ConfigurationError::Invalid)?;
    if resources.len() > MAX_RESOURCES {
        return Err(ConfigurationError::Invalid);
    }
    let ports = control_ports(environ).map_err(|_| ConfigurationError::Invalid)?;
    let resources = resources
        .iter()
        .map(|definition| parse_resource(&definition.0, &ports))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ConfigurationError::Invalid)?;
    let public = announce_catalogue(&resources, &ports).map_err(|_| ConfigurationError::Invalid)?;
    let announcements =
        parse_catalogue(&public, &ports).map_err(|_| ConfigurationError::Invalid)?;
    Ok(Some(RelayConfiguration {
        configured: true,
        resources,
        announcements,
        error: "",
    }))
}

fn read_configuration(directory: &Path) -> Result<Option<Vec<u8>>, ConfigurationError> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let path = directory.join(FILE_NAME);
    let descriptor = match open(path.as_path(), flags, Mode::empty()) {
        Ok(descriptor) => descriptor,
        Err(Errno::NOENT) => return Ok(None),
        Err(_) => return Err(ConfigurationError::Unreadable),
    };
    let file = File::from(descriptor);
    let metadata = file
        .metadata()
        .map_err(|_| ConfigurationError::Unreadable)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(ConfigurationError::Unreadable);
    }
    if metadata.len() > MAX_CONFIGURATION_BYTES as u64 {
        return Err(ConfigurationError::Invalid);
    }
    let mut raw = Vec::new();
    file.take((MAX_CONFIGURATION_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|_| ConfigurationError::Unreadable)?;
    if raw.len() > MAX_CONFIGURATION_BYTES {
        return Err(ConfigurationError::Invalid);
    }
    Ok(Some(raw))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigurationFile {
    resources: Vec<Definition>,
}

struct Definition(Value);

impl<'de> Deserialize<'de> for Definition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;

        impl<'de> Visitor<'de> for Object {
            type Value = Definition;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a resource definition")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
                let mut fields = Map::new();
                while let Some((key, value)) = source.next_entry::<String, Value>()? {
                    if fields.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate resource field"));
                    }
                }
                Ok(Definition(Value::Object(fields)))
            }
        }

        deserializer.deserialize_map(Object)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use tempfile::{NamedTempFile, tempdir};

    use super::*;

    fn write_private(directory: &Path, contents: &str) {
        let mut file = NamedTempFile::new_in(directory).unwrap();
        file.write_all(contents.as_bytes()).unwrap();
        file.persist(directory.join(FILE_NAME)).unwrap();
    }

    #[test]
    fn absent_and_explicit_empty_catalogues_are_distinct() {
        let directory = tempdir().unwrap();
        let absent = load_configuration_with(directory.path(), |_| None);
        assert!(!absent.configured);
        assert!(absent.error.is_empty());

        write_private(directory.path(), r#"{"resources":[]}"#);
        let empty = load_configuration_with(directory.path(), |_| None);
        assert!(empty.configured);
        assert!(empty.resources.is_empty());
        assert!(empty.announcements.is_empty());
    }

    #[test]
    fn permissions_and_ambiguous_definitions_have_stable_config_errors() {
        let directory = tempdir().unwrap();
        write_private(
            directory.path(),
            r#"{"resources":[{"id":"gallery","id":"lobby","url":"https://display.example.test/"}]}"#,
        );
        let duplicate = load_configuration_with(directory.path(), |_| None);
        assert_eq!(duplicate.error, "config_invalid");
        fs::set_permissions(
            directory.path().join(FILE_NAME),
            fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        let shared = load_configuration_with(directory.path(), |_| None);
        assert_eq!(shared.error, "config_unreadable");
    }
}
