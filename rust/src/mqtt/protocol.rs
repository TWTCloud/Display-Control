// SPDX-License-Identifier: AGPL-3.0-only

use crate::controller::agent_http::normalize_http_url;

use super::config::MqttConfig;

pub const BRIDGE_AVAILABILITY: &str = "kiosk/display-control/availability";
pub const ALL_AVAILABILITY: &str = "kiosk/all/availability";
pub const ALL_STATE: &str = "kiosk/state";
pub const ALL_COMMAND: &str = "kiosk/cmd";

const SCREEN_COMMANDS: &str = "kiosk/display/+/cmd";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target<'a> {
    All,
    Host(&'a str),
    Screen(&'a str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PowerCommand {
    On,
    Off,
    Toggle,
}

impl PowerCommand {
    pub fn resolve(self, any_powered: bool) -> &'static str {
        let turn_on = match self {
            Self::On => true,
            Self::Off => false,
            Self::Toggle => !any_powered,
        };
        if turn_on { "on" } else { "off" }
    }
}

pub enum Action {
    Power(PowerCommand),
    Url(String),
}

pub struct Command<'a> {
    pub target: Target<'a>,
    pub action: Action,
}

enum CommandTopic<'a> {
    Power(Target<'a>),
    Url(&'a str),
}

pub fn parse_command<'a>(
    config: &MqttConfig,
    topic: &'a str,
    raw: &[u8],
    retained: bool,
) -> Option<Command<'a>> {
    if retained {
        return None;
    }
    let topic = command_topic(config, topic)?;
    let payload = String::from_utf8_lossy(raw);
    let payload = payload.trim();
    let (target, action) = match topic {
        CommandTopic::Power(target) => {
            let power = match payload.to_ascii_lowercase().as_str() {
                "on" => PowerCommand::On,
                "off" => PowerCommand::Off,
                "toggle" => PowerCommand::Toggle,
                _ => return None,
            };
            (target, Action::Power(power))
        }
        CommandTopic::Url(host) => (
            Target::Host(host),
            Action::Url(normalize_http_url(payload).ok()?),
        ),
    };
    Some(Command { target, action })
}

fn command_topic<'a>(config: &MqttConfig, topic: &'a str) -> Option<CommandTopic<'a>> {
    if topic == ALL_COMMAND {
        return Some(CommandTopic::Power(Target::All));
    }
    let (level, leaf) = topic.strip_prefix("kiosk/")?.split_once('/')?;
    if level == "display"
        && let Some(key) = leaf.strip_suffix("/cmd")
        && !key.contains('/')
    {
        return Some(CommandTopic::Power(Target::Screen(key)));
    }
    if !config.hosts.iter().any(|host| host.name == level) {
        return None;
    }
    match leaf {
        "cmd" => Some(CommandTopic::Power(Target::Host(level))),
        "url" => Some(CommandTopic::Url(level)),
        _ => None,
    }
}

pub fn subscriptions(config: &MqttConfig) -> Vec<String> {
    let mut topics = vec![ALL_COMMAND.to_owned(), SCREEN_COMMANDS.to_owned()];
    for host in &config.hosts {
        topics.push(host_command(&host.name));
        topics.push(host_url(&host.name));
    }
    topics
}

pub fn screen_key(id: &str) -> String {
    id.replace('-', "")
}

pub(super) fn host_command(host: &str) -> String {
    format!("kiosk/{host}/cmd")
}

pub(super) fn host_url(host: &str) -> String {
    format!("kiosk/{host}/url")
}

pub fn host_availability(host: &str) -> String {
    format!("kiosk/{host}/availability")
}

pub fn host_state(host: &str) -> String {
    format!("kiosk/{host}/state")
}

pub fn host_url_state(host: &str) -> String {
    format!("kiosk/{host}/url/state")
}

pub(super) fn screen_command(key: &str) -> String {
    format!("kiosk/display/{key}/cmd")
}

pub fn screen_availability(key: &str) -> String {
    format!("kiosk/display/{key}/availability")
}

pub fn screen_state(key: &str) -> String {
    format!("kiosk/display/{key}/state")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mqtt::config::Host;

    #[test]
    fn command_scope_and_payload_follow_the_subscriptions() {
        let config = MqttConfig {
            broker: "broker.example.invalid".to_owned(),
            port: 1883,
            username: String::new(),
            password: String::new(),
            hosts: vec![Host {
                name: "display".to_owned(),
                address: "192.0.2.10".to_owned(),
            }],
            discovery_prefix: "homeassistant".to_owned(),
        };
        assert_eq!(
            subscriptions(&config),
            [
                ALL_COMMAND,
                SCREEN_COMMANDS,
                "kiosk/display/cmd",
                "kiosk/display/url"
            ],
        );
        for (topic, target) in [
            ("kiosk/cmd", Target::All),
            ("kiosk/display/cmd", Target::Host("display")),
            ("kiosk/display/screena/cmd", Target::Screen("screena")),
        ] {
            let command = parse_command(&config, topic, b" ToGgLe\n", false).unwrap();
            assert_eq!(command.target, target);
            let Action::Power(power) = command.action else {
                panic!("expected a power command");
            };
            assert_eq!(power, PowerCommand::Toggle);
            assert_eq!(power.resolve(true), "off");
            assert_eq!(power.resolve(false), "on");
            assert!(parse_command(&config, topic, b"off", true).is_none());
        }
        let url = "https://content.example.invalid/page?view=display";
        let command = parse_command(&config, "kiosk/display/url", url.as_bytes(), false).unwrap();
        assert_eq!(command.target, Target::Host("display"));
        assert!(matches!(command.action, Action::Url(value) if value == url));
        assert!(parse_command(&config, "kiosk/unknown/cmd", b"on", false).is_none());
        assert!(
            parse_command(&config, "kiosk/display/screena/url", url.as_bytes(), false).is_none()
        );
    }
}
