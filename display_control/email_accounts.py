"""Pending mail proofs and recovery; signup activates only after possession proof."""

from __future__ import annotations

import hashlib
import hmac
import math
import re
import secrets
import sqlite3
import threading
import time
from collections import deque
from collections.abc import Callable
from contextlib import closing, contextmanager
from pathlib import Path

from werkzeug.security import check_password_hash, generate_password_hash

from .common import normalize_public_url
from .security import AUTH_LOG, token_hash

SIGNUP_SECONDS = 24 * 3600
RECOVERY_SECONDS = 3600
LOCAL_PART = re.compile(r"[a-zA-Z0-9.!#$%&'*+/=?^_`{|}~-]+\Z", re.ASCII)
DOMAIN_LABEL = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\Z", re.ASCII)
TOKEN = re.compile(r"[A-Za-z0-9_-]{43}\Z", re.ASCII)


class EmailInputError(ValueError):
    pass


class EmailTokenError(ValueError):
    def __init__(self):
        super().__init__("invalid_email_token")


class EmailUnavailable(RuntimeError):
    def __init__(self):
        super().__init__("email_unavailable")


class EmailRateLimited(Exception):
    def __init__(self, retry_after: int):
        super().__init__("too_many_attempts")
        self.retry_after = retry_after


def valid_signup_email(value: str) -> bool:
    # The SMTP transport intentionally does not negotiate SMTPUTF8. Require its
    # deliverable representation here too (international domains may use IDNA).
    if not isinstance(value, str) or not value.isascii() or value.count("@") != 1:
        return False
    if any(char.isspace() or ord(char) < 32 or ord(char) == 127 for char in value):
        return False
    try:
        if len(value.encode("utf-8")) > 254:
            return False
        local, domain = value.split("@")
        domain = domain.encode("idna").decode("ascii").lower()
    except (ValueError, UnicodeError):
        return False
    return (0 < len(local.encode("utf-8")) <= 64 and LOCAL_PART.fullmatch(local) is not None
            and not local.startswith(".") and not local.endswith(".") and ".." not in local
            and "." in domain and len(domain) <= 253
            and all(DOMAIN_LABEL.fullmatch(label) is not None for label in domain.split(".")))


class _EmailBudget:
    """Reserve silent requests too, so quotas disclose no account existence."""

    def __init__(self, clock):
        self.clock = clock
        self.lock = threading.Lock()
        self.history: dict[tuple[str, ...], deque[float]] = {}

    def take(self, ip: str, recipient_key: str) -> None:
        with self.lock:
            now = self.clock()
            for key in list(self.history):
                entries = self.history[key]
                while entries and entries[0] <= now - 3600:
                    entries.popleft()
                if not entries:
                    del self.history[key]
            limits = ((('ip', ip), 5), (('recipient', recipient_key), 3), (('instance',), 200))
            wait = 0.0
            for key, maximum in limits:
                entries = self.history.get(key)
                if entries and len(entries) >= maximum:
                    wait = max(wait, entries[0] + 3600 - now)
            if wait > 0:
                raise EmailRateLimited(max(1, math.ceil(wait)))
            for key, _ in limits:
                self.history.setdefault(key, deque()).append(now)


