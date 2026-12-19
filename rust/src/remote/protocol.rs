// SPDX-License-Identifier: AGPL-3.0-only

//! The frozen outbound agent v1 message contract.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use serde::Serialize;
use serde_json::{Map, Serializer, Value};
use thiserror::Error;
use unicode_general_category::{GeneralCategory, get_general_category};
use uuid::Uuid;

pub use crate::reader::protocol::{AckStatus, valid_output};

pub const PROTOCOL_VERSION: i64 = 1;
pub const WS_PATH: &str = "/v1/agent/ws";
pub const MAX_FRAME_BYTES: usize = 16 * 1024;
pub const HELLO_TIMEOUT: u64 = 5;
pub const HEARTBEAT_SECONDS: u64 = 20;
pub const OFFLINE_AFTER_SECONDS: u64 = 60;
pub const LINK_SILENCE_SECONDS: u64 = 45;
pub const CODE_ALPHABET: &str = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
pub const CODE_LENGTH: usize = 8;
pub const ENROLMENT_TOKEN_SECONDS: i64 = 900;
pub const MAX_ENROLMENT_TOKENS: usize = 10;
pub const PENDING_SECONDS: u64 = 600;
pub const MAX_PENDING: usize = 20;
pub const MAX_PENDING_PER_IP: usize = 5;
pub const MAX_OUTPUTS: usize = 16;
pub const AGENT_MESSAGES: &[&str] = &["hello", "heartbeat", "ack"];
pub const CONTROLLER_MESSAGES: &[&str] = &[
    "welcome",
    "code",
    "enrolled",
    "state",
    "command",
    "revoked",
    "heartbeat_ack",
    "error",
];
pub type Fields = Map<String, Value>;

const INVALID: ProtocolError = ProtocolError::new("invalid_message");
const MAX_TOKEN_CHARS: usize = 200;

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

#[derive(Clone, Eq, PartialEq)]
pub struct Hello {
    pub agent_id: String,
    pub hostname: String,
    pub outputs: Vec<String>,
    pub screen_tokens: BTreeMap<String, String>,
    pub enrolment_token: String,
}

#[derive(Clone, Eq, PartialEq)]
pub struct Ack {
    pub output: String,
    pub revision: i64,
    pub command_id: Option<String>,
    pub status: AckStatus,
    pub error: String,
}

pub enum AgentMessage {
    Hello(Hello),
    Heartbeat,
    Ack(Ack),
}

#[derive(Serialize)]
pub struct EnrolledScreen {
    pub output: String,
    pub screen_token: String,
    pub success_url: String,
}

pub enum ControllerMessage {
    Welcome,
    Code {
        output: String,
        code: String,
        expires_at: f64,
    },
    Enrolled(Vec<EnrolledScreen>),
    State {
        output: String,
        revision: i64,
        url: String,
        power: String,
    },
    Command {
        output: String,
        command_id: String,
    },
    Revoked {
        output: Option<String>,
    },
    HeartbeatAck,
    Error {
        code: Option<String>,
    },
}

pub fn decode(raw: &str, allowed: &[&str]) -> Result<Value, ProtocolError> {
    if raw.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::new("message_too_large"));
    }
    let message: Value = serde_json::from_str(raw).map_err(|_| INVALID)?;
    if !kind(&message).is_some_and(|kind| allowed.contains(&kind)) {
        return Err(INVALID);
    }
    Ok(message)
}

struct AsciiJson;

impl serde_json::ser::Formatter for AsciiJson {
    fn write_string_fragment<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        if fragment.bytes().all(|byte| byte < 0x7f) {
            return writer.write_all(fragment.as_bytes());
        }
        for character in fragment.chars() {
            if character.is_ascii() && character != '\x7f' {
                writer.write_all(&[character as u8])?;
            } else {
                for unit in character.encode_utf16(&mut [0; 2]) {
                    write!(writer, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Frame<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(flatten)]
    fields: Fields,
}

pub fn encode(kind: &str, fields: Fields) -> Result<String, ProtocolError> {
    if fields.contains_key("type") {
        return Err(INVALID);
    }
    let mut buffer = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut buffer, AsciiJson);
    Frame { kind, fields }
        .serialize(&mut serializer)
        .map_err(|_| INVALID)?;
    String::from_utf8(buffer).map_err(|_| INVALID)
}

fn kind(message: &Value) -> Option<&str> {
    message.get("type")?.as_str()
}

fn bounded_text(value: &Value, min: usize, max: usize) -> Option<&str> {
    let text = value.as_str()?;
    (min..=max).contains(&text.chars().count()).then_some(text)
}

fn field_text(message: &Value, field: &str, max: usize) -> Option<String> {
    bounded_text(message.get(field)?, 1, max).map(str::to_owned)
}

fn optional_string<'a>(
    message: &'a Value,
    field: &str,
    max: usize,
) -> Result<&'a str, ProtocolError> {
    match message.get(field) {
        None => Ok(""),
        Some(value) => bounded_text(value, 0, max).ok_or(INVALID),
    }
}

