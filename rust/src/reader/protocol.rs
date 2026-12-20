// SPDX-License-Identifier: AGPL-3.0-only

//! Reader v2 wire shapes, message directions and transmission budgets.

use std::collections::HashSet;

use serde_json::{Map, Value};
use thiserror::Error;
use unicode_general_category::{GeneralCategory, get_general_category};
use uuid::Uuid;

use crate::updates::{ScopedUpdatePreference, UPDATE_PREFERENCE_CAPABILITY};

mod json;
#[cfg(test)]
mod tests;

pub const PROTOCOL_VERSION: i64 = 2;
pub const PROTOCOL_MINOR: i64 = 0;
pub const WS_PATH: &str = "/v2/readers/ws";
pub const MAX_FRAME_BYTES: usize = 128 * 1024;
pub const MAX_ENVELOPE_BYTES: usize = 2 * 1024;
pub const MAX_ANNOUNCEMENT_BYTES: usize = 3 * 1024;
pub const MAX_STATE_BYTES: usize = 5 * 1024;
pub const MAX_SURFACES: usize = 16;
pub const MAX_CAPABILITIES: usize = 32;
pub const MAX_CAPABILITY_CHARS: usize = 64;
pub const MAX_VERSION_BYTES: usize = 100;
pub const MAX_URL_BYTES: usize = 4096;
pub const MAX_TOKEN_CHARS: usize = 200;
pub const MAX_SAFE_INTEGER: i64 = (1_i64 << 53) - 1;
pub const HELLO_TIMEOUT: u64 = 5;
pub const HEARTBEAT_SECONDS: u64 = 20;
pub const OFFLINE_AFTER_SECONDS: u64 = 60;
pub const LINK_SILENCE_SECONDS: u64 = 45;
pub const CODE_ALPHABET: &str = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
pub const CODE_LENGTH: usize = 8;

pub const CLIENT_MESSAGES: &[&str] = &[
    "hello",
    "heartbeat",
    "release",
    "state_ack",
    "command_received",
    "command_result",
];
pub const CONTROLLER_MESSAGES: &[&str] = &[
    "welcome",
    "code",
    "enrolled",
    "snapshot",
    "state",
    "heartbeat_ack",
    "command",
    "execute_grant",
    "revoked",
    "error",
];
pub const ERROR_CODES: &[&str] = &[
    "invalid_message",
    "message_too_large",
    "unsupported_version",
    "hello_timeout",
    "nothing_to_serve",
    "too_many_pending",
    "enrolment_token_invalid",
    "origin_refused",
    "invalid_ticket",
    "session_expired",
    "revoked",
    "already_open",
    "stale_generation",
    "invalid_csrf",
    "too_many_attempts",
    "too_many_pairings",
    "capability_missing",
    "stale_revision",
    "invalid_url",
    "url_credentials_forbidden",
    "https_url_required",
    "url_forbidden_origin",
    "display_offline",
    "display_off",
    "command_conflict",
    "command_unknown",
    "screen_limit_reached",
    "subscription_lapsed",
    "entitlements_unavailable",
];

const CONNECTION_MESSAGES: &[&str] = &["hello", "welcome", "heartbeat", "heartbeat_ack", "release"];
const MAX_CONNECTION_CAPABILITIES: usize = 8;
const MAX_CONNECTION_CAPABILITY_CHARS: usize = 32;
const MAX_OUTPUT_CHARS: usize = 100;
const INVALID: ProtocolError = ProtocolError::new("invalid_message");
const TOO_LARGE: ProtocolError = ProtocolError::new("message_too_large");
const UNSUPPORTED: ProtocolError = ProtocolError::new("unsupported_version");

pub type Fields = Map<String, Value>;

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("{code}")]
pub struct ProtocolError {
    pub code: &'static str,
}

impl ProtocolError {
    pub const fn new(code: &'static str) -> Self {
        Self { code }
    }

