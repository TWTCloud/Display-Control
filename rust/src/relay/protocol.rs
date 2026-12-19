// SPDX-License-Identifier: AGPL-3.0-only

//! The relay extension's wire shapes, negotiated directions and byte budgets.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value};
use thiserror::Error;
use unicode_general_category::{GeneralCategory, get_general_category};
use uuid::Uuid;

use super::catalogue::{MAX_CATALOGUE_BYTES, MAX_RESOURCES, ResourceAnnouncement, parse_catalogue};
use super::policy::{ControlPorts, valid_resource_id};

pub const MAX_SAFE_INTEGER: i64 = (1_i64 << 53) - 1;
pub const MAX_CONNECTION_CAPABILITIES: usize = 8;
pub const MAX_CONNECTION_CAPABILITY_CHARS: usize = 32;
pub const MAX_HEADERS: usize = 40;
pub const MAX_HEADER_BYTES: usize = 8 * 1024;
pub const MAX_PATH_BYTES: usize = 2048;
pub const MAX_DATA_BYTES: usize = 8192;
pub const MAX_WINDOW: i64 = 8;
pub const MAX_TIMEOUT_MS: i64 = 60_000;
pub const PROVIDE_CAPABILITY: &str = "relay.http.provide";
pub const BROKER_CAPABILITY: &str = "relay.http.broker";
pub const KNOWN_CONNECTION_CAPABILITIES: &[&str] = &[PROVIDE_CAPABILITY, BROKER_CAPABILITY];
pub const RELAY_AGENT_MESSAGES: &[&str] = &[
    "relay.resources",
    "relay.response",
    "relay.data",
    "relay.error",
    "relay.cancel",
];
pub const RELAY_CONTROLLER_MESSAGES: &[&str] = &["relay.request", "relay.credit", "relay.cancel"];
pub const RELAY_MESSAGES: &[&str] = &[
    "relay.resources",
    "relay.request",
    "relay.response",
    "relay.data",
    "relay.error",
    "relay.credit",
    "relay.cancel",
];
pub const RELAY_ERROR_CODES: &[&str] = &[
    "unknown_resource",
    "method_not_allowed",
    "bad_request",
    "target_denied",
    "target_unreachable",
    "target_timeout",
    "target_tls_error",
    "too_large",
    "redirect_refused",
    "busy",
];
pub const RESERVED_MESSAGES: &[&str] = &["relay.body"];

const MAX_FRAME_BYTES: usize = 128 * 1024;
const MAX_ENVELOPE_BYTES: usize = 2 * 1024;
const FORBIDDEN_FIELDS: &[&str] = &[
    "surface_id",
    "output",
    "generation",
    "surfaces",
    "screens",
    "host",
    "port",
    "scheme",
    "url",
    "target_host",
    "target_port",
];

type Fields = Map<String, Value>;
pub type Headers = Vec<(String, String)>;

const INVALID: WireError = WireError::Protocol("invalid_message");
const TOO_LARGE: WireError = WireError::Protocol("message_too_large");

