// SPDX-License-Identifier: AGPL-3.0-only

//! Validation shared by resource definitions, public announcements and requests.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::LazyLock;

use ipnet::IpNet;
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};
use thiserror::Error;
use url::Url;

pub const MAX_TARGET_BYTES: usize = 2048;
pub const MAX_LABEL_CHARS: usize = 100;
pub const SAFE_METHODS: [&str; 2] = ["GET", "HEAD"];
pub const DEFAULT_CONTROL_PORTS: [u16; 5] = [8780, 8781, 8782, 8783, 8784];
pub type ControlPorts = BTreeSet<u16>;

const CONTROL_PORT_VARIABLES: [&str; 5] = [
    "DISPLAY_SERVER_PORT",
    "DISPLAY_AGENT_PORT",
    "DISPLAY_SERVER_METRICS_PORT",
    "DISPLAY_AGENT_METRICS_PORT",
    "DISPLAY_RELAY_PORT",
];
const RESOURCE_FIELDS: &[&str] = &[
    "id",
    "label",
    "url",
    "paths",
    "methods",
    "allow_loopback",
    "networks",
    "tls_fingerprint",
];
pub static DEFAULT_NETWORKS: LazyLock<Vec<IpNet>> =
    LazyLock::new(|| networks(&["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7"]));

static DENIED_NETWORKS: LazyLock<Vec<(IpNet, &'static str)>> = LazyLock::new(|| {
    [
        ("0.0.0.0/8", "unspecified"),
        ("::/128", "unspecified"),
        ("169.254.0.0/16", "link_local"),
        ("fe80::/10", "link_local"),
        ("100.100.100.200/32", "metadata"),
        ("192.0.0.192/32", "metadata"),
        ("168.63.129.16/32", "metadata"),
        ("fd00:ec2::254/128", "metadata"),
        ("224.0.0.0/4", "multicast"),
        ("ff00::/8", "multicast"),
        ("240.0.0.0/4", "reserved"),
        ("fec0::/10", "reserved"),
        ("::/8", "reserved"),
    ]
    .into_iter()
    .map(|(network, reason)| (network.parse().expect("static relay network"), reason))
    .collect()
});

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("{field}")]
pub struct InvalidResource {
    pub field: &'static str,
}

impl InvalidResource {
    pub const fn new(field: &'static str) -> Self {
        Self { field }
    }
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("{code}")]
pub struct RelayError {
    pub code: &'static str,
    pub reason: &'static str,
}

impl RelayError {
    pub const fn new(code: &'static str) -> Self {
        Self { code, reason: code }
    }

    pub const fn with_reason(code: &'static str, reason: &'static str) -> Self {
        Self { code, reason }
    }
}

const BAD_REQUEST: RelayError = RelayError::new("bad_request");
const REDIRECT_REFUSED: RelayError = RelayError::new("redirect_refused");

#[derive(Clone, Copy, Eq, PartialEq)]
enum Scheme {
    Http,
    Https,
}

impl Scheme {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "http" => Some(Self::Http),
            "https" => Some(Self::Https),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    fn port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

/// A checked declaration. Credentials and private coordinates stay out of Debug output.
#[derive(Clone)]
pub struct Resource {
    id: String,
    label: String,
    scheme: Scheme,
    host: String,
    port: u16,
    start: String,
    paths: Vec<String>,
    methods: BTreeSet<String>,
    allow_loopback: bool,
    networks: Vec<IpNet>,
    tls_fingerprint: String,
}

impl Resource {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn scheme(&self) -> &str {
        self.scheme.as_str()
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn start(&self) -> &str {
        &self.start
    }

    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    pub fn methods(&self) -> &BTreeSet<String> {
        &self.methods
    }

    pub fn allow_loopback(&self) -> bool {
        self.allow_loopback
    }

    pub fn networks(&self) -> &[IpNet] {
        &self.networks
    }

    pub fn tls_fingerprint(&self) -> &str {
        &self.tls_fingerprint
    }

    pub fn address(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }

