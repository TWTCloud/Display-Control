// SPDX-License-Identifier: AGPL-3.0-only

//! Reader credentials and transactions shared by HTTP and WebSocket entry points.

use std::path::PathBuf;
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use data_encoding::HEXLOWER;
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use serde::Serialize;
use serde_json::Value;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::storage::connect;

mod pairings;
mod sessions;
mod store;

pub(crate) use pairings::{Place, place_to_give_back};

#[cfg(test)]
mod tests;

pub const READER_COOKIE: &str = "__Host-reader";
pub const PAIRING_COOKIE: &str = "__Host-reader-pairing";
pub const SESSION_SECONDS: i64 = 30 * 86_400;
pub const PAIRING_SECONDS: i64 = 15 * 60;

const CODE_SECONDS: i64 = 5 * 60;
const REFRESH_SECONDS: i64 = 60;
const ROTATION_SECONDS: i64 = 86_400;
const ROTATION_GRACE_SECONDS: i64 = 300;
const EXCHANGE_SECONDS: i64 = 300;
const TICKET_SECONDS: i64 = 30;
const MAX_PAIRINGS: usize = 50;
const MAX_PAIRINGS_PER_IP: usize = 5;
const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

type Admission = dyn Fn(&Connection, &str, u32, u32, i64) -> Result<(), ReaderError> + Send + Sync;
type CodeInUse = dyn Fn(&str) -> bool + Send + Sync;

