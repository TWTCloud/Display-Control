// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::storage::sessions::token_hash;

use super::store::{self, Session};
use super::{
    Identity, REFRESH_SECONDS, ROTATION_GRACE_SECONDS, ROTATION_SECONDS, ReaderError, ReaderPost,
    ReaderResult, ReaderService, SESSION_SECONDS, TICKET_SECONDS, browser_family, equal, ip_label,
    mac, token,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Credential {
    Current,
    Previous,
    Retired,
}

enum Operation {
    Renew,
    Refresh,
    Ticket,
}

enum PostOutcome {
    Ready(ReaderResult),
    ExpiredExchange,
    RevokedReuse,
}

impl ReaderService {
    pub fn bootstrap(
        &self,
        reader_cookie: &str,
        pairing_cookie: &str,
        now: i64,
    ) -> Result<Value, ReaderError> {
        if reader_cookie.is_empty() && pairing_cookie.is_empty() {
            return Ok(json!({"screen": "pairing"}));
        }
        let mut db = self.read()?;
        let read = db.transaction()?;
        let mut failure = None;
        if !reader_cookie.is_empty() {
            match authenticate_in(&read, reader_cookie, now) {
                Ok(identity) => {
                    let name: Option<String> = read
                        .query_row(
                            "SELECT label FROM displays WHERE id=? AND workspace_id=?",
                            params![identity.surface_id, identity.workspace_id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    return Ok(json!({
                        "screen": "ready", "surface_id": identity.surface_id,
                        "name": name.unwrap_or_default(),
                        "csrf_token": self.csrf("reader", &identity.session_id),
                    }));
                }
                Err(error) if error.code() == "revoked" => failure = Some("revoked"),
                Err(error) if error.code() == "session_expired" => failure = Some("expired"),
                Err(error) => return Err(error),
            }
        }
        if !pairing_cookie.is_empty() {
            let pairing = store::pairing_for_hash(&read, &token_hash(pairing_cookie))?;
            if let Some(pairing) = pairing
                && pairing.data().expires_at > now
            {
                return Ok(json!({
                    "screen": "waiting", "csrf_token": self.csrf("pairing", &pairing.data().id_hash),
                }));
            }
            failure.get_or_insert("expired");
        }
        Ok(json!({"screen": failure.unwrap_or("pairing")}))
    }

    pub fn authenticate(&self, cookie: &str, now: i64) -> Result<Identity, ReaderError> {
        let mut db = self.read()?;
        let read = db.transaction()?;
        authenticate_in(&read, cookie, now)
    }

    pub fn renew(&self, request: ReaderPost<'_>) -> Result<ReaderResult, ReaderError> {
        self.post(request, Operation::Renew)
    }

    pub fn refresh(&self, request: ReaderPost<'_>) -> Result<ReaderResult, ReaderError> {
        self.post(request, Operation::Refresh)
    }

    pub fn ticket(&self, request: ReaderPost<'_>) -> Result<ReaderResult, ReaderError> {
        self.post(request, Operation::Ticket)
    }

    pub fn consume_ticket(
        &self,
        cookie: &str,
        ticket: &str,
        generation: Option<i64>,
        now: i64,
    ) -> Result<Identity, ReaderError> {
        self.write(|db| {
            let (session, _) = lookup(db, cookie, now, false)?;
            let identity = session.identity;
            let expected = generation.unwrap_or(identity.generation);
            if expected != identity.generation {
                return Err(invalid_ticket());
            }
            let changed = db.execute(
                "DELETE FROM reader_tickets WHERE id_hash=? AND session_id=? AND surface_id=?
                 AND workspace_id=? AND generation=? AND expires_at>?",
                params![
                    token_hash(ticket),
                    identity.session_id,
                    identity.surface_id,
                    identity.workspace_id,
                    expected,
                    now,
                ],
            )?;
            if changed != 1 {
                return Err(invalid_ticket());
            }
            Ok(identity)
        })
    }

    fn post(
        &self,
        request: ReaderPost<'_>,
        operation: Operation,
    ) -> Result<ReaderResult, ReaderError> {
        self.check_envelope(request)?;
        let now = request.now;
        let outcome = self.write(|db| {
            let (session, credential) = lookup(db, request.cookie, now, true)?;
            let identity = &session.identity;
            self.check_csrf("reader", &identity.session_id, request.csrf_token)?;
            if store::binding_expired(db, identity, now)? {
                store::purge_pairings(db, now, false)?;
                return Ok(PostOutcome::ExpiredExchange);
            }
            if credential == Credential::Retired {
                let just_confirmed = session.previous_confirmed
                    && session.previous_until.is_some_and(|until| until > now)
                    && session
                        .previous_secret_hash
                        .as_deref()
                        .is_some_and(|hash| equal(hash, &token_hash(request.cookie)));
                if just_confirmed {
                    return Err(ReaderError::protocol("invalid_csrf", 403));
                }
                store::revoke_session(
                    db,
                    &identity.session_id,
                    &identity.workspace_id,
                    &identity.surface_id,
                    now,
                )?;
                db.execute(
                    "UPDATE displays SET last_error='reader_session_reuse'
                     WHERE id=? AND workspace_id=?",
                    params![identity.surface_id, identity.workspace_id],
                )?;
                return Ok(PostOutcome::RevokedReuse);
            }
            self.accept_post(db, request, &operation, session, credential)
                .map(PostOutcome::Ready)
        })?;
        match outcome {
            PostOutcome::Ready(result) => Ok(result),
            PostOutcome::ExpiredExchange => Err(revoked()),
            PostOutcome::RevokedReuse => {
                eprintln!("auth event=reader_session_reuse");
                Err(revoked())
            }
        }
    }

    fn accept_post(
        &self,
        db: &Connection,
        request: ReaderPost<'_>,
        operation: &Operation,
        session: Session,
        credential: Credential,
    ) -> Result<ReaderResult, ReaderError> {
        let identity = &session.identity;
        let now = request.now;
        db.execute(
            "DELETE FROM reader_pairings WHERE surface_id=? AND workspace_id=?",
            params![identity.surface_id, identity.workspace_id],
        )?;
        if credential == Credential::Current
            && session.previous_secret_hash.is_some()
            && !session.previous_confirmed
        {
            db.execute(
                "UPDATE reader_sessions SET previous_confirmed=1 WHERE id=? AND workspace_id=?",
                params![identity.session_id, identity.workspace_id],
            )?;
        }
        let expires_at = self.refresh_expiry(db, &session, request)?;
        let cookie = if credential == Credential::Previous {
            self.rotate_secret(request.cookie, &identity.session_id, session.rotated_at)
        } else if matches!(operation, Operation::Renew)
            && now.saturating_sub(session.rotated_at) >= ROTATION_SECONDS
        {
            self.record_rotation(db, identity, request.cookie, now)?
        } else {
            request.cookie.to_owned()
        };
        let remaining = expires_at.saturating_sub(now);
        let mut payload = json!({
            "screen": "ready", "csrf_token": self.csrf("reader", &identity.session_id),
            "expires_in": remaining,
        });
        if matches!(operation, Operation::Ticket) {
            payload["ticket"] = Value::String(Self::issue_ticket(db, identity, expires_at, now)?);
        }
        Ok(ReaderResult {
            payload,
            reader_cookie: Some(cookie),
            pairing_cookie: None,
            clear_pairing: false,
            cookie_max_age: remaining,
        })
    }

    fn refresh_expiry(
        &self,
        db: &Connection,
        session: &Session,
        request: ReaderPost<'_>,
    ) -> Result<i64, ReaderError> {
        let now = request.now;
        let identity = &session.identity;
        if now.saturating_sub(session.refreshed_at) < REFRESH_SECONDS {
            return Ok(identity.expires_at);
        }
        let sliding = now.saturating_add(SESSION_SECONDS);
        let expiry = if let Some(maximum) = self.max_lifetime {
            sliding.min(session.created_at.saturating_add(maximum))
        } else {
            sliding
        };
        db.execute(
            "UPDATE reader_sessions SET refreshed_at=?, expires_at=?, ip=?, browser_family=?
             WHERE id=? AND workspace_id=?",
            params![
                now,
                expiry,
                ip_label(request.ip),
                browser_family(request.user_agent),
                identity.session_id,
                identity.workspace_id,
            ],
        )?;
        Ok(expiry)
    }

    fn rotate_secret(&self, cookie: &str, id: &str, rotation_at: i64) -> String {
        mac(&self.keys.rotation, &format!("{id}:{rotation_at}:{cookie}"))
    }

    fn record_rotation(
        &self,
        db: &Connection,
        identity: &Identity,
        cookie: &str,
        now: i64,
    ) -> Result<String, ReaderError> {
        let secret = self.rotate_secret(cookie, &identity.session_id, now);
        let digest = token_hash(&secret);
        db.execute(
            "UPDATE reader_sessions SET current_secret_hash=?, previous_secret_hash=?,
             previous_until=?, previous_confirmed=0, rotated_at=?
             WHERE id=? AND workspace_id=?",
            params![
                digest,
                token_hash(cookie),
                now.saturating_add(ROTATION_GRACE_SECONDS),
                now,
                identity.session_id,
                identity.workspace_id,
            ],
        )?;
        db.execute(
            "INSERT INTO reader_session_secrets (id_hash, session_id, surface_id, workspace_id)
             VALUES (?,?,?,?)",
            params![
                digest,
                identity.session_id,
                identity.surface_id,
                identity.workspace_id
            ],
        )?;
        Ok(secret)
    }

    fn issue_ticket(
        db: &Connection,
        identity: &Identity,
        expires_at: i64,
        now: i64,
    ) -> Result<String, ReaderError> {
        let ticket = token()?;
        db.execute("DELETE FROM reader_tickets WHERE expires_at<=?", [now])?;
        db.execute(
            "INSERT INTO reader_tickets
             (id_hash, session_id, surface_id, workspace_id, generation, created_at, expires_at)
             VALUES (?,?,?,?,?,?,?)",
            params![
                token_hash(&ticket),
                identity.session_id,
                identity.surface_id,
                identity.workspace_id,
                identity.generation,
                now,
                now.saturating_add(TICKET_SECONDS).min(expires_at),
            ],
        )?;
        Ok(ticket)
    }
}

fn authenticate_in(db: &Connection, cookie: &str, now: i64) -> Result<Identity, ReaderError> {
    let (session, _) = lookup(db, cookie, now, false)?;
    if store::binding_expired(db, &session.identity, now)? {
        return Err(revoked());
    }
    Ok(session.identity)
}

fn lookup(
    db: &Connection,
    cookie: &str,
    now: i64,
    allow_retired: bool,
) -> Result<(Session, Credential), ReaderError> {
    let hash = token_hash(cookie);
    let recorded_revocation: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM reader_revocations WHERE id_hash=? AND expires_at>?)",
        params![hash, now],
        |row| row.get(0),
    )?;
    if recorded_revocation {
        return Err(revoked());
    }
    let session = store::session_for_secret(db, &hash)?
        .filter(|session| session.identity.expires_at > now)
        .ok_or_else(|| ReaderError::protocol("session_expired", 401))?;
    let credential = if equal(&hash, &session.current_secret_hash) {
        Credential::Current
    } else if !session.previous_confirmed
        && session.previous_until.is_some_and(|until| until > now)
        && session
            .previous_secret_hash
            .as_deref()
            .is_some_and(|previous| equal(previous, &hash))
    {
        Credential::Previous
    } else if allow_retired {
        Credential::Retired
    } else {
        return Err(revoked());
    };
    Ok((session, credential))
}

fn revoked() -> ReaderError {
    ReaderError::protocol("revoked", 403)
}

fn invalid_ticket() -> ReaderError {
    ReaderError::protocol("invalid_ticket", 403)
}