    pub fn host_header(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == self.scheme.port() {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    pub fn origin(&self) -> String {
        format!("{}://{}", self.scheme(), self.host_header())
    }
}

pub fn control_ports(
    mut environ: impl FnMut(&str) -> Option<OsString>,
) -> Result<ControlPorts, InvalidResource> {
    let mut ports = DEFAULT_CONTROL_PORTS.into_iter().collect::<ControlPorts>();
    for variable in CONTROL_PORT_VARIABLES {
        if let Some(value) = environ(variable) {
            let port = value
                .to_str()
                .and_then(|value| port(value.trim().trim_start_matches('0')))
                .ok_or_else(|| InvalidResource::new("ports"))?;
            ports.insert(port);
        }
    }
    Ok(ports)
}

pub fn control_ports_from_env() -> Result<ControlPorts, InvalidResource> {
    control_ports(|name| std::env::var_os(name))
}

pub fn parse_resource(
    entry: &Value,
    control_ports: &ControlPorts,
) -> Result<Resource, InvalidResource> {
    let fields = entry
        .as_object()
        .ok_or_else(|| InvalidResource::new("fields"))?;
    if fields.contains_key("methods_by_path") {
        return Err(InvalidResource::new("methods_by_path"));
    }
    if fields
        .keys()
        .any(|key| !RESOURCE_FIELDS.contains(&key.as_str()))
    {
        return Err(InvalidResource::new("fields"));
    }
    let id = string(fields, "id", None)?;
    if !valid_resource_id(id) {
        return Err(InvalidResource::new("id"));
    }
    let (scheme, host, port, start) = declared_url(string(fields, "url", None)?)?;
    if DEFAULT_CONTROL_PORTS.contains(&port) || control_ports.contains(&port) {
        return Err(InvalidResource::new("url"));
    }
    let allow_loopback = fields
        .get("allow_loopback")
        .map(Value::as_bool)
        .unwrap_or(Some(false))
        .ok_or_else(|| InvalidResource::new("allow_loopback"))?;
    let fingerprint = string(fields, "tls_fingerprint", Some(""))?;
    if !fingerprint.is_empty()
        && (scheme != Scheme::Https
            || fingerprint.len() != 64
            || !fingerprint.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(InvalidResource::new("tls_fingerprint"));
    }
    let resource = Resource {
        id: id.to_owned(),
        label: label(string(fields, "label", Some(""))?, id)?,
        scheme,
        host,
        port,
        start,
        paths: paths(fields.get("paths"))?,
        methods: methods(fields.get("methods"))?,
        allow_loopback,
        networks: declared_networks(fields.get("networks"))?,
        tls_fingerprint: fingerprint.to_ascii_lowercase(),
    };
    check_target(&resource, resource.start()).map_err(|_| InvalidResource::new("url"))?;
    if let Some(address) = resource.address() {
        check_address(&resource, address).map_err(|_| InvalidResource::new("url"))?;
    }
    Ok(resource)
}

pub(crate) fn valid_resource_id(value: &str) -> bool {
    fn alphanumeric(c: u8) -> bool {
        c.is_ascii_lowercase() || c.is_ascii_digit()
    }
    let mut bytes = value.bytes();
    value.len() <= 32
        && bytes.next().is_some_and(alphanumeric)
        && bytes.all(|c| alphanumeric(c) || c == b'-')
}

fn string<'a>(
    fields: &'a Map<String, Value>,
    key: &'static str,
    default: Option<&'a str>,
) -> Result<&'a str, InvalidResource> {
    fields
        .get(key)
        .map(Value::as_str)
        .unwrap_or(default)
        .ok_or_else(|| InvalidResource::new(key))
}

fn label(value: &str, default: &str) -> Result<String, InvalidResource> {
    if value.chars().count() > MAX_LABEL_CHARS {
        return Err(InvalidResource::new("label"));
    }
    let cleaned: String = value
        .chars()
        .filter(|&c| !c.is_control() && !matches!(
            c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        ))
        .collect();
    Ok(if cleaned.is_empty() {
        default.to_owned()
    } else {
        cleaned
    })
}

fn declared_url(value: &str) -> Result<(Scheme, String, u16, String), InvalidResource> {
    let error = InvalidResource::new("url");
    if value.len() > MAX_TARGET_BYTES || !safe_location(value) {
        return Err(error);
    }
    let (scheme, rest) = value.split_once("://").ok_or(error)?;
    let scheme = Scheme::parse(scheme).ok_or(error)?;
    let (host, port, target) = authority_target(rest, scheme).ok_or(error)?;
    Ok((scheme, host, port, target))
}

fn authority_target(value: &str, scheme: Scheme) -> Option<(String, u16, String)> {
    let end = value.find(['/', '?']).unwrap_or(value.len());
    let (authority, target) = value.split_at(end);
    let (host, port) = authority_parts(authority, scheme)?;
    let target = if target.starts_with('/') {
        target.to_owned()
    } else {
        format!("/{target}")
    };
    Some((host, port, target))
}

fn authority_parts(value: &str, scheme: Scheme) -> Option<(String, u16)> {
    let (host, port_part) = if let Some(value) = value.strip_prefix('[') {
        let (host, port_part) = value.split_once(']')?;
        (ipv6_text(host.parse::<Ipv6Addr>().ok()?), port_part)
    } else {
        let host_end = value.find(':').unwrap_or(value.len());
        let (host, port_part) = value.split_at(host_end);
        (host_name(host)?, port_part)
    };
    let port = if port_part.is_empty() {
        scheme.port()
    } else {
        port(port_part.strip_prefix(':')?)?
    };
    Some((host, port))
}

fn port(text: &str) -> Option<u16> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse::<u16>().ok().filter(|&port| port > 0)
}

fn host_name(host: &str) -> Option<String> {
    if host.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return host
            .parse::<Ipv4Addr>()
            .ok()
            .map(|address| address.to_string());
    }
    let host = host.to_ascii_lowercase();
    let name = host.strip_suffix('.').unwrap_or(&host);
    let final_label = name.rsplit('.').next()?;
    let numeric_final = final_label.bytes().all(|c| c.is_ascii_digit())
        || final_label
            .strip_prefix("0x")
            .is_some_and(|label| label.bytes().all(|c| c.is_ascii_hexdigit()));
    (host.len() <= 253 && !numeric_final && name.split('.').all(valid_dns_label)).then_some(host)
}

