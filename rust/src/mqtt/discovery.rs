// SPDX-License-Identifier: AGPL-3.0-only

use serde_json::{Value, json};

use super::config::MqttConfig;
use super::protocol::{
    ALL_AVAILABILITY, ALL_COMMAND, ALL_STATE, BRIDGE_AVAILABILITY, host_availability, host_command,
    host_state, host_url, host_url_state, screen_availability, screen_command, screen_state,
};

pub struct Publication {
    pub topic: String,
    pub payload: String,
}

pub fn host_discovery(config: &MqttConfig) -> Vec<Publication> {
    let prefix = &config.discovery_prefix;
    let mut publications = Vec::new();
    for host in &config.hosts {
        let host = &host.name;
        let entity = format!("kiosk_{host}");
        let name = format!("Kiosk {host}");
        let availability_topic = host_availability(host);
        let availability = availability(&availability_topic);
        let device = device(host, &name);
        publications.push(configuration(
            prefix,
            "switch",
            &entity,
            switch(
                &name,
                &entity,
                &host_command(host),
                &host_state(host),
                &availability,
                &device,
            ),
        ));
        let url_entity = format!("{entity}_url");
        publications.push(configuration(
            prefix,
            "text",
            &url_entity,
            json!({
                "name": format!("{name} URL"),
                "unique_id": url_entity,
                "command_topic": host_url(host),
                "state_topic": host_url_state(host),
                "availability": availability,
                "availability_mode": "all",
                "mode": "text",
                "qos": 1,
                "device": device,
            }),
        ));
        let availability_entity = format!("{entity}_availability");
        publications.push(configuration(
            prefix,
            "binary_sensor",
            &availability_entity,
            json!({
                "name": format!("{name} agent"),
                "unique_id": availability_entity,
                "state_topic": availability_topic,
                "payload_on": "online",
                "payload_off": "offline",
                "device_class": "connectivity",
                "device": device,
            }),
        ));
    }
    publications.push(configuration(
        prefix,
        "switch",
        "kiosk_all",
        switch(
            "Kiosk all screens",
            "kiosk_all",
            ALL_COMMAND,
            ALL_STATE,
            &availability(ALL_AVAILABILITY),
            &device("all", "Kiosk (all screens)"),
        ),
    ));
    publications
}

pub fn screen_discovery(prefix: &str, host: &str, display_id: &str, key: &str) -> Publication {
    let entity = format!("display_control_{key}");
    configuration(
        prefix,
        "switch",
        &entity,
        switch(
            &format!("{host} {display_id}"),
            &entity,
            &screen_command(key),
            &screen_state(key),
            &availability(&screen_availability(key)),
            &device(host, &format!("Kiosk {host}")),
        ),
    )
}

pub fn remove_screen_discovery(prefix: &str, key: &str) -> Publication {
    Publication {
        topic: config_topic(prefix, "switch", &format!("display_control_{key}")),
        payload: String::new(),
    }
}

fn config_topic(prefix: &str, domain: &str, entity: &str) -> String {
    format!("{prefix}/{domain}/{entity}/config")
}

fn configuration(prefix: &str, domain: &str, entity: &str, payload: Value) -> Publication {
    Publication {
        topic: config_topic(prefix, domain, entity),
        payload: payload.to_string(),
    }
}

fn device(host: &str, name: &str) -> Value {
    json!({
        "identifiers": [format!("kiosk_homelab_{host}")],
        "manufacturer": "homelab",
        "model": "display-control",
        "name": name,
    })
}

fn availability(local_topic: &str) -> Value {
    json!([{"topic": BRIDGE_AVAILABILITY}, {"topic": local_topic}])
}

fn switch(
    name: &str,
    entity: &str,
    command_topic: &str,
    state_topic: &str,
    availability: &Value,
    device: &Value,
) -> Value {
    json!({
        "name": name,
        "unique_id": format!("{entity}_switch"),
        "command_topic": command_topic,
        "state_topic": state_topic,
        "availability": availability,
        "availability_mode": "all",
        "payload_on": "on",
        "payload_off": "off",
        "state_on": "on",
        "state_off": "off",
        "qos": 1,
        "device": device,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_removal_clears_the_same_discovery_topic() {
        let announced = screen_discovery("house/assistant", "fixture", "HDMI-1", "screena");
        let cleared = remove_screen_discovery("house/assistant", "screena");
        assert_eq!(
            announced.topic,
            "house/assistant/switch/display_control_screena/config",
        );
        assert_eq!(cleared.topic, announced.topic);
        assert!(cleared.payload.is_empty());
        let payload: Value = serde_json::from_str(&announced.payload).unwrap();
        assert_eq!(payload["unique_id"], "display_control_screena_switch");
        assert_eq!(payload["command_topic"], "kiosk/display/screena/cmd");
        assert_eq!(payload["state_topic"], "kiosk/display/screena/state");
        assert_eq!(
            payload["availability"],
            json!([
                {"topic": "kiosk/display-control/availability"},
                {"topic": "kiosk/display/screena/availability"},
            ]),
        );
        assert_eq!(
            payload["device"]["identifiers"],
            json!(["kiosk_homelab_fixture"])
        );
    }
}
