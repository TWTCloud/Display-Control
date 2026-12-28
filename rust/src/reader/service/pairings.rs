// SPDX-License-Identifier: AGPL-3.0-only

use std::cmp::Reverse;
use std::collections::HashMap;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use data_encoding::HEXLOWER;
use qrcode::{EcLevel, QrCode, render::svg};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::auth::rate_limit::{network_text, source_text};
use crate::storage::sessions::token_hash;

use super::store::{self, Pairing, PairingBinding, PairingRequest};
use super::{
    CODE_ALPHABET, Claimable, ClaimedDisplay, EXCHANGE_SECONDS, MAX_PAIRINGS, MAX_PAIRINGS_PER_IP,
    PAIRING_SECONDS, ReaderError, ReaderPost, ReaderResult, ReaderService, SESSION_SECONDS,
    browser_family, equal, identifier, ip_label, keyed_digest, mac, random_bytes, token,
};

/// One IPv6 subscriber commonly holds many /64, up to a whole /48.
const SITE_PREFIX: u32 = 48;

/// A place taken by a screen: its address, its request while it waits, and its age.
struct Place {
    ip: String,
    waiting: Option<String>,
    created_at: i64,
}

struct Candidate {
    code: String,
    nonce: String,
    hash: String,
}

enum PairingStep {
    Retry,
    Waiting { code: String, remaining: i64 },
    Ready(ReaderResult),
}

impl ReaderService {
    pub fn startup_cleanup(&self, now: i64) -> Result<(), ReaderError> {
        self.write(|db| {
            store::purge_pairings(db, now, true)?;
            db.execute("DELETE FROM reader_tickets WHERE expires_at<=?", [now])?;
            db.execute("DELETE FROM reader_revocations WHERE expires_at<=?", [now])?;
            Ok(())
        })
    }

    pub fn pairing(&self, request: ReaderPost<'_>) -> Result<ReaderResult, ReaderError> {
        self.check_envelope(request)?;
        let existing = if request.cookie.is_empty() {
            false
        } else {
            let db = self.read()?;
            store::pairing_for_hash(&db, &token_hash(request.cookie))?
                .is_some_and(|pairing| pairing.data().expires_at > request.now)
        };
        let cookie = if existing {
            request.cookie.to_owned()
        } else {
            token()?
        };
        let ident = token_hash(&cookie);

        for _ in 0..20 {
            // Code collision checks against another hub may acquire its own lock.
            let candidate = self.candidate(&cookie)?;
            let step = self.write(|db| {
                if (self.code_in_use)(&candidate.code) {
                    return Ok(PairingStep::Retry);
                }
                store::purge_pairings(db, request.now, false)?;
                let pairing = store::pairing_for_hash(db, &ident)?;
                if let Some(pairing) = &pairing {
                    self.check_csrf("pairing", &pairing.data().id_hash, request.csrf_token)?;
                }
                match pairing {
                    Some(Pairing::Binding(binding)) => self
                        .exchange(db, binding, request.now, &cookie)
                        .map(PairingStep::Ready),
                    Some(Pairing::Request(pending)) => {
                        self.poll_pairing(db, request.now, &cookie, pending, candidate)
                    }
                    None => self.create_pairing(db, request, &ident, candidate),
                }
            })?;
            match step {
                PairingStep::Retry => continue,
                PairingStep::Ready(result) => return Ok(result),
                PairingStep::Waiting { code, remaining } => {
                    let qr = self.qr(&code)?;
                    return Ok(ReaderResult {
                        payload: json!({
                            "screen": "waiting", "code": code, "qr": qr,
                            "expires_in": remaining, "csrf_token": self.csrf("pairing", &ident),
                        }),
                        reader_cookie: None,
                        pairing_cookie: Some(cookie),
                        clear_pairing: false,
                        cookie_max_age: PAIRING_SECONDS,
                    });
                }
            }
        }
        Err(too_many_pairings())
    }