fn valid_dns_label(label: &str) -> bool {
    fn alphanumeric(c: u8) -> bool {
        c.is_ascii_lowercase() || c.is_ascii_digit()
    }
    let bytes = label.as_bytes();
    bytes.len() <= 63
        && bytes.first().copied().is_some_and(alphanumeric)
        && bytes.last().copied().is_some_and(alphanumeric)
        && bytes.iter().all(|&c| alphanumeric(c) || c == b'-')
}

fn ipv6_text(address: Ipv6Addr) -> String {
    if address.to_ipv4_mapped().is_some() {
        let segments = address.segments();
        format!("::ffff:{:x}:{:x}", segments[6], segments[7])
    } else {
        address.to_string()
    }
}

/// Canonical CIDR spelling shared with the Python public catalogue.
pub fn network_text(network: &IpNet) -> String {
    match network.addr() {
        IpAddr::V4(_) => network.to_string(),
        IpAddr::V6(address) => format!("{}/{}", ipv6_text(address), network.prefix_len()),
    }
}

fn paths(value: Option<&Value>) -> Result<Vec<String>, InvalidResource> {
    let Some(value) = value else {
        return Ok(vec!["/".to_owned()]);
    };
    let error = InvalidResource::new("paths");
    let values = value
        .as_array()
        .filter(|paths| !paths.is_empty())
        .ok_or(error)?;
    values
        .iter()
        .map(|value| {
            let path = value.as_str().ok_or(error)?;
            let valid_prefix_byte =
                |c: u8| c.is_ascii_alphanumeric() || b"._~!$&'()*+,=:/-".contains(&c);
            if path.len() > MAX_TARGET_BYTES
                || !path.starts_with('/')
                || !path.bytes().all(valid_prefix_byte)
                || (path != "/" && (path.ends_with('/') || path.contains("//")))
                || path.split('/').any(|part| matches!(part, "." | ".."))
            {
                return Err(error);
            }
            Ok(path.to_owned())
        })
        .collect()
}

fn methods(value: Option<&Value>) -> Result<BTreeSet<String>, InvalidResource> {
    let Some(value) = value else {
        return Ok(SAFE_METHODS.into_iter().map(str::to_owned).collect());
    };
    let error = InvalidResource::new("methods");
    let values = value
        .as_array()
        .filter(|methods| !methods.is_empty())
        .ok_or(error)?;
    let mut methods = BTreeSet::new();
    for value in values {
        let method = value.as_str().ok_or(error)?;
        if !SAFE_METHODS.contains(&method) || !methods.insert(method.to_owned()) {
            return Err(error);
        }
    }
    Ok(methods)
}

fn networks(text: &[&str]) -> Vec<IpNet> {
    text.iter()
        .map(|value| value.parse().expect("static relay network"))
        .collect()
}

