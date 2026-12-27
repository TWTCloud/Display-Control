// SPDX-License-Identifier: AGPL-3.0-only

//! Public, workspace-scoped view data for the relay section of the dashboard.

use std::borrow::Cow;
use std::collections::HashMap;

use indexmap::IndexMap;
use ipnet::IpNet;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};
use url::Url;

use crate::auth::ui::Locale;
use crate::storage::displays::Display;

use super::catalogue::ResourceRecord;
use super::policy::{DEFAULT_NETWORKS, network_text};

const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Clone, Copy)]
pub enum OwnerStatus {
    Offline,
    Ready,
    Unsupported,
}

impl OwnerStatus {
    fn code(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Ready => "ready",
            Self::Unsupported => "unsupported",
        }
    }

    pub(crate) fn label(self, locale: &Locale) -> &'static str {
        match self {
            Self::Offline => locale.text("Agent hors ligne", "Agent offline"),
            Self::Ready => locale.text("Agent en ligne", "Agent online"),
            Self::Unsupported => locale.text(
                "Mettez à jour l’agent pour activer le partage de ressources.",
                "Update the agent to enable resource sharing.",
            ),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ResourceStatus {
    Enabled,
    Changed,
    PendingApproval,
}

impl ResourceStatus {
    fn code(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Changed => "changed",
            Self::PendingApproval => "pending",
        }
    }

    pub(crate) fn label(self, locale: &Locale) -> &'static str {
        match self {
            Self::Enabled => locale.text("Activée", "Enabled"),
            Self::Changed => locale.text("Définition modifiée", "Definition changed"),
            Self::PendingApproval => locale.text("À approuver", "Awaiting approval"),
        }
    }

    pub(crate) fn pill(self) -> &'static str {
        match self {
            Self::Enabled => "",
            Self::Changed => "pill-off",
            Self::PendingApproval => "pill-neutral",
        }
    }
}

pub(crate) struct DisplayOption {
    pub(crate) id: String,
    pub(crate) label: String,
}

impl DisplayOption {
    fn new(display: &Display) -> Self {
        Self {
            id: clean_display_text(&display.id),
            label: clean_display_text(&display.label),
        }
    }

    fn describe(&self) -> Value {
        json!({ "id": self.id, "label": self.label })
    }
}

pub(crate) struct ResourceCard {
    pub(crate) action: String,
    pub(crate) feedback_place: String,
    pub(crate) label: String,
    pub(crate) digest: String,
    pub(crate) status: ResourceStatus,
    pub(crate) enabled: bool,
    pub(crate) identifier: String,
    pub(crate) scheme: String,
    pub(crate) host: String,
    pub(crate) port: String,
    pub(crate) start: String,
    pub(crate) paths: String,
    pub(crate) methods: String,
    pub(crate) networks: String,
    pub(crate) allow_loopback: bool,
    pub(crate) tls_pinned: bool,
    pub(crate) broader_networks: bool,
    pub(crate) grants: Vec<DisplayOption>,
}

impl ResourceCard {
    fn new(record: &ResourceRecord, grants: Vec<DisplayOption>) -> Self {
        let definition = &record.definition;
        let enabled = record.enabled && record.approved_digest == record.announced_digest;
        let changed =
            !record.approved_digest.is_empty() && record.approved_digest != record.announced_digest;
        let status = if enabled {
            ResourceStatus::Enabled
        } else if changed {
            ResourceStatus::Changed
        } else {
            ResourceStatus::PendingApproval
        };
        let mut networks = list_values(&definition["networks"]);
        if networks.is_empty() {
            networks = DEFAULT_NETWORKS.iter().map(network_text).collect();
        }
        let broader_networks = networks.iter().any(|value| outside_default_networks(value));
        let id = clean_display_text(&record.id);
        Self {
            action: format!("/relay/{}", utf8_percent_encode(&id, PATH_SEGMENT)),
            feedback_place: format!("relay:{}", record.id),
            label: value_text(&definition["label"]),
            digest: clean_display_text(&record.announced_digest),
            status,
            enabled,
            identifier: clean_display_text(&record.resource_id),
            scheme: value_text(&definition["scheme"]),
            host: value_text(&definition["host"]),
            port: value_text(&definition["port"]),
            start: value_text(&definition["start"]),
            paths: clean_display_text(&list_values(&definition["paths"]).join(", ")),
            methods: clean_display_text(&list_values(&definition["methods"]).join(", ")),
            networks: clean_display_text(&networks.join(", ")),
            allow_loopback: definition["allow_loopback"].as_bool().unwrap_or(false),
            tls_pinned: definition["tls_pinned"].as_bool().unwrap_or(false),
            broader_networks,
            grants,
        }
    }