    fn poll_pairing(
        &self,
        db: &Connection,
        now: i64,
        cookie: &str,
        pending: PairingRequest,
        candidate: Candidate,
    ) -> Result<PairingStep, ReaderError> {
        let displayed = self.pairing_code(cookie, &pending.code_nonce);
        let fresh =
            pending.code_expires_at > now && equal(&self.code_hash(&displayed), &pending.code_hash);
        let (code, expires_at) = if fresh {
            (displayed, pending.code_expires_at)
        } else {
            if code_exists(db, &candidate.hash)? {
                return Ok(PairingStep::Retry);
            }
            let expires_at = now
                .saturating_add(self.code_seconds)
                .min(pending.data.expires_at);
            db.execute(
                "UPDATE reader_pairing_requests SET code_hash=?, code_nonce=?, code_expires_at=?
                 WHERE id_hash=?",
                params![
                    candidate.hash,
                    candidate.nonce,
                    expires_at,
                    pending.data.id_hash,
                ],
            )?;
            (candidate.code, expires_at)
        };
        Ok(PairingStep::Waiting {
            code,
            remaining: expires_at.saturating_sub(now),
        })
    }

    fn create_pairing(
        &self,
        db: &Connection,
        request: ReaderPost<'_>,
        id_hash: &str,
        candidate: Candidate,
    ) -> Result<PairingStep, ReaderError> {
        let ip = ip_label(request.ip);
        let places = db
            .prepare(
                "SELECT ip, id_hash, created_at FROM reader_pairing_requests
                 UNION ALL SELECT ip, NULL, created_at FROM reader_pairings",
            )?
            .query_map([], |row| {
                Ok(Place {
                    ip: row.get(0)?,
                    waiting: row.get(1)?,
                    created_at: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let source = source_text(&ip);
        let count = places
            .iter()
            .filter(|place| source_text(&place.ip) == source)
            .count();
        if count >= MAX_PAIRINGS_PER_IP {
            return Err(too_many_pairings());
        }
        if code_exists(db, &candidate.hash)? {
            return Ok(PairingStep::Retry);
        }
        if places.len() >= MAX_PAIRINGS {
            let leaving = place_to_give_back(&places, &ip).ok_or_else(too_many_pairings)?;
            db.execute(
                "DELETE FROM reader_pairing_requests WHERE id_hash=?",
                [leaving],
            )?;
        }
        let now = request.now;
        db.execute(
            "INSERT INTO reader_pairing_requests
             (id_hash, code_hash, code_nonce, code_expires_at, created_at, refreshed_at,
              expires_at, ip, browser_family) VALUES (?,?,?,?,?,?,?,?,?)",
            params![
                id_hash,
                candidate.hash,
                candidate.nonce,
                now.saturating_add(self.code_seconds),
                now,
                now,
                now.saturating_add(PAIRING_SECONDS),
                ip,
                browser_family(request.user_agent),
            ],
        )?;
        Ok(PairingStep::Waiting {
            code: candidate.code,
            remaining: self.code_seconds,
        })
    }

    pub fn claimable(&self, code: &str, now: i64) -> Result<Option<Claimable>, ReaderError> {
        let Some(code) = normal_code(code) else {
            return Ok(None);
        };
        let db = self.read()?;
        let row = store::claimable_request(&db, &self.code_hash(&code), now)?;
        Ok(row.map(|row| Claimable {
            client_kind: "web",
            ip: row.ip,
            browser_family: row.browser_family,
            created_at: row.created_at,
            age: now.saturating_sub(row.created_at).max(0),
        }))
    }

    pub fn claim(
        &self,
        workspace: &str,
        code: &str,
        name: &str,
        replace_surface_id: &str,
        now: i64,
    ) -> Result<ClaimedDisplay, ReaderError> {
        let code = normal_code(code).ok_or_else(invalid_enrolment_code)?;
        let label = name.trim();
        if label.chars().count() > 100
            || (label.is_empty() && replace_surface_id.is_empty())
            || name.chars().any(|character| character < ' ')
        {
            return Err(ReaderError::protocol("invalid_name", 422));
        }

        self.write(|db| {
            store::purge_pairings(db, now, false)?;
            let row = store::claimable_request(db, &self.code_hash(&code), now)?
                .ok_or_else(invalid_enrolment_code)?;
            let workspace_exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=?)",
                [workspace],
                |row| row.get(0),
            )?;
            if !workspace_exists {
                return Err(invalid_enrolment_code());
            }
            let replaced_label = if replace_surface_id.is_empty() {
                None
            } else {
                Some(
                    replacement(db, workspace, replace_surface_id)?
                        .ok_or_else(invalid_enrolment_code)?,
                )
            };
            (self.admission)(db, workspace, 1, u32::from(replaced_label.is_some()), now)?;
            let (id, label) = if let Some(existing_label) = replaced_label {
                if !label.is_empty() {
                    db.execute(
                        "UPDATE displays SET label=? WHERE id=? AND workspace_id=?
                         AND transport='web' AND restore_pending=1",
                        params![label, replace_surface_id, workspace],
                    )?;
                }
                let label = if label.is_empty() {
                    existing_label
                } else {
                    label.to_owned()
                };
                (replace_surface_id.to_owned(), label)
            } else {
                let id = identifier()?;
                db.execute(
                    "INSERT INTO displays
                     (id, agent_url, agent_fingerprint, display_id, label, ticket,
                      token, state, transport, workspace_id, generation)
                     VALUES (?, '', '', 'web', ?, ?, NULL, 'paired', 'web', ?, 1)",
                    params![id, label, token()?, workspace],
                )?;
                (id, label.to_owned())
            };
            db.execute(
                "INSERT INTO reader_pairings
                 (id_hash, surface_id, workspace_id, created_at, expires_at, ip, browser_family)
                 VALUES (?,?,?,?,?,?,?)",
                params![
                    row.id_hash,
                    id,
                    workspace,
                    row.created_at,
                    row.expires_at.max(now.saturating_add(EXCHANGE_SECONDS)),
                    row.ip,
                    row.browser_family
                ],
            )?;
            db.execute(
                "DELETE FROM reader_pairing_requests WHERE id_hash=?",
                [&row.id_hash],
            )?;
            Ok(ClaimedDisplay {
                id,
                label,
                workspace_id: workspace.to_owned(),
            })
        })
        .map_err(|error| match error {
            ReaderError::Database(_) => ReaderError::protocol("entitlements_unavailable", 503),
            error => error,
        })
    }

    fn exchange(
        &self,
        db: &Connection,
        binding: PairingBinding,
        now: i64,
        pairing_cookie: &str,
    ) -> Result<ReaderResult, ReaderError> {
        let PairingBinding {
            data,
            surface_id,
            workspace_id,
        } = binding;
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM displays WHERE id=? AND workspace_id=? AND transport='web')",
            params![surface_id, workspace_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(ReaderError::protocol("revoked", 403));
        }
        let session = store::bound_session(db, &workspace_id, &surface_id)?;
        let ident = match &session {
            Some(session) => session.id.clone(),
            None => identifier()?,
        };
        // The fixed exchange input lets a browser recover a lost Set-Cookie without storing the secret.
        let secret = mac(&self.keys.exchange, &format!("{ident}:{pairing_cookie}"));
        let digest = token_hash(&secret);
        let lifetime = if let Some(session) = session {
            if session.expires_at <= now || !equal(&digest, &session.current_secret_hash) {
                return Err(ReaderError::protocol("session_expired", 401));
            }
            session.expires_at.saturating_sub(now)
        } else {
            let lifetime = self
                .max_lifetime
                .unwrap_or(SESSION_SECONDS)
                .min(SESSION_SECONDS);
            let expires_at = now.saturating_add(lifetime);
            db.execute(
                "INSERT INTO reader_sessions
                 (id, surface_id, workspace_id, created_at, refreshed_at, expires_at, rotated_at,
                  current_secret_hash, ip, browser_family) VALUES (?,?,?,?,?,?,?,?,?,?)",
                params![
                    ident,
                    surface_id,
                    workspace_id,
                    now,
                    now,
                    expires_at,
                    now,
                    digest,
                    data.ip,
                    data.browser_family
                ],
            )?;
            db.execute(
                "INSERT INTO reader_session_secrets (id_hash, session_id, surface_id, workspace_id)
                 VALUES (?,?,?,?)",
                params![digest, ident, surface_id, workspace_id],
            )?;
            db.execute(
                "UPDATE reader_pairings SET expires_at=? WHERE id_hash=? AND workspace_id=?",
                params![
                    now.saturating_add(EXCHANGE_SECONDS).min(expires_at),
                    data.id_hash,
                    workspace_id
                ],
            )?;
            lifetime
        };
        Ok(ReaderResult {
            payload: json!({
                "screen": "ready", "csrf_token": self.csrf("reader", &ident), "expires_in": lifetime,
            }),
            reader_cookie: Some(secret),
            pairing_cookie: None,
            clear_pairing: true,
            cookie_max_age: lifetime,
        })
    }

    pub fn revoke(&self, workspace: &str, surface: &str, now: i64) -> Result<bool, ReaderError> {
        self.write(|db| Ok(store::delete_surface(db, workspace, surface, now)?))
    }

    fn code_hash(&self, code: &str) -> String {
        mac(&self.keys.codes, &format!("lookup:{code}"))
    }

    pub(crate) fn code_in_database(&self, db: &Connection, code: &str) -> rusqlite::Result<bool> {
        code_exists(db, &self.code_hash(code))
    }

    fn pairing_code(&self, cookie: &str, nonce: &str) -> String {
        const CUTOFF: usize = 256 - 256 % CODE_ALPHABET.len();
        let mut nonce = nonce.to_owned();
        loop {
            let digest = keyed_digest(&self.keys.codes, &format!("display:{cookie}:{nonce}"));
            let code: String = digest
                .into_iter()
                .map(usize::from)
                .filter(|&value| value < CUTOFF)
                .take(8)
                .map(|value| char::from(CODE_ALPHABET[value % CODE_ALPHABET.len()]))
                .collect();
            if code.len() == 8 {
                return code;
            }
            nonce.push_str(":next");
        }
    }

    fn candidate(&self, cookie: &str) -> Result<Candidate, ReaderError> {
        for _ in 0..100 {
            let nonce = HEXLOWER.encode(&random_bytes::<16>()?);
            let code = self.pairing_code(cookie, &nonce);
            if !(self.code_in_use)(&code) {
                let hash = self.code_hash(&code);
                return Ok(Candidate { code, nonce, hash });
            }
        }
        Err(too_many_pairings())
    }

    fn qr(&self, code: &str) -> Result<String, ReaderError> {
        let target = format!("{}/claim#{code}", self.admin_origin);
        let target = target.as_bytes();
        let mut qr = QrCode::with_error_correction_level(target, EcLevel::L)
            .map_err(|_| ReaderError::QrCode)?;
        for correction in [EcLevel::M, EcLevel::Q, EcLevel::H] {
            if let Ok(boosted) = QrCode::with_version(target, qr.version(), correction) {
                qr = boosted;
            }
        }
        let svg = qr.render::<svg::Color>().module_dimensions(4, 4).build();
        Ok(format!(
            "data:image/svg+xml;base64,{}",
            STANDARD.encode(svg)
        ))
    }
}

fn code_exists(db: &Connection, hash: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM reader_pairing_requests WHERE code_hash=?)",
        [hash],
        |row| row.get(0),
    )
}