fn declared_networks(value: Option<&Value>) -> Result<Vec<IpNet>, InvalidResource> {
    let Some(value) = value else {
        return Ok(DEFAULT_NETWORKS.to_vec());
    };
    let error = InvalidResource::new("networks");
    let values = value.as_array().ok_or(error)?;
    if values.is_empty() {
        return Ok(DEFAULT_NETWORKS.to_vec());
    }
    values
        .iter()
        .map(|value| {
            let text = value.as_str().ok_or(error)?;
            let (address, prefix) = text.split_once('/').ok_or(error)?;
            if !address
                .bytes()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, b':' | b'.'))
                || prefix.len() > 3
                || !prefix.bytes().all(|c| c.is_ascii_digit())
            {
                return Err(error);
            }
            let address: IpAddr = address.parse().map_err(|_| error)?;
            let prefix: u8 = prefix.parse().map_err(|_| error)?;
            let network = IpNet::new(address, prefix).map_err(|_| error)?;
            if prefix == 0 || network.network() != address {
                return Err(error);
            }
            Ok(network)
        })
        .collect()
}

/// The dialer retains the IPv6 scope when validating a resolved socket address.
pub fn check_socket_address(resource: &Resource, address: SocketAddr) -> Result<(), RelayError> {
    if matches!(address, SocketAddr::V6(v6) if v6.scope_id() != 0) {
        return Err(RelayError::with_reason("target_denied", "link_local"));
    }
    check_address(resource, address.ip())
}

pub fn check_address(resource: &Resource, address: IpAddr) -> Result<(), RelayError> {
    let mut network_views = Vec::new();
    // Apply the absolute address rules to every view before matching a declared network.
    for (view, embedded) in address_views(address) {
        if view.is_loopback() {
            if embedded || !resource.allow_loopback {
                return Err(RelayError::with_reason("target_denied", "loopback"));
            }
            continue;
        }
        if let Some((_, reason)) = DENIED_NETWORKS
            .iter()
            .find(|(network, _)| network.contains(&view))
        {
            return Err(RelayError::with_reason("target_denied", reason));
        }
        network_views.push(view);
    }
    if network_views.iter().any(|view| {
        !resource
            .networks
            .iter()
            .any(|network| network.contains(view))
    }) {
        return Err(RelayError::with_reason("target_denied", "outside_networks"));
    }
    Ok(())
}

/// A screen can be on any network the controller reaches, IPv6 links included. On the
/// controller's own machine, only its agent is a screen.
pub fn is_display_address(address: SocketAddr, agent_port: u16) -> bool {
    address_views(address.ip())
        .into_iter()
        .all(|(view, embedded)| match view {
            view if view.is_loopback() => !embedded && address.port() == agent_port,
            IpAddr::V6(view) if view.is_unicast_link_local() => true,
            view => !DENIED_NETWORKS
                .iter()
                .any(|(network, _)| network.contains(&view)),
        })
}

fn address_views(address: IpAddr) -> Vec<(IpAddr, bool)> {
    let IpAddr::V6(v6) = address else {
        return vec![(address, false)];
    };
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return vec![(IpAddr::V4(mapped), true)];
    }
    let segments = v6.segments();
    let mut views = vec![(address, false)];
    if segments[0] == 0x2002 {
        views.push((embedded_address(segments[1], segments[2]), true));
    } else if segments[0] == 0x2001 && segments[1] == 0 {
        views.push((embedded_address(segments[2], segments[3]), true));
        views.push((embedded_address(!segments[6], !segments[7]), true));
    }
    views
}

fn embedded_address(first: u16, second: u16) -> IpAddr {
    let [a, b] = first.to_be_bytes();
    let [c, d] = second.to_be_bytes();
    Ipv4Addr::new(a, b, c, d).into()
}

pub fn check_method(resource: &Resource, method: &str) -> Result<(), RelayError> {
    if resource.methods.contains(method) {
        Ok(())
    } else {
        Err(RelayError::new("method_not_allowed"))
    }
}