    pub const fn code(self) -> &'static str {
        self.code
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientKind {
    Web,
    Docker,
}

impl ClientKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Docker => "docker",
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct SurfaceAnnouncement {
    pub output: String,
    pub capabilities: Vec<String>,
    pub applied_revision: i64,
    pub screen_token: String,
}

#[derive(Clone, Eq, PartialEq)]
pub struct HelloV2 {
    pub client_kind: ClientKind,
    pub protocol_minor: i64,
    pub application_version: String,
    pub build_id: String,
    pub instance: String,
    pub surfaces: Vec<SurfaceAnnouncement>,
    pub agent_id: String,
    pub hostname: String,
    pub enrolment_token: String,
    pub ticket: String,
    pub connection_capabilities: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AckStatus {
    Applied,
    Failed,
}

impl AckStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderStatus {
    Unknown,
    Loading,
    ReadyCooperative,
    ErrorObserved,
}

impl RenderStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Loading => "loading",
            Self::ReadyCooperative => "ready_cooperative",
            Self::ErrorObserved => "error_observed",
        }
    }

    fn parse(value: &Value) -> Result<Self, ProtocolError> {
        match value.as_str() {
            Some("unknown") => Ok(Self::Unknown),
            Some("loading") => Ok(Self::Loading),
            Some("ready_cooperative") => Ok(Self::ReadyCooperative),
            Some("error_observed") => Ok(Self::ErrorObserved),
            _ => Err(INVALID),
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct StateAck {
    pub output: String,
    pub generation: i64,
    pub revision: i64,
    pub status: AckStatus,
    pub render: Option<RenderStatus>,
    pub error: Option<String>,
}

#[derive(Clone, Eq, PartialEq)]
pub struct CommandIdentity {
    pub output: String,
    pub generation: i64,
    pub command_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandStatus {
    Applied,
    Failed,
    Unknown,
}

impl CommandStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct CommandResult {
    pub identity: CommandIdentity,
    pub status: CommandStatus,
    pub error: Option<String>,
}

#[derive(Clone, Eq, PartialEq)]
pub enum ClientMessage {
    Hello(HelloV2),
    Heartbeat,
    Release,
    StateAck(StateAck),
    CommandReceived(CommandIdentity),
    CommandResult(CommandResult),
}

/// Read a text frame in the caller's direction and negotiated allowlist.
pub fn decode(raw: &str, allowed: &[&str]) -> Result<Value, ProtocolError> {
    let message = parse_frame(raw)?;
    validate(&message, |kind| allowed.contains(&kind), false)?;
    Ok(message)
}

pub fn decode_client(raw: &str) -> Result<ClientMessage, ProtocolError> {
    decode_client_value(&parse_frame(raw)?)
}

/// Validate a client message carried in an HTTP fallback request.
pub fn decode_client_value(message: &Value) -> Result<ClientMessage, ProtocolError> {
    validate(message, |kind| CLIENT_MESSAGES.contains(&kind), false)?.ok_or(INVALID)
}

/// Size of one message in the historical HTTP sync batch accounting.
pub fn sync_message_size(message: &Value) -> Result<usize, ProtocolError> {
    json::sync_size(message)
}

pub fn parse_hello(message: &Value) -> Result<HelloV2, ProtocolError> {
    match validate(message, |kind| kind == "hello", false)? {
        Some(ClientMessage::Hello(hello)) => Ok(hello),
        _ => Err(INVALID),
    }
}

pub fn encode(kind: &str, fields: Fields) -> Result<String, ProtocolError> {
    json::compact(&encode_value(kind, fields)?)
}

pub fn encode_value(kind: &str, fields: Fields) -> Result<Value, ProtocolError> {
    require(!fields.contains_key("type"))?;
    let mut message = Fields::new();
    message.insert("protocol_version".to_owned(), PROTOCOL_VERSION.into());
    message.extend(fields);
    message.insert("type".to_owned(), kind.into());
    let message = Value::Object(message);
    validate(&message, |candidate| candidate == kind, true)?;
    Ok(message)
}

/// Received welcomes treat malformed connection capability declarations as empty.
pub fn welcome_connection_capabilities(message: &Value) -> Result<Vec<String>, ProtocolError> {
    validate(message, |kind| kind == "welcome", false)?;
    let Some(value) = message.get("capabilities") else {
        return Ok(Vec::new());
    };
    Ok(connection_capabilities(value).unwrap_or_default())
}

pub(crate) fn parse_frame(raw: &str) -> Result<Value, ProtocolError> {
    if raw.len() > MAX_FRAME_BYTES {
        return Err(TOO_LARGE);
    }
    json::parse(raw)
}

fn validate(
    message: &Value,
    allowed: impl FnOnce(&str) -> bool,
    local_encoding: bool,
) -> Result<Option<ClientMessage>, ProtocolError> {
    let fields = message.as_object().ok_or(INVALID)?;
    let kind = string(fields.get("type"))?;
    let client = CLIENT_MESSAGES.contains(&kind);
    let known = client || CONTROLLER_MESSAGES.contains(&kind);
    require(allowed(kind) && (known || extension_name(kind)) && kind != "relay.body")?;
    if integer(fields.get("protocol_version"), 0).ok() != Some(PROTOCOL_VERSION) {
        return Err(UNSUPPORTED);
    }
    check_sizes(message, fields, kind)?;

    // The relay lot registers its exact validators and catalogue before adding
    // these types to a direction's allowlist.
    require(!matches!(
        kind,
        "relay.resources"
            | "relay.request"
            | "relay.response"
            | "relay.data"
            | "relay.credit"
            | "relay.error"
            | "relay.cancel"
    ))?;
    if known {
        require(
            matches!(kind, "hello" | "welcome" | "snapshot") || !fields.contains_key("surfaces"),
        )?;
        require(kind == "enrolled" || !fields.contains_key("screens"))?;
    }
    require(!client || !fields.contains_key("surface_id"))?;
    if CONNECTION_MESSAGES.contains(&kind) {
        require(absent(fields, &["output", "generation"]))?;
    }
    if local_encoding
        && kind == "welcome"
        && let Some(capabilities) = fields.get("capabilities")
    {
        connection_capabilities(capabilities)?;
    }
    validate_kind(fields, kind)
}

fn check_sizes(message: &Value, fields: &Fields, kind: &str) -> Result<(), ProtocolError> {
    size_limit(json::size(message)?, MAX_FRAME_BYTES)?;
    let payload: &[&str] = match kind {
        "hello" | "welcome" | "snapshot" => &["surfaces"],
        "relay.resources" => &["resources"],
        "relay.request" => &["headers", "path"],
        "relay.response" => &["headers"],
        "relay.data" => &["data"],
        _ => &[],
    };
    let envelope_limit = match kind {
        "state" | "state_ack" => MAX_STATE_BYTES,
        _ => MAX_ENVELOPE_BYTES,
    };
    size_limit(json::envelope_size(fields, payload)?, envelope_limit)?;
    let record_limit = match kind {
        "hello" => MAX_ANNOUNCEMENT_BYTES,
        "snapshot" => MAX_STATE_BYTES,
        _ => return Ok(()),
    };
    if let Some(surfaces) = fields.get("surfaces").and_then(Value::as_array) {
        for surface in surfaces {
            size_limit(json::size(surface)?, record_limit)?;
        }
    }
    Ok(())
}

fn validate_kind(fields: &Fields, kind: &str) -> Result<Option<ClientMessage>, ProtocolError> {
    match kind {
        "hello" => return Ok(Some(ClientMessage::Hello(hello(fields)?))),
        "heartbeat" => return Ok(Some(ClientMessage::Heartbeat)),
        "release" => return Ok(Some(ClientMessage::Release)),
        "state_ack" => return Ok(Some(ClientMessage::StateAck(state_ack(fields)?))),
        "command_received" => {
            return Ok(Some(ClientMessage::CommandReceived(command_identity(
                fields,
            )?)));
        }
        "command_result" => return Ok(Some(ClientMessage::CommandResult(command_result(fields)?))),
        "welcome" => welcome(fields)?,
        "code" => code(fields)?,
        "enrolled" => enrolled(fields)?,
        "snapshot" => {
            for record in surface_records(fields.get("surfaces"), INVALID)? {
                state(record)?;
            }
        }
        "state" => state(fields)?,
        "command" => command(fields)?,
        "execute_grant" => {
            command_identity(fields)?;
        }
        "heartbeat_ack" => timestamp(fields.get("server_time"))?,
        "revoked" => {
            output(fields)?;
        }
        "error" => require(ERROR_CODES.contains(&string(fields.get("code"))?))?,
        _ => {}
    }
    Ok(None)
}

fn hello(fields: &Fields) -> Result<HelloV2, ProtocolError> {
    let client_kind = match string(fields.get("client_kind"))? {
        "web" => ClientKind::Web,
        "docker" => ClientKind::Docker,
        _ => return Err(INVALID),
    };
    let protocol_minor = integer(fields.get("protocol_minor"), 0)?;
    let connection_capabilities = fields
        .get("capabilities")
        .map(connection_capabilities)
        .transpose()?
        .unwrap_or_default();
    let instance = uuid(fields.get("instance"))?;
    let application_version = text_bytes(fields.get("application_version"), 0, MAX_VERSION_BYTES)?;
    let build_id = text_bytes(fields.get("build_id"), 0, MAX_VERSION_BYTES)?;
    let empty = match client_kind {
        ClientKind::Web => INVALID,
        ClientKind::Docker => ProtocolError::new("nothing_to_serve"),
    };
    let records = surface_records(fields.get("surfaces"), empty)?;
    let mut surfaces = Vec::with_capacity(records.len());
    for record in records {
        require(absent(
            record,
            &["surface_id", "generation", "revision", "content", "power"],
        ))?;
        let surface = SurfaceAnnouncement {
            output: output(record)?.to_owned(),
            capabilities: surface_capabilities(record.get("capabilities"))?
                .iter()
                .map(|value| string(Some(value)).map(str::to_owned))
                .collect::<Result<_, _>>()?,
            applied_revision: integer(record.get("applied_revision"), 0)?,
            screen_token: optional_token(record, "screen_token", 1)?,
        };
        require(client_kind == ClientKind::Docker || !record.contains_key("screen_token"))?;
        surfaces.push(surface);
    }

    let (agent_id, hostname, enrolment_token, ticket) =
        match client_kind {
            ClientKind::Web => {
                require(surfaces.len() == 1 && surfaces[0].output == "web")?;
                require(absent(fields, &["agent_id", "hostname", "enrolment_token"]))?;
                require(!surfaces[0].capabilities.iter().any(|name| {
                    matches!(name.as_str(), "display.power.on" | "display.power.off")
                }))?;
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    optional_token(fields, "ticket", 0)?,
                )
            }
            ClientKind::Docker => {
                require(!fields.contains_key("ticket"))?;
                let agent_id = uuid(fields.get("agent_id"))?;
                let hostname = text_bytes(fields.get("hostname"), 0, MAX_VERSION_BYTES)?;
                require(hostname.chars().all(printable))?;
                (
                    agent_id.to_owned(),
                    hostname.to_owned(),
                    optional_token(fields, "enrolment_token", 0)?,
                    String::new(),
                )
            }
        };

    Ok(HelloV2 {
        client_kind,
        protocol_minor,
        application_version: application_version.to_owned(),
        build_id: build_id.to_owned(),
        instance: instance.to_owned(),
        surfaces,
        agent_id,
        hostname,
        enrolment_token,
        ticket,
        connection_capabilities,
    })
}

fn welcome(fields: &Fields) -> Result<(), ProtocolError> {
    integer(fields.get("protocol_minor"), 0)?;
    timestamp(fields.get("server_time"))?;
    integer(fields.get("heartbeat_seconds"), 1)?;
    integer(fields.get("silence_seconds"), 1)?;
    text_bytes(fields.get("admin_origin"), 1, MAX_URL_BYTES)?;
    for surface in surface_records(fields.get("surfaces"), INVALID)? {
        uuid(surface.get("surface_id"))?;
        integer(surface.get("generation"), 1)?;
        let capabilities = surface_capabilities(surface.get("capabilities"))?;
        if update_preference(surface)?.is_some() {
            require(
                capabilities
                    .iter()
                    .any(|capability| capability.as_str() == Some(UPDATE_PREFERENCE_CAPABILITY)),
            )?;
        }
    }
    Ok(())
}

fn state(fields: &Fields) -> Result<(), ProtocolError> {
    require(absent(
        fields,
        &["capabilities", "applied_revision", "screen_token"],
    ))?;
    surface(fields)?;
    if update_preference(fields)?.is_some() {
        uuid(fields.get("surface_id"))?;
    }
    integer(fields.get("revision"), 0)?;
    let content = fields.get("content").ok_or(INVALID)?;
    if !content.is_null() {
        require(content.get("kind").and_then(Value::as_str) == Some("web_url"))?;
        text_bytes(content.get("url"), 1, MAX_URL_BYTES)?;
    }
    if let Some(power) = fields.get("power") {
        require(matches!(power.as_str(), Some("on" | "off")))?;
    }
    Ok(())
}

pub fn update_preference(fields: &Fields) -> Result<Option<ScopedUpdatePreference>, ProtocolError> {
    fields
        .get("update_preference")
        .map(|value| serde_json::from_value(value.clone()).map_err(|_| INVALID))
        .transpose()
}

fn state_ack(fields: &Fields) -> Result<StateAck, ProtocolError> {
    let (output, generation) = surface(fields)?;
    let revision = integer(fields.get("revision"), 0)?;
    let status = match string(fields.get("status"))? {
        "applied" => AckStatus::Applied,
        "failed" => AckStatus::Failed,
        _ => return Err(INVALID),
    };
    Ok(StateAck {
        output: output.to_owned(),
        generation,
        revision,
        status,
        render: fields.get("render").map(RenderStatus::parse).transpose()?,
        error: error_field(fields)?,
    })
}

fn command_identity(fields: &Fields) -> Result<CommandIdentity, ProtocolError> {
    let (output, generation) = surface(fields)?;
    Ok(CommandIdentity {
        output: output.to_owned(),
        generation,
        command_id: uuid(fields.get("command_id"))?.to_owned(),
    })
}

fn command(fields: &Fields) -> Result<(), ProtocolError> {
    command_identity(fields)?;
    require(matches!(
        string(fields.get("action"))?,
        "reload_content" | "reload_player"
    ))?;
    integer(fields.get("target_revision"), 0)?;
    timestamp(fields.get("expires_at"))
}

fn command_result(fields: &Fields) -> Result<CommandResult, ProtocolError> {
    let identity = command_identity(fields)?;
    let status = match string(fields.get("status"))? {
        "applied" => CommandStatus::Applied,
        "failed" => CommandStatus::Failed,
        "unknown" => CommandStatus::Unknown,
        _ => return Err(INVALID),
    };
    Ok(CommandResult {
        identity,
        status,
        error: error_field(fields)?,
    })
}

fn code(fields: &Fields) -> Result<(), ProtocolError> {
    output(fields)?;
    let code = string(fields.get("code"))?;
    require(code.len() == CODE_LENGTH && code.chars().all(|c| CODE_ALPHABET.contains(c)))?;
    timestamp(fields.get("expires_at"))
}

fn enrolled(fields: &Fields) -> Result<(), ProtocolError> {
    for screen in surface_records(fields.get("screens"), INVALID)? {
        text_chars(screen.get("screen_token"), 1, MAX_TOKEN_CHARS)?;
        text_bytes(screen.get("success_url"), 1, MAX_URL_BYTES)?;
    }
    Ok(())
}

fn connection_capabilities(value: &Value) -> Result<Vec<String>, ProtocolError> {
    let values = value.as_array().ok_or(INVALID)?;
    require(values.len() <= MAX_CONNECTION_CAPABILITIES)?;
    values
        .iter()
        .map(|value| {
            let name = text_bytes(Some(value), 1, MAX_CONNECTION_CAPABILITY_CHARS)?;
            require(
                name.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.'),
            )?;
            Ok(name.to_owned())
        })
        .collect()
}

fn surface_capabilities(value: Option<&Value>) -> Result<&[Value], ProtocolError> {
    let values = value.and_then(Value::as_array).ok_or(INVALID)?;
    require(values.len() <= MAX_CAPABILITIES)?;
    require(values.iter().all(|value| {
        value
            .as_str()
            .is_some_and(|name| name.is_ascii() && name.len() <= MAX_CAPABILITY_CHARS)
    }))?;
    Ok(values)
}

fn surface_records(
    value: Option<&Value>,
    empty: ProtocolError,
) -> Result<Vec<&Fields>, ProtocolError> {
    let records = value.and_then(Value::as_array).ok_or(INVALID)?;
    require(records.len() <= MAX_SURFACES)?;
    if records.is_empty() {
        return Err(empty);
    }
    let mut outputs = HashSet::new();
    records
        .iter()
        .map(|record| {
            let fields = record.as_object().ok_or(INVALID)?;
            require(outputs.insert(output(fields)?))?;
            Ok(fields)
        })
        .collect()
}

fn surface(fields: &Fields) -> Result<(&str, i64), ProtocolError> {
    Ok((output(fields)?, integer(fields.get("generation"), 1)?))
}

fn output(fields: &Fields) -> Result<&str, ProtocolError> {
    let name = string(fields.get("output"))?;
    require(valid_output(name))?;
    Ok(name)
}

pub fn valid_output(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_OUTPUT_CHARS
        && name.chars().all(|c| {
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

fn printable(c: char) -> bool {
    c == ' '
        || !matches!(
            get_general_category(c),
            GeneralCategory::Control
                | GeneralCategory::Format
                | GeneralCategory::PrivateUse
                | GeneralCategory::Unassigned
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
                | GeneralCategory::SpaceSeparator
        )
}

fn error_field(fields: &Fields) -> Result<Option<String>, ProtocolError> {
    fields
        .get("error")
        .map(|value| {
            let error = text_chars(Some(value), 0, 100)?;
            require(error.chars().all(printable))?;
            Ok(error.to_owned())
        })
        .transpose()
}

fn optional_token(fields: &Fields, key: &str, minimum: usize) -> Result<String, ProtocolError> {
    match fields.get(key) {
        Some(value) => Ok(text_chars(Some(value), minimum, MAX_TOKEN_CHARS)?.to_owned()),
        None => Ok(String::new()),
    }
}

fn integer(value: Option<&Value>, minimum: i64) -> Result<i64, ProtocolError> {
    value
        .and_then(Value::as_i64)
        .filter(|value| (minimum..=MAX_SAFE_INTEGER).contains(value))
        .ok_or(INVALID)
}

fn timestamp(value: Option<&Value>) -> Result<(), ProtocolError> {
    require(
        value.and_then(Value::as_f64).is_some_and(|value| {
            value.is_finite() && (0.0..=MAX_SAFE_INTEGER as f64).contains(&value)
        }),
    )
}

fn uuid(value: Option<&Value>) -> Result<&str, ProtocolError> {
    let raw = string(value)?;
    if Uuid::parse_str(raw).is_err() {
        let unwrapped = raw.replace("urn:", "").replace("uuid:", "");
        let compact = unwrapped.trim_matches(['{', '}']).replace('-', "");
        require(compact.len() == 32 && Uuid::parse_str(&compact).is_ok())?;
    }
    Ok(raw)
}

fn string(value: Option<&Value>) -> Result<&str, ProtocolError> {
    value.and_then(Value::as_str).ok_or(INVALID)
}

fn text_chars(
    value: Option<&Value>,
    minimum: usize,
    maximum: usize,
) -> Result<&str, ProtocolError> {
    let text = string(value)?;
    require((minimum..=maximum).contains(&text.chars().count()))?;
    Ok(text)
}

fn text_bytes(
    value: Option<&Value>,
    minimum: usize,
    maximum: usize,
) -> Result<&str, ProtocolError> {
    let text = string(value)?;
    require((minimum..=maximum).contains(&text.len()))?;
    Ok(text)
}

fn extension_name(kind: &str) -> bool {
    kind.contains('.')
        && kind.split('.').all(|segment| {
            let mut characters = segment.bytes();
            characters
                .next()
                .is_some_and(|first| first.is_ascii_lowercase())
                && characters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        })
}

fn absent(fields: &Fields, keys: &[&str]) -> bool {
    keys.iter().all(|key| !fields.contains_key(*key))
}

fn require(valid: bool) -> Result<(), ProtocolError> {
    valid.then_some(()).ok_or(INVALID)
}

fn size_limit(actual: usize, maximum: usize) -> Result<(), ProtocolError> {
    (actual <= maximum).then_some(()).ok_or(TOO_LARGE)
}