#[derive(Debug, Eq, Error, PartialEq)]
pub enum WireError {
    #[error("{0}")]
    Protocol(&'static str),
    #[error("bad_request")]
    BadRequest { rid: Option<String> },
}

impl WireError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Protocol(code) => code,
            Self::BadRequest { .. } => "bad_request",
        }
    }

    pub fn rid(&self) -> Option<&str> {
        match self {
            Self::BadRequest { rid } => rid.as_deref(),
            Self::Protocol(_) => None,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Direction {
    Agent,
    Controller,
}

pub struct RelayRequest {
    pub rid: String,
    pub resource: String,
    pub method: String,
    pub path: String,
    pub headers: Headers,
    pub window: i64,
    pub timeout_ms: i64,
}

pub struct RelayResponse {
    pub rid: String,
    pub status: u16,
    pub body: bool,
    pub headers: Headers,
}

pub struct RelayData {
    pub rid: String,
    pub seq: i64,
    pub last: bool,
    pub data: Vec<u8>,
}

pub enum RelayMessage {
    Resources(Vec<ResourceAnnouncement>),
    Request(RelayRequest),
    Response(RelayResponse),
    Data(RelayData),
    Credit { rid: String, chunks: i64 },
    Error { rid: String, code: &'static str },
    Cancel { rid: String },
}

pub fn parse_connection_capabilities(
    value: &Value,
    malformed_is_empty: bool,
) -> Result<Vec<String>, WireError> {
    let names = value.as_array().and_then(|values| {
        values
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()
            .filter(|names| valid_declarations(names))
    });
    match names {
        Some(names) => Ok(names.into_iter().map(str::to_owned).collect()),
        None if malformed_is_empty => Ok(Vec::new()),
        None => Err(INVALID),
    }
}

pub fn negotiated_connection_capabilities(
    declared: &[&str],
    supported: &[&str],
) -> BTreeSet<&'static str> {
    if !valid_declarations(declared) || !valid_declarations(supported) {
        return BTreeSet::new();
    }
    KNOWN_CONNECTION_CAPABILITIES
        .iter()
        .copied()
        .filter(|name| declared.contains(name) && supported.contains(name))
        .collect()
}

/// Only an authenticated Docker transport with bound outputs may use the extension.
pub fn relay_allowlist(
    direction: Direction,
    client_kind: &str,
    authenticated: bool,
    attached_outputs: &[&str],
    agent_capabilities: &[&str],
    controller_capabilities: &[&str],
) -> &'static [&'static str] {
    if client_kind != "docker"
        || !authenticated
        || attached_outputs.is_empty()
        || !attached_outputs.iter().all(|output| valid_output(output))
        || !valid_declarations(agent_capabilities)
        || !valid_declarations(controller_capabilities)
        || !agent_capabilities.contains(&PROVIDE_CAPABILITY)
        || !controller_capabilities.contains(&BROKER_CAPABILITY)
    {
        return &[];
    }
    match direction {
        Direction::Agent => RELAY_AGENT_MESSAGES,
        Direction::Controller => RELAY_CONTROLLER_MESSAGES,
    }
}

fn valid_declarations(names: &[&str]) -> bool {
    names.len() <= MAX_CONNECTION_CAPABILITIES
        && names.iter().all(|name| {
            !name.is_empty()
                && name.len() <= MAX_CONNECTION_CAPABILITY_CHARS
                && name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.')
        })
}

fn valid_output(output: &str) -> bool {
    !output.is_empty()
        && output.chars().count() <= 100
        && output.chars().all(|c| {
            matches!(c, '_' | '.' | ':' | '@' | '+' | '-' | '/' | ' ' | '(' | ')')
                || matches!(
                    get_general_category(c),
                    GeneralCategory::UppercaseLetter
                        | GeneralCategory::LowercaseLetter
                        | GeneralCategory::TitlecaseLetter
                        | GeneralCategory::ModifierLetter
                        | GeneralCategory::OtherLetter
                        | GeneralCategory::DecimalNumber
                        | GeneralCategory::LetterNumber
                        | GeneralCategory::OtherNumber
                )
        })
}

/// Only these fields sit outside the common v2 envelope budget.
pub fn payload_fields(kind: &str) -> &'static [&'static str] {
    match kind {
        "relay.resources" => &["resources"],
        "relay.request" => &["headers", "path"],
        "relay.response" => &["headers"],
        "relay.data" => &["data"],
        _ => &[],
    }
}

pub fn clamp_request_limits(window: i64, timeout_ms: i64) -> Result<(i64, i64), WireError> {
    require(
        window.unsigned_abs() <= MAX_SAFE_INTEGER as u64
            && timeout_ms.unsigned_abs() <= MAX_SAFE_INTEGER as u64,
    )?;
    if window < 0 || timeout_ms < 0 {
        return Err(WireError::BadRequest { rid: None });
    }
    Ok((
        window.clamp(1, MAX_WINDOW),
        timeout_ms.clamp(1, MAX_TIMEOUT_MS),
    ))
}

/// Validate a payload from an already decoded v2 message.
pub fn validate_message(message: &Value) -> Result<RelayMessage, WireError> {
    validate_message_with_ports(message, &ControlPorts::new())
}

pub fn validate_message_with_ports(
    message: &Value,
    ports: &ControlPorts,
) -> Result<RelayMessage, WireError> {
    let (fields, kind) = relay_fields(message)?;
    validate_payload(fields, kind, ports)
}

/// Also validate the compact v2 budgets when the caller holds a decoded frame.
pub fn validate_frame(message: &Value) -> Result<RelayMessage, WireError> {
    validate_frame_with_ports(message, &ControlPorts::new())
}

pub fn validate_frame_with_ports(
    message: &Value,
    ports: &ControlPorts,
) -> Result<RelayMessage, WireError> {
    let (fields, kind) = relay_fields(message)?;
    if fields.get("protocol_version").and_then(Value::as_i64) != Some(2) {
        return Err(WireError::Protocol("unsupported_version"));
    }
    size_limit(compact_size(message)?, MAX_FRAME_BYTES)?;
    let payload = payload_fields(kind);
    let envelope = fields
        .iter()
        .filter(|(key, _)| !payload.contains(&key.as_str()))
        .collect::<BTreeMap<_, _>>();
    size_limit(compact_size(&envelope)?, MAX_ENVELOPE_BYTES)?;
    validate_payload(fields, kind, ports)
}