#[derive(Debug, Error)]
pub enum ReaderError {
    #[error("{code}")]
    Protocol { code: &'static str, status: u16 },
    #[error("reader storage is unavailable")]
    Database(#[from] rusqlite::Error),
    #[error("reader credential randomness is unavailable")]
    Randomness,
    #[error("could not render the reader pairing QR code")]
    QrCode,
    #[error("reader maximum lifetime must be a positive day count")]
    InvalidLifetime,
    #[error("pairing code lifetime must be positive")]
    InvalidCodeLifetime,
}

impl ReaderError {
    pub fn protocol(code: &'static str, status: u16) -> Self {
        Self::Protocol { code, status }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Protocol { code, .. } => code,
            _ => "internal_error",
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            Self::Protocol { status, .. } => *status,
            _ => 500,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub session_id: String,
    pub surface_id: String,
    pub workspace_id: String,
    pub generation: i64,
    pub expires_at: i64,
}

pub struct ReaderResult {
    pub payload: Value,
    pub reader_cookie: Option<String>,
    pub pairing_cookie: Option<String>,
    pub clear_pairing: bool,
    pub cookie_max_age: i64,
}

#[derive(Clone, Copy)]
pub struct ReaderPost<'a> {
    pub cookie: &'a str,
    pub csrf_token: &'a str,
    pub origin: &'a str,
    pub content_type: &'a str,
    pub ip: &'a str,
    pub user_agent: &'a str,
    pub now: i64,
}

#[derive(Debug, Serialize)]
pub struct Claimable {
    pub client_kind: &'static str,
    pub ip: String,
    pub browser_family: String,
    pub created_at: i64,
    pub age: i64,
}

#[derive(Debug)]
pub struct ClaimedDisplay {
    pub id: String,
    pub label: String,
    pub workspace_id: String,
}

#[derive(Clone)]
struct Keys {
    csrf: [u8; 32],
    codes: [u8; 32],
    rotation: [u8; 32],
    exchange: [u8; 32],
}

impl Keys {
    fn new(secret: &[u8; 32]) -> Self {
        Self {
            csrf: keyed_digest(secret, "display-control/reader/csrf/v1"),
            codes: keyed_digest(secret, "display-control/reader/codes/v1"),
            rotation: keyed_digest(secret, "display-control/reader/rotation/v1"),
            exchange: keyed_digest(secret, "display-control/reader/exchange/v1"),
        }
    }
}

#[derive(Clone)]
pub struct ReaderService {
    path: PathBuf,
    reader_origin: String,
    admin_origin: String,
    max_lifetime: Option<i64>,
    code_seconds: i64,
    admission: Arc<Admission>,
    code_in_use: Arc<CodeInUse>,
    keys: Keys,
}

impl ReaderService {
    pub fn new(
        path: PathBuf,
        session_key: [u8; 32],
        reader_origin: &str,
        admin_origin: &str,
        max_days: Option<i64>,
        admission: impl Fn(&Connection, &str, u32, u32, i64) -> Result<(), ReaderError>
        + Send
        + Sync
        + 'static,
    ) -> Result<Self, ReaderError> {
        let max_lifetime = match max_days {
            None => None,
            Some(days) if days > 0 => Some(days.saturating_mul(86_400)),
            Some(_) => return Err(ReaderError::InvalidLifetime),
        };
        Ok(Self {
            path,
            reader_origin: reader_origin.trim_end_matches('/').to_owned(),
            admin_origin: admin_origin.trim_end_matches('/').to_owned(),
            max_lifetime,
            code_seconds: CODE_SECONDS,
            admission: Arc::new(admission),
            code_in_use: Arc::new(|_| false),
            keys: Keys::new(&session_key),
        })
    }

    pub fn with_code_in_use(
        mut self,
        code_in_use: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.code_in_use = Arc::new(code_in_use);
        self
    }

    pub fn with_code_lifetime(mut self, seconds: i64) -> Result<Self, ReaderError> {
        if seconds <= 0 {
            return Err(ReaderError::InvalidCodeLifetime);
        }
        self.code_seconds = seconds;
        Ok(self)
    }

    fn read(&self) -> Result<Connection, ReaderError> {
        Ok(connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
    }

    fn write<T>(
        &self,
        operation: impl FnOnce(&Transaction<'_>) -> Result<T, ReaderError>,
    ) -> Result<T, ReaderError> {
        let mut connection = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = operation(&transaction)?;
        transaction.commit()?;
        Ok(result)
    }

    fn csrf(&self, kind: &str, id: &str) -> String {
        mac(&self.keys.csrf, &format!("{kind}:{id}"))
    }

    fn check_csrf(&self, kind: &str, ident: &str, supplied: &str) -> Result<(), ReaderError> {
        if supplied.is_ascii() && equal(&self.csrf(kind, ident), supplied) {
            Ok(())
        } else {
            Err(ReaderError::protocol("invalid_csrf", 403))
        }
    }

    fn check_envelope(&self, request: ReaderPost<'_>) -> Result<(), ReaderError> {
        if request.origin != self.reader_origin {
            return Err(ReaderError::protocol("origin_refused", 403));
        }
        let media_type = request
            .content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim();
        if !media_type.eq_ignore_ascii_case("application/json") {
            return Err(ReaderError::protocol("invalid_message", 415));
        }
        Ok(())
    }
}

fn keyed_digest(key: &[u8; 32], value: &str) -> [u8; 32] {
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC accepts a 32-byte key");
    mac.update(value.as_bytes());
    let mut digest = [0; 32];
    digest.copy_from_slice(&mac.finalize().into_bytes());
    digest
}

fn mac(key: &[u8; 32], value: &str) -> String {
    HEXLOWER.encode(&keyed_digest(key, value))
}

fn equal(left: &str, right: &str) -> bool {
    bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

fn random_bytes<const N: usize>() -> Result<[u8; N], ReaderError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| ReaderError::Randomness)?;
    Ok(bytes)
}

fn token() -> Result<String, ReaderError> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes::<32>()?))
}

fn identifier() -> Result<String, ReaderError> {
    Ok(uuid::Builder::from_random_bytes(random_bytes::<16>()?)
        .into_uuid()
        .to_string())
}

pub(crate) fn browser_family(user_agent: &str) -> &'static str {
    let agent = user_agent
        .chars()
        .take(2048)
        .collect::<String>()
        .to_lowercase();
    for (marker, family) in [
        ("edg/", "Edge"),
        ("edgios/", "Edge"),
        ("firefox/", "Firefox"),
        ("fxios/", "Firefox"),
        ("chrome/", "Chrome"),
        ("crios/", "Chrome"),
        ("safari/", "Safari"),
    ] {
        if agent.contains(marker) {
            return family;
        }
    }
    "Unknown"
}

fn ip_label(ip: &str) -> String {
    ip.chars().take(64).collect()
}
