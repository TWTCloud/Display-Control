// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{Identity, SESSION_SECONDS};

pub(super) struct PairingData {
    pub id_hash: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub ip: String,
    pub browser_family: String,
}

impl PairingData {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id_hash: row.get("id_hash")?,
            created_at: row.get("created_at")?,
            expires_at: row.get("expires_at")?,
            ip: row.get("ip")?,
            browser_family: row.get("browser_family")?,
        })
    }
}

pub(super) struct PairingRequest {
    pub data: PairingData,
    pub code_hash: String,
    pub code_nonce: String,
    pub code_expires_at: i64,
    pub refreshed_at: i64,
}

impl PairingRequest {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            data: PairingData::from_row(row)?,
            code_hash: row.get("code_hash")?,
            code_nonce: row.get("code_nonce")?,
            code_expires_at: row.get("code_expires_at")?,
            refreshed_at: row.get("refreshed_at")?,
        })
    }
}

pub(super) struct PairingBinding {
    pub data: PairingData,
    pub surface_id: String,
    pub workspace_id: String,
}

impl PairingBinding {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            data: PairingData::from_row(row)?,
            surface_id: row.get("surface_id")?,
            workspace_id: row.get("workspace_id")?,
        })
    }
}

pub(super) enum Pairing {
    Request(PairingRequest),
    Binding(PairingBinding),
}

impl Pairing {
    pub fn data(&self) -> &PairingData {
        match self {
            Self::Request(request) => &request.data,
            Self::Binding(binding) => &binding.data,
        }
    }
}

pub(super) fn pairing_for_hash(db: &Connection, hash: &str) -> rusqlite::Result<Option<Pairing>> {
    let request = db
        .query_row(
            "SELECT * FROM reader_pairing_requests WHERE id_hash=?",
            [hash],
            PairingRequest::from_row,
        )
        .optional()?;
    if let Some(request) = request {
        return Ok(Some(Pairing::Request(request)));
    }
    db.query_row(
        "SELECT * FROM reader_pairings WHERE id_hash=?",
        [hash],
        PairingBinding::from_row,
    )
    .optional()
    .map(|row| row.map(Pairing::Binding))
}

pub(super) fn claimable_request(
    db: &Connection,
    code_hash: &str,
    now: i64,
) -> rusqlite::Result<Option<PairingData>> {
    db.query_row(
        "SELECT id_hash, created_at, expires_at, ip, browser_family FROM reader_pairing_requests
         WHERE code_hash=? AND code_expires_at>? AND expires_at>?",
        params![code_hash, now, now],
        PairingData::from_row,
    )
    .optional()
}

pub(super) struct BoundSession {
    pub id: String,
    pub expires_at: i64,
    pub current_secret_hash: String,
}

pub(super) fn bound_session(
    db: &Connection,
    workspace: &str,
    surface: &str,
) -> rusqlite::Result<Option<BoundSession>> {
    db.query_row(
        "SELECT id, expires_at, current_secret_hash FROM reader_sessions
         WHERE workspace_id=? AND surface_id=?",
        params![workspace, surface],
        |row| {
            Ok(BoundSession {
                id: row.get(0)?,
                expires_at: row.get(1)?,
                current_secret_hash: row.get(2)?,
            })
        },
    )
    .optional()
}

pub(super) struct Session {
    pub identity: Identity,
    pub created_at: i64,
    pub refreshed_at: i64,
    pub rotated_at: i64,
    pub current_secret_hash: String,
    pub previous_secret_hash: Option<String>,
    pub previous_until: Option<i64>,
    pub previous_confirmed: bool,
}

pub(super) fn session_for_secret(db: &Connection, hash: &str) -> rusqlite::Result<Option<Session>> {
    db.query_row(
        "SELECT s.*, d.generation FROM reader_session_secrets AS k
         JOIN reader_sessions AS s ON s.id=k.session_id AND s.workspace_id=k.workspace_id
           AND s.surface_id=k.surface_id
         JOIN displays AS d ON d.id=s.surface_id AND d.workspace_id=s.workspace_id
           AND d.transport='web'
         WHERE k.id_hash=?",
        [hash],
        |row| {
            Ok(Session {
                identity: Identity {
                    session_id: row.get("id")?,
                    surface_id: row.get("surface_id")?,
                    workspace_id: row.get("workspace_id")?,
                    generation: row.get("generation")?,
                    expires_at: row.get("expires_at")?,
                },
                created_at: row.get("created_at")?,
                refreshed_at: row.get("refreshed_at")?,
                rotated_at: row.get("rotated_at")?,
                current_secret_hash: row.get("current_secret_hash")?,
                previous_secret_hash: row.get("previous_secret_hash")?,
                previous_until: row.get("previous_until")?,
                previous_confirmed: row.get("previous_confirmed")?,
            })
        },
    )
    .optional()
}