fn valid_uuid(raw: &str) -> bool {
    if Uuid::parse_str(raw).is_ok() {
        return true;
    }
    let unwrapped = raw.replace("urn:", "").replace("uuid:", "");
    let compact = unwrapped.trim_matches(['{', '}']).replace('-', "");
    compact.len() == 32 && Uuid::parse_str(&compact).is_ok()
}

fn printable(character: char) -> bool {
    character == ' '
        || !matches!(
            get_general_category(character),
            GeneralCategory::Control
                | GeneralCategory::Format
                | GeneralCategory::PrivateUse
                | GeneralCategory::Unassigned
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
                | GeneralCategory::SpaceSeparator
        )
}

fn alphanumeric(character: char) -> bool {
    matches!(
        get_general_category(character),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::DecimalNumber
            | GeneralCategory::LetterNumber
            | GeneralCategory::OtherNumber
    )
}

pub fn normalize_code(input: &str) -> String {
    input
        .chars()
        .flat_map(char::to_uppercase)
        .filter(|&c| alphanumeric(c))
        .collect()
}

/// Generate a code from the same unambiguous alphabet as the deployed agents.
pub fn generate_code() -> Result<String, ProtocolError> {
    let alphabet = CODE_ALPHABET.as_bytes();
    let choices = alphabet.len();
    // Reject the incomplete group so the final symbols have the same frequency.
    let bound = 256 - 256 % choices;
    let mut code = String::with_capacity(CODE_LENGTH);
    while code.len() < CODE_LENGTH {
        let mut random = [0; CODE_LENGTH];
        getrandom::fill(&mut random).map_err(|_| ProtocolError::new("internal_error"))?;
        for index in random
            .into_iter()
            .map(usize::from)
            .filter(|index| *index < bound)
        {
            code.push(char::from(alphabet[index % choices]));
            if code.len() == CODE_LENGTH {
                break;
            }
        }
    }
    Ok(code)
}

pub fn parse_hello(message: &Value) -> Result<Hello, ProtocolError> {
    if kind(message) != Some("hello") {
        return Err(INVALID);
    }
    if message.get("v").and_then(Value::as_i64) != Some(PROTOCOL_VERSION) {
        return Err(ProtocolError::new("unsupported_version"));
    }
    let agent_id = message
        .get("agent_id")
        .and_then(Value::as_str)
        .filter(|value| valid_uuid(value))
        .ok_or(INVALID)?;
    let hostname = optional_string(message, "hostname", 100)?;
    if !hostname.chars().all(printable) {
        return Err(INVALID);
    }
    let announced = message
        .get("outputs")
        .and_then(Value::as_array)
        .filter(|outputs| outputs.len() <= MAX_OUTPUTS)
        .ok_or(INVALID)?;
    let mut outputs = Vec::with_capacity(announced.len());
    let mut unique = BTreeSet::new();
    for output in announced {
        let output = output
            .as_str()
            .filter(|output| valid_output(output))
            .ok_or(INVALID)?;
        if !unique.insert(output) {
            return Err(INVALID);
        }
        outputs.push(output.to_owned());
    }
    let mut screen_tokens = BTreeMap::new();
    if let Some(tokens) = message.get("screen_tokens") {
        for (output, token) in tokens.as_object().ok_or(INVALID)? {
            if !valid_output(output) {
                return Err(INVALID);
            }
            let token = bounded_text(token, 1, MAX_TOKEN_CHARS).ok_or(INVALID)?;
            screen_tokens.insert(output.clone(), token.to_owned());
        }
    }
    let enrolment_token = optional_string(message, "enrolment_token", MAX_TOKEN_CHARS)?;
    Ok(Hello {
        agent_id: agent_id.to_owned(),
        hostname: hostname.trim().to_owned(),
        outputs,
        screen_tokens,
        enrolment_token: enrolment_token.to_owned(),
    })
}

pub fn parse_ack(message: &Value) -> Result<Ack, ProtocolError> {
    let output = message
        .get("output")
        .and_then(Value::as_str)
        .filter(|output| valid_output(output))
        .ok_or(INVALID)?;
    let revision = message
        .get("revision")
        .and_then(Value::as_i64)
        .filter(|revision| *revision >= 0)
        .ok_or(INVALID)?;
    let command_id = match message.get("command_id") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|raw| valid_uuid(raw))
                .ok_or(INVALID)?
                .to_owned(),
        ),
    };
    let status = match message.get("status").and_then(Value::as_str) {
        Some("applied") => AckStatus::Applied,
        Some("failed") => AckStatus::Failed,
        _ => return Err(INVALID),
    };
    Ok(Ack {
        output: output.to_owned(),
        revision,
        command_id,
        status,
        error: optional_string(message, "error", 100)?.to_owned(),
    })
}

