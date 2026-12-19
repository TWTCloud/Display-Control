// SPDX-License-Identifier: AGPL-3.0-only

//! Host-bound relay cookies. The caller revalidates the assignment after reading a cookie.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use data_encoding::HEXLOWER;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use thiserror::Error;
use uuid::Uuid;

pub use super::catalogue::RelayAccess;
use super::{catalogue::valid_host_label, headers::RELAY_COOKIE};

const PURPOSE: &[u8] = b"display-control/relay-cookie/v1\0";
const MAX_VALUE: usize = 2048;
const MAX_SAFE_INTEGER: i64 = (1_i64 << 53) - 1;
const LIFETIME: i64 = 12 * 60 * 60;
const RENEW_AFTER: i64 = 60 * 60;
const ABSOLUTE_LIFETIME: i64 = 7 * 24 * 60 * 60;

// Version, assignment identity and nonce, followed by birth, issue and expiry times.
type Claims<'a> = (u8, &'a str, &'a str, &'a str, i64, &'a str, i64, i64, i64);

#[derive(Debug, Error)]
#[error("invalid_relay_cookie")]
pub struct CookieError;

#[derive(Clone, Default)]
pub struct CookieResult {
    pub access: Option<RelayAccess>,
    pub signature_valid: bool,
    pub expired: bool,
    pub refresh: bool,
    pub born_at: Option<i64>,
}

pub struct RelayCookies {
    secret: [u8; 32],
}

impl RelayCookies {
    pub fn new(secret: [u8; 32]) -> Self {
        Self { secret }
    }

    pub fn issue(
        &self,
        access: &RelayAccess,
        host_label: &str,
        now: i64,
        born_at: Option<i64>,
    ) -> Result<String, CookieError> {
        let born = born_at.unwrap_or(now);
        if !valid_host_label(host_label)
            || !valid_access(
                &access.workspace_id,
                &access.consumer_id,
                &access.resource_key,
                access.generation,
            )
            || !(0..=MAX_SAFE_INTEGER - ABSOLUTE_LIFETIME).contains(&born)
            || !(born..born + ABSOLUTE_LIFETIME).contains(&now)
        {
            return Err(CookieError);
        }
        let nonce = HEXLOWER.encode(&access.nonce);
        let claims: Claims<'_> = (
            1,
            &access.workspace_id,
            &access.consumer_id,
            &access.resource_key,
            access.generation,
            &nonce,
            born,
            now,
            expiry(born, now),
        );
        let raw = serde_json::to_vec(&claims).map_err(|_| CookieError)?;
        let mac = self.mac(host_label, &raw).finalize().into_bytes();
        Ok(format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(raw),
            URL_SAFE_NO_PAD.encode(&mac[..]),
        ))
    }

    pub fn read(&self, value: &str, host_label: &str, now: i64) -> CookieResult {
        self.read_signed(value, host_label, now).unwrap_or_default()
    }

    fn read_signed(&self, value: &str, host_label: &str, now: i64) -> Option<CookieResult> {
        if value.is_empty()
            || value.len() > MAX_VALUE
            || !valid_host_label(host_label)
            || !(0..=MAX_SAFE_INTEGER).contains(&now)
        {
            return None;
        }
        let (payload, tag) = value.split_once('.')?;
        if tag.len() != 43 {
            return None;
        }
        let raw = decode(payload)?;
        self.mac(host_label, &raw)
            .verify_slice(&decode(tag)?)
            .ok()?;
        let claims: Claims<'_> = serde_json::from_slice(&raw).ok()?;
        let (version, workspace, consumer, resource, generation, nonce, born, issued, expires) =
            claims;
        if version != 1
            || !valid_access(workspace, consumer, resource, generation)
            || !valid_timestamps(born, issued, expires)
            || issued > now
            || nonce.len() != 64
            || serde_json::to_vec(&claims).ok()? != raw
        {
            return None;
        }
        let nonce = HEXLOWER.decode(nonce.as_bytes()).ok()?.try_into().ok()?;
        let expired = now >= expires;
        Some(CookieResult {
            access: Some(RelayAccess {
                workspace_id: workspace.to_owned(),
                consumer_id: consumer.to_owned(),
                resource_key: resource.to_owned(),
                generation,
                nonce,
            }),
            signature_valid: true,
            expired,
            refresh: !expired && now - issued >= RENEW_AFTER,
            born_at: Some(born),
        })
    }

    fn mac(&self, host_label: &str, raw: &[u8]) -> Hmac<Sha256> {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.secret)
            .expect("HMAC accepts a 32-byte key");
        mac.update(PURPOSE);
        mac.update(host_label.as_bytes());
        mac.update(b"\0");
        mac.update(raw);
        mac
    }
}