class EmailAccounts:
    def __init__(self, db_path: Path, public_url: str, mailer, *, secret: bytes,
                 create_user: Callable[[sqlite3.Connection, str, str, int], str],
                 clock: Callable[[], float] = time.time):
        self.db_path = db_path
        self.public_url = normalize_public_url(public_url)
        if not self.public_url or mailer is None:
            raise ValueError("Mail confirmation requires a public URL and SMTP")
        self.mailer = mailer
        self.secret = secret
        self.create_user = create_user
        self.clock = clock
        self.budget = _EmailBudget(clock)

    def _key(self, email: str) -> str:
        return hmac.new(self.secret, email.encode("utf-8"), hashlib.sha256).hexdigest()[:24]

    @contextmanager
    def _write(self):
        try:
            with closing(sqlite3.connect(self.db_path, timeout=10, isolation_level=None)) as db:
                db.row_factory = sqlite3.Row
                db.execute("BEGIN IMMEDIATE")
                try:
                    yield db
                    db.execute("COMMIT")
                except BaseException:
                    if db.in_transaction:
                        db.execute("ROLLBACK")
                    raise
        except sqlite3.Error:
            raise EmailUnavailable() from None

    def _address(self, email: str, ip: str) -> str:
        email = email.strip().lower()
        self.budget.take(ip, self._key(email))
        if not valid_signup_email(email):
            raise EmailInputError("invalid_email")
        return email

    @staticmethod
    def _password(password: str) -> None:
        if not isinstance(password, str) or len(password) < 12:
            raise EmailInputError("weak_password")

    @staticmethod
    def _token_hash(token: str) -> str:
        if not isinstance(token, str) or TOKEN.fullmatch(token) is None:
            raise EmailTokenError()
        return token_hash(token)

    def _pending(self, db, purpose, email, password_hash=None, user_id=None):
        now = int(self.clock())
        db.execute("DELETE FROM email_tokens WHERE expires_at <= ?", (now,))
        token = secrets.token_urlsafe(32)
        lifetime = SIGNUP_SECONDS if purpose == "signup" else RECOVERY_SECONDS
        db.execute("INSERT INTO email_tokens (id_hash, purpose, email, password_hash, user_id, "
                   "expires_at) VALUES (?, ?, ?, ?, ?, ?)",
                   (token_hash(token), purpose, email, password_hash, user_id, now + lifetime))
        return token

    def request_signup(self, email: str, password: str, *, ip: str) -> None:
        email = self._address(email, ip)
        self._password(password)
        hashed = generate_password_hash(password)
        with self._write() as db:
            exists = db.execute("SELECT 1 FROM users WHERE email = ?", (email,)).fetchone()
            token = None if exists else self._pending(db, "signup", email, hashed)
        if token is None:
            subject = "Votre compte Display Control"
            body = ("Un compte existe déjà pour cette adresse.\n\nConnexion : "
                    f"{self.public_url}/login\nMot de passe oublié : {self.public_url}/recover\n")
        else:
            subject = "Confirmez votre adresse e-mail"
            body = ("Confirmez votre adresse pour activer votre compte Display Control.\n\n"
                    f"{self.public_url}/join#t={token}\n\nCe lien est valable 24 heures. "
                    "Pour finaliser, ressaisissez le mot de passe choisi à l’inscription. "
                    "Si vous n’avez pas demandé ce compte, ignorez ce message.\n")
        self.mailer.enqueue(email, subject, body)
        AUTH_LOG.info("auth event=signup_pending ip=%s user=%s", ip, self._key(email))

    def _valid_token(self, db, token: str, purpose: str):
        record = db.execute("SELECT * FROM email_tokens WHERE id_hash = ? AND purpose = ? "
                            "AND used_at IS NULL AND expires_at > ?",
                            (self._token_hash(token), purpose, int(self.clock()))).fetchone()
        if record is None:
            raise EmailTokenError()
        return record

    def confirm_signup(self, token: str, password: str) -> str:
        self._token_hash(token)
        with self._write() as db:
            record = self._valid_token(db, token, "signup")
            expected_hash = record["password_hash"]
        if not isinstance(password, str) or not check_password_hash(expected_hash, password):
            raise EmailTokenError()
        with self._write() as db:
            record = self._valid_token(db, token, "signup")
            if record["password_hash"] != expected_hash:
                raise EmailTokenError()
            email = record["email"]
            if db.execute("SELECT 1 FROM users WHERE email = ?", (email,)).fetchone():
                raise EmailTokenError()
            account = self.create_user(db, email, record["password_hash"], int(self.clock()))
            db.execute("UPDATE email_tokens SET used_at = ? WHERE email = ? AND purpose = ? "
                       "AND used_at IS NULL", (int(self.clock()), email, "signup"))
        AUTH_LOG.info("auth event=signup_confirmed user=%s", self._key(email))
        return account

    def request_recovery(self, email: str, *, ip: str) -> None:
        email = self._address(email, ip)
        with self._write() as db:
            user = db.execute("SELECT id, config_managed FROM users WHERE email = ?",
                              (email,)).fetchone()
            token = (self._pending(db, "recovery", email, user_id=user["id"])
                     if user and not user["config_managed"] else None)
        if token is not None:
            self.mailer.enqueue(email, "Réinitialisez votre mot de passe",
                                "Pour choisir un nouveau mot de passe Display Control :\n\n"
                                f"{self.public_url}/recover#t={token}\n\n"
                                "Ce lien est valable une heure. Le second facteur reste actif.\n"
                                "Si vous n’avez rien demandé, ignorez ce message.\n")
        AUTH_LOG.info("auth event=recovery_requested ip=%s user=%s", ip, self._key(email))

    def confirm_recovery(self, token: str, password: str) -> None:
        self._password(password)
        self._token_hash(token)
        with self._write() as db:
            self._valid_token(db, token, "recovery")
        hashed = generate_password_hash(password)
        with self._write() as db:
            record = self._valid_token(db, token, "recovery")
            user = db.execute("SELECT id, config_managed FROM users WHERE email = ?",
                              (record["email"],)).fetchone()
            if not user or user["config_managed"] or user["id"] != record["user_id"]:
                raise EmailTokenError()
            account = user["id"]
            db.execute("UPDATE users SET password_hash = ? WHERE id = ?", (hashed, account))
            db.execute("DELETE FROM auth_sessions WHERE account = ?", (account,))
            db.execute("DELETE FROM auth_challenges WHERE account = ?", (account,))
            db.execute("UPDATE email_tokens SET used_at = ? WHERE user_id = ? "
                       "AND purpose = ? AND used_at IS NULL",
                       (int(self.clock()), account, "recovery"))
        AUTH_LOG.info("auth event=recovery_done user=%s", self._key(record["email"]))