fn relay_fields(message: &Value) -> Result<(&Fields, &str), WireError> {
    let fields = message.as_object().ok_or(INVALID)?;
    let kind = string(fields.get("type"))?;
    require(RELAY_MESSAGES.contains(&kind))?;
    Ok((fields, kind))
}

fn validate_payload(
    fields: &Fields,
    kind: &str,
    ports: &ControlPorts,
) -> Result<RelayMessage, WireError> {
    require(
        FORBIDDEN_FIELDS
            .iter()
            .all(|name| !fields.contains_key(*name)),
    )?;
    if kind == "relay.resources" {
        let value = fields.get("resources").ok_or(INVALID)?;
        size_limit(array(Some(value))?.len(), MAX_RESOURCES)?;
        size_limit(compact_size(value)?, MAX_CATALOGUE_BYTES)?;
        let resources = parse_catalogue(value, ports).map_err(|_| INVALID)?;
        return Ok(RelayMessage::Resources(resources));
    }
    let rid = string(fields.get("rid"))?;
    require(parse_uuid(rid).is_some())?;
    let rid = rid.to_owned();
    match kind {
        "relay.request" => Ok(RelayMessage::Request(request(fields, rid)?)),
        "relay.response" => Ok(RelayMessage::Response(response(fields, rid)?)),
        "relay.data" => Ok(RelayMessage::Data(data(fields, rid)?)),
        "relay.credit" => Ok(RelayMessage::Credit {
            rid,
            chunks: integer(fields.get("chunks"), 1)?,
        }),
        "relay.error" => {
            let code = string(fields.get("code"))?;
            let code = RELAY_ERROR_CODES
                .iter()
                .copied()
                .find(|&allowed| allowed == code)
                .ok_or(INVALID)?;
            Ok(RelayMessage::Error { rid, code })
        }
        "relay.cancel" => Ok(RelayMessage::Cancel { rid }),
        _ => Err(INVALID),
    }
}

fn request(fields: &Fields, rid: String) -> Result<RelayRequest, WireError> {
    let resource = string(fields.get("resource"))?;
    require(valid_resource_id(resource))?;
    let method = string(fields.get("method"))?;
    require(matches!(method, "GET" | "HEAD"))?;
    require(fields.get("body").and_then(Value::as_bool) == Some(false))?;
    let path = string(fields.get("path"))?;
    require(path.starts_with('/') && path.bytes().all(|byte| (33..=126).contains(&byte)))?;
    size_limit(path.len(), MAX_PATH_BYTES)?;
    let headers = headers(fields.get("headers"))?;
    let (window, timeout_ms) = (
        request_integer(fields.get("window").ok_or(INVALID)?)?,
        request_integer(fields.get("timeout_ms").ok_or(INVALID)?)?,
    );
    let (Some(window), Some(timeout_ms)) = (window, timeout_ms) else {
        return Err(WireError::BadRequest { rid: Some(rid) });
    };
    if window < 0 || timeout_ms < 0 {
        return Err(WireError::BadRequest { rid: Some(rid) });
    }
    // Providers clamp these declarations at execution, keeping the decoded values intact.
    Ok(RelayRequest {
        rid,
        resource: resource.to_owned(),
        method: method.to_owned(),
        path: path.to_owned(),
        headers,
        window,
        timeout_ms,
    })
}

fn request_integer(value: &Value) -> Result<Option<i64>, WireError> {
    if let Some(value) = value.as_i64() {
        require(value.unsigned_abs() <= MAX_SAFE_INTEGER as u64)?;
        return Ok(Some(value));
    }
    if let Some(number) = value.as_number() {
        // The arbitrary-precision reader build can retain integers beyond i64.
        require(number.to_string().contains(['.', 'e', 'E']))?;
    }
    Ok(None)
}

fn response(fields: &Fields, rid: String) -> Result<RelayResponse, WireError> {
    let status = integer(fields.get("status"), 200)?;
    require(status <= 599)?;
    let body = fields.get("body").and_then(Value::as_bool).ok_or(INVALID)?;
    Ok(RelayResponse {
        rid,
        status: status as u16,
        body,
        headers: headers(fields.get("headers"))?,
    })
}

fn data(fields: &Fields, rid: String) -> Result<RelayData, WireError> {
    let seq = integer(fields.get("seq"), 0)?;
    let last = fields.get("last").and_then(Value::as_bool).ok_or(INVALID)?;
    let encoded = string(fields.get("data"))?;
    require(encoded.is_ascii())?;
    size_limit(encoded.len(), 4 * MAX_DATA_BYTES.div_ceil(3))?;
    let data = STANDARD.decode(encoded).map_err(|_| INVALID)?;
    require(STANDARD.encode(&data) == encoded)?;
    size_limit(data.len(), MAX_DATA_BYTES)?;
    Ok(RelayData {
        rid,
        seq,
        last,
        data,
    })
}

