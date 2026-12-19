// SPDX-License-Identifier: AGPL-3.0-only

use std::env;
use std::net::{IpAddr, Ipv6Addr};
use std::path::PathBuf;

use url::Url;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Role {
    Client,
    Server,
    Both,
}

impl Role {
    pub fn from_environment() -> Result<Self, String> {
        crate::entitlements::Settings::from_environment().map_err(str::to_owned)?;
        let role = match setting("DISPLAY_ROLE", "client")?
            .to_ascii_lowercase()
            .as_str()
        {
            "client" => Self::Client,
            "server" => Self::Server,
            "both" => Self::Both,
            _ => return Err("DISPLAY_ROLE must be client, server, or both".into()),
        };
        let dashboard = setting("DISPLAY_DASHBOARD_OUTPUT", "")?;
        if role == Self::Both {
            let outputs = setting("DISPLAY_OUTPUTS", "")?;
            if dashboard.trim().is_empty() || outputs.split(',').all(|name| name.trim().is_empty())
            {
                return Err(
                    "DISPLAY_ROLE=both requires DISPLAY_DASHBOARD_OUTPUT and DISPLAY_OUTPUTS"
                        .into(),
                );
            }
        } else if !dashboard.trim().is_empty() {
            return Err("DISPLAY_DASHBOARD_OUTPUT is only available with DISPLAY_ROLE=both".into());
        }
        Ok(role)
    }
}

pub(super) struct Settings {
    pub directory: PathBuf,
    pub host: String,
    pub port: u16,
    pub metrics_port: u16,
    pub public_url: String,
    pub controller_url: String,
    pub remote_url: String,
    pub enrolment_token: String,
    pub selected_outputs: Vec<String>,
    pub dashboard_output: String,
    pub agent_name: String,
    pub discovery_cidr: String,
    pub timezone: String,
    pub low_power: bool,
}

impl Settings {
    pub fn from_environment() -> Result<Self, String> {
        let public_url = origin("DISPLAY_PUBLIC_URL", &setting("DISPLAY_PUBLIC_URL", "")?)?;
        let remote_url = origin("DISPLAY_REMOTE_URL", &setting("DISPLAY_REMOTE_URL", "")?)?;
        let enrolment_token = setting("DISPLAY_ENROLMENT_TOKEN", "")?.trim().to_owned();
        if !enrolment_token.is_empty() && remote_url.is_empty() {
            return Err("DISPLAY_ENROLMENT_TOKEN requires DISPLAY_REMOTE_URL".into());
        }
        let signup = setting("DISPLAY_SIGNUP_ENABLED", "")?
            .trim()
            .to_ascii_lowercase();
        if !matches!(signup.as_str(), "" | "true" | "false") {
            return Err("DISPLAY_SIGNUP_ENABLED must be true or false".into());
        }
        let host = setting("DISPLAY_AGENT_HOST", "127.0.0.1")?;
        if !valid_host(&host) {
            return Err("DISPLAY_AGENT_HOST must be an IP address or a hostname".into());
        }
        let directory = match env::var_os("DISPLAY_DATA_DIR") {
            Some(value) if value.is_empty() => PathBuf::from("."),
            Some(value) => value.into(),
            None => PathBuf::from("/var/lib/display-control"),
        };
        Ok(Self {
            directory,
            host,
            port: port("DISPLAY_AGENT_PORT", "8781")?,
            metrics_port: port("DISPLAY_AGENT_METRICS_PORT", "8783")?,
            public_url,
            controller_url: local_origin(&setting("DISPLAY_PUBLIC_HOST", "127.0.0.1")?, 8780),
            remote_url,
            enrolment_token,
            selected_outputs: setting("DISPLAY_OUTPUTS", "")?
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
            dashboard_output: setting("DISPLAY_DASHBOARD_OUTPUT", "")?.trim().to_owned(),
            agent_name: setting("DISPLAY_AGENT_NAME", "")?,
            discovery_cidr: setting("DISPLAY_DISCOVERY_CIDR", "")?.trim().to_owned(),
            timezone: setting("DISPLAY_TIMEZONE", "Europe/Paris")?,
            low_power: setting("DISPLAY_LOW_POWER", "")? == "1",
        })
    }
}

fn setting(name: &str, default: &str) -> Result<String, String> {
    match env::var(name) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => Ok(default.to_owned()),
        Err(env::VarError::NotUnicode(_)) => Err(format!("{name} must be valid UTF-8")),
    }
}

fn port(name: &str, default: &str) -> Result<u16, String> {
    setting(name, default)?
        .trim()
        .parse()
        .map_err(|_| format!("{name} must be an integer port between 0 and 65535"))
}

fn valid_host(host: &str) -> bool {
    host.parse::<IpAddr>().is_ok()
        || (!host.is_empty()
            && host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')))
}

fn origin(name: &str, raw: &str) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    if let Some((scheme, authority)) = value.split_once("://") {
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if scheme.eq_ignore_ascii_case("https")
            && !authority.chars().any(|character| {
                character.is_whitespace()
                    || character.is_control()
                    || matches!(character, '@' | '/' | '\\' | '?' | '#')
            })
            && Url::parse(value).is_ok()
        {
            return Ok(format!("https://{authority}"));
        }
    }
    Err(format!(
        "{name} must be an https origin without path, credentials, query or fragment (e.g. https://display.example.org)"
    ))
}

pub(super) fn local_origin(host: &str, port: u16) -> String {
    if host.parse::<Ipv6Addr>().is_ok() {
        format!("https://[{host}]:{port}")
    } else {
        format!("https://{host}:{port}")
    }
}
