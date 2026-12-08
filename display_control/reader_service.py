"""Opaque reader credentials and atomic web pairing; independent of Flask routes.

Only authenticated POSTs slide expiry. Bootstrap, authentication and consumption of
an already issued WebSocket ticket never extend a session. All ownership comes from
the authenticated admin or the credential, never from a browser supplied surface id.
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import io
import secrets
import sqlite3
import uuid
from collections.abc import Callable
from dataclasses import dataclass

import segno

from .common import DisplayError
from .entitlements import AllowAll
from .relay_service import remove_display_rows
from .security import AUTH_LOG, token_hash

READER_COOKIE = "__Host-reader"
PAIRING_COOKIE = "__Host-reader-pairing"
SESSION_SECONDS = 30 * 86400
PAIRING_SECONDS = 15 * 60
CODE_SECONDS = 5 * 60
REFRESH_SECONDS = 60
ROTATION_SECONDS = 86400
ROTATION_GRACE_SECONDS = 300
EXCHANGE_SECONDS = 300
TICKET_SECONDS = 30
MAX_PAIRINGS = 50
MAX_PAIRINGS_PER_IP = 5
CODE_ALPHABET = "23456789ABCDEFGHJKMNPQRSTUVWXYZ"


def cookie_options(max_age: int) -> dict:
    return {"httponly": True, "secure": True, "samesite": "Strict", "path": "/",
            "max_age": max_age}


@dataclass(frozen=True)
class Identity:
    session_id: str
    surface_id: str
    workspace_id: str
    generation: int
    expires_at: int


@dataclass(frozen=True)
class ReaderResult:
    payload: dict
    reader_cookie: str | None = None
    pairing_cookie: str | None = None
    clear_pairing: bool = False
    cookie_max_age: int = SESSION_SECONDS


def _browser_family(user_agent: str) -> str:
    agent = user_agent[:2048].lower()
    for marker, family in (("edg/", "Edge"), ("edgios/", "Edge"),
                           ("firefox/", "Firefox"), ("fxios/", "Firefox"),
                           ("chrome/", "Chrome"), ("crios/", "Chrome"),
                           ("safari/", "Safari")):
        if marker in agent:
            return family
    return "Unknown"


def _normal_code(code: str) -> str:
    if not isinstance(code, str):
        return ""
    value = code.strip().upper().replace(" ", "").replace("-", "")
    return value if len(value) == 8 and all(char in CODE_ALPHABET for char in value) else ""


class ReaderService:
    def __init__(self, controller, reader_origin: str, admin_origin: str, *,
                 admission: Callable | None = None, max_days: int | None = None,
                 code_seconds: int = CODE_SECONDS, code_in_use: Callable[[str], bool] | None = None):
        if max_days is not None and (type(max_days) is not int or max_days <= 0):
            raise ValueError("Reader maximum lifetime must be a positive day count.")
        if type(code_seconds) is not int or code_seconds <= 0:
            raise ValueError("Pairing code lifetime must be positive.")
        self.controller = controller
        self.clock = controller.clock
        self.reader_origin = reader_origin.rstrip("/")
        self.admin_origin = admin_origin.rstrip("/")
        self.admission = admission or AllowAll().decide_new_screens
        self.max_days = max_days
        self.code_seconds = code_seconds
        self.code_in_use = code_in_use or (lambda code: False)
        self._keys = {purpose: hmac.new(controller.session_secret,
                      f"display-control/reader/{purpose}/v1".encode(), hashlib.sha256).digest()
                      for purpose in ("csrf", "codes", "rotation", "exchange")}

    def _mac(self, purpose: str, value: str) -> str:
        return hmac.new(self._keys[purpose], value.encode(), hashlib.sha256).hexdigest()

    def _csrf(self, kind: str, ident: str) -> str:
        return self._mac("csrf", f"{kind}:{ident}")

    def _check_csrf(self, kind: str, ident: str, supplied: str) -> None:
        if not isinstance(supplied, str) or not supplied.isascii() or not secrets.compare_digest(
                self._csrf(kind, ident), supplied):
            raise DisplayError("invalid_csrf", 403)

    def _check_envelope(self, origin: str, content_type: str) -> None:
        if origin != self.reader_origin:
            raise DisplayError("origin_refused", 403)
        if content_type.split(";", 1)[0].strip().lower() != "application/json":
            raise DisplayError("invalid_message", 415)

    def _code_hash(self, code: str) -> str:
        return self._mac("codes", f"lookup:{code}")

    def _code(self, cookie: str, nonce: str) -> str:
        # Deterministic only for the cookie holder: polling recovers the current
        # display code without persisting a low entropy code in plaintext.
        digest = hmac.new(self._keys["codes"], f"display:{cookie}:{nonce}".encode(),
                          hashlib.sha256).digest()
        alphabet = CODE_ALPHABET
        cutoff = 256 - 256 % len(alphabet)
        chars = [alphabet[byte % len(alphabet)] for byte in digest if byte < cutoff]
        if len(chars) < 8:  # Cryptographically negligible, but total for every input.
            return self._code(cookie, nonce + ":next")
        return "".join(chars[:8])

    def _candidate(self, cookie: str) -> tuple[str, str]:
        # The hub callback may lock its registry. Never call it under controller.lock:
        # the existing Docker hub acquires its own lock before the controller's.
        for _ in range(100):
            nonce = secrets.token_hex(16)
            code = self._code(cookie, nonce)
            if not self.code_in_use(code):
                return nonce, code
        raise DisplayError("too_many_pairings", 429)

    def _qr(self, code: str) -> str:
        target = f"{self.admin_origin}/claim#{code}"
        buffer = io.BytesIO()
        segno.make(target, micro=False).save(buffer, kind="svg", scale=4)
        return "data:image/svg+xml;base64," + base64.b64encode(buffer.getvalue()).decode("ascii")

    @staticmethod
    def _pairing_row(db, cookie: str):
        ident = token_hash(cookie)
        row = db.execute("SELECT *, 0 AS claimed FROM reader_pairing_requests WHERE id_hash=?",
                         (ident,)).fetchone()
        return row or db.execute("SELECT *, 1 AS claimed FROM reader_pairings WHERE id_hash=?",
                                 (ident,)).fetchone()

    def bootstrap(self, reader_cookie: str = "", pairing_cookie: str = "") -> dict:
        """Read only, including expired or rotated credentials."""
        failure = None
        if reader_cookie:
            try:
                identity = self.authenticate(reader_cookie)
            except DisplayError as error:
                failure = "revoked" if error.code == "revoked" else "expired"
            else:
                with self.controller._db() as db:
                    row = db.execute("SELECT label FROM displays WHERE id=? AND workspace_id=?",
                                     (identity.surface_id, identity.workspace_id)).fetchone()
                return {"screen": "ready", "surface_id": identity.surface_id,
                        "name": row["label"] if row else "",
                        "csrf_token": self._csrf("reader", identity.session_id)}
        if pairing_cookie:
            with self.controller._db() as db:
                row = self._pairing_row(db, pairing_cookie)
            if row is not None and row["expires_at"] > int(self.clock()):
                return {"screen": "waiting", "csrf_token": self._csrf("pairing", row["id_hash"])}
            failure = failure or "expired"
        return {"screen": failure or "pairing"}

    def _purge_pairings(self, db, now: int, *, all_requests: bool = False) -> None:
        condition = "1" if all_requests else "expires_at <= ?"
        values = () if all_requests else (now,)
        stale = db.execute(f"SELECT surface_id, workspace_id, expires_at FROM reader_pairings WHERE {condition}",
                           values).fetchall()
        for row in stale:
            session = db.execute("SELECT * FROM reader_sessions WHERE surface_id=? AND workspace_id=?",
                                 (row["surface_id"], row["workspace_id"])).fetchone()
            if session is not None and session["expires_at"] > now and row["expires_at"] > now:
                # An exchanged cookie can still be recovered after a restart until
                # the first authenticated reader POST or the fixed deadline.
                continue
            if session is not None:
                self._revoke_session(db, session, now)
            # An expired unconfirmed session must not take quota indefinitely.
            # A restored surface keeps its configuration for another repair attempt.
            surface = db.execute("SELECT restore_pending FROM displays WHERE id=? AND workspace_id=?",
                                 (row["surface_id"], row["workspace_id"])).fetchone()
            if surface is None or not surface["restore_pending"]:
                self._delete_surface(db, row["workspace_id"], row["surface_id"], now)
            db.execute("DELETE FROM reader_pairings WHERE surface_id=? AND workspace_id=?",
                       (row["surface_id"], row["workspace_id"]))
        db.execute(f"DELETE FROM reader_pairing_requests WHERE {condition}", values)

    def startup_cleanup(self) -> None:
        now = int(self.clock())
        with self.controller._write() as db:
            self._purge_pairings(db, now, all_requests=True)
            db.execute("DELETE FROM reader_tickets WHERE expires_at <= ?", (now,))
            db.execute("DELETE FROM reader_revocations WHERE expires_at <= ?", (now,))

    def pairing(self, pairing_cookie: str = "", csrf_token: str = "", origin: str = "", *,
                content_type: str = "application/json", ip: str = "", user_agent: str = "") -> ReaderResult:
        self._check_envelope(origin, content_type)
        now = int(self.clock())
        ip, browser = ip[:64], _browser_family(user_agent)
        with self.controller._db() as db:
            existing = self._pairing_row(db, pairing_cookie) if pairing_cookie else None
        cookie = pairing_cookie if existing and existing["expires_at"] > now else secrets.token_urlsafe(32)
        for _ in range(20):
            nonce, candidate = self._candidate(cookie)
            with self.controller._write() as db:
                self._purge_pairings(db, now)
                row = self._pairing_row(db, cookie)
                if row is not None:
                    self._check_csrf("pairing", row["id_hash"], csrf_token)
                    if row["claimed"]:
                        return self._exchange(db, row, now, cookie)
                    displayed = self._code(cookie, row["code_nonce"])
                    if row["code_expires_at"] > now and self._code_hash(displayed) == row["code_hash"]:
                        code = displayed
                        remaining = row["code_expires_at"] - now
                    else:
                        if db.execute("SELECT 1 FROM reader_pairing_requests WHERE code_hash=?",
                                      (self._code_hash(candidate),)).fetchone():
                            continue
                        code, remaining = candidate, self.code_seconds
                        db.execute("UPDATE reader_pairing_requests SET code_hash=?, code_nonce=?, "
                                   "code_expires_at=? WHERE id_hash=?",
                                   (self._code_hash(code), nonce, now + remaining, row["id_hash"]))
                    if now - row["refreshed_at"] >= REFRESH_SECONDS:
                        db.execute("UPDATE reader_pairing_requests SET refreshed_at=?, expires_at=? "
                                   "WHERE id_hash=?", (now, now + PAIRING_SECONDS, row["id_hash"]))
                    ident = row["id_hash"]
                else:
                    total = db.execute("SELECT COUNT(*) FROM reader_pairing_requests").fetchone()[0]
                    total += db.execute("SELECT COUNT(*) FROM reader_pairings").fetchone()[0]
                    count = db.execute("SELECT COUNT(*) FROM reader_pairing_requests WHERE ip=?",
                                       (ip,)).fetchone()[0]
                    count += db.execute("SELECT COUNT(*) FROM reader_pairings WHERE ip=?", (ip,)).fetchone()[0]
                    if total >= MAX_PAIRINGS or count >= MAX_PAIRINGS_PER_IP:
                        raise DisplayError("too_many_pairings", 429)
                    if db.execute("SELECT 1 FROM reader_pairing_requests WHERE code_hash=?",
                                  (self._code_hash(candidate),)).fetchone():
                        continue
                    code, remaining, ident = candidate, self.code_seconds, token_hash(cookie)
                    db.execute("INSERT INTO reader_pairing_requests VALUES (?,?,?,?,?,?,?,?,?)",
                               (ident, self._code_hash(code), nonce, now + remaining, now, now,
                                now + PAIRING_SECONDS, ip, browser))
            return ReaderResult({"screen": "waiting", "code": code, "qr": self._qr(code),
                                 "expires_in": remaining, "csrf_token": self._csrf("pairing", ident)},
                                pairing_cookie=cookie, cookie_max_age=PAIRING_SECONDS)
        raise DisplayError("too_many_pairings", 429)

    def claimable(self, code: str) -> dict | None:
        code = _normal_code(code)
        if not code:
            return None
        now = int(self.clock())
        with self.controller._db() as db:
            row = db.execute("SELECT created_at, ip, browser_family FROM reader_pairing_requests "
                             "WHERE code_hash=? AND code_expires_at>? AND expires_at>?",
                             (self._code_hash(code), now, now)).fetchone()
        return {"client_kind": "web", "ip": row["ip"], "browser_family": row["browser_family"],
                "created_at": row["created_at"], "age": max(0, now - row["created_at"])} if row else None

    def claim(self, workspace_id: str, code: str, name: str, *, replace_surface_id: str = "") -> dict:
        """Claim a new reader, or reattach one owned surface invalidated by restore.

        Restoration repair keeps the surface and desired state, exchanges only
        the newly presented pairing cookie, and adds no screen to its quota.
        An empty name keeps the existing label only in that repair case.
        """
        code = _normal_code(code)
        if not code or not isinstance(replace_surface_id, str):
            raise DisplayError("invalid_enrolment_code", 403)
        if (not isinstance(name, str) or len(name.strip()) > 100
                or (not name.strip() and not replace_surface_id) or any(ord(c) < 32 for c in name)):
            raise DisplayError("invalid_name", 422)
        now = int(self.clock())
        try:
            with self.controller._write() as db:
                self._purge_pairings(db, now)
                row = db.execute("SELECT * FROM reader_pairing_requests WHERE code_hash=? "
                                 "AND code_expires_at>? AND expires_at>?",
                                 (self._code_hash(code), now, now)).fetchone()
                if row is None or db.execute("SELECT 1 FROM workspaces WHERE id=?",
                                              (workspace_id,)).fetchone() is None:
                    raise DisplayError("invalid_enrolment_code", 403)
                target = None
                if replace_surface_id:
                    target = db.execute("SELECT id,label FROM displays WHERE id=? AND workspace_id=? "
                                        "AND transport='web' AND restore_pending=1",
                                        (replace_surface_id, workspace_id)).fetchone()
                    if (target is None or db.execute(
                            "SELECT 1 FROM reader_sessions WHERE surface_id=? AND workspace_id=?",
                            (replace_surface_id, workspace_id)).fetchone() is not None or db.execute(
                            "SELECT 1 FROM reader_pairings WHERE surface_id=? AND workspace_id=?",
                            (replace_surface_id, workspace_id)).fetchone() is not None):
                        raise DisplayError("invalid_enrolment_code", 403)
                decision = self.admission(workspace_id, 1, 1 if target is not None else 0, db=db)
                if not decision.allowed:
                    raise DisplayError(decision.code,
                                       503 if decision.code == "entitlements_unavailable" else 403)
                if target is not None:
                    ident = target["id"]
                    if name.strip():
                        db.execute("UPDATE displays SET label=? WHERE id=? AND workspace_id=? "
                                   "AND transport='web' AND restore_pending=1",
                                   (name.strip(), ident, workspace_id))
                else:
                    ident = str(uuid.uuid4())
                    db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,"
                               "token,state,transport,workspace_id,generation) "
                               "VALUES (?, '', '', 'web', ?, ?, NULL, 'paired', 'web', ?, 1)",
                               (ident, name.strip(), secrets.token_urlsafe(32), workspace_id))
                db.execute("INSERT INTO reader_pairings VALUES (?,?,?,?,?,?,?)",
                           (row["id_hash"], ident, workspace_id, row["created_at"], row["expires_at"],
                            row["ip"], row["browser_family"]))
                db.execute("DELETE FROM reader_pairing_requests WHERE id_hash=?", (row["id_hash"],))
                display = dict(db.execute("SELECT * FROM displays WHERE id=? AND workspace_id=?",
                                          (ident, workspace_id)).fetchone())
        except sqlite3.Error:
            raise DisplayError("entitlements_unavailable", 503) from None
        return display

    def _exchange(self, db, pairing, now: int, pairing_cookie: str) -> ReaderResult:
        surface = db.execute("SELECT id FROM displays WHERE id=? AND workspace_id=? AND transport='web'",
                             (pairing["surface_id"], pairing["workspace_id"])).fetchone()
        if surface is None:
            raise DisplayError("revoked", 403)
        session = db.execute("SELECT * FROM reader_sessions WHERE surface_id=? AND workspace_id=?",
                             (pairing["surface_id"], pairing["workspace_id"])).fetchone()
        ident = session["id"] if session is not None else str(uuid.uuid4())
        # A separate HMAC purpose makes a lost Set-Cookie recoverable without
        # persisting a usable secret, including across controller restarts.
        secret = self._mac("exchange", f"{ident}:{pairing_cookie}")
        digest = token_hash(secret)
        if session is not None:
            if session["expires_at"] <= now or not secrets.compare_digest(digest, session["current_secret_hash"]):
                raise DisplayError("session_expired", 401)
            lifetime = session["expires_at"] - now
        else:
            lifetime = min(SESSION_SECONDS, self.max_days * 86400) if self.max_days else SESSION_SECONDS
            db.execute("INSERT INTO reader_sessions (id,surface_id,workspace_id,created_at,refreshed_at,"
                       "expires_at,rotated_at,current_secret_hash,ip,browser_family) VALUES (?,?,?,?,?,?,?,?,?,?)",
                       (ident, pairing["surface_id"], pairing["workspace_id"], now, now, now + lifetime,
                        now, digest, pairing["ip"], pairing["browser_family"]))
            db.execute("INSERT INTO reader_session_secrets VALUES (?,?,?,?)",
                       (digest, ident, pairing["surface_id"], pairing["workspace_id"]))
            db.execute("UPDATE reader_pairings SET expires_at=? WHERE id_hash=? AND workspace_id=?",
                       (min(now + EXCHANGE_SECONDS, now + lifetime), pairing["id_hash"], pairing["workspace_id"]))
        return ReaderResult({"screen": "ready", "csrf_token": self._csrf("reader", ident),
                             "expires_in": lifetime}, reader_cookie=secret, clear_pairing=True,
                            cookie_max_age=lifetime)

    def _lookup(self, db, cookie: str, now: int, *, allow_retired: bool = False):
        digest = token_hash(cookie)
        revoked = db.execute("SELECT 1 FROM reader_revocations WHERE id_hash=? AND expires_at>?",
                             (digest, now)).fetchone()
        if revoked:
            raise DisplayError("revoked", 403)
        row = db.execute("SELECT s.*, d.generation FROM reader_session_secrets k "
                         "JOIN reader_sessions s ON s.id=k.session_id AND s.workspace_id=k.workspace_id "
                         "AND s.surface_id=k.surface_id JOIN displays d ON d.id=s.surface_id "
                         "AND d.workspace_id=s.workspace_id AND d.transport='web' WHERE k.id_hash=?",
                         (digest,)).fetchone()
        if row is None or row["expires_at"] <= now:
            raise DisplayError("session_expired", 401)
        current = secrets.compare_digest(digest, row["current_secret_hash"])
        previous = (row["previous_secret_hash"] == digest and not row["previous_confirmed"]
                    and row["previous_until"] is not None and row["previous_until"] > now)
        if not current and not previous and not allow_retired:
            raise DisplayError("revoked", 403)
        return row, current, previous

    @staticmethod
    def _identity(row) -> Identity:
        return Identity(row["id"], row["surface_id"], row["workspace_id"],
                        row["generation"], row["expires_at"])

    def authenticate(self, cookie: str) -> Identity:
        now = int(self.clock())
        with self.controller._db() as db:
            row, _, _ = self._lookup(db, cookie, now)
            binding = db.execute("SELECT expires_at FROM reader_pairings WHERE surface_id=? AND workspace_id=?",
                                 (row["surface_id"], row["workspace_id"])).fetchone()
            if binding is not None and binding["expires_at"] <= now:
                raise DisplayError("revoked", 403)
        return self._identity(row)

    def _rotate_secret(self, cookie: str, session_id: str, now: int) -> str:
        return self._mac("rotation", f"{session_id}:{now}:{cookie}")

    def _post(self, cookie: str, csrf_token: str, origin: str, content_type: str,
              ip: str, user_agent: str, *, rotate: bool, issue_ticket: bool = False) -> ReaderResult:
        self._check_envelope(origin, content_type)
        now, reused, expired_exchange = int(self.clock()), False, False
        with self.controller._write() as db:
            row, current, previous = self._lookup(db, cookie, now, allow_retired=True)
            self._check_csrf("reader", row["id"], csrf_token)
            binding = db.execute("SELECT expires_at FROM reader_pairings WHERE surface_id=? AND workspace_id=?",
                                 (row["surface_id"], row["workspace_id"])).fetchone()
            if binding is not None and binding["expires_at"] <= now:
                self._purge_pairings(db, now)
                expired_exchange = True
            elif not current and not previous:
                if (row["previous_secret_hash"] == token_hash(cookie) and row["previous_confirmed"]
                        and row["previous_until"] is not None and row["previous_until"] > now):
                    # Concurrent tabs can have an old POST already in flight
                    # when the new cookie is confirmed. Refuse it without an
                    # effect or new secret; bootstrap recovers the current
                    # browser cookie. Beyond the bounded grace, reuse revokes.
                    raise DisplayError("invalid_csrf", 403)
                self._revoke_session(db, row, now)
                db.execute("UPDATE displays SET last_error='reader_session_reuse' "
                           "WHERE id=? AND workspace_id=?", (row["surface_id"], row["workspace_id"]))
                reused = True
            else:
                db.execute("DELETE FROM reader_pairings WHERE surface_id=? AND workspace_id=?",
                           (row["surface_id"], row["workspace_id"]))
                updated = dict(row)
                secret = cookie
                if current and row["previous_secret_hash"] and not row["previous_confirmed"]:
                    db.execute("UPDATE reader_sessions SET previous_confirmed=1 WHERE id=? AND workspace_id=?",
                               (row["id"], row["workspace_id"]))
                if previous:
                    # Repeating after a lost rotation response returns the same new
                    # credential, while the database still contains hashes only.
                    secret = self._rotate_secret(cookie, row["id"], row["rotated_at"])
                if now - row["refreshed_at"] >= REFRESH_SECONDS:
                    expiry = now + SESSION_SECONDS
                    if self.max_days:
                        expiry = min(expiry, row["created_at"] + self.max_days * 86400)
                    db.execute("UPDATE reader_sessions SET refreshed_at=?, expires_at=?, ip=?, browser_family=? "
                               "WHERE id=? AND workspace_id=?",
                               (now, expiry, ip[:64], _browser_family(user_agent), row["id"], row["workspace_id"]))
                    updated["expires_at"] = expiry
                if rotate and current and now - row["rotated_at"] >= ROTATION_SECONDS:
                    secret = self._rotate_secret(cookie, row["id"], now)
                    digest = token_hash(secret)
                    db.execute("UPDATE reader_sessions SET current_secret_hash=?, previous_secret_hash=?, "
                               "previous_until=?, previous_confirmed=0, rotated_at=? WHERE id=? AND workspace_id=?",
                               (digest, token_hash(cookie), now + ROTATION_GRACE_SECONDS, now,
                                row["id"], row["workspace_id"]))
                    db.execute("INSERT INTO reader_session_secrets VALUES (?,?,?,?)",
                               (digest, row["id"], row["surface_id"], row["workspace_id"]))
                payload = {"screen": "ready", "csrf_token": self._csrf("reader", row["id"]),
                           "expires_in": updated["expires_at"] - now}
                if issue_ticket:
                    ticket = secrets.token_urlsafe(32)
                    db.execute("DELETE FROM reader_tickets WHERE expires_at <= ?", (now,))
                    db.execute("INSERT INTO reader_tickets VALUES (?,?,?,?,?,?,?)",
                               (token_hash(ticket), row["id"], row["surface_id"], row["workspace_id"],
                                row["generation"], now, min(now + TICKET_SECONDS, updated["expires_at"])))
                    payload["ticket"] = ticket
                result = ReaderResult(payload, reader_cookie=secret, cookie_max_age=payload["expires_in"])
        if expired_exchange:
            raise DisplayError("revoked", 403)
        if reused:
            AUTH_LOG.warning("auth event=reader_session_reuse")
            raise DisplayError("revoked", 403)
        return result

    def renew(self, cookie: str, csrf_token: str, origin: str, *,
              content_type: str = "application/json", ip: str = "", user_agent: str = "") -> ReaderResult:
        return self._post(cookie, csrf_token, origin, content_type, ip, user_agent, rotate=True)

    def refresh(self, cookie: str, csrf_token: str, origin: str, *,
                content_type: str = "application/json", ip: str = "", user_agent: str = "") -> ReaderResult:
        """Authorize an HTTPS sync without the explicit renewal's secret rotation."""
        return self._post(cookie, csrf_token, origin, content_type, ip, user_agent, rotate=False)

    def ticket(self, cookie: str, csrf_token: str, origin: str, *,
               content_type: str = "application/json", ip: str = "", user_agent: str = "") -> ReaderResult:
        return self._post(cookie, csrf_token, origin, content_type, ip, user_agent,
                          rotate=False, issue_ticket=True)

    def consume_ticket(self, cookie: str, ticket: str, generation: int | None = None) -> Identity:
        now = int(self.clock())
        with self.controller._write() as db:
            row, _, _ = self._lookup(db, cookie, now)
            expected = row["generation"] if generation is None else generation
            if type(expected) is not int or expected != row["generation"]:
                raise DisplayError("invalid_ticket", 403)
            consumed = db.execute("DELETE FROM reader_tickets WHERE id_hash=? AND session_id=? "
                                  "AND surface_id=? AND workspace_id=? AND generation=? AND expires_at>?",
                                  (token_hash(ticket), row["id"], row["surface_id"], row["workspace_id"],
                                   expected, now))
            if consumed.rowcount != 1:
                raise DisplayError("invalid_ticket", 403)
        return self._identity(row)

    @staticmethod
    def _revoke_session(db, row, now: int) -> None:
        values = (row["id"], row["workspace_id"])
        for secret in db.execute("SELECT id_hash FROM reader_session_secrets "
                                 "WHERE session_id=? AND workspace_id=?", values).fetchall():
            db.execute("INSERT OR REPLACE INTO reader_revocations VALUES (?,?,?,?,?)",
                       (secret["id_hash"], row["surface_id"], row["workspace_id"], now, now + SESSION_SECONDS))
        db.execute("DELETE FROM reader_tickets WHERE session_id=? AND workspace_id=?", values)
        db.execute("DELETE FROM reader_session_secrets WHERE session_id=? AND workspace_id=?", values)
        db.execute("DELETE FROM reader_sessions WHERE id=? AND workspace_id=?", values)
        db.execute("UPDATE commands SET status=CASE status WHEN 'pending' THEN 'expired' ELSE 'unknown' END "
                   "WHERE surface_id=? AND workspace_id=? AND status IN ('pending','received')",
                   (row["surface_id"], row["workspace_id"]))

    def _delete_surface(self, db, workspace_id: str, surface_id: str, now: int) -> bool:
        row = db.execute("SELECT 1 FROM displays WHERE id=? AND workspace_id=? AND transport='web'",
                         (surface_id, workspace_id)).fetchone()
        if row is None:
            return False
        sessions = db.execute("SELECT * FROM reader_sessions WHERE surface_id=? AND workspace_id=?",
                              (surface_id, workspace_id)).fetchall()
        for session in sessions:
            self._revoke_session(db, session, now)
        for table in ("reader_pairings", "reader_sessions", "reader_session_secrets", "reader_tickets", "commands"):
            db.execute(f"DELETE FROM {table} WHERE surface_id=? AND workspace_id=?", (surface_id, workspace_id))
        remove_display_rows(db, workspace_id, surface_id)
        db.execute("DELETE FROM displays WHERE id=? AND workspace_id=?", (surface_id, workspace_id))
        return True

    def revoke(self, workspace_id: str, surface_id: str) -> bool:
        with self.controller._write() as db:
            return self._delete_surface(db, workspace_id, surface_id, int(self.clock()))
