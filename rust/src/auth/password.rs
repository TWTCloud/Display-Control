// SPDX-License-Identifier: AGPL-3.0-only

//! Read and write the password records stored by Werkzeug.

use std::fmt::Write as _;

use pbkdf2::pbkdf2_hmac_array;
use scrypt::{Params, scrypt};
use sha1::Sha1;
use sha2::{Sha224, Sha256, Sha384, Sha512};
use subtle::ConstantTimeEq;
use thiserror::Error;

const SALT_ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
const SALT_LENGTH: usize = 16;
const SCRYPT_LOG_N: u8 = 15;
const SCRYPT_N: u64 = 1 << SCRYPT_LOG_N;
const SCRYPT_R: u32 = 8;
const SCRYPT_P: u32 = 1;
const SCRYPT_LENGTH: usize = 64;

#[derive(Debug, Error)]
pub enum PasswordError {
    #[error("could not generate a password salt")]
    Salt,
    #[error("could not derive a password hash")]
    Hash,
}

/// Generate the same stored scrypt format as Werkzeug 3.1.
pub fn hash_password(password: &str) -> Result<String, PasswordError> {
    let salt = fresh_salt()?;
    let params = Params::new(SCRYPT_LOG_N, SCRYPT_R, SCRYPT_P).map_err(|_| PasswordError::Hash)?;
    let mut digest = [0; SCRYPT_LENGTH];
    scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut digest)
        .map_err(|_| PasswordError::Hash)?;
    Ok(format!(
        "scrypt:{SCRYPT_N}:{SCRYPT_R}:{SCRYPT_P}${salt}${}",
        digest_hex(&digest)
    ))
}

/// Verify a stored Werkzeug record with its encoded scheme and parameters.
pub fn verify_password(encoded: &str, password: &str) -> bool {
    let mut fields = encoded.splitn(3, '$');
    let (Some(method), Some(salt), Some(expected)) = (fields.next(), fields.next(), fields.next())
    else {
        return false;
    };
    if !expected
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return false;
    }

    let password = password.as_bytes();
    let salt = salt.as_bytes();
    let method: Vec<_> = method.splitn(5, ':').collect();
    match method.as_slice() {
        ["scrypt", n, r, p] if expected.len() == SCRYPT_LENGTH * 2 => {
            let Some(params) = scrypt_params(n, r, p) else {
                return false;
            };
            let mut digest = [0; SCRYPT_LENGTH];
            scrypt(password, salt, &params, &mut digest).is_ok()
                && matches_digest(&digest, expected)
        }
        ["pbkdf2", algorithm, iterations] => {
            verify_pbkdf2(algorithm, iterations, password, salt, expected)
        }
        _ => false,
    }
}

fn fresh_salt() -> Result<String, PasswordError> {
    let mut salt = String::with_capacity(SALT_LENGTH);
    // Discard the incomplete last group so every alphabet character is equally likely.
    let alphabet_size = SALT_ALPHABET.len();
    let upper_bound = 256 / alphabet_size * alphabet_size;
    while salt.len() < SALT_LENGTH {
        let mut candidates = [0; SALT_LENGTH];
        getrandom::fill(&mut candidates).map_err(|_| PasswordError::Salt)?;
        let remaining = SALT_LENGTH - salt.len();
        for index in candidates
            .into_iter()
            .map(usize::from)
            .filter(|&value| value < upper_bound)
            .take(remaining)
        {
            salt.push(char::from(SALT_ALPHABET[index % alphabet_size]));
        }
    }
    Ok(salt)
}

fn scrypt_params(n: &str, r: &str, p: &str) -> Option<Params> {
    let n: u64 = n.parse().ok()?;
    let r: u32 = r.parse().ok()?;
    let p: u32 = p.parse().ok()?;
    if n < 2 || !n.is_power_of_two() {
        return None;
    }

    // Werkzeug passes 132 × N × r × p as maxmem, which CPython bounds to a C int.
    let max_memory = n
        .checked_mul(u64::from(r))?
        .checked_mul(u64::from(p))?
        .checked_mul(132)?;
    i32::try_from(max_memory).ok()?;
    Params::new(u8::try_from(n.ilog2()).ok()?, r, p).ok()
}

