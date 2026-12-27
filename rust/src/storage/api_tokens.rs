// SPDX-License-Identifier: AGPL-3.0-only

//! Personal API tokens. Only the digest of a token is stored.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use data_encoding::HEXLOWER;
use rusqlite::{Connection, OptionalExtension, params};
use subtle::ConstantTimeEq;

use super::sessions::{SessionError, token_hash};

pub const PREFIX: &str = "dct_";
const ID_BYTES: usize = 8;
const SECRET_BYTES: usize = 32;
/// The last use is a hint for its owner: one write a minute is enough.
const LAST_USED_SECONDS: i64 = 60;

pub struct ApiToken {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
}

pub(super) fn migrate(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE api_tokens (
            id TEXT PRIMARY KEY NOT NULL,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            name TEXT NOT NULL, secret_hash TEXT NOT NULL,
            created_at INTEGER NOT NULL, expires_at INTEGER, last_used_at INTEGER
        );
        CREATE INDEX api_tokens_user ON api_tokens(user_id);
        CREATE TRIGGER api_tokens_on_delete AFTER DELETE ON users
        BEGIN DELETE FROM api_tokens WHERE user_id = OLD.id; END;",
    )
}

/// Returns the token itself, which cannot be read again.
pub fn create(
    db: &Connection,
    user_id: &str,
    name: &str,
    expires_at: Option<i64>,
    now: i64,
) -> Result<String, SessionError> {
    let id = HEXLOWER.encode(&random::<ID_BYTES>()?);
    let secret = URL_SAFE_NO_PAD.encode(random::<SECRET_BYTES>()?);
    db.execute(
        "INSERT INTO api_tokens (id, user_id, name, secret_hash, created_at, expires_at)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![id, user_id, name, token_hash(&secret), now, expires_at],
    )?;
    Ok(format!("{PREFIX}{id}_{secret}"))
}

pub fn list(db: &Connection, user_id: &str) -> rusqlite::Result<Vec<ApiToken>> {
    let mut query = db.prepare(
        "SELECT id, name, created_at, expires_at, last_used_at FROM api_tokens
         WHERE user_id = ? ORDER BY created_at DESC, rowid DESC",
    )?;
    let rows = query.query_map([user_id], |row| {
        Ok(ApiToken {
            id: row.get(0)?,
            name: row.get(1)?,
            created_at: row.get(2)?,
            expires_at: row.get(3)?,
            last_used_at: row.get(4)?,
        })
    })?;
    rows.collect()
}

/// False when this account has no such token.
pub fn revoke(db: &Connection, user_id: &str, id: &str) -> rusqlite::Result<bool> {
    let removed = db.execute(
        "DELETE FROM api_tokens WHERE id = ? AND user_id = ?",
        [id, user_id],
    )?;
    Ok(removed == 1)
}

/// Taking an account back also takes it back from the programs that hold its tokens.
pub fn revoke_all(db: &Connection, user_id: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM api_tokens WHERE user_id = ?", [user_id])?;
    Ok(())
}