    fn describe(&self, locale: Locale) -> Value {
        json!({
            "action": self.action,
            "label": self.label,
            "digest": self.digest,
            "status": { "code": self.status.code(), "label": self.status.label(&locale) },
            "identifier": self.identifier,
            "scheme": self.scheme,
            "host": self.host,
            "port": self.port,
            "start": self.start,
            "paths": self.paths,
            "methods": self.methods,
            "networks": self.networks,
            "allow_loopback": self.allow_loopback,
            "tls_pinned": self.tls_pinned,
            "broader_networks": self.broader_networks,
            "grants": self.grants.iter().map(DisplayOption::describe).collect::<Vec<_>>(),
        })
    }
}

pub(crate) struct OwnerCard {
    pub(crate) label: Option<String>,
    pub(crate) status: OwnerStatus,
    pub(crate) resources: Vec<ResourceCard>,
}

pub struct RelaySection {
    pub(crate) groups: Vec<OwnerCard>,
    pub(crate) eligible: Vec<DisplayOption>,
    labels: HashMap<String, String>,
}

impl RelaySection {
    /// Reads only the records already selected for the administrator's workspace.
    pub fn from_snapshot(
        resources: &[ResourceRecord],
        assignments: &[(String, String)],
        displays: &[Display],
        owners: &HashMap<String, OwnerStatus>,
    ) -> Self {
        let displays_by_id: HashMap<_, _> = displays
            .iter()
            .map(|display| (display.id.as_str(), display))
            .collect();
        let eligible = displays
            .iter()
            .filter(|display| navigable(display))
            .map(DisplayOption::new)
            .collect();
        let mut assignments_by_key: HashMap<&str, Vec<&Display>> = HashMap::new();
        for (resource, display) in assignments {
            if let Some(&display) = displays_by_id.get(display.as_str()) {
                assignments_by_key
                    .entry(resource)
                    .or_default()
                    .push(display);
            }
        }

        let mut groups = IndexMap::new();
        let mut labels = HashMap::new();
        for resource in resources {
            let owner = groups
                .entry(resource.owner_id.as_str())
                .or_insert_with(|| OwnerCard {
                    label: displays_by_id
                        .get(resource.owner_id.as_str())
                        .filter(|display| !display.label.is_empty())
                        .map(|display| clean_display_text(&display.label)),
                    status: owners
                        .get(&resource.owner_id)
                        .copied()
                        .unwrap_or(OwnerStatus::Offline),
                    resources: Vec::new(),
                });
            let grants = assignments_by_key
                .remove(resource.id.as_str())
                .into_iter()
                .flatten()
                .map(DisplayOption::new)
                .collect();
            let card = ResourceCard::new(resource, grants);
            labels.insert(resource.host_label.clone(), card.label.clone());
            owner.resources.push(card);
        }
        Self {
            groups: groups.into_values().collect(),
            eligible,
            labels,
        }
    }

    /// Read by `console/src/ressources.ts`.
    pub(crate) fn describe(&self, locale: Locale) -> Value {
        let owners = self.groups.iter().map(|owner| {
            let resources = owner.resources.iter();
            json!({
                "label": owner.label,
                "status": { "code": owner.status.code(), "label": owner.status.label(&locale) },
                "resources": resources.map(|card| card.describe(locale)).collect::<Vec<_>>(),
            })
        });
        json!({
            "owners": owners.collect::<Vec<_>>(),
            "eligible": self.eligible.iter().map(DisplayOption::describe).collect::<Vec<_>>(),
        })
    }

    pub fn has_feedback_place(&self, place: &str) -> bool {
        place.starts_with("relay:")
            && self
                .groups
                .iter()
                .flat_map(|owner| &owner.resources)
                .any(|resource| resource.feedback_place == place)
    }
}