fn verify_pbkdf2(
    algorithm: &str,
    iterations: &str,
    password: &[u8],
    salt: &[u8],
    expected: &str,
) -> bool {
    // Match the positive signed integer count accepted by hashlib.pbkdf2_hmac.
    let Ok(iterations) = iterations.parse::<i32>() else {
        return false;
    };
    let Ok(rounds) = u32::try_from(iterations) else {
        return false;
    };
    if rounds == 0 {
        return false;
    }

    match (algorithm, expected.len()) {
        ("sha1", 40) => matches_digest(
            &pbkdf2_hmac_array::<Sha1, 20>(password, salt, rounds),
            expected,
        ),
        ("sha224", 56) => matches_digest(
            &pbkdf2_hmac_array::<Sha224, 28>(password, salt, rounds),
            expected,
        ),
        ("sha256", 64) => matches_digest(
            &pbkdf2_hmac_array::<Sha256, 32>(password, salt, rounds),
            expected,
        ),
        ("sha384", 96) => matches_digest(
            &pbkdf2_hmac_array::<Sha384, 48>(password, salt, rounds),
            expected,
        ),
        ("sha512", 128) => matches_digest(
            &pbkdf2_hmac_array::<Sha512, 64>(password, salt, rounds),
            expected,
        ),
        _ => false,
    }
}

fn matches_digest(actual: &[u8], expected: &str) -> bool {
    bool::from(digest_hex(actual).as_bytes().ct_eq(expected.as_bytes()))
}

fn digest_hex(digest: &[u8]) -> String {
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::{hash_password, verify_password};

    #[test]
    fn verifies_scrypt_records_with_stored_parameters() {
        // Public test vector from RFC 7914 §12, in Werkzeug's record format.
        let record = concat!(
            "scrypt:16384:8:1$SodiumChloride$",
            "7023bdcb3afd7348461c06cd81fd38ebfda8fbba904f8e3ea9b543f6545da1f2",
            "d5432955613f0fcf62d49705242a9af9e61e85dc0d651e40dfcf017b45575887"
        );

        assert!(verify_password(record, "pleaseletmein"));
    }

    #[test]
    fn verifies_legacy_pbkdf2_records() {
        // Public vectors from RFC 6070 and RFC 7914 §11, with the digest
        // length used by hashlib.pbkdf2_hmac for each digest.
        let sha1 = "pbkdf2:sha1:4096$salt$4b007901b765489abead49d926f721d065a429c1";
        let sha256 = concat!(
            "pbkdf2:sha256:80000$NaCl$",
            "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56"
        );

        assert!(verify_password(sha1, "password"));
        assert!(verify_password(sha256, "Password"));
        assert!(!verify_password(sha1, "incorrect"));
    }

    #[test]
    fn writes_the_default_werkzeug_profile_and_verifies_utf8() {
        let password = "Écran de recette synthétique";
        let record = hash_password(password).unwrap();
        let fields: Vec<_> = record.split('$').collect();
        let [method, salt, digest] = fields.as_slice() else {
            panic!("expected a Werkzeug password record");
        };
        assert_eq!(*method, "scrypt:32768:8:1");
        assert_eq!(salt.len(), 16);
        assert!(salt.bytes().all(|byte| byte.is_ascii_alphanumeric()));
        assert_eq!(digest.len(), 128);
        assert!(verify_password(&record, password));
    }

    #[test]
    fn refuses_invalid_records() {
        let digest = "0".repeat(128);
        for record in [
            "missing-fields".to_owned(),
            format!("unknown:1$salt${digest}"),
            format!("scrypt:3:8:1$salt${digest}"),
            format!("scrypt:32768:0:1$salt${digest}"),
            format!("scrypt:9223372036854775808:8:1$salt${digest}"),
            format!("pbkdf2:sha512:0$salt${digest}"),
            format!("pbkdf2:sha512:2147483648$salt${digest}"),
            format!("pbkdf2:sha512:5$salt${digest}$extra"),
        ] {
            assert!(!verify_password(&record, "synthetic"));
        }
    }
}
