// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::URL_SAFE};
use data_encoding::HEXLOWER;
use fernet::Fernet;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use tempfile::NamedTempFile;
use thiserror::Error;

const SESSION_SECRET: &str = "session.secret";
const CONTROLLER_KEY: &str = "controller.fernet";

#[derive(Debug, Error)]
pub enum SecretsError {
    #[error("Controller identity files are unavailable")]
    Io(#[from] io::Error),
    #[error("System randomness is unavailable")]
    Randomness,
    #[error("The controller session secret has an invalid length")]
    InvalidSessionSecret,
    #[error("The controller Fernet key is invalid")]
    InvalidControllerKey,
}

pub struct Secrets {
    session_key: [u8; 32],
    fernet: Fernet,
}

impl Secrets {
    pub fn load(directory: &Path) -> Result<Self, SecretsError> {
        let session_key = read_or_create(&directory.join(SESSION_SECRET), || {
            random_key().map(|key| key.to_vec())
        })?
        .try_into()
        .map_err(|_| SecretsError::InvalidSessionSecret)?;
        let key = read_or_create(&directory.join(CONTROLLER_KEY), || {
            random_key().map(|key| URL_SAFE.encode(key).into_bytes())
        })?;
        let key = std::str::from_utf8(&key).map_err(|_| SecretsError::InvalidControllerKey)?;
        let fernet = Fernet::new(key.trim()).ok_or(SecretsError::InvalidControllerKey)?;
        Ok(Self {
            session_key,
            fernet,
        })
    }

    pub fn session_key(&self) -> [u8; 32] {
        self.session_key
    }

    pub fn account_key(&self, normalized_email: &str) -> String {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.session_key)
            .expect("HMAC accepts a 32-byte key");
        mac.update(normalized_email.as_bytes());
        HEXLOWER.encode(&mac.finalize().into_bytes()[..8])
    }

    pub fn seal(&self, value: &[u8]) -> Vec<u8> {
        self.fernet.encrypt(value).into_bytes()
    }

    pub fn unseal(&self, token: &[u8]) -> Option<Vec<u8>> {
        self.fernet.decrypt(std::str::from_utf8(token).ok()?).ok()
    }
}

fn random_key() -> Result<[u8; 32], SecretsError> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| SecretsError::Randomness)?;
    Ok(key)
}

fn read_or_create(
    path: &Path,
    generate: impl FnOnce() -> Result<Vec<u8>, SecretsError>,
) -> Result<Vec<u8>, SecretsError> {
    match fs::read(path) {
        Ok(content) => return Ok(content),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let directory = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "identity file has no parent")
    })?;
    let content = generate()?;
    let mut temporary = NamedTempFile::new_in(directory)?;
    temporary.write_all(&content)?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(path) {
        Ok(_) => Ok(content),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(fs::read(path)?),
        Err(error) => Err(error.error.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn identity_files_are_private_and_reused_on_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let first = Secrets::load(directory.path()).unwrap();
        let token = first.seal(b"fixture");
        let second = Secrets::load(directory.path()).unwrap();
        assert!(first.session_key() == second.session_key());
        assert!(second.unseal(&token).as_deref() == Some(b"fixture".as_slice()));
        for file in [SESSION_SECRET, CONTROLLER_KEY] {
            let metadata = fs::metadata(directory.path().join(file)).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        }
    }
}