/// Validate the request target and preserve the original bytes for forwarding.
pub fn check_target<'a>(resource: &Resource, target: &'a str) -> Result<&'a str, RelayError> {
    if target.len() > MAX_TARGET_BYTES
        || !target.starts_with('/')
        || target.starts_with("//")
        || !valid_target_bytes(target)
    {
        return Err(BAD_REQUEST);
    }
    let (path, _) = split_query(target);
    if path.contains('@') || encoded_contains(path, &[b'/', b'\\', 0]) {
        return Err(BAD_REQUEST);
    }
    let decoded = percent_decode_str(path)
        .decode_utf8()
        .map_err(|_| BAD_REQUEST)?;
    if decoded.contains('@')
        || decoded.chars().any(|c| c.is_control())
        || encoded_contains(&decoded, &[b'.', b'/', b'\\', 0])
    {
        return Err(BAD_REQUEST);
    }
    let segments: Vec<_> = decoded[1..].split('/').collect();
    if segments.iter().any(|part| {
        let segment = part.split_once(';').map_or(*part, |(part, _)| part);
        matches!(segment, "." | "..")
    }) {
        return Err(BAD_REQUEST);
    }
    if !resource
        .paths
        .iter()
        .any(|prefix| prefix == "/" || head_matches(&segments, prefix[1..].split('/')))
    {
        return Err(RelayError::with_reason("target_denied", "outside_paths"));
    }
    Ok(target)
}

fn valid_target_bytes(target: &str) -> bool {
    let mut bytes = target.bytes();
    while let Some(c) = bytes.next() {
        match c {
            b'%' => {
                if !bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                    || !bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                {
                    return false;
                }
            }
            b'!' | b'$' | b'&'..=b';' | b'=' | b'?'..=b'[' | b']'..=b'~' => {}
            _ => return false,
        }
    }
    true
}

fn encoded_contains(path: &str, forbidden: &[u8]) -> bool {
    path.as_bytes().windows(3).any(|window| {
        if let [b'%', high, low] = window
            && let (Some(high), Some(low)) = (
                char::from(*high).to_digit(16),
                char::from(*low).to_digit(16),
            )
        {
            forbidden.contains(&((high * 16 + low) as u8))
        } else {
            false
        }
    })
}

fn head_matches<'a>(segments: &[&str], mut prefix: impl Iterator<Item = &'a str>) -> bool {
    let mut available = segments.iter().copied();
    prefix.all(|part| available.next() == Some(part))
}

fn safe_location(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|c| (b'!'..=b'~').contains(&c))
        && !value.contains(['\\', '@', '#'])
}

/// Resolve a location as a same-origin relative redirect and revalidate the raw result.
pub fn rewrite_location(
    resource: &Resource,
    request_target: &str,
    location: &str,
) -> Result<String, RelayError> {
    if !safe_location(location) {
        return Err(REDIRECT_REFUSED);
    }
    check_target(resource, request_target).map_err(|_| REDIRECT_REFUSED)?;

    let origin = resource.origin();
    let base = Url::parse(&format!("{origin}{request_target}")).map_err(|_| REDIRECT_REFUSED)?;
    let resolved = base.join(location).map_err(|_| REDIRECT_REFUSED)?;
    if resolved.origin() != base.origin() {
        return Err(REDIRECT_REFUSED);
    }
    // Keep the original escaped path and query for the policy and the response.
    let reference = same_scheme_reference(location, resource.scheme)?;
    let target = if let Some(authority) = reference.strip_prefix("//") {
        let (host, port, target) =
            authority_target(authority, resource.scheme).ok_or(REDIRECT_REFUSED)?;
        if host != resource.host || port != resource.port {
            return Err(REDIRECT_REFUSED);
        }
        let (path, query) = split_query(&target);
        with_query(path, query)
    } else {
        relative_target(request_target, reference)
    };
    check_target(resource, &target).map_err(|_| REDIRECT_REFUSED)?;
    Ok(target)
}

fn same_scheme_reference(location: &str, scheme: Scheme) -> Result<&str, RelayError> {
    let Some((prefix, suffix)) = location.split_once(':') else {
        return Ok(location);
    };
    if prefix.contains(['/', '?']) {
        return Ok(location);
    }
    if !prefix.eq_ignore_ascii_case(scheme.as_str()) {
        return Err(REDIRECT_REFUSED);
    }
    Ok(suffix)
}