/// Read a single relay credential from the incoming Cookie field.
pub fn cookie_value(header: &str) -> Option<&str> {
    let mut candidates = header.split(';').filter_map(|item| {
        let item = item.trim_matches([' ', '\t']);
        let (name, value) = item.split_once('=').unwrap_or((item, ""));
        (name == RELAY_COOKIE).then_some(value)
    });
    let value = candidates.next()?;
    candidates.next().is_none().then_some(value)
}

pub fn cookie_max_age(now: i64, born_at: Option<i64>) -> i64 {
    born_at.map_or(LIFETIME, |born| {
        born.saturating_add(ABSOLUTE_LIFETIME)
            .saturating_sub(now)
            .clamp(0, LIFETIME)
    })
}

fn decode(value: &str) -> Option<Vec<u8>> {
    if value.is_empty() {
        return None;
    }
    let raw = URL_SAFE_NO_PAD.decode(value).ok()?;
    (URL_SAFE_NO_PAD.encode(&raw) == value).then_some(raw)
}

fn identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_access(workspace: &str, consumer: &str, resource: &str, generation: i64) -> bool {
    identifier(workspace)
        && identifier(consumer)
        && resource.len() == 36
        && Uuid::parse_str(resource).is_ok_and(|uuid| uuid.hyphenated().to_string() == resource)
        && (1..=MAX_SAFE_INTEGER).contains(&generation)
}

fn valid_timestamps(born: i64, issued: i64, expires: i64) -> bool {
    (0..=MAX_SAFE_INTEGER - ABSOLUTE_LIFETIME).contains(&born)
        && (born..expires).contains(&issued)
        && expires <= MAX_SAFE_INTEGER
        && expires == expiry(born, issued)
}

fn expiry(born: i64, issued: i64) -> i64 {
    (issued + LIFETIME).min(born + ABSOLUTE_LIFETIME)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000;
    const HOST: &str = "abcdefghijklmnop";

    fn assignment() -> RelayAccess {
        RelayAccess {
            workspace_id: "workspace-a".to_owned(),
            consumer_id: "consumer-b".to_owned(),
            resource_key: "812bbf69-a3d7-46a9-a6f2-402ffbf1d701".to_owned(),
            generation: 2,
            nonce: [b'N'; 32],
        }
    }

    #[test]
    fn issued_claims_match_the_python_representation_for_a_fixture_assignment() {
        let secret = std::array::from_fn(|index| index as u8);
        let codec = RelayCookies::new(secret);
        let value = codec.issue(&assignment(), HOST, NOW, None).unwrap();
        let (encoded, signature) = value.split_once('.').unwrap();
        let raw = URL_SAFE_NO_PAD.decode(encoded).unwrap();
        assert_eq!(
            raw.as_slice(),
            &br#"[1,"workspace-a","consumer-b","812bbf69-a3d7-46a9-a6f2-402ffbf1d701",2,"4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e",1000000,1000000,1043200]"#[..]
        );
        let mut fixture_mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&secret).unwrap();
        fixture_mac.update(b"display-control/relay-cookie/v1\0abcdefghijklmnop\0");
        fixture_mac.update(&raw);
        assert_eq!(
            signature,
            URL_SAFE_NO_PAD.encode(&fixture_mac.finalize().into_bytes()[..]),
        );
        let check = codec.read(&value, HOST, NOW);
        assert!(check.signature_valid);
        assert_eq!(
            check.access.unwrap().resource_key,
            assignment().resource_key
        );
        assert!(!codec.read(&value, "bcdefghijklmnopq", NOW).signature_valid);
    }

    #[test]
    fn renewal_retains_the_original_birth_and_expiry_is_still_authentic() {
        let codec = RelayCookies::new([24; 32]);
        let now = NOW + ABSOLUTE_LIFETIME - RENEW_AFTER - 1;
        let value = codec.issue(&assignment(), HOST, now, Some(NOW)).unwrap();
        assert!(!codec.read(&value, HOST, now + RENEW_AFTER - 1).refresh);
        let now = now + RENEW_AFTER;
        let check = codec.read(&value, HOST, now);
        assert!(check.refresh);
        let renewed = codec
            .issue(&check.access.unwrap(), HOST, now, check.born_at)
            .unwrap();
        assert_eq!(cookie_max_age(now, check.born_at), 1);
        let expired = codec.read(&renewed, HOST, now + 1);
        assert!(expired.signature_valid && expired.expired && !expired.refresh);
        assert_eq!(expired.born_at, Some(NOW));
    }

    #[test]
    fn cookie_extraction_requires_one_unambiguous_name() {
        assert_eq!(
            cookie_value("a=1; __Host-relay=fixture; b=2"),
            Some("fixture")
        );
        assert_eq!(
            cookie_value("__Host-relay=fixture; __Host-relay=fixture"),
            None
        );
        assert_eq!(cookie_value("__host-relay=fixture"), None);
    }
}