fn replacement(
    db: &Connection,
    workspace: &str,
    surface: &str,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT label FROM displays AS d WHERE d.id=?1 AND d.workspace_id=?2
         AND d.transport='web' AND d.restore_pending=1
         AND NOT EXISTS(
             SELECT 1 FROM reader_sessions WHERE surface_id=d.id AND workspace_id=d.workspace_id)
         AND NOT EXISTS(
             SELECT 1 FROM reader_pairings WHERE surface_id=d.id AND workspace_id=d.workspace_id)",
        params![surface, workspace],
        |row| row.get(0),
    )
    .optional()
}

fn normal_code(code: &str) -> Option<String> {
    let value: String = code
        .trim_matches(|character: char| {
            character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
        })
        .chars()
        .flat_map(char::to_uppercase)
        .filter(|&character| !matches!(character, ' ' | '-'))
        .collect();
    (value.len() == 8 && value.bytes().all(|byte| CODE_ALPHABET.contains(&byte))).then_some(value)
}

fn invalid_enrolment_code() -> ReaderError {
    ReaderError::protocol("invalid_enrolment_code", 403)
}

/// The oldest waiting request of the network that holds the most places, if that network keeps
/// at least as many as the newcomer's: a screen alone on its network never loses its code.
fn place_to_give_back<'a>(places: &'a [Place], ip: &str) -> Option<&'a str> {
    let mut held = HashMap::<String, usize>::new();
    for place in places {
        *held
            .entry(network_text(&place.ip, SITE_PREFIX))
            .or_default() += 1;
    }
    let own = held.get(&network_text(ip, SITE_PREFIX)).copied();
    let enough = own.unwrap_or_default() + 1;
    places
        .iter()
        .filter_map(|place| {
            let held = held[&network_text(&place.ip, SITE_PREFIX)];
            let id = place.waiting.as_deref().filter(|_| held > enough)?;
            Some((Reverse(held), place.created_at, id))
        })
        .min()
        .map(|(_, _, id)| id)
}

fn too_many_pairings() -> ReaderError {
    ReaderError::protocol("too_many_pairings", 429)
}