pub fn decode_agent(raw: &str) -> Result<AgentMessage, ProtocolError> {
    let message = decode(raw, AGENT_MESSAGES)?;
    match kind(&message) {
        Some("hello") => parse_hello(&message).map(AgentMessage::Hello),
        Some("heartbeat") => Ok(AgentMessage::Heartbeat),
        Some("ack") => parse_ack(&message).map(AgentMessage::Ack),
        _ => Err(INVALID),
    }
}

fn output(message: &Value) -> Option<String> {
    field_text(message, "output", 100).filter(|name| valid_output(name))
}

fn controller_message(message: &Value) -> Option<ControllerMessage> {
    Some(match kind(message)? {
        "welcome" => ControllerMessage::Welcome,
        "heartbeat_ack" => ControllerMessage::HeartbeatAck,
        "code" => {
            let code = field_text(message, "code", CODE_LENGTH)?;
            let expires_at = message.get("expires_at")?.as_f64()?;
            if code.len() != CODE_LENGTH
                || !code
                    .bytes()
                    .all(|byte| CODE_ALPHABET.as_bytes().contains(&byte))
                || !(0.0 < expires_at && expires_at < (1_u64 << 40) as f64)
            {
                return None;
            }
            ControllerMessage::Code {
                output: output(message)?,
                code,
                expires_at,
            }
        }
        "enrolled" => {
            let screens = message
                .get("screens")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|screen| {
                    Some(EnrolledScreen {
                        output: field_text(screen, "output", 100)?,
                        screen_token: field_text(screen, "screen_token", MAX_TOKEN_CHARS)?,
                        success_url: field_text(screen, "success_url", 2048)?,
                    })
                })
                .collect();
            ControllerMessage::Enrolled(screens)
        }
        "state" => ControllerMessage::State {
            output: output(message)?,
            revision: message.get("revision")?.as_i64()?,
            url: message.get("url")?.as_str()?.to_owned(),
            power: message.get("power")?.as_str()?.to_owned(),
        },
        "command" if message.get("action")?.as_str()? == "refresh" => ControllerMessage::Command {
            output: output(message)?,
            command_id: field_text(message, "command_id", 64)?,
        },
        "revoked" => ControllerMessage::Revoked {
            output: field_text(message, "output", 100),
        },
        "error" => ControllerMessage::Error {
            code: field_text(message, "code", 100),
        },
        _ => return None,
    })
}

/// The legacy agent ignores unusable payloads of recognized types, while it rejects
/// malformed JSON and messages outside the controller's direction.
pub fn decode_controller(raw: &str) -> Result<Option<ControllerMessage>, ProtocolError> {
    Ok(controller_message(&decode(raw, CONTROLLER_MESSAGES)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_hello_round_trips_with_printable_unicode_and_default_credentials() {
        let fields = Fields::from_iter([
            ("v".to_owned(), 1.into()),
            (
                "agent_id".to_owned(),
                "7e1fdd22-1af4-4b83-b7ee-cc9ab7094df0".into(),
            ),
            ("hostname".to_owned(), " Salle été ".into()),
            (
                "outputs".to_owned(),
                serde_json::json!(["Écran-1", "HDMI-A-1"]),
            ),
        ]);
        let frame = encode("hello", fields).unwrap();
        assert!(frame.is_ascii());
        let AgentMessage::Hello(hello) = decode_agent(&frame).unwrap() else {
            panic!("expected hello");
        };
        assert_eq!(hello.hostname, "Salle été");
        assert_eq!(hello.outputs, ["Écran-1", "HDMI-A-1"]);
        assert!(hello.screen_tokens.is_empty() && hello.enrolment_token.is_empty());
        assert_eq!(normalize_code(" abcd-efgh "), "ABCDEFGH");
        let code = generate_code().unwrap();
        assert_eq!(code.len(), CODE_LENGTH);
        assert!(
            code.chars()
                .all(|character| CODE_ALPHABET.contains(character))
        );
    }

    #[test]
    fn v1_checks_direction_and_frame_budget_before_payload() {
        assert!(matches!(
            decode_agent(r#"{"type":"welcome","v":1}"#),
            Err(INVALID)
        ));
        assert!(matches!(
            decode_agent(&" ".repeat(MAX_FRAME_BYTES + 1)),
            Err(error) if error.code == "message_too_large"
        ));
        let hello = serde_json::json!({"type": "hello", "v": true});
        assert_eq!(
            parse_hello(&hello).err().unwrap().code,
            "unsupported_version"
        );
        assert!(
            decode_controller(r#"{"type":"code","output":"HDMI-1","code":"ABC"}"#)
                .unwrap()
                .is_none()
        );
    }
}
