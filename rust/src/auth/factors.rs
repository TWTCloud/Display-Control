// SPDX-License-Identifier: AGPL-3.0-only

//! Second-factor formats shared with the Python controller. The caller owns
//! the transaction that consumes an accepted TOTP step or a recovery code.

use std::collections::HashSet;

use data_encoding::{BASE32, BASE32_NOPAD, HEXLOWER};
use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use sha2::Sha256;
use thiserror::Error;
use totp_rs::{Algorithm, Builder, Totp};

const TOTP_SECRET_BYTES: usize = 20;
const TOTP_STEP_SECONDS: u64 = 30;
const TOTP_DIGITS: u8 = 6;
const TOTP_ISSUER: &str = "Display Control";
const URI_VALUE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
const URI_ACCOUNT: &AsciiSet = &URI_VALUE.remove(b'@');

const RECOVERY_CODE_COUNT: usize = 10;
const RECOVERY_CODE_LENGTH: usize = 8;
const RECOVERY_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const RECOVERY_DOMAIN: &[u8] = b"display-control/recovery-code/v1\0";

type RecoveryMac = Hmac<Sha256>;

#[derive(Debug, Error)]
pub enum FactorError {
    #[error("could not generate a second-factor secret")]
    RandomUnavailable,
    #[error("a valid account id is required")]
    InvalidAccountId,
    #[error("the recovery key must contain at least 32 bytes")]
    InvalidRecoveryKey,
}

pub struct RecoveryCode {
    /// Plaintext disclosed once to the account owner.
    pub code: String,
    /// Account-bound value stored in SQLite.
    pub code_hmac: String,
}

pub fn generate_totp_secret() -> Result<String, FactorError> {
    let mut secret = [0; TOTP_SECRET_BYTES];
    getrandom::fill(&mut secret).map_err(|_| FactorError::RandomUnavailable)?;
    Ok(BASE32_NOPAD.encode(&secret))
}

/// Return the most recent matching step within one interval of the clock.
pub fn verify_totp_step(secret: &str, code: &str, last_step: i64, now: i64) -> Option<i64> {
    if code.len() != usize::from(TOTP_DIGITS) || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    let current = u64::try_from(now).ok()? / TOTP_STEP_SECONDS;
    let totp = totp(secret)?;
    let mut accepted = None;
    for counter in current.saturating_sub(1)..=current + 1 {
        let step = i64::try_from(counter).ok()?;
        if step > last_step && totp.check(code, counter * TOTP_STEP_SECONDS).is_some() {
            accepted = Some(step);
        }
    }
    accepted
}

fn totp(secret: &str) -> Option<Totp> {
    let mut encoded = secret.to_ascii_uppercase();
    let padding = (8 - encoded.len() % 8) % 8;
    encoded.extend(std::iter::repeat_n('=', padding));

    Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(TOTP_DIGITS)
        .with_step_duration(TOTP_STEP_SECONDS)
        .with_skew(0)
        .with_secret(BASE32.decode(encoded.as_bytes()).ok()?)
        .build()
        .ok()
}

#[cfg(test)]
pub(crate) fn totp_code(secret: &str, now: i64) -> String {
    let now = u64::try_from(now).unwrap();
    totp(secret).unwrap().generate(now).to_string()
}

pub fn totp_uri(secret: &str, email: &str) -> String {
    let issuer = utf8_percent_encode(TOTP_ISSUER, URI_VALUE);
    let account = utf8_percent_encode(email, URI_ACCOUNT);
    let secret = utf8_percent_encode(secret, URI_VALUE);
    format!(
        "otpauth://totp/{issuer}:{account}?secret={secret}&issuer={issuer}&algorithm=SHA1&digits={TOTP_DIGITS}&period={TOTP_STEP_SECONDS}"
    )
}

/// Generate a fresh set, excluding every digest supplied by the transaction.
pub fn generate_recovery_codes(
    user_id: &str,
    key: &[u8],
    previous_hashes: &HashSet<String>,
) -> Result<Vec<RecoveryCode>, FactorError> {
    let mac = recovery_mac(user_id, key)?;
    let mut codes: Vec<RecoveryCode> = Vec::with_capacity(RECOVERY_CODE_COUNT);
    while codes.len() < RECOVERY_CODE_COUNT {
        let code = random_recovery_code()?;
        let code_hmac = digest_recovery_code(mac.clone(), &code);
        if previous_hashes.contains(&code_hmac)
            || codes.iter().any(|existing| existing.code_hmac == code_hmac)
        {
            continue;
        }
        codes.push(RecoveryCode {
            code: code.into_iter().map(char::from).collect(),
            code_hmac,
        });
    }
    Ok(codes)
}

/// Return the lookup value for an accepted spelling of a recovery code.
pub fn recovery_code_hash(
    user_id: &str,
    key: &[u8],
    code: &str,
) -> Result<Option<String>, FactorError> {
    let mac = recovery_mac(user_id, key)?;
    Ok(canonical_recovery_code(code).map(|code| digest_recovery_code(mac, &code)))
}

fn canonical_recovery_code(code: &str) -> Option<[u8; RECOVERY_CODE_LENGTH]> {
    let mut input = code
        .bytes()
        .filter(|&byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c));
    let mut canonical = [0; RECOVERY_CODE_LENGTH];
    for (index, output) in canonical.iter_mut().enumerate() {
        let mut byte = input.next()?;
        if index == RECOVERY_CODE_LENGTH / 2 && byte == b'-' {
            byte = input.next()?;
        }
        byte = byte.to_ascii_uppercase();
        if !RECOVERY_ALPHABET.contains(&byte) {
            return None;
        }
        *output = byte;
    }
    input.next().is_none().then_some(canonical)
}

