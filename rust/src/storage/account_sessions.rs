// SPDX-License-Identifier: AGPL-3.0-only

//! The open sessions of an account, as their owner sees and closes them.

use rusqlite::{Connection, params};

use super::sessions::{SessionError, SessionStore, token_hash};

/// What the browser says of itself. Both names are empty when it says nothing known.
#[derive(Clone, Copy)]
pub struct Device {
    pub browser: &'static str,
    pub system: &'static str,
}

pub struct OpenSession {
    /// Names the session, without opening it or telling the hash that is stored.
    pub reference: String,
    pub browser: String,
    pub system: String,
    /// To the minute, like the renewal of a session.
    pub idle_seconds: i64,
    pub current: bool,
}

pub(super) fn migrate(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE auth_session_devices (
            id_hash TEXT PRIMARY KEY NOT NULL REFERENCES auth_sessions(id_hash) ON DELETE CASCADE,
            browser TEXT NOT NULL, system TEXT NOT NULL
        );
        CREATE TRIGGER auth_session_devices_on_delete AFTER DELETE ON auth_sessions
        BEGIN DELETE FROM auth_session_devices WHERE id_hash = OLD.id_hash; END;",
    )
}

impl SessionStore {
    /// Keep the first device seen with the session, which is the one that opened it.
    pub fn remember_device(&self, sid: &str, device: Device) -> Result<(), SessionError> {
        let db = self.connection()?;
        let digest = token_hash(sid);
        let known: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM auth_session_devices WHERE id_hash = ?)",
            [&digest],
            |row| row.get(0),
        )?;
        if !known {
            // Read from the sessions: a logout can have removed this one in the meantime.
            db.execute(
                "INSERT OR IGNORE INTO auth_session_devices (id_hash, browser, system) \
                 SELECT id_hash, ?, ? FROM auth_sessions WHERE id_hash = ?",
                params![device.browser, device.system, digest],
            )?;
        }
        Ok(())
    }

    /// The live sessions of the account: the current one, then the most recently used.
    pub fn open_sessions(
        &self,
        account: &str,
        current_sid: &str,
        ttl_seconds: i64,
        now: i64,
    ) -> Result<Vec<OpenSession>, SessionError> {
        let db = self.connection()?;
        let current = token_hash(current_sid);
        let mut query = db.prepare(
            "SELECT s.id_hash, s.expires_at, COALESCE(d.browser, ''), COALESCE(d.system, '') \
             FROM auth_sessions AS s LEFT JOIN auth_session_devices AS d ON d.id_hash = s.id_hash \
             WHERE s.account = ? AND s.expires_at > ? \
             ORDER BY s.id_hash = ? DESC, s.expires_at DESC, s.id_hash",
        )?;
        let sessions = query
            .query_map(params![account, now, current], |row| {
                let digest: String = row.get(0)?;
                // Each use moves the expiry to a full duration later.
                let last_seen = row.get::<_, i64>(1)?.saturating_sub(ttl_seconds);
                Ok(OpenSession {
                    reference: session_reference(&digest),
                    browser: row.get(2)?,
                    system: row.get(3)?,
                    idle_seconds: now.saturating_sub(last_seen).max(0),
                    current: digest == current,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(sessions)
    }

    /// The stored hash of another live session of the account, found by its reference.
    pub fn other_session(
        &self,
        account: &str,
        current_sid: &str,
        reference: &str,
        now: i64,
    ) -> Result<Option<String>, SessionError> {
        let db = self.connection()?;
        let mut query = db.prepare(
            "SELECT id_hash FROM auth_sessions \
             WHERE account = ? AND id_hash != ? AND expires_at > ?",
        )?;
        let digests = query
            .query_map(params![account, token_hash(current_sid), now], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(digests
            .into_iter()
            .find(|digest| session_reference(digest) == reference))
    }

    pub fn end_session_by_hash_in(db: &Connection, digest: &str) -> Result<(), SessionError> {
        db.execute("DELETE FROM auth_sessions WHERE id_hash = ?", [digest])?;
        Ok(())
    }
}

fn session_reference(digest: &str) -> String {
    let mut reference = token_hash(&format!("session-reference:{digest}"));
    reference.truncate(32);
    reference
}

#[cfg(test)]
mod tests {
    use rusqlite::OpenFlags;
    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::storage::{DATABASE_NAME, connect, schema};

    const NOW: i64 = 1_700_000_000;
    const TTL: i64 = 3_600;
    const FIREFOX: Device = Device {
        browser: "Firefox",
        system: "Linux",
    };
    const SAFARI: Device = Device {
        browser: "Safari",
        system: "iPhone",
    };

    fn fixture() -> (TempDir, SessionStore, Connection) {
        let directory = tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, NOW).unwrap();
        let db = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        db.execute_batch(
            "INSERT INTO workspaces (id,created_at,lan_access) VALUES ('one',1,0), ('two',1,0);
             INSERT INTO users (id,email,password_hash,created_at,workspace_id)
             VALUES ('owner','owner@example.invalid','synthetic',1,'one'),
                    ('other','other@example.invalid','synthetic',1,'two');",
        )
        .unwrap();
        (directory, SessionStore::new(path), db)
    }

    #[test]
    fn the_owner_sees_live_sessions_with_their_device_and_last_use() {
        let (_directory, store, _db) = fixture();
        let old = store.create_session("owner", TTL, NOW).unwrap();
        let current = store.create_session("owner", TTL, NOW + 600).unwrap();
        store.create_session("other", TTL, NOW + 600).unwrap();
        store.create_session("owner", 60, NOW).unwrap();
        store.remember_device(&current, FIREFOX).unwrap();
        store.remember_device(&current, SAFARI).unwrap();

        let sessions = store
            .open_sessions("owner", &current, TTL, NOW + 600)
            .unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].browser, "Firefox");
        assert_eq!(sessions[0].system, "Linux");
        assert_eq!(sessions[1].browser, "");
        assert_eq!((sessions[0].idle_seconds, sessions[0].current), (0, true));
        assert_eq!(
            (sessions[1].idle_seconds, sessions[1].current),
            (600, false)
        );
        for (session, sid) in sessions.iter().zip([&current, &old]) {
            assert_eq!(session.reference.len(), 32);
            assert!(!token_hash(sid).contains(&session.reference));
            assert_eq!(
                store
                    .session_account(&session.reference, TTL, NOW + 600)
                    .unwrap(),
                None
            );
        }
    }

    #[test]
    fn a_reference_only_finds_another_live_session_of_the_same_account() {
        let (_directory, store, _db) = fixture();
        let current = store.create_session("owner", TTL, NOW).unwrap();
        let second = store.create_session("owner", TTL, NOW).unwrap();
        let foreign = store.create_session("other", TTL, NOW).unwrap();
        let find = |sid: &str, now| {
            let reference = session_reference(&token_hash(sid));
            store
                .other_session("owner", &current, &reference, now)
                .unwrap()
        };
        assert_eq!(find(&second, NOW), Some(token_hash(&second)));
        assert_eq!(find(&second, NOW + TTL), None);
        assert_eq!(find(&current, NOW), None);
        assert_eq!(find(&foreign, NOW), None);
        for value in ["", second.as_str(), token_hash(&second).as_str()] {
            let found = store.other_session("owner", &current, value, NOW).unwrap();
            assert_eq!(found, None);
        }
    }

    #[test]
    fn an_ended_session_leaves_no_device_behind() {
        let (_directory, store, db) = fixture();
        let sid = store.create_session("owner", TTL, NOW).unwrap();
        let count = || -> i64 {
            db.query_row("SELECT COUNT(*) FROM auth_session_devices", [], |row| {
                row.get(0)
            })
            .unwrap()
        };
        store.remember_device(&sid, FIREFOX).unwrap();
        assert_eq!(count(), 1);
        SessionStore::end_session_by_hash_in(&db, &token_hash(&sid)).unwrap();
        assert_eq!(count(), 0);
        store.remember_device(&sid, FIREFOX).unwrap();
        assert_eq!(count(), 0);
    }
}