fn relative_target(base: &str, reference: &str) -> String {
    let (base_path, base_query) = split_query(base);
    let (path, query) = split_query(reference);
    if path.is_empty() {
        return with_query(base_path, query.or(base_query));
    }
    let absolute = path.starts_with('/');
    let raw = if absolute {
        path.to_owned()
    } else {
        let directory = base_path
            .rsplit_once('/')
            .map_or("", |(directory, _)| directory);
        format!("{directory}/{path}")
    };
    let mut segments: Vec<_> = raw[1..].split('/').collect();
    if !absolute && segments.len() > 1 {
        let last = segments.pop().unwrap_or_default();
        segments.retain(|segment| !segment.is_empty());
        segments.push(last);
    }
    let ends_in_dot = segments
        .last()
        .is_some_and(|&segment| matches!(segment, "." | ".."));
    let mut resolved = Vec::new();
    for segment in segments {
        match segment {
            ".." => {
                resolved.pop();
            }
            "." => {}
            name => resolved.push(name),
        }
    }
    if ends_in_dot {
        resolved.push("");
    }
    with_query(&format!("/{}", resolved.join("/")), query)
}

fn split_query(target: &str) -> (&str, Option<&str>) {
    match target.split_once('?') {
        Some((path, "")) => (path, None),
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    }
}

fn with_query(path: &str, query: Option<&str>) -> String {
    match query {
        Some(query) => format!("{path}?{query}"),
        None => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn declared_scope_selects_the_allowed_path_method_and_network() {
        let declaration = json!({
            "id": "lobby",
            "url": "https://display.example.test/boards/main?page=1",
            "paths": ["/boards"],
            "methods": ["GET"],
            "networks": ["10.17.0.0/24"],
        });
        let resource = parse_resource(&declaration, &ControlPorts::new()).unwrap();
        assert_eq!(resource.label(), "lobby");
        assert_eq!(resource.origin(), "https://display.example.test");
        assert_eq!(resource.start(), "/boards/main?page=1");
        assert!(check_method(&resource, "GET").is_ok());
        assert_eq!(
            check_method(&resource, "HEAD").unwrap_err().code,
            "method_not_allowed"
        );
        assert!(check_address(&resource, "10.17.0.20".parse().unwrap()).is_ok());
        let outside = check_address(&resource, "10.19.0.20".parse().unwrap()).unwrap_err();
        assert_eq!(outside.reason, "outside_networks");
        assert_eq!(
            check_target(&resource, "/boards/night?page=2").unwrap(),
            "/boards/night?page=2"
        );
        assert_eq!(
            check_target(&resource, "/settings").unwrap_err().reason,
            "outside_paths"
        );
    }

    #[test]
    fn a_display_is_on_a_network_or_is_the_agent_of_this_machine() {
        let accepted = |address: &str| is_display_address(address.parse().unwrap(), 8781);
        for address in [
            "192.168.1.20:8781",
            "10.0.0.4:9000",
            "100.64.0.7:8781",
            "192.0.2.11:8781",
            "[fd12:3456::20]:8781",
            "[2001:db8::20]:8781",
            "[fe80::20%2]:8781",
            "[::ffff:192.168.1.20]:8781",
            "127.0.0.1:8781",
            "[::1]:8781",
        ] {
            assert!(accepted(address), "{address}");
        }
        for address in [
            "127.0.0.1:8782",
            "127.8.0.1:443",
            "[::1]:443",
            "[::ffff:127.0.0.1]:8781",
            "0.0.0.0:8781",
            "[::]:8781",
            "169.254.169.254:443",
            "[::ffff:169.254.169.254]:443",
            "[64:ff9b::a9fe:a9fe]:443",
            "[2002:a9fe:a9fe::]:443",
            "[fd00:ec2::254]:443",
            "224.0.0.251:8781",
            "255.255.255.255:8781",
            "[ff02::1]:8781",
        ] {
            assert!(!accepted(address), "{address}");
        }
    }

    #[test]
    fn redirects_stay_relative_and_preserve_the_validated_query() {
        let resource = parse_resource(
            &json!({
                "id": "lobby",
                "url": "https://display.example.test/boards/main",
                "paths": ["/boards"],
            }),
            &ControlPorts::new(),
        )
        .unwrap();
        let base = resource.start();
        assert_eq!(
            rewrite_location(&resource, base, "night?filter=a%20b").unwrap(),
            "/boards/night?filter=a%20b"
        );
        assert_eq!(
            rewrite_location(
                &resource,
                base,
                "https://display.example.test:443/boards/day"
            )
            .unwrap(),
            "/boards/day"
        );
        assert_eq!(
            rewrite_location(&resource, base, "https://other.example.test/boards/day"),
            Err(REDIRECT_REFUSED)
        );
    }
}