/// The owner of a live token. The identifier finds the row, so that the secret is only ever
/// compared in constant time.
pub fn authenticate(db: &Connection, token: &str, now: i64) -> rusqlite::Result<Option<String>> {
    let Some((id, secret)) = split(token) else {
        return Ok(None);
    };
    let row = db
        .query_row(
            "SELECT user_id, secret_hash, expires_at, last_used_at FROM api_tokens WHERE id = ?",
            [id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((user_id, expected, expires_at, last_used_at)) = row else {
        return Ok(None);
    };
    let matches = bool::from(token_hash(secret).as_bytes().ct_eq(expected.as_bytes()));
    if !matches || expires_at.is_some_and(|end| end <= now) {
        return Ok(None);
    }
    if last_used_at.is_none_or(|used| now.saturating_sub(used) >= LAST_USED_SECONDS) {
        db.execute(
            "UPDATE api_tokens SET last_used_at = ? WHERE id = ?",
            params![now, id],
        )?;
    }
    Ok(Some(user_id))
}

/// The identifier, which is not secret, and the secret.
fn split(token: &str) -> Option<(&str, &str)> {
    token.strip_prefix(PREFIX)?.split_once('_')
}

fn random<const N: usize>() -> Result<[u8; N], SessionError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| SessionError::RandomUnavailable)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000;

    fn database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE users (id TEXT PRIMARY KEY);
             INSERT INTO users VALUES ('owner'), ('other');",
        )
        .unwrap();
        migrate(&db, NOW).unwrap();
        db
    }

    #[test]
    fn only_the_digest_of_a_token_is_stored() {
        let db = database();
        let token = create(&db, "owner", "Sauvegarde", None, NOW).unwrap();
        assert_ne!(token, create(&db, "owner", "Autre", None, NOW).unwrap());
        let (id, secret) = split(&token).unwrap();
        assert_eq!((id.len(), secret.len()), (16, 43));

        let stored: String = db
            .query_row(
                "SELECT id || name || secret_hash FROM api_tokens WHERE id = ?",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!stored.contains(secret));
        assert!(stored.ends_with(&token_hash(secret)));
    }

    #[test]
    fn a_token_opens_its_account_until_its_end() {
        let db = database();
        let token = create(&db, "owner", "Limité", Some(NOW + 100), NOW).unwrap();
        let account = |token: &str, now| authenticate(&db, token, now).unwrap();
        assert_eq!(account(&token, NOW + 99).as_deref(), Some("owner"));
        assert_eq!(account(&token, NOW + 100), None);

        let (start, last) = token.split_at(token.len() - 1);
        let other = if last == "A" { "B" } else { "A" };
        let (_, secret) = split(&token).unwrap();
        for wrong in [
            format!("{start}{other}"),
            start.to_owned(),
            format!("{PREFIX}0000000000000000_{secret}"),
            secret.to_owned(),
            PREFIX.to_owned(),
            String::new(),
        ] {
            assert_eq!(account(&wrong, NOW), None, "{wrong}");
        }
    }

    #[test]
    fn the_last_use_is_written_at_most_once_a_minute() {
        let db = database();
        let token = create(&db, "owner", "Tableau", None, NOW).unwrap();
        let used = || list(&db, "owner").unwrap()[0].last_used_at;
        assert_eq!(used(), None);
        for (now, expected) in [(NOW, NOW), (NOW + 59, NOW), (NOW + 60, NOW + 60)] {
            assert!(authenticate(&db, &token, now).unwrap().is_some());
            assert_eq!(used(), Some(expected));
        }
    }

    #[test]
    fn an_account_only_sees_and_revokes_its_own_tokens() {
        let db = database();
        let first = create(&db, "owner", "Premier", None, NOW).unwrap();
        let second = create(&db, "owner", "Second", Some(NOW + 9), NOW).unwrap();
        create(&db, "other", "Voisin", None, NOW).unwrap();
        let tokens = list(&db, "owner").unwrap();
        let names: Vec<_> = tokens.iter().map(|token| token.name.as_str()).collect();
        assert_eq!(names, ["Second", "Premier"]);

        let id = &tokens[1].id;
        assert!(!revoke(&db, "other", id).unwrap());
        assert!(revoke(&db, "owner", id).unwrap());
        assert!(!revoke(&db, "owner", id).unwrap());
        assert_eq!(authenticate(&db, &first, NOW).unwrap(), None);
        assert!(authenticate(&db, &second, NOW).unwrap().is_some());

        db.execute("DELETE FROM users WHERE id = 'owner'", [])
            .unwrap();
        assert_eq!(authenticate(&db, &second, NOW).unwrap(), None);
        assert_eq!(list(&db, "other").unwrap().len(), 1);
    }
}