pub(super) fn binding_expired(
    db: &Connection,
    identity: &Identity,
    now: i64,
) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM reader_pairings
                        WHERE surface_id=? AND workspace_id=? AND expires_at<=?)",
        params![identity.surface_id, identity.workspace_id, now],
        |row| row.get(0),
    )
}

pub(super) fn revoke_session(
    db: &Connection,
    id: &str,
    workspace: &str,
    surface: &str,
    now: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO reader_revocations
             (id_hash, surface_id, workspace_id, revoked_at, expires_at)
         SELECT id_hash, ?3, ?2, ?4, ?5 FROM reader_session_secrets
         WHERE session_id=?1 AND workspace_id=?2",
        params![
            id,
            workspace,
            surface,
            now,
            now.saturating_add(SESSION_SECONDS)
        ],
    )?;
    for sql in [
        "DELETE FROM reader_tickets WHERE session_id=? AND workspace_id=?",
        "DELETE FROM reader_session_secrets WHERE session_id=? AND workspace_id=?",
        "DELETE FROM reader_sessions WHERE id=? AND workspace_id=?",
    ] {
        db.execute(sql, params![id, workspace])?;
    }
    db.execute(
        "UPDATE commands SET status=CASE status WHEN 'pending' THEN 'expired' ELSE 'unknown' END
         WHERE surface_id=? AND workspace_id=? AND status IN ('pending','received')",
        params![surface, workspace],
    )?;
    Ok(())
}

pub(super) fn delete_surface(
    db: &Connection,
    workspace: &str,
    surface: &str,
    now: i64,
) -> rusqlite::Result<bool> {
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM displays WHERE workspace_id=? AND id=? AND transport='web')",
        params![workspace, surface],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(false);
    }
    if let Some(session) = bound_session(db, workspace, surface)? {
        revoke_session(db, &session.id, workspace, surface, now)?;
    }
    for sql in [
        "DELETE FROM reader_pairings WHERE workspace_id=? AND surface_id=?",
        "DELETE FROM reader_sessions WHERE workspace_id=? AND surface_id=?",
        "DELETE FROM reader_session_secrets WHERE workspace_id=? AND surface_id=?",
        "DELETE FROM reader_tickets WHERE workspace_id=? AND surface_id=?",
        "DELETE FROM commands WHERE workspace_id=? AND surface_id=?",
    ] {
        db.execute(sql, params![workspace, surface])?;
    }
    db.execute(
        "DELETE FROM relay_assignments WHERE workspace_id=?1 AND
         (screen_id=?2 OR resource_key IN
             (SELECT id FROM relay_resources WHERE workspace_id=?1 AND owner_id=?2))",
        params![workspace, surface],
    )?;
    db.execute(
        "DELETE FROM relay_resources WHERE workspace_id=? AND owner_id=?",
        params![workspace, surface],
    )?;
    db.execute(
        "DELETE FROM displays WHERE workspace_id=? AND id=?",
        params![workspace, surface],
    )?;
    Ok(true)
}

pub(super) fn purge_pairings(
    db: &Connection,
    now: i64,
    all_requests: bool,
) -> rusqlite::Result<()> {
    let mut statement = db.prepare(
        "SELECT surface_id, workspace_id, expires_at FROM reader_pairings
         WHERE ?1 OR expires_at<=?2",
    )?;
    let expired = statement
        .query_map(params![all_requests, now], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    for (surface, workspace, expires_at) in expired {
        if let Some(session) = bound_session(db, &workspace, &surface)? {
            if session.expires_at > now && expires_at > now {
                // Preserve recovery of a previously issued cookie within the exchange window.
                continue;
            }
            revoke_session(db, &session.id, &workspace, &surface, now)?;
        }
        let restore_pending: Option<bool> = db
            .query_row(
                "SELECT restore_pending FROM displays WHERE workspace_id=? AND id=?",
                params![workspace, surface],
                |row| row.get(0),
            )
            .optional()?;
        if !restore_pending.unwrap_or(false) {
            delete_surface(db, &workspace, &surface, now)?;
        }
        db.execute(
            "DELETE FROM reader_pairings WHERE workspace_id=? AND surface_id=?",
            params![workspace, surface],
        )?;
    }
    db.execute(
        "DELETE FROM reader_pairing_requests WHERE ?1 OR expires_at<=?2",
        params![all_requests, now],
    )?;
    Ok(())
}
