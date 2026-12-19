// SPDX-License-Identifier: AGPL-3.0-only

//! The existing Flask session wire format, backed by the controller's session secret.

use std::io::Write;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use sha1::Sha1;
use thiserror::Error;

type SessionMac = Hmac<Sha1>;

#[derive(Debug, Error)]
#[error("invalid session cookie")]
pub struct CookieError;

pub struct FlaskCookie {
    signer: SessionMac,
}

impl FlaskCookie {
    pub fn new(secret: [u8; 32]) -> Self {
        // Flask 3.1 uses ItsDangerous's HMAC key derivation with this salt.
        let mut derivation =
            SessionMac::new_from_slice(&secret).expect("HMAC accepts any key size");
        derivation.update(b"cookie-session");
        let signing_key = derivation.finalize().into_bytes();
        let signer = SessionMac::new_from_slice(&signing_key).expect("HMAC accepts any key size");
        Self { signer }
    }

    /// Encode tagged JSON with a Unix timestamp in seconds.
    pub fn encode(&self, value: &Value, now: u64) -> Result<String, CookieError> {
        let plain = serde_json::to_vec(value).map_err(|_| CookieError)?;
        let mut compressor = ZlibEncoder::new(Vec::new(), Compression::default());
        compressor.write_all(&plain).map_err(|_| CookieError)?;
        let compressed = compressor.finish().map_err(|_| CookieError)?;
        // The extra dot identifies zlib, so use compression only if the result is shorter.
        let (prefix, payload) = if compressed.len() < plain.len().saturating_sub(1) {
            (".", compressed)
        } else {
            ("", plain)
        };

        let timestamp = now.to_be_bytes();
        let first = timestamp
            .iter()
            .position(|&byte| byte != 0)
            .unwrap_or(timestamp.len());
        let mut signed = format!(
            "{prefix}{}.{}",
            URL_SAFE_NO_PAD.encode(payload),
            URL_SAFE_NO_PAD.encode(&timestamp[first..]),
        );
        let signature = self.mac_for(&signed).finalize().into_bytes();
        signed.push('.');
        URL_SAFE_NO_PAD.encode_string(signature, &mut signed);
        Ok(signed)
    }

    /// Recover tagged JSON from a cookie issued within the specified lifetime, in seconds.
    pub fn decode(&self, cookie: &str, now: u64, max_age: u64) -> Result<Value, CookieError> {
        let (signed, signature) = cookie.rsplit_once('.').ok_or(CookieError)?;
        let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| CookieError)?;
        self.mac_for(signed)
            .verify_slice(&signature)
            .map_err(|_| CookieError)?;

        let (payload, timestamp) = signed.rsplit_once('.').ok_or(CookieError)?;
        let timestamp = URL_SAFE_NO_PAD.decode(timestamp).map_err(|_| CookieError)?;
        let mut timestamp_bytes = [0; 8];
        let start = timestamp_bytes
            .len()
            .checked_sub(timestamp.len())
            .ok_or(CookieError)?;
        timestamp_bytes[start..].copy_from_slice(&timestamp);
        let age = now
            .checked_sub(u64::from_be_bytes(timestamp_bytes))
            .ok_or(CookieError)?;
        if age > max_age {
            return Err(CookieError);
        }

        let compressed = payload.strip_prefix('.');
        let data = URL_SAFE_NO_PAD
            .decode(compressed.unwrap_or(payload))
            .map_err(|_| CookieError)?;
        if compressed.is_some() {
            serde_json::from_reader(ZlibDecoder::new(data.as_slice())).map_err(|_| CookieError)
        } else {
            serde_json::from_slice(&data).map_err(|_| CookieError)
        }
    }

    fn mac_for(&self, signed: &str) -> SessionMac {
        let mut mac = self.signer.clone();
        mac.update(signed.as_bytes());
        mac
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FIXTURE_KEY: [u8; 32] = [b'Q'; 32];
    const ISSUED_AT: u64 = 1_800_000_000;
    // Synthetic wire fixtures generated with Python's json, zlib, base64 and hmac.
    const PLAIN: &str = "eyJzaWQiOiJmaXh0dXJlLXNlc3Npb24ifQ.a0nSAA.J7afD5IcjA0HjVyAjtEX2rjtFlU";
    const COMPRESSED: &str = concat!(
        ".eJzNyMEJgDAQBMBWwr59-DWtqEi8rCBqCOcFlGDvWobznIopU4-QmAzetLDBQsY5y",
        "AZf4b7tEdcz7-H2y3pZUaLBUNpWOtGQXKRTCs3o_rsYn-cFjo5RDA.a0nSAA.AMPDhb_24b_ffdcPfu4sYbJgiDo",
    );

    #[test]
    fn plain_wire_matches_python_reference() {
        let codec = FlaskCookie::new(FIXTURE_KEY);
        let value = json!({"sid": "fixture-session"});
        assert_eq!(codec.decode(PLAIN, ISSUED_AT, 300).unwrap(), value);
        assert_eq!(codec.encode(&value, ISSUED_AT).unwrap(), PLAIN);
    }

    #[test]
    fn compressed_wire_preserves_utf8_and_flask_tags() {
        let codec = FlaskCookie::new(FIXTURE_KEY);
        let value = json!({
            "_permanent": true,
            "feedback": {" t": ["display:fixture", "Écran de recette ".repeat(8)]},
        });
        assert_eq!(codec.decode(COMPRESSED, ISSUED_AT, 300).unwrap(), value);
        let encoded = codec.encode(&value, ISSUED_AT).unwrap();
        assert!(encoded.starts_with('.'));
        assert_eq!(codec.decode(&encoded, ISSUED_AT, 300).unwrap(), value);
    }

    #[test]
    fn cookie_lifetime_and_signing_key_are_enforced() {
        let codec = FlaskCookie::new(FIXTURE_KEY);
        assert!(codec.decode(PLAIN, ISSUED_AT + 300, 300).is_ok());
        assert!(codec.decode(PLAIN, ISSUED_AT + 301, 300).is_err());
        assert!(codec.decode(PLAIN, ISSUED_AT - 1, 300).is_err());

        let other_instance = FlaskCookie::new([b'R'; 32]);
        assert!(other_instance.decode(PLAIN, ISSUED_AT, 300).is_err());
    }
}