pub fn clean_display_text(value: &str) -> String {
    value
        .chars()
        .filter(|&character| {
            !character.is_control()
                && !matches!(
                    character,
                    '\u{061c}'
                        | '\u{200b}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2060}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{feff}'
                )
        })
        .collect()
}

pub fn navigable(display: &Display) -> bool {
    display.transport == "remote"
        && (display.protocol_major != Some(2)
            || display.capabilities.as_deref().is_some_and(|capabilities| {
                serde_json::from_str::<Vec<Value>>(capabilities).is_ok_and(|entries| {
                    entries
                        .iter()
                        .any(|entry| entry.as_str() == Some("content.navigate"))
                })
            }))
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(value) => clean_display_text(value),
        Value::Number(value) => value.to_string(),
        _ => String::new(),
    }
}

fn list_values(value: &Value) -> Vec<String> {
    let raw = |item: &Value| {
        item.as_str()
            .map_or_else(|| value_text(item), str::to_owned)
    };
    match value.as_array() {
        Some(entries) => entries.iter().map(raw).collect(),
        None => vec![raw(value)],
    }
}

fn outside_default_networks(value: &str) -> bool {
    let Ok(network) = value.parse::<IpNet>() else {
        return true;
    };
    network.addr() != network.network()
        || !DEFAULT_NETWORKS.iter().any(|default| {
            network.prefix_len() >= default.prefix_len() && default.contains(&network.network())
        })
}

/// Returns the caption and form value. Bootstrap credentials are omitted regardless of readiness.
pub fn present_url<'a>(
    url: &'a str,
    locale: Locale,
    relay: Option<&RelaySection>,
) -> (Cow<'a, str>, &'a str) {
    let Some(prefix) = url.split_once('#').map(|(prefix, _)| prefix) else {
        return (Cow::Borrowed(url), url);
    };
    let parsed = Url::parse(prefix);
    let (bootstrap, host) = match &parsed {
        Ok(parts) => (
            percent_decode_str(parts.path())
                .decode_utf8_lossy()
                .trim_end_matches('/')
                == "/_relay/enter",
            parts.host_str().unwrap_or_default(),
        ),
        Err(_) => {
            let path = prefix.split_once('?').map_or(prefix, |(path, _)| path);
            (
                percent_decode_str(path)
                    .decode_utf8_lossy()
                    .trim_end_matches('/')
                    .ends_with("/_relay/enter"),
                "",
            )
        }
    };
    if !bootstrap {
        return (Cow::Borrowed(url), url);
    }
    let label = relay
        .and_then(|relay| relay.labels.get(host.split('.').next().unwrap_or_default()))
        .filter(|label| !label.is_empty());
    let caption = locale.text("Ressource relayée", "Relayed resource");
    match label {
        Some(label) => (Cow::Owned(format!("{caption} · {label}")), ""),
        None => (Cow::Borrowed(caption), ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_fragments_are_omitted_even_without_an_active_relay() {
        for url in [
            "https://old.example.test/%5frelay/enter#fixture",
            "https://[invalid/_relay/enter#fixture",
            "https://old.example.test/_relay/enter?x=1#fixture",
        ] {
            let (caption, value) = present_url(url, Locale::French, None);
            assert_eq!(caption, "Ressource relayée");
            assert!(value.is_empty());
        }
        let url = "https://example.test/a?x=1&y=2#section";
        assert_eq!(
            present_url(url, Locale::French, None),
            (Cow::Borrowed(url), url)
        );
    }

    #[test]
    fn bootstrap_caption_uses_only_the_known_resource_label() {
        let relay = RelaySection {
            groups: Vec::new(),
            eligible: Vec::new(),
            labels: HashMap::from([("abcdefghijklmnop".to_owned(), "Tableau de bord".to_owned())]),
        };
        let url = "https://abcdefghijklmnop.old.example.test/_relay/enter#fixture";
        let (caption, value) = present_url(url, Locale::French, Some(&relay));
        assert_eq!(caption, "Ressource relayée · Tableau de bord");
        assert!(value.is_empty());
    }
}