fn recovery_mac(user_id: &str, key: &[u8]) -> Result<RecoveryMac, FactorError> {
    if user_id.is_empty() {
        return Err(FactorError::InvalidAccountId);
    }
    let length = u32::try_from(user_id.len()).map_err(|_| FactorError::InvalidAccountId)?;
    if key.len() < 32 {
        return Err(FactorError::InvalidRecoveryKey);
    }

    let mut mac = RecoveryMac::new_from_slice(key).map_err(|_| FactorError::InvalidRecoveryKey)?;
    mac.update(RECOVERY_DOMAIN);
    mac.update(&length.to_be_bytes());
    mac.update(user_id.as_bytes());
    Ok(mac)
}

fn digest_recovery_code(mut mac: RecoveryMac, code: &[u8; RECOVERY_CODE_LENGTH]) -> String {
    mac.update(code);
    HEXLOWER.encode(&mac.finalize().into_bytes())
}

fn random_recovery_code() -> Result<[u8; RECOVERY_CODE_LENGTH], FactorError> {
    // Keep an equal number of byte values for every letter in the alphabet.
    const LIMIT: usize = 256 - (256 % RECOVERY_ALPHABET.len());
    let mut code = [0; RECOVERY_CODE_LENGTH];
    let mut filled = 0;
    while filled < code.len() {
        let mut random = [0; RECOVERY_CODE_LENGTH];
        getrandom::fill(&mut random).map_err(|_| FactorError::RandomUnavailable)?;
        let indices = random
            .into_iter()
            .map(usize::from)
            .filter(|&byte| byte < LIMIT);
        for index in indices.take(code.len() - filled) {
            code[filled] = RECOVERY_ALPHABET[index % RECOVERY_ALPHABET.len()];
            filled += 1;
        }
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 6238, appendix B. The application uses the last six digits.
    const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    const RECOVERY_KEY: &[u8] = b"server recovery key: 32 bytes min!";

    #[test]
    fn totp_accepts_adjacent_rfc_steps_and_refuses_reuse() {
        let now = 1_111_111_111;
        let previous = 1_111_111_109;
        let step = 37_037_037;
        assert_eq!(
            verify_totp_step(RFC_SECRET, "050471", step - 1, now),
            Some(step)
        );
        assert_eq!(
            verify_totp_step(&RFC_SECRET.to_ascii_lowercase(), "081804", step - 2, now),
            Some(step - 1)
        );
        assert_eq!(
            verify_totp_step(RFC_SECRET, "050471", step - 1, previous),
            Some(step)
        );
        assert!(verify_totp_step(RFC_SECRET, "050471", step, now).is_none());
        assert!(verify_totp_step(RFC_SECRET, "050471", step - 1, previous - 30).is_none());
        assert!(verify_totp_step(RFC_SECRET, "٠٥٠٤٧١", step - 1, now).is_none());
    }

    #[test]
    fn totp_seed_and_uri_match_the_provisioning_format() {
        let secret = generate_totp_secret().unwrap();
        assert_eq!(secret.len(), 32);
        assert_eq!(BASE32_NOPAD.decode(secret.as_bytes()).unwrap().len(), 20);
        assert_eq!(
            totp_uri("JBSWY3DPEHPK3PXP", "a+b@example.test"),
            "otpauth://totp/Display%20Control:a%2Bb@example.test\
             ?secret=JBSWY3DPEHPK3PXP&issuer=Display%20Control&algorithm=SHA1&digits=6&period=30"
        );
    }

    #[test]
    fn recovery_hash_matches_the_python_message_and_ascii_normalization() {
        let mut expected = RecoveryMac::new_from_slice(RECOVERY_KEY).unwrap();
        expected.update(b"display-control/recovery-code/v1\0\x00\x00\x00\x05\xc3\xa9lan2345ABCD");
        let expected = HEXLOWER.encode(&expected.finalize().into_bytes());
        assert_eq!(
            recovery_code_hash("élan", RECOVERY_KEY, "\t2 3 4 5 -\r\nAbCd\x0b\x0c").unwrap(),
            Some(expected)
        );
        for invalid in ["234-5ABCD", "2345--ABCD", "2345\u{a0}ABCD", "2345ABCI"] {
            assert!(
                recovery_code_hash("élan", RECOVERY_KEY, invalid)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn replacement_generates_ten_unique_codes_outside_the_previous_set() {
        let previous = generate_recovery_codes("alice", RECOVERY_KEY, &HashSet::new())
            .unwrap()
            .into_iter()
            .map(|code| code.code_hmac)
            .collect::<HashSet<_>>();
        let new = generate_recovery_codes("alice", RECOVERY_KEY, &previous).unwrap();
        assert_eq!(new.len(), 10);
        assert_eq!(
            new.iter()
                .map(|code| &code.code_hmac)
                .collect::<HashSet<_>>()
                .len(),
            10
        );
        for code in new {
            assert_eq!(code.code.len(), 8);
            assert!(!previous.contains(&code.code_hmac));
            assert_eq!(
                recovery_code_hash("alice", RECOVERY_KEY, &code.code).unwrap(),
                Some(code.code_hmac)
            );
        }
    }
}