fn headers(value: Option<&Value>) -> Result<Headers, WireError> {
    let pairs = array(value)?;
    size_limit(pairs.len(), MAX_HEADERS)?;
    let mut total = 0;
    pairs
        .iter()
        .map(|pair| {
            let [name, value] = array(Some(pair))? else {
                return Err(INVALID);
            };
            let name = string(Some(name))?;
            let value = string(Some(value))?;
            require(
                !name.is_empty() && !name.contains(['\r', '\n']) && !value.contains(['\r', '\n']),
            )?;
            total += name.len() + value.len() + 4;
            size_limit(total, MAX_HEADER_BYTES)?;
            Ok((name.to_owned(), value.to_owned()))
        })
        .collect()
}

pub(super) fn parse_uuid(value: &str) -> Option<Uuid> {
    Uuid::parse_str(value).ok().or_else(|| {
        let unwrapped = value.replace("urn:", "").replace("uuid:", "");
        let compact = unwrapped.trim_matches(['{', '}']).replace('-', "");
        if compact.len() != 32 {
            return None;
        }
        Uuid::parse_str(&compact).ok()
    })
}

fn array(value: Option<&Value>) -> Result<&[Value], WireError> {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or(INVALID)
}

fn string(value: Option<&Value>) -> Result<&str, WireError> {
    value.and_then(Value::as_str).ok_or(INVALID)
}

fn integer(value: Option<&Value>, minimum: i64) -> Result<i64, WireError> {
    value
        .and_then(Value::as_i64)
        .filter(|value| (minimum..=MAX_SAFE_INTEGER).contains(value))
        .ok_or(INVALID)
}

fn compact_size(value: &impl serde::Serialize) -> Result<usize, WireError> {
    serde_json::to_vec(value)
        .map(|raw| raw.len())
        .map_err(|_| INVALID)
}

fn require(valid: bool) -> Result<(), WireError> {
    valid.then_some(()).ok_or(INVALID)
}

fn size_limit(size: usize, maximum: usize) -> Result<(), WireError> {
    (size <= maximum).then_some(()).ok_or(TOO_LARGE)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const RID: &str = "00000000-0000-4000-8000-000000000001";

    #[test]
    fn a_request_keeps_declarations_before_provider_clamping() {
        let mut frame = json!({
            "protocol_version": 2, "type": "relay.request", "rid": RID,
            "resource": "lobby", "method": "GET", "path": "/boards/main",
            "headers": [["Accept", "text/html"]], "body": false, "window": 64, "timeout_ms": 1000,
        });
        let Ok(RelayMessage::Request(request)) = validate_frame(&frame) else {
            panic!("expected a validated request");
        };
        assert_eq!(request.resource, "lobby");
        assert_eq!(request.path, "/boards/main");
        assert_eq!(request.window, 64);
        assert_eq!(
            clamp_request_limits(request.window, request.timeout_ms),
            Ok((8, 1000))
        );

        frame["window"] = json!(false);
        let Err(error) = validate_frame(&frame) else {
            panic!("expected a correlatable request error");
        };
        assert_eq!((error.code(), error.rid()), ("bad_request", Some(RID)));
    }

    #[test]
    fn payload_bytes_and_unknown_envelope_fields_have_separate_budgets() {
        let mut frame = json!({
            "protocol_version": 2, "type": "relay.data", "rid": RID,
            "seq": 0, "last": true, "data": STANDARD.encode(vec![b'x'; MAX_DATA_BYTES]),
        });
        let Ok(RelayMessage::Data(chunk)) = validate_frame(&frame) else {
            panic!("expected a validated body chunk");
        };
        assert!(chunk.last);
        assert_eq!(chunk.data.len(), MAX_DATA_BYTES);
        frame["note"] = "é".repeat(MAX_ENVELOPE_BYTES).into();
        assert!(matches!(
            validate_frame(&frame),
            Err(WireError::Protocol("message_too_large"))
        ));
    }

    #[test]
    fn relay_types_require_an_authenticated_docker_link_with_both_capabilities() {
        let denied = relay_allowlist(
            Direction::Controller,
            "docker",
            false,
            &["HDMI-A-1"],
            &[PROVIDE_CAPABILITY],
            &[BROKER_CAPABILITY],
        );
        assert!(denied.is_empty());
        let allowed = relay_allowlist(
            Direction::Controller,
            "docker",
            true,
            &["Écran 1"],
            &[PROVIDE_CAPABILITY],
            &[BROKER_CAPABILITY],
        );
        assert!(allowed.contains(&"relay.request"));
        assert!(!allowed.contains(&"relay.response"));
    }
}
