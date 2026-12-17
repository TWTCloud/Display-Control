"""Controller UI, pairing records, and commands sent to display agents."""

from __future__ import annotations

import hashlib
import hmac
import html
import json
import os
import re
import secrets
import sqlite3
import threading
import time
import uuid
from collections.abc import Callable, Mapping, Sequence
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import timedelta
from functools import partial
from ipaddress import ip_address
from pathlib import Path
from types import MappingProxyType
from urllib.parse import quote, urlsplit

import segno
from cryptography.fernet import Fernet
from flask import Flask, Response, g, jsonify, redirect, request, session, url_for
from werkzeug.exceptions import HTTPException
from werkzeug.security import check_password_hash, generate_password_hash

from . import totp
from .account_security import AccountSecurity
from .common import (DisplayError, ensure_secret, fetch_fingerprint, normalize_agent_url,
                     normalize_http_url, pinned_request)
from .discovery import DisplayDiscovery
from .entitlements import AllowAll, Entitlements
from .email_accounts import (EmailAccounts, EmailInputError, EmailRateLimited,
                             EmailTokenError, EmailUnavailable)
from .remote import CODE_ALPHABET, CODE_LENGTH, MAX_FRAME_BYTES, WS_PATH, normalize_code
from .remote_hub import RemoteHub
from .reader_routes import ReaderHTTP, validate_reader_url
from .reader_protocol import MAX_FRAME_BYTES as READER_MAX_FRAME_BYTES
from .schema import LATEST, SchemaError, migrate
from .screens import screen_page, status_screen
from .security import AUTH_LOG, AttemptLimiter, Network, client_ip, token_hash


# Shared password mode: a single account.
ADMIN_ACCOUNT = "admin"
MIN_EMAIL_MODE_PASSWORD = 12
RENDER_LABELS = {
    "unknown": "Rendu du contenu non vérifié",
    "loading": "Chargement du contenu en cours",
    "ready_cooperative": "Contenu confirmé par la page",
    "error_observed": "Le lecteur signale une erreur",
}
# What a person reads for an error raised while using the web interface (the API keeps codes).
ERROR_MESSAGES = {
    "invalid_csrf": ("Session expirée", "Votre session a expiré. Rechargez la page, puis réessayez."),
    "invalid_email_token": ("Lien invalide ou expiré", "Ce lien ne peut plus être utilisé. "
                            "Demandez un nouvel e-mail."),
    "email_unavailable": ("Service indisponible", "L’opération est indisponible. "
                          "Veuillez réessayer plus tard."),
    "not_found": ("Page introuvable", "Cette page n’existe pas ou n’est plus disponible."),
    "unknown_display": ("Écran introuvable", "Cet écran n’est plus associé au contrôleur."),
    "already_paired": ("Écran déjà appairé", "Cet écran est déjà appairé à un contrôleur. "
                       "Dissociez-le de celui-ci avant de saisir un nouveau code."),
    "discovery_unavailable": ("Détection indisponible",
                              "La détection des écrans n’est pas disponible actuellement."),
    "discovered_display_expired": ("Écran introuvable", "Cet écran n’apparaît plus sur le réseau. "
                                   "Actualisez la liste, puis réessayez."),
    "agent_unreachable": ("Écran injoignable", "Le contrôleur n’a pas pu joindre cet écran. "
                          "Vérifiez qu’il est allumé et connecté au réseau."),
    "invalid_pairing_code": ("Code incorrect", "Le code d’appairage saisi est incorrect."),
    "pairing_attempts_exhausted": ("Trop de tentatives", "Patientez avant de réessayer "
                                   "avec le code affiché sur l’écran."),
    "invalid_pairing_details": ("Informations invalides", "L’adresse ou le code saisi n’est pas valide."),
    "https_url_required": ("Adresse non acceptée", "Le contenu doit être servi en HTTPS."),
    "url_credentials_forbidden": ("Adresse non acceptée",
                                  "L’adresse ne doit contenir ni identifiant ni mot de passe."),
    "invalid_url": ("Adresse non acceptée", "L’adresse saisie n’est pas valide."),
    "display_off": ("Écran éteint", "Allumez l’écran avant de lui envoyer cette commande."),
    "display_disconnected": ("Écran déconnecté", "Cet écran n’est pas connecté actuellement."),
    "display_offline": ("Écran hors ligne", "Cet écran n’est pas connecté actuellement. "
                        "Réessayez quand il sera de retour en ligne."),
    "invalid_enrolment_code": ("Code incorrect", "Ce code d’écran est incorrect ou a expiré."),
    "too_many_enrolment_tokens": ("Trop de jetons", "Plusieurs jetons d’enrôlement sont déjà "
                                  "en attente. Utilisez-les ou patientez quelques minutes."),
    "enrolment_busy": ("Contrôleur occupé", "Trop de jetons d’enrôlement sont en attente sur ce "
                       "contrôleur. Réessayez dans quelques minutes."),
    "lan_pairing_unavailable": ("Appairage local indisponible",
                                "Ce compte ne peut ajouter que des écrans distants : "
                                "l’appairage par le réseau local n’est pas disponible."),
    "certificate_fingerprint_mismatch": ("Certificat différent", "Le certificat de cet écran a "
                                         "changé. Vérifiez l’écran avant de poursuivre."),
    "screen_limit_reached": ("Limite d’écrans atteinte", "Vous avez atteint votre limite "
                             "d’écrans. Vos écrans actuels ne sont pas affectés. Vous pouvez "
                             "encore remplacer un écran existant."),
    "subscription_lapsed": ("Abonnement terminé", "Votre abonnement est terminé. Vos écrans "
                            "actuels ne sont pas affectés. Contactez votre exploitant pour "
                            "ajouter un écran."),
    "entitlements_unavailable": ("Service momentanément indisponible", "La limite d’écrans "
                                 "ne peut pas être vérifiée actuellement. Vos écrans actuels "
                                 "ne sont pas affectés. Réessayez l’ajout plus tard."),
    "relay_unavailable": ("Relais indisponible", "Le partage de ressources n’est pas configuré "
                          "actuellement. Veuillez contacter votre exploitant."),
    "relay_resource_unknown": ("Ressource introuvable", "Cette ressource n’est plus disponible."),
    "relay_definition_changed": ("Ressource modifiée", "La définition a changé. Rechargez la page "
                                 "et vérifiez les informations avant de l’activer."),
    "relay_resource_disabled": ("Ressource inactive", "Vérifiez puis activez cette ressource "
                                "avant de l’afficher sur un écran."),
    "relay_remote_required": ("Écran incompatible", "Choisissez un écran distant pour "
                              "afficher cette ressource."),
    "relay_navigation_required": ("Écran incompatible", "Cet écran ne permet pas de changer "
                                  "la page affichée. Choisissez un autre écran."),
    "relay_navigation_failed": ("Affichage indisponible", "La commande n’a pas pu être envoyée. "
                                "L’accès demandé a été retiré. Veuillez réessayer."),
}
DEFAULT_ERROR = ("Une erreur est survenue", "L’opération n’a pas pu aboutir. Veuillez réessayer.")
SETUP_CODE_NAME = "setup.code"
SETUP_LIMITER_ACCOUNT = "setup"
# The machine's screen leaves the code page by itself once the account exists: a HEAD request
# answers 200 while the setup is open, and a redirect (opaque with redirect: manual) after.
SETUP_WATCH_SCRIPT = (
    'setInterval(function () {'
    'fetch("/setup", {method: "HEAD", cache: "no-store", redirect: "manual"})'
    '.then(function (response) { if (!response.ok) location.reload(); })'
    '.catch(function () {}); }, 3000);')
# Fills the code from the QR link, then removes it from the address bar and the history entry.
SETUP_FRAGMENT_SCRIPT = (
    'var m = /^#code=([0-9a-f]{4}(?:-[0-9a-f]{4}){3})$/i.exec(location.hash);'
    'if (m) { document.getElementById("setup-code").value = m[1];'
    'history.replaceState(null, "", location.pathname); }')
TOTP_PENDING_SECONDS = 300
TOTP_MAX_ATTEMPTS = 5
# The kiosk of a `both` controller shows the dashboard and never reloads it: it must not be
# logged out sooner than before server-side sessions (Flask's permanent default).
PASSWORD_MODE_SESSION_SECONDS = 31 * 24 * 3600
# A sliding expiry refreshed at most once a minute, not written at every request.
SESSION_REFRESH_SECONDS = 60
DATABASE_NAME = "controller.sqlite3"
PREFILL_PARAMETERS = ("pair", "agent_url", "agent_fingerprint", "display_id", "claim")
SECURITY_HEADERS = {"Strict-Transport-Security": "max-age=31536000",
                    "X-Content-Type-Options": "nosniff",
                    "X-Frame-Options": "DENY",
                    "Referrer-Policy": "no-referrer"}
# screens.css loads no font or image; the TOTP QR code is a data: URI.
CONTENT_SECURITY_POLICY = ("default-src 'none'; style-src 'unsafe-inline'; "
                           "img-src 'self' data:; form-action 'self'; base-uri 'none'; "
                           "frame-ancestors 'none'; script-src 'nonce-{}'; connect-src 'self'")
CONFIRM_SCRIPT = """document.querySelectorAll("form[data-confirm]").forEach(function (form) {
  form.addEventListener("submit", function (event) {
    if (!confirm(form.dataset.confirm)) event.preventDefault();
  });
});"""


# The page comes back long and scrolled to the top: the answer to an action must be in sight.
FEEDBACK_SCRIPT = """const feedback = document.querySelector("[data-feedback]");
if (feedback) feedback.focus();"""


@dataclass(frozen=True)
class Feedback:
    """The dashboard's answer to one of its own forms, shown in that form or that card."""
    place: str
    text: str
    error: bool = False

    def html(self) -> str:
        kind = ('class="notice notice-error" role="alert"' if self.error else
                'class="notice" role="status"')
        return f'<p {kind} tabindex="-1" data-feedback>{html.escape(self.text)}</p>'


class TooManyAttempts(DisplayError):
    def __init__(self, retry_after: int):
        super().__init__("too_many_attempts", 429)
        self.retry_after = retry_after


def normalize_email(email: str) -> str:
    return email.strip().lower()


def elapsed(seconds: float) -> str:
    seconds = int(seconds)
    if seconds < 60:
        return "moins d’une minute"
    if seconds < 3600:
        return f"{seconds // 60} min"
    if seconds < 86400:
        return f"{seconds // 3600} h"
    return f"{seconds // 86400} j"


def valid_email(email: str) -> bool:
    return "@" in email and len(email) <= 254 and not any(char.isspace() for char in email)


def password_problem(password: str, confirmation: str) -> str:
    if len(password) < MIN_EMAIL_MODE_PASSWORD:
        return f"Le mot de passe doit comporter au moins {MIN_EMAIL_MODE_PASSWORD} caractères."
    if password != confirmation:
        return "Les deux mots de passe ne correspondent pas."
    return ""


def validate_admin_account(email: str, password: str) -> None:
    if not valid_email(email):
        raise ValueError("DISPLAY_ADMIN_EMAIL must be a single e-mail address")
    if len(password) < MIN_EMAIL_MODE_PASSWORD:
        raise ValueError(f"DISPLAY_ADMIN_PASSWORD must have at least "
                         f"{MIN_EMAIL_MODE_PASSWORD} characters with DISPLAY_ADMIN_EMAIL")


def reset_totp(directory: Path, email: str) -> bool:
    """For a lost phone, run on the machine itself: needs neither the password nor the
    certificate, and never creates a database."""
    path = directory / DATABASE_NAME
    if not path.exists():
        return False
    db = sqlite3.connect(path, timeout=10)
    try:
        with db:
            cursor = db.execute("UPDATE users SET totp_secret=NULL, totp_last_step=0 "
                                "WHERE email=?", (normalize_email(email),))
        return cursor.rowcount == 1
    finally:
        db.close()


def insert_account(db: sqlite3.Connection, email: str, password_hash: str, now: int, *,
                   config_managed: bool = False, adopt_ownerless: bool = True) -> str:
    """Inside a write transaction. The account adopts the oldest workspace left without one,
    such as the origin workspace after the migration, or gets its own, off the LAN
    (spec lot 5 §3.2)."""
    ident = str(uuid.uuid4())
    ownerless = (db.execute("SELECT id FROM workspaces WHERE NOT EXISTS (SELECT 1 FROM users "
                            "WHERE users.workspace_id = workspaces.id) "
                            "ORDER BY created_at, rowid LIMIT 1").fetchone()
                 if adopt_ownerless else None)
    workspace = ownerless[0] if ownerless else str(uuid.uuid4())
    if ownerless is None:
        db.execute("INSERT INTO workspaces (id, created_at) VALUES (?, ?)", (workspace, now))
    db.execute("INSERT INTO users (id, email, password_hash, created_at, workspace_id, "
               "config_managed) VALUES (?, ?, ?, ?, ?, ?)",
               (ident, email, password_hash, now, workspace, int(config_managed)))
    return ident


def create_account(directory: Path, email: str, password: str) -> str | None:
    """Run on the machine, possibly while the controller serves (spec lot 5 §3.12). None when
    the address already has an account. Never creates or migrates a database: the controller
    does that, with its copy taken first."""
    email = normalize_email(email)
    if not valid_email(email):
        raise ValueError("Adresse e-mail invalide.")
    problem = password_problem(password, password)
    if problem:
        raise ValueError(problem)
    path = directory / DATABASE_NAME
    if not path.exists():
        raise SchemaError(f"no controller database in {directory}: start the controller once")
    db = sqlite3.connect(path, timeout=10, isolation_level=None)
    try:
        if db.execute("PRAGMA user_version").fetchone()[0] != LATEST:
            raise SchemaError("the controller database is not at the version of this release: "
                              "start the controller once to migrate it")
        password_hash = generate_password_hash(password)
        # Taken at once: a controller creating its first account cannot slip in between.
        db.execute("BEGIN IMMEDIATE")
        try:
            if db.execute("SELECT 1 FROM users WHERE email = ?", (email,)).fetchone():
                db.execute("ROLLBACK")
                return None
            ident = insert_account(db, email, password_hash, int(time.time()))
            db.execute("COMMIT")
        except BaseException:
            db.execute("ROLLBACK")
            raise
        return ident
    finally:
        db.close()


class Controller:
    def __init__(self, directory: Path, public_url: str, fingerprint: str,
                 clock: Callable[[], float] = time.time):
        self.directory = directory
        self.clock = clock
        directory.mkdir(parents=True, exist_ok=True)
        self.db_path = directory / DATABASE_NAME
        self.public_url = public_url.rstrip("/")
        self.fingerprint = fingerprint
        self.lock = threading.RLock()
        self.setup_code: str | None = None
        key_path = directory / "controller.fernet"
        if not key_path.exists():
            key_path.write_bytes(Fernet.generate_key())
            key_path.chmod(0o600)
        self.cipher = Fernet(key_path.read_bytes())
        session_path = directory / "session.secret"
        if not session_path.exists():
            session_path.write_bytes(secrets.token_bytes(32))
            session_path.chmod(0o600)
        self.session_secret = session_path.read_bytes()
        self.remote = None  # installed by create_server_app
        self.reader_service = self.reader_hub = None
        migrate(self.db_path, clock=clock)
        self.relay_secret = ensure_secret(directory / "relay.secret")
        if len(self.relay_secret) != 32:
            raise RuntimeError("Clé relais invalide.")
        with self._db() as db:
            db.execute("DELETE FROM auth_sessions WHERE expires_at <= ?", (int(clock()),))
            db.execute("DELETE FROM auth_challenges WHERE expires_at <= ?", (int(clock()),))

    def account_key(self, email: str) -> str:
        """Stands for the account in limiter keys and logs, which must never hold the e-mail.
        Keyed: a plain hash of a guessable address would be reversed by trying addresses."""
        return hmac.new(self.session_secret, normalize_email(email).encode(),
                        hashlib.sha256).hexdigest()[:16]

    def sync_admin(self, email: str, password: str) -> str:
        """The configured password stays the source of truth: a stale hash is replaced. Only the
        accounts the configuration made are its own: the others are never touched (spec lot 5
        §3.3, I21)."""
        email = normalize_email(email)
        with self._write() as db:
            row = db.execute("SELECT id, password_hash, workspace_id FROM users WHERE email = ?",
                             (email,)).fetchone()
            origin = db.execute("SELECT id FROM workspaces WHERE lan_access = 1").fetchone()["id"]
            if row is not None and row["workspace_id"] != origin:
                raise ValueError("L’adresse configurée appartient déjà à un autre espace.")
            # An address dropped from the configuration must not keep working with its old
            # password. Removed first, so the new address takes its workspace over.
            for removed in db.execute("SELECT email FROM users "
                                      "WHERE config_managed = 1 AND email != ?", (email,)):
                AUTH_LOG.warning("auth event=account_removed user=%s",
                                 self.account_key(removed["email"]))
            db.execute("DELETE FROM users WHERE config_managed = 1 AND email != ?", (email,))
            if row is None:
                ident = insert_account(db, email, generate_password_hash(password),
                                       int(self.clock()), config_managed=True)
                AUTH_LOG.info("auth event=account_created user=%s", self.account_key(email))
                return ident
            # An account made by the setup or on the machine, now named by the configuration.
            db.execute("UPDATE users SET config_managed = 1 WHERE id = ?", (row["id"],))
            if not check_password_hash(row["password_hash"], password):
                db.execute("UPDATE users SET password_hash = ? WHERE id = ?",
                           (generate_password_hash(password), row["id"]))
                # In the same transaction: stopping between the two writes must not leave
                # the old sessions open under the new password.
                db.execute("DELETE FROM auth_sessions WHERE account = ?", (row["id"],))
            return row["id"]

    def user_count(self) -> int:
        with self.lock, self._db() as db:
            return db.execute("SELECT COUNT(*) FROM users").fetchone()[0]

    def only_user_id(self) -> str | None:
        """The oldest account. Never what a session belongs to: that comes from its own row."""
        with self.lock, self._db() as db:
            row = db.execute("SELECT id FROM users LIMIT 1").fetchone()
        return row["id"] if row else None

    def create_first_user(self, email: str, password: str) -> str | None:
        """None once an account exists: two setup forms sent together must not create two."""
        email = normalize_email(email)
        password_hash = generate_password_hash(password)
        with self._write() as db:
            if db.execute("SELECT 1 FROM users LIMIT 1").fetchone():
                return None
            ident = insert_account(db, email, password_hash, int(self.clock()))
        self.clear_setup_code()
        AUTH_LOG.info("auth event=account_created user=%s", self.account_key(email))
        return ident

    def signup_user(self, email: str, password: str) -> str | None:
        """Public registration always gets a fresh space, never local or abandoned data."""
        email = normalize_email(email)
        if not valid_email(email):
            raise ValueError("Adresse e-mail invalide.")
        problem = password_problem(password, password)
        if problem:
            raise ValueError(problem)
        password_hash = generate_password_hash(password)
        with self._write() as db:
            if db.execute("SELECT 1 FROM users WHERE email = ?", (email,)).fetchone():
                return None
            return insert_account(db, email, password_hash, int(self.clock()),
                                  adopt_ownerless=False)

    def origin_workspace(self) -> str:
        """The workspace made by the migration, the only one given the LAN (spec lot 5 §3.10)."""
        with self.lock, self._db() as db:
            return db.execute("SELECT id FROM workspaces WHERE lan_access = 1").fetchone()["id"]

    def lan_access(self, workspace_id: str) -> bool:
        with self.lock, self._db() as db:
            row = db.execute("SELECT lan_access FROM workspaces WHERE id = ?",
                             (workspace_id,)).fetchone()
        return bool(row and row["lan_access"])

    def prepare_setup_code(self) -> None:
        """The first account is claimed with a code read on the machine, not the network: the
        page is public, and whoever reached it first would otherwise own the controller. The
        code goes to a private file, never to the logs."""
        self.clear_setup_code()
        if self.user_count():
            return
        code = "-".join(secrets.token_hex(2) for _ in range(4))
        descriptor = os.open(self.directory / SETUP_CODE_NAME,
                             os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(descriptor, "w") as handle:
            handle.write(code + "\n")
        self.setup_code = code
        AUTH_LOG.info("auth event=setup_pending file=%s", self.directory / SETUP_CODE_NAME)

    def clear_setup_code(self) -> None:
        self.setup_code = None
        (self.directory / SETUP_CODE_NAME).unlink(missing_ok=True)

    def check_setup_code(self, code: str) -> bool:
        expected = self.setup_code
        return expected is not None and secrets.compare_digest(
            code.strip().lower().encode(), expected.encode())

    def change_password(self, ident: str, password: str) -> None:
        with self.lock, self._db() as db:
            db.execute("UPDATE users SET password_hash = ? WHERE id = ?",
                       (generate_password_hash(password), ident))

    def create_session(self, account: str, ttl_seconds: int) -> str:
        sid = secrets.token_urlsafe(24)
        now = int(self.clock())
        with self.lock, self._db() as db:
            db.execute("DELETE FROM auth_sessions WHERE expires_at <= ?", (now,))
            db.execute("INSERT INTO auth_sessions (id_hash, account, created_at, expires_at) "
                       "VALUES (?, ?, ?, ?)", (token_hash(sid), account, now, now + ttl_seconds))
        return sid

    def session_account(self, sid: str, ttl_seconds: int) -> str | None:
        """The account of a live session, whose expiry slides forward."""
        now = int(self.clock())
        with self.lock, self._db() as db:
            row = db.execute("SELECT account, expires_at FROM auth_sessions WHERE id_hash = ?",
                             (token_hash(sid),)).fetchone()
            if row is None or row["expires_at"] <= now:
                return None
            if row["expires_at"] < now + ttl_seconds - SESSION_REFRESH_SECONDS:
                db.execute("UPDATE auth_sessions SET expires_at = ? WHERE id_hash = ?",
                           (now + ttl_seconds, token_hash(sid)))
        return row["account"]

    def account_workspace(self, account: str) -> str | None:
        """None for an account without a row: deleted, or the shared password's `admin`."""
        with self.lock, self._db() as db:
            row = db.execute("SELECT workspace_id FROM users WHERE id = ?", (account,)).fetchone()
        return row["workspace_id"] if row else None

    def end_session(self, sid: str) -> None:
        with self.lock, self._db() as db:
            db.execute("DELETE FROM auth_sessions WHERE id_hash = ?", (token_hash(sid),))

    def end_other_sessions(self, account: str, keep_sid: str) -> None:
        with self.lock, self._db() as db:
            db.execute("DELETE FROM auth_sessions WHERE account = ? AND id_hash != ?",
                       (account, token_hash(keep_sid)))

    def create_challenge(self, account: str, ttl_seconds: int) -> str:
        """The wait for the second login step: its attempt count lives here, where replaying
        an earlier cookie cannot reset it."""
        cid = secrets.token_urlsafe(24)
        now = int(self.clock())
        with self.lock, self._db() as db:
            db.execute("DELETE FROM auth_challenges WHERE expires_at <= ?", (now,))
            db.execute("INSERT INTO auth_challenges (id_hash, account, expires_at) "
                       "VALUES (?, ?, ?)", (token_hash(cid), account, now + ttl_seconds))
        return cid

    def challenge_account(self, cid: str) -> str | None:
        with self.lock, self._db() as db:
            row = db.execute("SELECT account FROM auth_challenges "
                             "WHERE id_hash = ? AND expires_at > ?",
                             (token_hash(cid), int(self.clock()))).fetchone()
        return row["account"] if row else None

    def use_challenge_attempt(self, cid: str, max_attempts: int) -> str | None:
        """Counted before the code is checked, so concurrent requests carrying the same
        challenge cannot try more than `max_attempts` codes. The last one ends it."""
        with self.lock, self._db() as db:
            db.execute("DELETE FROM auth_challenges WHERE expires_at <= ?", (int(self.clock()),))
            db.execute("UPDATE auth_challenges SET attempts = attempts + 1 WHERE id_hash = ?",
                       (token_hash(cid),))
            row = db.execute("SELECT account, attempts FROM auth_challenges WHERE id_hash = ?",
                             (token_hash(cid),)).fetchone()
            if row and row["attempts"] >= max_attempts:
                db.execute("DELETE FROM auth_challenges WHERE id_hash = ?", (token_hash(cid),))
        return row["account"] if row else None

    def end_challenge(self, cid: str) -> None:
        with self.lock, self._db() as db:
            db.execute("DELETE FROM auth_challenges WHERE id_hash = ?", (token_hash(cid),))

    def user_by_email(self, email: str) -> dict | None:
        with self.lock, self._db() as db:
            row = db.execute("SELECT * FROM users WHERE email = ?",
                             (normalize_email(email),)).fetchone()
        return dict(row) if row else None

    def user(self, ident: str) -> dict | None:
        with self.lock, self._db() as db:
            row = db.execute("SELECT * FROM users WHERE id = ?", (ident,)).fetchone()
        return dict(row) if row else None

    def enable_totp(self, ident: str, secret: str, accepted_step: int) -> None:
        with self.lock, self._db() as db:
            db.execute("UPDATE users SET totp_secret=?, totp_last_step=? WHERE id=?",
                       (self.cipher.encrypt(secret.encode()), accepted_step, ident))

    def disable_totp(self, ident: str) -> None:
        with self.lock, self._db() as db:
            db.execute("UPDATE users SET totp_secret=NULL, totp_last_step=0 WHERE id=?",
                       (ident,))

    def check_totp(self, ident: str, code: str, now: float | None = None) -> bool:
        user = self.user(ident)
        if not user or user["totp_secret"] is None:
            return False
        step = totp.verify(self.cipher.decrypt(user["totp_secret"]).decode(), code,
                           user["totp_last_step"], now)
        if step is None:
            return False
        # Two requests carrying the same code may both pass verify(): only the one
        # that moves the last step forward is accepted.
        with self.lock, self._db() as db:
            return db.execute("UPDATE users SET totp_last_step=? "
                              "WHERE id=? AND totp_last_step<?",
                              (step, ident, step)).rowcount == 1

    @contextmanager
    def _db(self):
        db = sqlite3.connect(self.db_path, timeout=10)
        db.row_factory = sqlite3.Row
        try:
            with db:
                yield db
        finally:
            db.close()

    @contextmanager
    def _write(self):
        """Takes the write lock at once: another process (create-account) cannot slip in
        between a read and the write that depends on it."""
        with self.lock, self._db() as db:
            db.execute("BEGIN IMMEDIATE")
            yield db

    # Every method below that a person reaches takes the workspace first, with no default
    # (spec lot 5 §3.2, rule 2): forgetting it is a TypeError, not a leak. A display of another
    # workspace is answered exactly like a missing one.
    def rows(self, workspace_id: str) -> list[dict]:
        with self.lock, self._db() as db:
            return [dict(row) for row in db.execute(
                "SELECT * FROM displays WHERE workspace_id = ? ORDER BY label", (workspace_id,))]

    def row(self, workspace_id: str, ident: str) -> dict:
        with self.lock, self._db() as db:
            result = db.execute("SELECT * FROM displays WHERE id = ? AND workspace_id = ?",
                                (ident, workspace_id)).fetchone()
        if not result:
            raise DisplayError("unknown_display", 404)
        return dict(result)

    def row_unscoped(self, ident: str) -> dict:
        """Only for the hub, about a display whose screen token or link it already
        authenticated."""
        with self.lock, self._db() as db:
            result = db.execute("SELECT * FROM displays WHERE id = ?", (ident,)).fetchone()
        if not result:
            raise DisplayError("unknown_display", 404)
        return dict(result)

    def display_count(self) -> int:
        """Every workspace: the metric is for the operator, on the local listener."""
        with self.lock, self._db() as db:
            return db.execute("SELECT COUNT(*) FROM displays").fetchone()[0]

    def pair(self, workspace_id: str, agent_url: str, agent_fingerprint: str, display_id: str,
             code: str, label: str) -> dict:
        """Pair one output. `agent_fingerprint` and `display_id` may be empty: the
        certificate is then pinned on first use and the agent finds the output from the code."""
        if not self.lan_access(workspace_id):
            # Before any connection: the address is chosen by whoever is signed in, and the
            # hosted controller must not reach it for them (spec lot 5 C8, §3.10).
            raise DisplayError("lan_pairing_unavailable", 403)
        agent_url = normalize_agent_url(agent_url)
        agent_fingerprint = agent_fingerprint.strip() or fetch_fingerprint(agent_url)
        display_id = display_id.strip()
        if len(agent_fingerprint) != 64 or any(c not in "0123456789abcdefABCDEF" for c in agent_fingerprint):
            raise DisplayError("invalid_agent_fingerprint", 422)
        if len(display_id) > 100 or not code.isdigit() or len(code) != 6:
            raise DisplayError("invalid_pairing_details", 422)
        ident, ticket = str(uuid.uuid4()), secrets.token_urlsafe(32)
        with self.lock, self._db() as db:
            duplicate = display_id and db.execute(
                "SELECT id FROM displays WHERE agent_url=? AND display_id=? AND state='paired' "
                "AND workspace_id=?", (agent_url, display_id, workspace_id)).fetchone()
            if duplicate:
                raise DisplayError("already_paired", 409)
            db.execute("""INSERT INTO displays
                (id,agent_url,agent_fingerprint,display_id,label,ticket,state,workspace_id)
                VALUES (?,?,?,?,?,?,'pending',?)""",
                (ident, agent_url, agent_fingerprint.lower(), display_id,
                 label.strip()[:100], ticket, workspace_id))
        success_url = self.public_url + "/pairing/success/" + ticket
        try:
            status, answer = pinned_request(agent_url + "/v1/pairings", agent_fingerprint,
                                            method="POST", payload={
                                                "display_id": display_id, "code": code,
                                                "server_url": self.public_url,
                                                "server_fingerprint": self.fingerprint,
                                                "success_url": success_url})
            if status != 201 or not answer.get("token"):
                raise DisplayError(answer.get("error", "pairing_failed"), status)
            display_id = str(answer.get("display_id") or display_id)
            if not display_id or len(display_id) > 100:
                raise DisplayError("invalid_pairing_details", 422)
        except Exception as error:
            with self.lock, self._db() as db:
                db.execute("DELETE FROM displays WHERE id=? AND state='pending' "
                           "AND workspace_id=?", (ident, workspace_id))
            if isinstance(error, OSError):
                raise DisplayError("agent_unreachable", 503) from error
            raise
        with self.lock, self._db() as db:
            db.execute(
                "UPDATE displays SET token=?,state='paired',display_id=?,"
                "label=CASE WHEN label='' THEN ? ELSE label END WHERE id=? AND workspace_id=?",
                (self.cipher.encrypt(answer["token"].encode()), display_id,
                 f"{urlsplit(agent_url).hostname} · {display_id}"[:100], ident, workspace_id))
        return self.row(workspace_id, ident)

    def command(self, workspace_id: str, ident: str, action: str, value: str = "") -> dict:
        # The hub takes its own lock before this one's: never call it with self.lock held.
        transport = self.row(workspace_id, ident)["transport"]
        if transport == "web":
            if self.reader_hub is None:
                raise DisplayError("reader_unavailable", 503)
            return self.reader_hub.command(workspace_id, ident, action, value)
        if transport == "remote":
            return self.remote.command(workspace_id, ident, action, value)
        with self.lock:
            row = self.row(workspace_id, ident)
            if row["state"] != "paired" or not row["token"]:
                raise DisplayError("not_paired", 409)
            if action == "url":
                value = normalize_http_url(value)
            elif action == "power":
                if value not in ("on", "off"):
                    raise DisplayError("invalid_power", 422)
            elif action != "refresh":
                raise DisplayError("unknown_action", 404)
            token = self.cipher.decrypt(row["token"]).decode()
            display_url = row["agent_url"] + "/v1/displays/" + quote(row["display_id"], safe="")
            try:
                observed_status, observed = pinned_request(display_url,
                                                           row["agent_fingerprint"],
                                                           token=token)
            except OSError as error:
                raise DisplayError("agent_unreachable", 503) from error
            if observed_status != 200:
                raise DisplayError(observed.get("error", "agent_query_failed"), observed_status)
            if observed["revision"] > row["revision"]:
                with self._db() as db:
                    db.execute("UPDATE displays SET revision=?,url=?,power=? "
                               "WHERE id=? AND workspace_id=?",
                               (observed["revision"], observed["url"], observed["power"], ident,
                                workspace_id))
                row["revision"] = observed["revision"]
            revision = row["revision"] + 1
            endpoint = f"/v1/displays/{quote(row['display_id'], safe='')}/{action}"
            body = {"command_id": str(uuid.uuid4()), "desired_revision": revision}
            if action != "refresh":
                body[action] = value
            try:
                status, answer = pinned_request(row["agent_url"] + endpoint,
                                                row["agent_fingerprint"],
                                                method="POST" if action == "refresh" else "PUT",
                                                payload=body, token=token)
            except OSError as error:
                raise DisplayError("agent_unreachable", 503) from error
            if status != 200:
                raise DisplayError(answer.get("error", "command_failed"), status)
            with self._db() as db:
                if action == "url":
                    db.execute("UPDATE displays SET url=?,revision=?,last_error='' "
                               "WHERE id=? AND workspace_id=?",
                               (value, revision, ident, workspace_id))
                elif action == "power":
                    db.execute("UPDATE displays SET power=?,revision=?,last_error='' "
                               "WHERE id=? AND workspace_id=?",
                               (value, revision, ident, workspace_id))
                else:
                    db.execute("UPDATE displays SET revision=?,last_error='' "
                               "WHERE id=? AND workspace_id=?", (revision, ident, workspace_id))
            return answer

    def revoke(self, workspace_id: str, ident: str) -> None:
        transport = self.row(workspace_id, ident)["transport"]
        if transport == "web":
            if self.reader_hub is None:
                raise DisplayError("reader_unavailable", 503)
            self.reader_hub.revoke(workspace_id, ident)
            return
        if transport == "remote":
            self.remote.revoke(workspace_id, ident)
            return
        with self.lock:
            row = self.row(workspace_id, ident)
            if row["token"]:
                try:
                    status, answer = pinned_request(
                        row["agent_url"] + "/v1/pairings/" + quote(row["display_id"], safe=""),
                        row["agent_fingerprint"], method="DELETE",
                        token=self.cipher.decrypt(row["token"]).decode())
                except OSError as error:
                    raise DisplayError("agent_unreachable", 503) from error
                if status != 204:
                    raise DisplayError(answer.get("error", "revoke_failed"), status)
            with self._db() as db:
                db.execute("DELETE FROM displays WHERE id=? AND workspace_id=?",
                           (ident, workspace_id))

    def cleanup_deleted_account(self, deleted) -> None:
        """After commit only. Network failures cannot undo a deleted account."""
        rows = [row for row in deleted.displays if row["workspace_id"] == deleted.workspace_id]
        if self.remote is not None:
            actions, links = [], set()
            with self.remote.lock:
                self.remote.relay.invalidate(workspace_id=deleted.workspace_id)
                for row in rows:
                    if row["transport"] != "remote":
                        continue
                    link = self.remote._drop(row["id"], workspace_id=deleted.workspace_id)
                    if link is not None:
                        actions.append((link, row["display_id"]))
                        links.add(link)
                for code, pending in list(self.remote._pending.items()):
                    if pending.link in links:
                        del self.remote._pending[code]
                for link in links:
                    link._enrolment_retry = None
                closing = [link for link in links if not link.outputs]
            for link, output in actions:
                try:
                    link.send("revoked", output=output)
                except Exception:
                    AUTH_LOG.warning("auth event=deleted_account_cleanup_failed transport=remote")
            for link in closing:
                try:
                    link.close("revoked")
                except Exception:
                    AUTH_LOG.warning("auth event=deleted_account_cleanup_failed transport=remote")
        if self.reader_hub is not None:
            for row in rows:
                if row["transport"] == "web":
                    try:
                        self.reader_hub.revoke(deleted.workspace_id, row["id"])
                    except Exception:
                        AUTH_LOG.warning("auth event=deleted_account_cleanup_failed transport=web")
        local = [row for row in rows if row["transport"] == "lan" and row["token"]]
        if local:
            def release_local():
                for row in local:
                    try:
                        pinned_request(row["agent_url"] + "/v1/pairings/" + quote(row["display_id"], safe=""),
                                       row["agent_fingerprint"], method="DELETE",
                                       token=self.cipher.decrypt(row["token"]).decode(), timeout=1)
                    except Exception:
                        AUTH_LOG.warning("auth event=deleted_account_cleanup_failed transport=lan")
            # Only the physical origin workspace can own LAN screens. Its best
            # effort cleanup never holds a lock or delays the HTTP confirmation.
            threading.Thread(target=release_local, name="deleted-account-lan", daemon=True).start()


def create_server_app(controller: Controller, admin_password: str,
                      discovery: DisplayDiscovery | None = None, *,
                      trusted_proxies: Sequence[Network] = (),
                      client_ip_header: str = "CF-Connecting-IP",
                      limiter: AttemptLimiter | None = None,
                      admin_email: str = "", session_hours: int = 12,
                      signup_enabled: bool = False, mailer=None,
                      public_url: str = "",
                      reader_url: str = "", reader_max_days: int | None = None,
                      local_addresses: Sequence[str] = ("127.0.0.1", "::1"),
                      entitlements: Entitlements | None = None,
                      clock: Callable[[], float] = time.time) -> Flask:
    reader_url = validate_reader_url(reader_url, public_url)
    if admin_email and not admin_password:
        raise ValueError("DISPLAY_ADMIN_PASSWORD is required with DISPLAY_ADMIN_EMAIL")
    if signup_enabled and admin_password and not admin_email:
        raise ValueError("DISPLAY_SIGNUP_ENABLED cannot be combined with a shared password")
    if signup_enabled and (not public_url or mailer is None):
        raise ValueError("DISPLAY_SIGNUP_ENABLED requires DISPLAY_PUBLIC_URL and SMTP")
    # Without any setting, the account is created from the web on first start (onboarding).
    onboarding = not admin_password and not admin_email and not signup_enabled
    email_mode = bool(admin_email) or onboarding or signup_enabled
    account_security = AccountSecurity(controller)
    env_account = ""
    if admin_email:
        validate_admin_account(normalize_email(admin_email), admin_password)
        env_account = controller.sync_admin(admin_email, admin_password)
    if email_mode:
        # Verified in place of a missing account, so an unknown address costs the same time.
        dummy_hash = generate_password_hash(secrets.token_urlsafe(32))
    if onboarding:
        controller.prepare_setup_code()
    elif signup_enabled:
        controller.clear_setup_code()

    email_accounts = (EmailAccounts(controller.db_path, public_url, mailer,
                                   secret=controller.session_secret,
                                   create_user=partial(insert_account, adopt_ownerless=False),
                                   clock=clock)
                      if email_mode and public_url and mailer is not None else None)

    session_seconds = session_hours * 3600 if email_mode else PASSWORD_MODE_SESSION_SECONDS
    limiter = limiter if limiter is not None else AttemptLimiter()
    entitlements = entitlements if entitlements is not None else AllowAll()
    remote_hub = RemoteHub(controller, public_url or controller.public_url,
                           entitlements=entitlements)
    controller.remote = remote_hub
    try:
        import simple_websocket
    except ImportError:
        simple_websocket = None
    app = Flask("display-control-server")
    app.secret_key = controller.session_secret
    app.config.update(SESSION_COOKIE_NAME="__Host-session", SESSION_COOKIE_HTTPONLY=True,
                      SESSION_COOKIE_SECURE=True,
                      # A link opened from the camera app is a cross-site navigation: a Strict
                      # cookie would not be sent and the reply would overwrite the session.
                      SESSION_COOKIE_SAMESITE="Lax",
                      # The database decides; the cookie only has to outlive the session.
                      PERMANENT_SESSION_LIFETIME=timedelta(seconds=session_seconds))

    def csp_nonce() -> str:
        if "csp_nonce" not in g:
            g.csp_nonce = secrets.token_urlsafe(16)
        return g.csp_nonce

    @app.after_request
    def security_headers(response: Response) -> Response:
        response.headers.update(SECURITY_HEADERS)
        if response.mimetype == "text/html":
            response.headers["Cache-Control"] = "no-store"
            # The success screen shown on the display runs its clock as an inline script.
            if getattr(g, "reader_shell", False):
                response.headers["Content-Security-Policy"] = reader_http.policy
            else:
                response.headers["Content-Security-Policy"] = \
                    CONTENT_SECURITY_POLICY.format(csp_nonce())
        return response

    def page(title: str, content: str, *, status: str = "Contrôleur actif", footer: str = "",
             script: str = "", tone: str = "neutral", show_clock: bool = True,
             show_status: bool = True) -> str:
        """Every page of the controller goes through the shell of the display screens: same
        logo, header, footer and typography. The script is a single tag, as the CSP requires."""
        return screen_page(title, status, content, tone=tone, state="web",
                           script=f"{CONFIRM_SCRIPT}\n{FEEDBACK_SCRIPT}\n{script}", nonce=csp_nonce(),
                           footer_html=footer, show_clock=show_clock,
                           show_status=show_status)

    def form_card(title: str, note: str, action: str, fields: str, submit: str, *,
                  failure: str = "", notice: str = "", extra: str = "") -> str:
        alert = f'<p class="notice notice-error" role="alert">{failure}</p>' if failure else ''
        info = f'<p class="notice" role="status">{notice}</p>' if notice else ''
        return f"""<h2 class="card-title">{title}</h2><p class="card-note">{note}</p>{info}{alert}
<form method="post" action="{action}">{csrf()}{fields}
<button class="button button-primary button-wide" type="submit">{submit}</button></form>{extra}"""

    def access_page(title: str, eyebrow: str, headline: str, intro: str, card: str, *,
                    aside: str = "", script: str = "", status: str = "Contrôleur actif",
                    show_clock: bool = True, show_status: bool = True) -> str:
        """Left: what this is; right: the white card, like the welcome screen of a display."""
        return page(title, f"""<div class="pair-layout"><section class="instructions">
<p class="eyebrow">{eyebrow}</p><h1>{headline}</h1><p class="intro">{intro}</p>{aside}</section>
<section class="pair-card form-card" aria-label="{title}">{card}</section></div>""",
                    script=script, status=status, show_clock=show_clock,
                    show_status=show_status)

    def login_page(error: bool = False, notice: str = "", email: str = "") -> str:
        if email_mode:
            failure = "Adresse e-mail ou mot de passe incorrect. Veuillez réessayer."
            note = "Saisissez votre adresse e-mail et votre mot de passe pour continuer."
            fields = f"""<div><label for="admin-email">Adresse e-mail</label>
<input id="admin-email" type="text" inputmode="email" name="email" value="{html.escape(email, quote=True)}" autocomplete="username" autocapitalize="none" spellcheck="false" autofocus required></div>
<div><label for="admin-password">Mot de passe</label>
<input id="admin-password" type="password" name="password" autocomplete="current-password" required></div>"""
        else:
            failure = "Mot de passe incorrect. Veuillez réessayer."
            note = "Saisissez le mot de passe du contrôleur pour continuer."
            fields = """<div><label for="admin-password">Mot de passe</label>
<input id="admin-password" type="password" name="password" autocomplete="current-password" autofocus required></div>"""
        return access_page("Connexion", "Bienvenue", "Accédez à<br>votre contrôleur.",
                           "Pilotez le contenu et l’alimentation de vos écrans depuis un seul endroit.",
                           form_card("Connexion", note, "/login", fields, "Se connecter",
                                     failure=failure if error else "", notice=notice,
                                     extra=(('<p class="card-note"><a href="/recover">'
                                             'Mot de passe oublié ?</a></p>'
                                             if email_accounts is not None else '') +
                                            ('<p class="card-note">Vous n’avez pas encore de compte ? '
                                            '<a href="/signup">Créer un compte</a></p>'
                                             if signup_enabled else ""))),
                           show_clock=False, show_status=False)

    def totp_login_page(error: bool = False) -> str:
        fields = """<div><label for="totp-code">Code de vérification</label>
<input id="totp-code" name="code" inputmode="text" maxlength="10" autocomplete="one-time-code" autofocus required></div>"""
        return access_page("Vérification", "Vérification en deux étapes", "Confirmez<br>votre identité.",
                           "Une protection supplémentaire pour votre compte.",
                           form_card("Code de vérification",
                                     "Saisissez le code de votre application ou un code de secours.",
                                     "/login/totp", fields, "Valider",
                                     failure="Code incorrect. Veuillez réessayer avec le code actuel." if error else ""),
                           show_clock=False, show_status=False)

    def logged_in() -> bool:
        """Finds the account, then its workspace, from the session row alone (spec lot 5 §3.2):
        nothing else the client sends names either. A session opened in the other mode, or
        whose account is gone, is refused."""
        sid = session.get("sid")
        account = controller.session_account(sid, session_seconds) if sid else None
        if account is None:
            return False
        if email_mode:
            workspace = controller.account_workspace(account)
        else:
            workspace = controller.origin_workspace() if account == ADMIN_ACCOUNT else None
        if workspace is None:
            return False
        g.account, g.workspace_id = account, workspace
        return True

    def csrf() -> str:
        if "csrf" not in session:
            session["csrf"] = secrets.token_urlsafe(32)
        return f'<input type=hidden name=csrf value="{session["csrf"]}">'

    def csrf_valid() -> bool:
        expected = session.get("csrf", "")
        return bool(expected) and secrets.compare_digest(
            request.form.get("csrf", "").encode(), expected.encode())

    def pairing_prefill() -> dict[str, str] | None:
        code = request.args.get("pair", "")
        agent_url = request.args.get("agent_url", "")
        fingerprint = request.args.get("agent_fingerprint", "")
        display_id = request.args.get("display_id", "")
        if (len(code) == 6 and code.isdigit() and
                len(agent_url) <= 200 and agent_url.startswith("https://") and
                len(fingerprint) == 64 and
                all(char in "0123456789abcdefABCDEF" for char in fingerprint) and
                0 < len(display_id) <= 100):
            return {"code": code, "agent_url": agent_url,
                    "agent_fingerprint": fingerprint, "display_id": display_id}
        return None

    def claim_prefill() -> str:
        code = normalize_code(request.args.get("claim", ""))
        return code if len(code) == CODE_LENGTH and set(code) <= set(CODE_ALPHABET) else ""

    def request_ip() -> str:
        return client_ip(request.remote_addr or "", request.headers, trusted_proxies,
                         client_ip_header)

    def refuse_if_blocked(ip: str, account: str | None = None, log_user: str = "") -> None:
        wait = limiter.retry_after(ip, account)
        if wait:
            AUTH_LOG.warning("auth event=login_blocked ip=%s%s", ip, log_user)
            raise TooManyAttempts(wait)

    def pair_limited(action):
        ip = request_ip()
        wait = limiter.retry_after(ip)
        if wait:
            raise TooManyAttempts(wait)
        try:
            return action()
        except DisplayError as error:
            # The agent answers 403 for a wrong code and 429 once the code is exhausted.
            if error.status in (403, 429) and error.code not in (
                    "screen_limit_reached", "subscription_lapsed", "entitlements_unavailable"):
                limiter.record_failure(ip)
            raise

    def fresh_session() -> None:
        """A new session at each login step; only the prefills survive."""
        kept = {key: session[key] for key in ("pair_prefill", "claim_prefill", "web_claim") if key in session}
        session.clear()
        session.update(kept)

    def open_session(account: str) -> None:
        session.permanent = True
        session["sid"] = controller.create_session(account, session_seconds)

    def check_admin():
        if not logged_in():
            raise DisplayError("login_required", 401)
        if request.method == "POST" and not csrf_valid():
            raise DisplayError("invalid_csrf", 403)

    @app.errorhandler(DisplayError)
    def display_error(error: DisplayError):
        if error.code == "login_required" and not request.path.startswith("/v1/"):
            # An expired or revoked session lands back on the form, not on a raw error code.
            return redirect(url_for("login"), 303)
        if request.path.startswith(("/v1/", "/v2/")):
            response = jsonify({"error": error.code})
        else:
            heading, message = (
                ("Trop de tentatives", f"Veuillez réessayer dans {error.retry_after} s.")
                if isinstance(error, TooManyAttempts) else
                ERROR_MESSAGES.get(error.code, DEFAULT_ERROR))
            place = "" if error.code == "invalid_csrf" else failed_form()
            if place == "reader":
                response = Response(reader_page(request.form, f"{heading}. {message}"))
            elif place:
                response = Response(dashboard(feedback=Feedback(
                    place, f"{heading}. {message}", error=True)))
            else:
                response = error_page(heading, message)
        response.status_code = error.status
        if isinstance(error, TooManyAttempts):
            response.headers["Retry-After"] = str(error.retry_after)
        return response

    def failed_form() -> str:
        """The form to show again with what was typed in it: a pairing code expires in minutes."""
        target = request.view_args or {}
        return {"pair": "pair",
                "pair_discovered": f"discovered:{request.form.get('service', '')}",
                "remote_token": "remote", "remote_claim": "remote",
                "remote_claim_confirm": "remote",
                "web_claim_preview": "reader", "web_claim_confirm": "reader",
                "relay_enable": f"relay:{target.get('resource_key')}",
                "relay_disable": f"relay:{target.get('resource_key')}",
                "relay_assign": f"relay:{target.get('resource_key')}",
                "relay_unassign": f"relay:{target.get('resource_key')}",
                "display_action": f"display:{target.get('ident')}",
                }.get(request.endpoint or "", "")

    @app.errorhandler(HTTPException)
    def http_error(error: HTTPException):
        """Unknown page, wrong method or unexpected failure: a person gets a page with a way back,
        a machine keeps the response it already knows."""
        response = error.get_response()
        if not request.path.startswith(("/v1/", "/v2/")):
            message = ERROR_MESSAGES["not_found"] if error.code in (404, 405) else DEFAULT_ERROR
            response.set_data(error_page(*message).get_data())
        return response

    def error_page(heading: str, message: str) -> Response:
        return Response(page("Erreur", f"""<section class="state-panel">
<div class="state-icon" aria-hidden="true">!</div>
<p class="eyebrow">Display Control</p><h1>{html.escape(heading)}</h1>
<p class="description">{html.escape(message)}</p>
<p class="state-note"><a class="button" href="/">Retour au contrôleur</a></p>
</section>""", tone="warning", show_clock=not signup_enabled,
                             show_status=not signup_enabled))

    def signup_page(failure: str = "", email: str = "") -> str:
        fields = f"""<div><label for="signup-email">Adresse e-mail</label>
<input id="signup-email" type="email" name="email" autocomplete="username" value="{html.escape(email, quote=True)}" maxlength="254" autofocus required></div>
<div><label for="signup-password">Mot de passe ({MIN_EMAIL_MODE_PASSWORD} caractères minimum)</label>
<input id="signup-password" type="password" name="password" autocomplete="new-password" minlength="{MIN_EMAIL_MODE_PASSWORD}" required></div>"""
        return access_page("Créer un compte", "Bienvenue", "Créez<br>votre compte.",
                           "Votre espace pour piloter vos écrans.",
                           form_card("Votre compte", "Saisissez votre adresse e-mail et choisissez "
                                     "un mot de passe. Un lien reçu par e-mail activera votre compte.",
                                     "/signup", fields, "Créer le compte",
                                     failure=failure,
                                     extra='<p class="card-note">Vous avez déjà un compte ? '
                                           '<a href="/login">Se connecter</a></p>'),
                           show_clock=False, show_status=False)

    if signup_enabled:
        @app.route("/signup", methods=["GET", "POST"])
        def signup():
            request.max_content_length = 16 * 1024
            if logged_in():
                return redirect(url_for("index"), 303)
            if request.method != "POST":
                return signup_page()
            if not csrf_valid():
                raise DisplayError("invalid_csrf", 403)
            ip = request_ip()
            email = normalize_email(request.form.get("email", ""))
            password = request.form.get("password", "")
            try:
                email_accounts.request_signup(email, password, ip=ip)
            except EmailRateLimited as error:
                raise TooManyAttempts(error.retry_after) from None
            except EmailInputError as error:
                problem = ("Adresse e-mail invalide." if str(error) == "invalid_email"
                           else f"Le mot de passe doit comporter au moins {MIN_EMAIL_MODE_PASSWORD} "
                                "caractères.")
                return signup_page(problem, email), 400
            except EmailUnavailable:
                raise DisplayError("email_unavailable", 503) from None
            return email_sent_page(), 202

    def email_sent_page() -> str:
        return access_page("Consultez votre messagerie", "Vérification par e-mail",
                           "Consultez<br>votre messagerie.",
                           "Un lien personnel permet de poursuivre.",
                           '<h2 class="card-title">Vérifiez votre messagerie</h2>'
                           '<p class="card-note">Si cette adresse peut être utilisée, '
                           'un e-mail vient d’être envoyé. Le lien est à usage unique.</p>'
                           '<p class="card-note"><a href="/login">Revenir à la connexion</a></p>',
                           show_clock=False, show_status=False)

    def email_token_script(field_id: str) -> str:
        return ('var m = /^#t=([A-Za-z0-9_-]{43})$/.exec(location.hash);'
                f'if (m) {{ var field = document.getElementById("{field_id}");'
                'field.value = m[1]; field.parentElement.hidden = true;'
                'history.replaceState(null, "", location.pathname); }')

    def email_token_field(field_id: str) -> str:
        """A refused form keeps its token: the link's fragment has already left the address bar."""
        sent = request.form.get("token", "")
        token = sent if re.fullmatch(r"[A-Za-z0-9_-]{43}", sent) else ""
        return (f'<div{" hidden" if token else ""}>'
                f'<label for="{field_id}">Jeton du lien reçu par e-mail</label>'
                f'<input id="{field_id}" name="token" value="{token}" autocomplete="off" '
                'spellcheck="false" maxlength="43" required></div>')

    if email_accounts is not None:
        def join_page(failure: str = "") -> str:
            return access_page("Confirmez votre adresse", "Activation du compte",
                               "Confirmez<br>votre adresse.",
                               "Votre compte sera activé après cette confirmation.",
                               form_card("Confirmer mon adresse", "Le lien est personnel "
                                         "et utilisable une seule fois. Ressaisissez le mot de "
                                         "passe choisi à l’inscription.", "/join",
                                         email_token_field("join-token") +
                                         '<div><label for="join-password">Votre mot de passe</label>'
                                         '<input id="join-password" type="password" name="password" '
                                         'autocomplete="current-password" required></div>',
                                         "Activer mon compte", failure=failure,
                                         extra='<p class="card-note"><a href="/signup">'
                                               'Demander un nouvel e-mail</a></p>'),
                               script=email_token_script("join-token"),
                               show_clock=False, show_status=False)

        @app.route("/join", methods=["GET", "POST"])
        def join():
            if not signup_enabled:
                raise DisplayError("not_found", 404)
            request.max_content_length = 16 * 1024
            if request.method != "POST":
                return join_page()
            if not csrf_valid():
                raise DisplayError("invalid_csrf", 403)
            ip = request_ip()
            refuse_if_blocked(ip)
            try:
                account = email_accounts.confirm_signup(request.form.get("token", ""),
                                                         request.form.get("password", ""))
            except EmailTokenError:
                limiter.record_failure(ip)
                # One answer for both causes: it must not tell whether the link alone is valid.
                return join_page("Le mot de passe ne correspond pas à l’inscription, ou le lien "
                                 "est invalide ou expiré."), 400
            except EmailUnavailable:
                raise DisplayError("email_unavailable", 503) from None
            fresh_session()
            open_session(account)
            return redirect(url_for("index"), 303)

        def recover_page(failure: str = "", email: str = "") -> str:
            fields = '<div><label for="recover-email">Adresse e-mail</label>' \
                     '<input id="recover-email" type="email" name="email" ' \
                     f'value="{html.escape(email, quote=True)}" ' \
                     'autocomplete="username" maxlength="254" autofocus required></div>'
            return access_page("Mot de passe oublié", "Récupération du compte",
                               "Retrouvez<br>votre accès.",
                               "Recevez un lien pour choisir un nouveau mot de passe.",
                               form_card("Mot de passe oublié", "Saisissez votre adresse e-mail.",
                                         "/recover", fields, "Recevoir le lien", failure=failure,
                                         extra='<p class="card-note"><a href="/recover/confirm">'
                                               'Saisir un jeton reçu par e-mail</a></p>'),
                               script='if (/^#t=[A-Za-z0-9_-]{43}$/.test(location.hash)) '
                                      '{ location.replace("/recover/confirm" + location.hash); }',
                               show_clock=False, show_status=False)

        @app.route("/recover", methods=["GET", "POST"])
        def recover():
            request.max_content_length = 16 * 1024
            if request.method != "POST":
                return recover_page()
            if not csrf_valid():
                raise DisplayError("invalid_csrf", 403)
            email = request.form.get("email", "")
            try:
                email_accounts.request_recovery(email, ip=request_ip())
            except EmailRateLimited as error:
                raise TooManyAttempts(error.retry_after) from None
            except EmailInputError:
                return recover_page("Adresse e-mail invalide.", email), 400
            except EmailUnavailable:
                raise DisplayError("email_unavailable", 503) from None
            return email_sent_page(), 202

        def recovery_confirm_page(failure=""):
            fields = email_token_field("recover-token") + f"""<div>
<label for="recover-password">Nouveau mot de passe ({MIN_EMAIL_MODE_PASSWORD} caractères minimum)</label>
<input id="recover-password" type="password" name="password" autocomplete="new-password" minlength="{MIN_EMAIL_MODE_PASSWORD}" required></div>
<div><label for="recover-confirmation">Confirmer le mot de passe</label>
<input id="recover-confirmation" type="password" name="confirmation" autocomplete="new-password" required></div>"""
            return access_page("Nouveau mot de passe", "Récupération du compte",
                               "Choisissez<br>un mot de passe.",
                               "Le second facteur restera actif sur votre compte.",
                               form_card("Nouveau mot de passe", "Toutes les sessions ouvertes "
                                         "seront fermées.", "/recover/confirm", fields,
                                         "Enregistrer le mot de passe", failure=failure),
                               script=email_token_script("recover-token"),
                               show_clock=False, show_status=False)

        @app.route("/recover/confirm", methods=["GET", "POST"])
        def recover_confirm():
            request.max_content_length = 16 * 1024
            if request.method != "POST":
                return recovery_confirm_page()
            if not csrf_valid():
                raise DisplayError("invalid_csrf", 403)
            ip = request_ip()
            refuse_if_blocked(ip)
            password = request.form.get("password", "")
            problem = password_problem(password, request.form.get("confirmation", ""))
            if problem:
                return recovery_confirm_page(problem), 400
            try:
                email_accounts.confirm_recovery(request.form.get("token", ""), password)
            except EmailInputError:
                return recovery_confirm_page("Mot de passe invalide."), 400
            except EmailTokenError:
                limiter.record_failure(ip)
                raise DisplayError("invalid_email_token", 400) from None
            except EmailUnavailable:
                raise DisplayError("email_unavailable", 503) from None
            fresh_session()
            return redirect(url_for("login"), 303)

    @app.get("/v1/health")
    def health():
        return jsonify({"ok": True, "api_version": 1})

    @app.get("/pairing/success/<ticket>")
    def success(ticket):
        with controller.lock, controller._db() as db:
            row = db.execute("SELECT label,state FROM displays WHERE ticket=?", (ticket,)).fetchone()
            if row and row["state"] == "paired":
                db.execute("UPDATE displays SET success_views=success_views+1 WHERE ticket=?",
                           (ticket,))
        if not row:
            return status_screen("unknown", nonce=csp_nonce()), 404
        if row["state"] == "paired":
            return status_screen("paired", row["label"], nonce=csp_nonce())
        return status_screen("pending", row["label"], nonce=csp_nonce())

    @app.route("/login", methods=["GET", "POST"])
    def login():
        if controller.setup_code is not None:
            return redirect(url_for("setup"))
        if request.method == "POST":
            if not csrf_valid():
                raise DisplayError("invalid_csrf", 403)
            ip = request_ip()
            password = request.form.get("password", "")
            if email_mode:
                email = request.form.get("email", "")
                account = controller.account_key(email)
                log_user = f" user={account}"
            else:
                account, log_user = ADMIN_ACCOUNT, ""
            refuse_if_blocked(ip, account, log_user)
            if email_mode:
                user = controller.user_by_email(email)
                valid = check_password_hash(user["password_hash"] if user else dummy_hash,
                                            password) and user is not None
            else:
                valid = secrets.compare_digest(password.encode(), admin_password.encode())
            if valid:
                fresh_session()
                if email_mode and user["totp_secret"] is not None:
                    # The account counter is cleared only once the code is right: otherwise
                    # a stolen password would reset it before each round of code guesses.
                    session["challenge"] = controller.create_challenge(user["id"],
                                                                       TOTP_PENDING_SECONDS)
                    AUTH_LOG.info("auth event=password_ok ip=%s%s", ip, log_user)
                    return redirect(url_for("login_totp"))
                limiter.record_success(account, ip)
                AUTH_LOG.info("auth event=login_ok ip=%s%s", ip, log_user)
                open_session(user["id"] if email_mode else ADMIN_ACCOUNT)
                return redirect(url_for("web_claim") if reader_url and session.get("web_claim")
                                else url_for("index"))
            limiter.record_failure(ip, account)
            AUTH_LOG.warning("auth event=login_failed ip=%s%s", ip, log_user)
            return login_page(error=True, email=email if email_mode else ""), 401
        return login_page(notice=("Votre compte a été supprimé." if session.pop("account_deleted", False)
                                  else "Compte créé. Connectez-vous avec votre adresse e-mail et votre mot de passe."
                                  if session.pop("account_created", False) else ""))

    def from_this_machine() -> bool:
        """True only for a request that reached the controller from the machine itself, without
        a proxy in between. The source address of a TCP connection cannot be forged, and
        whatever a proxy relays carries its own address or one of these headers. A proxy that
        runs on this machine must be listed in DISPLAY_TRUSTED_PROXIES."""
        relayed = any(name in request.headers for name in (
            client_ip_header, "X-Forwarded-For", "X-Real-IP", "Forwarded"))
        if relayed or request.remote_addr not in local_addresses:
            return False
        return not any(ip_address(request.remote_addr) in network for network in trusted_proxies)

    def setup_screen() -> str:
        """The machine's own screen, laid out like the welcome screen of a display: the code, large,
        and a QR code that opens the public page with the code in the fragment, which the browser
        never sends to a server or a proxy. No form: a kiosk has no keyboard, and the account is
        created from another device (the button below opens the form for those who have one)."""
        code = controller.setup_code
        address = html.escape(f"{public_url or controller.public_url}/setup")
        if public_url:
            qr = segno.make_qr(f"{public_url}/setup#code={code}",
                               error="M").png_data_uri(scale=10, border=4)
            reach = "Depuis votre téléphone, scannez le QR code ou ouvrez l’adresse suivante."
            qr_block = f"""<div class="qr-block"><img class="qr" src="{qr}" alt="QR code vers la page de configuration, code prérempli">
<p class="qr-label"><strong>SCANNEZ POUR CONFIGURER</strong>
Avec votre téléphone, ouvrez la page de configuration : le code est prérempli.</p></div>"""
        else:
            reach = "Depuis un appareil du même réseau, ouvrez l’adresse suivante."
            qr_block = """<p class="qr-label">Saisissez ce code sur la page de configuration.</p>"""
        content = f"""<div class="pair-layout"><section class="instructions">
<p class="eyebrow">Bienvenue</p><h1>Configurons<br>votre contrôleur.</h1>
<p class="intro">Votre tableau de bord commence ici.</p>
<ol class="steps">
<li><div><strong>Ouvrez la page de configuration</strong>
{reach}<br><span class="controller-address">{address}</span></div></li>
<li><div><strong>Saisissez le code affiché ici</strong>
Renseignez ensuite votre adresse e-mail et un mot de passe pour créer le compte administrateur.</div></li>
</ol><div class="manual-access"><span>Un clavier et une souris sont branchés ?</span>
<a class="button" href="/setup?manual=1">Configurer manuellement</a></div></section>
<section class="pair-card" aria-label="Informations d’installation">
<p class="card-label">Votre code d’installation</p>
<strong class="code code-setup" role="status">{code}</strong>{qr_block}
</section></div>"""
        return page("Première installation", content, status="En attente de configuration",
                    script=SETUP_WATCH_SCRIPT)

    def setup_page(failure: str = "", email: str = "") -> str:
        on_this_machine = from_this_machine()
        # On the machine itself the code is already on screen: fill it, and let the keyboard
        # start at the e-mail. Anywhere else the field is the first thing to type in.
        code_value = f' value="{controller.setup_code}"' if on_this_machine else ""
        code_focus, email_focus = ("", " autofocus") if on_this_machine else (" autofocus", "")
        back = ('<p class="card-note"><a href="/setup">← Retour au code d’installation</a></p>'
                if on_this_machine else "")
        fields = f"""<div><label for="setup-code">Code d’installation</label>
<input id="setup-code" name="setup_code"{code_value} autocomplete="off" autocapitalize="none" spellcheck="false"{code_focus} required></div>
<div><label for="setup-email">Adresse e-mail</label>
<input id="setup-email" type="email" name="email" autocomplete="username" value="{html.escape(email, quote=True)}"{email_focus} required></div>
<div><label for="setup-password">Mot de passe ({MIN_EMAIL_MODE_PASSWORD} caractères minimum)</label>
<input id="setup-password" type="password" name="password" autocomplete="new-password" minlength="{MIN_EMAIL_MODE_PASSWORD}" required></div>
<div><label for="setup-confirmation">Confirmer le mot de passe</label>
<input id="setup-confirmation" type="password" name="confirmation" autocomplete="new-password" minlength="{MIN_EMAIL_MODE_PASSWORD}" required></div>"""
        note = ("Le code d’installation est déjà renseigné." if on_this_machine else
                "Saisissez le code affiché sur l’écran du contrôleur.")
        steps = f"""<ol class="steps">
<li><div><strong>Relevez le code d’installation</strong>
Il s’affiche sur l’écran du contrôleur, ou dans le fichier {SETUP_CODE_NAME} de son dossier de données.</div></li>
<li><div><strong>Choisissez vos identifiants</strong>
Une adresse e-mail et un mot de passe d’au moins {MIN_EMAIL_MODE_PASSWORD} caractères.</div></li>
</ol>"""
        return access_page("Première installation", "Première installation", "Créons<br>votre compte.",
                           "Le compte administrateur protège l’accès à vos écrans.",
                           form_card("Compte administrateur", note, "/setup", fields, "Créer le compte",
                                     failure=failure, extra=back),
                           aside=steps, script=SETUP_FRAGMENT_SCRIPT, status="Configuration initiale",
                           show_clock=False)

    @app.route("/setup", methods=["GET", "POST"])
    def setup():
        if signup_enabled:
            if request.method == "POST":
                raise DisplayError("not_found", 404)
            return redirect(url_for("signup"), 303)
        if controller.setup_code is None:
            # Once the account exists, the screen that was showing the code moves on to the
            # sign-in form. Without onboarding there is no such page.
            if onboarding and request.method != "POST":
                return redirect(url_for("login"), 303)
            raise DisplayError("not_found", 404)
        if request.method != "POST":
            if from_this_machine() and "manual" not in request.args:
                return setup_screen()
            return setup_page()
        if not csrf_valid():
            raise DisplayError("invalid_csrf", 403)
        ip = request_ip()
        refuse_if_blocked(ip, SETUP_LIMITER_ACCOUNT)
        if not controller.check_setup_code(request.form.get("setup_code", "")):
            limiter.record_failure(ip, SETUP_LIMITER_ACCOUNT)
            AUTH_LOG.warning("auth event=setup_failed ip=%s", ip)
            return setup_page("Code d’installation incorrect.",
                              request.form.get("email", "")), 401
        email = normalize_email(request.form.get("email", ""))
        password = request.form.get("password", "")
        problem = ("Adresse e-mail invalide." if not valid_email(email)
                   else password_problem(password, request.form.get("confirmation", "")))
        if problem:
            return setup_page(problem, email), 400
        if controller.create_first_user(email, password) is None:
            raise DisplayError("not_found", 404)
        limiter.record_success(SETUP_LIMITER_ACCOUNT, ip)
        AUTH_LOG.info("auth event=setup_done ip=%s user=%s", ip, controller.account_key(email))
        # No session: holding the setup code proves presence at the machine, not the
        # credentials. The person signs in with them, on this device or any other.
        fresh_session()
        session["account_created"] = True
        return redirect(url_for("login"))

    @app.post("/logout")
    def logout():
        check_admin()
        # This device only: the other ones, such as the controller's kiosk, stay logged in.
        controller.end_session(session["sid"])
        session.clear()
        return redirect(url_for("login"))

    def nav() -> str:
        account_link = '<a class="button" href="/account">Compte</a>' if email_mode else ''
        return (f'{account_link}<form method="post" action="/logout">{csrf()}'
                '<button class="button" type="submit">Déconnexion</button></form>')

    if email_mode:
        def back_to_login() -> Response:
            challenge = session.pop("challenge", None)
            if challenge:
                controller.end_challenge(challenge)
            return redirect(url_for("login"))

        @app.route("/login/totp", methods=["GET", "POST"])
        def login_totp():
            if request.method == "POST" and not csrf_valid():
                raise DisplayError("invalid_csrf", 403)
            challenge = session.get("challenge")
            ident = controller.challenge_account(challenge) if challenge else None
            user = controller.user(ident) if ident else None
            if not user:
                return back_to_login()
            if request.method == "GET":
                return totp_login_page()
            ip, account = request_ip(), controller.account_key(user["email"])
            refuse_if_blocked(ip, account, f" user={account}")
            authenticated = account_security.finish_challenge(challenge, request.form.get("code", ""),
                                                               session_seconds)
            if authenticated is not None:
                limiter.record_success(account, ip)
                AUTH_LOG.info("auth event=totp_ok ip=%s user=%s", ip, account)
                fresh_session()
                session.permanent = True
                session["sid"] = authenticated[1]
                return redirect(url_for("web_claim") if reader_url and session.get("web_claim")
                                else url_for("index"))
            limiter.record_failure(ip, account)
            AUTH_LOG.warning("auth event=totp_failed ip=%s user=%s", ip, account)
            if controller.challenge_account(challenge) is None:
                return back_to_login()
            return totp_login_page(error=True), 401

        def factor_field(prefix):
            return (f'<div><label for="{prefix}-code">Code de l’application ou code de secours</label>'
                    f'<input id="{prefix}-code" name="code" inputmode="text" maxlength="10" '
                    'autocomplete="one-time-code" required></div>')

        def remember_codes(codes):
            session["recovery_codes_once"] = account_security.disclose(g.account, session["sid"], codes)

        def recovery_section(user, failure):
            if user["totp_secret"] is None:
                session.pop("recovery_codes_once", None)
                return ""
            sealed = session.pop("recovery_codes_once", None)
            shown = ""
            if sealed:
                codes = account_security.take_disclosure(sealed, user["id"], session["sid"])
                shown = ('<p class="notice" role="status">Conservez ces codes dans un endroit sûr. '
                         'Ils ne seront affichés qu’une fois.</p><ul class="recovery-codes">' + ''.join(
                             f'<li><code class="recovery-code">{html.escape(code)}</code></li>' for code in codes)
                         + '</ul>') if codes else (
                             '<p class="notice notice-warning" role="status">Ces codes ne sont plus affichables. '
                             'Générez une nouvelle liste si vous ne les avez pas conservés.</p>')
            remaining = account_security.remaining(user["id"])
            warning = (f'<p class="notice notice-warning" role="status">{remaining} codes de secours restants. '
                       'Générez une nouvelle liste avant de les épuiser.</p>' if remaining <= 2 else
                       f'<p class="card-note">{remaining} codes de secours disponibles.</p>')
            alert = f'<p class="notice notice-error" role="alert">{failure}</p>' if failure else ''
            return f'''<section class="pair-card form-card" aria-labelledby="recovery-title">
<div class="card-head"><h2 class="card-title" id="recovery-title">Codes de secours</h2></div>
{shown}{warning}<p class="card-note">Chaque code remplace un code de l’application une seule fois.
Une nouvelle liste invalide tous les codes précédents.</p>{alert}
<form method="post" action="/account/recovery-codes">{csrf()}
<div><label for="recovery-password">Mot de passe</label>
<input id="recovery-password" type="password" name="password" autocomplete="current-password" required></div>
{factor_field("recovery")}
<button class="button" type="submit">Générer de nouveaux codes</button></form></section>'''

        def account_page(failure: str = "", password_failure: str = "", delete_failure: str = "",
                         recovery_failure: str = "") -> str:
            user = controller.user(g.account)
            alert = f'<p class="notice notice-error" role="alert">{failure}</p>' if failure else ''
            code_field = """<div><label for="totp-code">Code de l’application</label>
<input id="totp-code" name="code" inputmode="numeric" pattern="[0-9]{6}" maxlength="6" autocomplete="one-time-code" placeholder="000000" required></div>"""
            sealed = session.get("totp_setup")
            if user["totp_secret"] is not None:
                state, pill = "Le second facteur est activé.", '<span class="pill"><i class="dot"></i> Activé</span>'
                code_field = factor_field("disable")
                body = f"""<p class="card-note">Après le mot de passe, la connexion demande le code de votre application d’authentification ou un code de secours.
Pour le désactiver, confirmez avec votre mot de passe et un code.</p>{alert}
<form method="post" action="/account/totp/disable">{csrf()}
<div><label for="account-password">Mot de passe</label>
<input id="account-password" type="password" name="password" autocomplete="current-password" required></div>
{code_field}
<button class="button button-danger" type="submit">Désactiver le second facteur</button></form>"""
            elif sealed:
                secret = controller.cipher.decrypt(sealed.encode()).decode()
                qr = segno.make_qr(totp.otpauth_uri(secret, user["email"]),
                                   error="M").png_data_uri(scale=6, border=4)
                state, pill = "Le second facteur est désactivé.", '<span class="pill pill-neutral">En cours d’activation</span>'
                body = f"""<p class="card-note">Scannez ce QR code avec votre application d’authentification,
ou saisissez la clé ci-dessous, puis entrez le code affiché pour confirmer.</p>
<img class="totp-qr" src="{qr}" alt="QR code à scanner avec l’application d’authentification">
<p class="card-note">Clé : <code class="totp-secret">{secret}</code></p>{alert}
<form method="post" action="/account/totp/enable">{csrf()}
{code_field}
<button class="button button-primary" type="submit">Activer</button></form>"""
            else:
                state, pill = "Le second facteur est désactivé.", '<span class="pill pill-off"><i class="dot"></i> Désactivé</span>'
                body = f"""<p class="card-note">Ajoutez au mot de passe un code à six chiffres, généré par une application
d’authentification sur votre téléphone. Un mot de passe volé ne suffira plus.</p>
<form method="post" action="/account/totp/start">{csrf()}
<button class="button button-primary" type="submit">Activer le second facteur</button></form>"""
            return page("Compte", f"""<div class="pair-layout account-layout"><section class="instructions">
<p class="eyebrow">Compte</p><h1>Sécurité<br>du compte.</h1><p class="intro">{state}</p>
<p class="manual-access"><a class="button" href="/">← Retour aux écrans</a></p></section>
<div class="card-stack"><section class="pair-card form-card" aria-labelledby="totp-title">
<div class="card-head"><h2 class="card-title" id="totp-title">Second facteur (TOTP)</h2>{pill}</div>
{body}</section>
{recovery_section(user, recovery_failure)}{password_section(password_failure)}{delete_section(user, delete_failure)}</div></div>""",
                        footer=nav(), show_clock=False, show_status=False)

        def delete_section(user, failure):
            if user["config_managed"]:
                return """<section class="pair-card form-card"><h2 class="card-title">Suppression du compte</h2>
<p class="card-note">Ce compte est géré par la configuration du contrôleur.
Pour le supprimer, retirez-le de cette configuration.</p></section>"""
            alert = f'<p class="notice notice-error" role="alert">{failure}</p>' if failure else ''
            factor = factor_field("delete") if user["totp_secret"] is not None else ""
            return f'''<section class="pair-card form-card" aria-labelledby="delete-title">
<h2 class="card-title" id="delete-title">Supprimer mon compte</h2>
<p class="card-note">Votre compte, vos écrans et leurs accès seront supprimés définitivement.
Les comptes des autres utilisateurs seront conservés.</p>{alert}
<form method="post" action="/account/delete" data-confirm="Supprimer définitivement votre compte et ses écrans ?">{csrf()}
<div><label for="delete-password">Mot de passe</label>
<input id="delete-password" name="password" type="password" autocomplete="current-password" required></div>
{factor}<button class="button button-danger" type="submit">Supprimer mon compte</button></form></section>'''

        def password_section(failure: str) -> str:
            if g.account == env_account:
                content = """<p class="card-note">Le mot de passe est défini par la configuration du
contrôleur : modifiez-le à cet endroit, puis redémarrez le contrôleur.</p>"""
            else:
                alert = f'<p class="notice notice-error" role="alert">{failure}</p>' if failure else ''
                done = ('<p class="notice" role="status">Mot de passe modifié.</p>'
                        if session.pop("password_changed", False) else '')
                content = f"""{done}<p class="card-note">Les autres appareils connectés seront déconnectés.</p>{alert}
<form method="post" action="/account/password">{csrf()}
<div><label for="current-password">Mot de passe actuel</label>
<input id="current-password" type="password" name="current" autocomplete="current-password" required></div>
<div><label for="new-password">Nouveau mot de passe ({MIN_EMAIL_MODE_PASSWORD} caractères minimum)</label>
<input id="new-password" type="password" name="password" autocomplete="new-password" minlength="{MIN_EMAIL_MODE_PASSWORD}" required></div>
<div><label for="new-confirmation">Confirmer le nouveau mot de passe</label>
<input id="new-confirmation" type="password" name="confirmation" autocomplete="new-password" minlength="{MIN_EMAIL_MODE_PASSWORD}" required></div>
<button class="button button-primary" type="submit">Changer le mot de passe</button></form>"""
            return f"""<section class="pair-card form-card" aria-labelledby="password-title">
<div class="card-head"><h2 class="card-title" id="password-title">Mot de passe</h2></div>
{content}</section>"""

        @app.get("/account")
        def account():
            if not logged_in():
                return redirect(url_for("login"))
            return account_page()

        @app.post("/account/totp/start")
        def totp_start():
            check_admin()
            if controller.user(g.account)["totp_secret"] is None:
                # The session cookie is only signed: the pending secret is sealed like in the database.
                session["totp_setup"] = controller.cipher.encrypt(
                    totp.generate_secret().encode()).decode()
            return redirect(url_for("account"))

        @app.post("/account/totp/enable")
        def totp_enable():
            check_admin()
            sealed = session.get("totp_setup")
            # A setup left in an old session must not replace an active secret: that takes
            # the password and a code, on the disable form.
            if not sealed or controller.user(g.account)["totp_secret"] is not None:
                return redirect(url_for("account"))
            secret = controller.cipher.decrypt(sealed.encode()).decode()
            codes = account_security.enable_totp(g.account, secret, request.form.get("code", ""),
                                                 keep_sid=session["sid"])
            if codes is None:
                return account_page("Code incorrect. Vérifiez l’heure du téléphone, puis réessayez."), 400
            remember_codes(codes)
            del session["totp_setup"]
            AUTH_LOG.info("auth event=totp_enabled ip=%s user=%s", request_ip(),
                          controller.account_key(controller.user(g.account)["email"]))
            return redirect(url_for("account"))

        @app.post("/account/totp/disable")
        def totp_disable():
            check_admin()
            user = controller.user(g.account)
            ip, account = request_ip(), controller.account_key(user["email"])
            refuse_if_blocked(ip, account, f" user={account}")
            if not account_security.disable(user["id"], request.form.get("password", ""),
                                             request.form.get("code", ""), keep_sid=session["sid"]):
                limiter.record_failure(ip, account)
                AUTH_LOG.warning("auth event=totp_failed ip=%s user=%s", ip, account)
                return account_page("Mot de passe ou code incorrect."), 401
            limiter.record_success(account, ip)
            AUTH_LOG.info("auth event=totp_disabled ip=%s user=%s", ip, account)
            return redirect(url_for("account"))

        @app.post("/account/recovery-codes")
        def regenerate_recovery_codes():
            check_admin()
            user = controller.user(g.account)
            if user["totp_secret"] is None:
                raise DisplayError("not_found", 404)
            ip, account = request_ip(), controller.account_key(user["email"])
            refuse_if_blocked(ip, account, f" user={account}")
            codes = account_security.regenerate(user["id"], request.form.get("password", ""),
                                                  request.form.get("code", ""), keep_sid=session["sid"])
            if codes is None:
                limiter.record_failure(ip, account)
                return account_page(recovery_failure="Mot de passe ou code incorrect."), 401
            remember_codes(codes)
            limiter.record_success(account, ip)
            AUTH_LOG.info("auth event=recovery_codes_regenerated ip=%s user=%s", ip, account)
            return redirect(url_for("account"))

        @app.post("/account/password")
        def password_change():
            check_admin()
            if g.account == env_account:
                # The configuration sets this one: it would put the old password back at the
                # next start.
                raise DisplayError("not_found", 404)
            user = controller.user(g.account)
            ip, account = request_ip(), controller.account_key(user["email"])
            refuse_if_blocked(ip, account, f" user={account}")
            if not check_password_hash(user["password_hash"], request.form.get("current", "")):
                limiter.record_failure(ip, account)
                AUTH_LOG.warning("auth event=password_change_failed ip=%s user=%s", ip, account)
                return account_page(password_failure="Mot de passe actuel incorrect."), 401
            problem = password_problem(request.form.get("password", ""),
                                       request.form.get("confirmation", ""))
            if problem:
                return account_page(password_failure=problem), 400
            controller.change_password(user["id"], request.form["password"])
            controller.end_other_sessions(user["id"], keep_sid=session["sid"])
            limiter.record_success(account, ip)
            AUTH_LOG.info("auth event=password_changed ip=%s user=%s", ip, account)
            session["password_changed"] = True
            return redirect(url_for("account"))

        @app.post("/account/delete")
        def delete_my_account():
            from .account_commands import AccountCommandError
            check_admin()
            user = controller.user(g.account)
            if user["config_managed"]:
                raise DisplayError("not_found", 404)
            ip, account = request_ip(), controller.account_key(user["email"])
            refuse_if_blocked(ip, account, f" user={account}")
            try:
                result = account_security.delete(g.account, request.form.get("password", ""),
                                                  request.form.get("code", ""))
            except (AccountCommandError, sqlite3.Error):
                raise DisplayError("account_delete_unavailable", 503) from None
            if result is None or not result.deleted:
                limiter.record_failure(ip, account)
                return account_page(delete_failure="Mot de passe ou code incorrect."), 401
            controller.cleanup_deleted_account(result)
            session.clear()
            session["account_deleted"] = True
            limiter.record_success(account, ip)
            if onboarding:
                controller.prepare_setup_code()
            AUTH_LOG.info("auth event=account_deleted ip=%s user=%s", ip, account)
            return redirect(url_for("login"), 303)

    def done(place: str, text: str, *, queued: bool = False, status: int = 302) -> Response:
        """Back to the dashboard, which says once what was done, next to what it was done to."""
        if queued:
            text += " Cet écran est hors ligne : la commande sera appliquée à son retour."
        session["feedback"] = (place, text)
        return redirect(url_for("index"), status)

    from .relay_dashboard import RelayDashboard
    relay_dashboard = RelayDashboard(controller, check_admin, csrf, done)
    relay_dashboard.register(app)

    @app.get("/")
    def index():
        if any(name in request.args for name in PREFILL_PARAMETERS):
            prefill = pairing_prefill()
            if prefill:
                session["pair_prefill"] = prefill
            claim = claim_prefill()
            if claim:
                session["claim_prefill"] = claim
            # The pairing code must not stay in the address bar, the history or Referer.
            return redirect(url_for("index"), 303)
        if not logged_in():
            return redirect(url_for("login"))
        done_before = session.pop("feedback", None)
        return dashboard(
            feedback=Feedback(*done_before) if done_before else None,
            prefill=(session.pop("pair_prefill", {}) if controller.lan_access(g.workspace_id) else {}),
            claim=session.pop("claim_prefill", ""))

    def dashboard(*, prefill: Mapping[str, str] = MappingProxyType({}), claim: str = "",
                  feedback: Feedback | None = None) -> str:
        # LAN pairing and detected screens exist only for the origin workspace (spec §3.10).
        lan = controller.lan_access(g.workspace_id)
        unplaced = [feedback] if feedback else []

        def feedback_at(place: str) -> str:
            return unplaced.pop().html() if unplaced and unplaced[0].place == place else ""

        def typed(place: str, key: str, default: str = "") -> str:
            """What was just refused in this form, otherwise its usual value."""
            refused = feedback is not None and feedback.error and feedback.place == place
            return html.escape(request.form.get(key, "") if refused else default, quote=True)

        def filled(key: str) -> str:
            return typed("pair", key, prefill.get(key, ""))
        rows = controller.rows(g.workspace_id)
        relay_view = relay_dashboard.view(g.workspace_id, rows, feedback_at)
        quota = entitlements.snapshot(g.workspace_id)
        quota_notice, limit_note = "", ""
        quota_caption = ""
        count = f"{len(rows)} écran{'s' if len(rows) != 1 else ''}"
        if quota.code:
            quota_notice = ('<p class="notice notice-warning" role="status">La limite d’écrans est '
                            'momentanément indisponible. Vous pouvez continuer à gérer vos '
                            'écrans actuels ; réessayez les ajouts plus tard.</p>')
        elif quota.used is not None:
            usage = (f"{quota.used} sur {quota.limit} écran{'s' if quota.limit != 1 else ''}"
                     if quota.limit is not None else
                     f"{quota.used} écran{'s' if quota.used != 1 else ''}, sans limite")
            quota_caption = (f'<p class="muted">Écrans distants : {usage}. '
                             'Les écrans du réseau local ne sont pas comptés dans cette limite.</p>')
            if quota.limit is not None and quota.used >= quota.limit:
                quota_notice = ('<p class="notice notice-warning" role="status">Vous avez atteint votre '
                                'limite d’écrans. Un nouvel écran serait refusé. Vous pouvez '
                                'encore remplacer un écran existant.</p>')
                limit_note = ('<p class="card-note"><strong>Limite d’écrans atteinte :</strong> '
                              'seul le remplacement d’un écran sera accepté.</p>')
            if quota.state == "grace":
                quota_notice = ('<p class="notice notice-warning" role="status">Votre abonnement est arrivé à '
                                'échéance. Pendant la période de grâce, votre limite actuelle '
                                'reste disponible. Contactez votre exploitant pour le renouveler.</p>'
                                + quota_notice)
            elif quota.state == "lapsed":
                quota_notice = ('<p class="notice notice-warning" role="status">Votre abonnement est terminé. '
                                'La limite par défaut s’applique aux nouveaux écrans. '
                                'Vos écrans déjà appairés continuent de fonctionner.</p>' + quota_notice)
        cards = []
        for row in rows:
            ident = quote(row["id"], safe="")
            label = html.escape(row["label"])
            url_caption, url_value = relay_view.present_url(row["url"])
            place = f"display:{row['id']}"
            url = (typed(place, "value", url_value)
                   if (request.view_args or {}).get("action") == "url" else
                   html.escape(url_value, quote=True))
            current_url = html.escape(url_caption, quote=True)
            power = row["power"]
            power_pill = ('pill-off' if power == 'off' else '')
            power_text = 'Éteint' if power == 'off' else 'Allumé'
            if row["transport"] == "web":
                observed = controller.reader_hub.observation(g.workspace_id, row["id"]) if reader_url else {}
                online = observed.get("presence") == "online"
                eyebrow, origin = "Lecteur web expérimental", "navigateur"
                refresh_state = "" if online else " disabled"
                power_pill, power_text = ("", "En ligne") if online else ("pill-off", "Hors ligne")
                render = observed.get("render_status", "unknown")
                link_state = RENDER_LABELS.get(render, RENDER_LABELS["unknown"])
                status_line = f'<p class="muted" role="status">{link_state}</p>'
                if row["restore_pending"]:
                    status_line = ('<p class="notice notice-warning" role="status">À réassocier après restauration. '
                                   f'<a href="/claim?replace={ident}">Réassocier ce lecteur</a></p>')
            elif row["transport"] == "remote":
                online = remote_hub.online(row["id"])
                eyebrow, origin, refresh_state = "Écran distant", "distant", ("" if online else " disabled")
                if not online:
                    # The stored power is only the last one requested: being offline comes first.
                    power_pill, power_text = "pill-off", "Hors ligne"
                    since = elapsed(controller.clock() - (row["last_seen"] or 0))
                    link_state = f"Hors ligne depuis {since}"
                elif row["revision"] and remote_hub.applied(g.workspace_id, row["id"]) < row["revision"]:
                    link_state = "En attente d’application"
                else:
                    link_state = "En ligne"
                status_line = f'<p class="muted" role="status">{link_state}</p>'
                if row["protocol_major"] == 2:
                    render_label = RENDER_LABELS.get(row["render_status"], RENDER_LABELS["unknown"])
                    status_line += f'<p class="muted" role="status">{render_label}</p>'
                latest_refresh = remote_hub.last_refresh(g.workspace_id, row["id"])
                if latest_refresh:
                    refresh_result = {
                        "applied": "Rafraîchissement confirmé par l’agent. Le contenu de la page reste non vérifié.",
                        "failed": "Rafraîchissement échoué.",
                        "pending": "Rafraîchissement en attente.",
                        "received": "Rafraîchissement autorisé. Résultat en attente.",
                        "expired": "Rafraîchissement expiré.",
                    }.get(latest_refresh["status"], "Résultat du rafraîchissement inconnu.")
                    status_line += f'<p class="muted" role="status">{refresh_result}</p>'
            else:
                eyebrow, origin = "Écran du réseau local", html.escape(row["agent_url"])
                if power != "off":
                    power_pill = "pill-neutral"
                refresh_state = ""
                status_line = ('<p class="muted">État relevé à la dernière commande. Le contrôleur '
                               'ne surveille pas cet écran en continu.</p>')
            capabilities = set(json.loads(row["capabilities"] or "[]")) if row["protocol_major"] == 2 else None
            navigate_form = (f'''<form method="post" action="/displays/{ident}/url" class="display-url-form">{csrf()}
<input type="url" name="value" value="{url}" aria-label="Adresse à afficher sur {label}" placeholder="https://exemple.local/" required>
<button class="button button-primary" type="submit" aria-label="Afficher la page sur {label}">Afficher la page</button></form>'''
                             if capabilities is None or "content.navigate" in capabilities else "")
            refresh_form = (f'<form method="post" action="/displays/{ident}/refresh">{csrf()}'
                            f'<button class="button" type="submit" aria-label="Rafraîchir {label}"{refresh_state}>Rafraîchir</button></form>'
                            if capabilities is None or "content.reload" in capabilities else "")
            target_power = "off" if power == "on" else "on"
            power_label = "Éteindre" if power == "on" else "Allumer"
            power_form = (f'<form method="post" action="/displays/{ident}/power">{csrf()}'
                          f'<input type="hidden" name="value" value="{"off" if power == "on" else "on"}">'
                          f'<button class="button" type="submit" aria-label="{power_label} {label}">{power_label}</button></form>'
                          if row["transport"] != "web" and (capabilities is None
                             or f"display.power.{target_power}" in capabilities) else "")
            cards.append(f"""<article class="panel display-card">
<div class="panel-head"><div><span class="eyebrow">{eyebrow}</span><h3>{label}</h3>
<div class="meta">{html.escape(row['display_id'])} · {origin}</div></div>
<span class="pill {power_pill}"><i class="dot"></i> {power_text}</span></div>{feedback_at(place)}{status_line}
<div class="display-current"><span>Page affichée</span><strong>{current_url or 'Page de confirmation'}</strong></div>
{navigate_form}
<div class="display-actions">
{refresh_form}
{power_form}
<form method="post" action="/displays/{ident}/revoke" data-confirm="Dissocier « {label} » ? Pour le piloter ensuite, il faudra l’appairer avec le code affiché dessus.">{csrf()}<button class="button button-danger" type="submit" aria-label="Dissocier {label}">Dissocier</button></form>
</div></article>""")
        displays = ("".join(cards) if cards else """<div class="empty-state">
<h3>Aucun écran appairé</h3><p class="muted">Votre premier écran apparaîtra ici après l’appairage.</p></div>""")
        paired = {(row["agent_url"], row["display_id"]) for row in rows}
        discovered = (display for display in discovery.snapshot()
                      if (display.agent_url, display.display_id) not in paired
                      ) if discovery and lan else ()
        discovered_cards = []
        for display in discovered:
            service_key = html.escape(display.key, quote=True)
            place = f"discovered:{display.key}"
            host_name = html.escape(display.host_name)
            display_id = html.escape(display.display_id)
            pairing_controls = ("""<p class="muted">Cet écran est déjà appairé à un contrôleur.
Dissociez-le de son contrôleur actuel avant de saisir un nouveau code.</p>"""
                                if display.paired else f"""<form method="post" action="/pair/discovered" class="discovered-form">{csrf()}
<input type="hidden" name="service" value="{service_key}">
<label>Code affiché sur l’écran<input name="code" aria-label="Code affiché sur l’écran {host_name} · {display_id}" inputmode="numeric" pattern="[0-9]{{6}}" maxlength="6" autocomplete="one-time-code" placeholder="000000" value="{typed(place, 'code')}" required></label>
<button class="button button-primary" type="submit" aria-label="Appairer cet écran : {host_name} · {display_id}">Appairer cet écran <span aria-hidden="true">→</span></button>
</form>""")
            discovered_cards.append(f"""<article class="panel discovered-display">
<div><span class="eyebrow">Écran détecté</span><h3>{host_name} · {display_id}</h3></div>
{feedback_at(place)}{pairing_controls}</article>""")
        discovery_section = f"""<section class="discovery-section" aria-labelledby="discovery-title">
<div class="section-head"><h2 id="discovery-title">Écrans détectés</h2><a href="/#discovery-title">Actualiser la page</a></div>
<p class="muted">Saisissez le code affiché sur l’écran à appairer.</p>
<div class="discovery-list">{''.join(discovered_cards) if discovered_cards else '<p class="muted">Aucun nouvel écran détecté pour le moment.</p>'}</div>
</section>""" if discovery and lan else ""
        prefill_notice = ('<p class="notice" role="status">Informations récupérées depuis le QR code. Vérifiez-les avant de continuer.</p>'
                          if prefill else '')
        pair_intro_title = "Dernière étape" if prefill else "Ajouter un écran"
        pair_intro_text = ("Les informations du QR code sont déjà renseignées. Vérifiez le code, puis confirmez l’appairage."
                           if prefill else "Écran non détecté ? Saisissez son adresse et le code affiché dessus.")
        pair_steps = ("""<li><div><strong>Vérifiez le code</strong>Le code à six chiffres doit être encore valable.</div></li>
<li><div><strong>Confirmez l’appairage</strong>Le contrôleur prend alors la main sur cet écran.</div></li>"""
                      if prefill else """<li><div><strong>Relevez l’adresse et le code</strong>Ils sont affichés sur l’écran à appairer.</div></li>
<li><div><strong>Saisissez-les dans le formulaire</strong>Puis confirmez l’appairage.</div></li>""")
        pairing = f"""<section id="pair" class="pair-layout pair-section" aria-labelledby="pair-title">
<div class="instructions"><p class="eyebrow">Nouvel écran</p><h2 class="section-title" id="pair-title">{pair_intro_title}</h2>
<p class="intro">{pair_intro_text}</p><ol class="steps">{pair_steps}</ol></div>
<div class="pair-card form-card"><h3 class="card-title">Adresse et code</h3>
<p class="card-note">Le code expire après cinq minutes. Un nouveau code apparaît alors sur l’écran.</p>
{feedback_at("pair")}{prefill_notice}<form method="post" action="/pair">{csrf()}
<input type=hidden name=display_id value='{filled('display_id')}'><input type=hidden name=agent_fingerprint value='{filled('agent_fingerprint')}'>
<div><label for="pair-agent-url">Adresse de l’écran</label><input id="pair-agent-url" name=agent_url value='{filled('agent_url')}' placeholder="192.0.2.11" autocomplete="off" required><small class="field-help">Affichée en bas de l’écran.</small></div>
<div><label for="pair-code">Code d’appairage</label><input id="pair-code" name=code value='{filled('code')}' inputmode="numeric" pattern="[0-9]{{6}}" maxlength="6" autocomplete="one-time-code" placeholder="000000" required><small class="field-help">Les six chiffres affichés sur l’écran.</small></div>
<button class="button button-primary" type="submit">Appairer l’écran <span aria-hidden="true">→</span></button>
</form></div></section>""" if lan else ""
        claim_notice = ('<p class="notice" role="status">Code récupéré depuis le QR code. '
                        'Vérifiez-le avant de continuer.</p>' if claim else '')
        remote_section = f"""<section id="remote" class="pair-layout pair-section" aria-labelledby="remote-title">
<div class="instructions"><p class="eyebrow">Écran hors réseau</p><h2 class="section-title" id="remote-title">Ajouter un écran distant</h2>
<p class="intro">L’écran se connecte lui-même au contrôleur : aucun port n’est à ouvrir chez vous ni chez lui.</p>
<ol class="steps"><li><div><strong>Lancez l’agent sur la machine de l’écran</strong>Avec l’adresse du contrôleur ; sans jeton, un code s’affiche sur l’écran.</div></li>
<li><div><strong>Saisissez le code affiché</strong>Vous pouvez aussi scanner le QR code de l’écran.</div></li></ol></div>
<div class="pair-card form-card"><h3 class="card-title">Code de l’écran</h3>
<p class="card-note">Le code de huit caractères est affiché sur l’écran. Il expire après dix minutes.</p>
{feedback_at("remote")}{limit_note}{claim_notice}<form method="post" action="/remote/claim">{csrf()}
<div><label for="claim-code">Code de l’écran</label><input id="claim-code" name="code" value='{typed("remote", "code", claim)}' autocomplete="off" autocapitalize="characters" spellcheck="false" maxlength="9" placeholder="ABCD EFGH" required></div>
<button class="button button-primary" type="submit">Continuer <span aria-hidden="true">→</span></button></form>
<form method="post" action="/remote/tokens">{csrf()}
<p class="card-note">Sans écran à proximité : générez un jeton à usage unique pour l’agent.</p>
<button class="button" type="submit">Générer un jeton d’enrôlement</button></form></div></section>""" if simple_websocket is not None else ""
        screen_section = f"""<section aria-label="Écrans appairés"><div class="section-head"><h2>Écrans appairés</h2>
<p class="muted">{count}</p></div>
{quota_caption}{quota_notice}
<div class="display-list">{displays}</div></section>"""
        if claim:
            content = remote_section + screen_section
        elif prefill:
            content = pairing + screen_section
        else:
            content = screen_section + discovery_section + pairing + remote_section
        content += relay_view.html
        # The card may be gone: dissociated elsewhere, or no longer detected.
        content = "".join(message.html() for message in unplaced) + content
        headline = "Appairer un écran" if prefill else "Vos écrans"
        subtitle = ("Vérifiez les informations récupérées depuis le QR code et terminez l’appairage."
                    if prefill else "Gérez l’affichage et l’alimentation de chaque écran appairé.")
        target = "#pair" if lan else "#remote" if remote_section else ""
        hero_action = ('' if prefill or not target else
                       f'<a class="button" href="{target}">+ Appairer un écran</a>')
        return page("Contrôle des écrans", f"""<div class="dashboard">
<section class="page-head"><div><p class="eyebrow">{'Appairage' if prefill else 'Tableau de bord'}</p><h1 class="page-title">{headline}</h1>
<p class="intro">{subtitle}</p></div>{hero_action}</section>{content}
<p class="controller-info">Contrôleur : {html.escape(controller.public_url)} · Empreinte TLS : {controller.fingerprint}</p></div>""",
                    footer=nav())

    def check_lan_access() -> None:
        """Before the limiter and the detected screens: a workspace off the LAN learns nothing
        of them, and its refusal is not a guess to count."""
        if not controller.lan_access(g.workspace_id):
            raise DisplayError("lan_pairing_unavailable", 403)

    def paired(row: Mapping) -> Response:
        return done(f"display:{row['id']}", f"« {row['label']} » est appairé.")

    @app.post("/pair")
    def pair():
        check_admin()
        check_lan_access()
        return paired(pair_limited(lambda: controller.pair(
            g.workspace_id, request.form.get("agent_url", ""),
            request.form.get("agent_fingerprint", ""), request.form.get("display_id", ""),
            request.form.get("code", ""), request.form.get("label", ""))))

    @app.post("/pair/discovered")
    def pair_discovered():
        check_admin()
        check_lan_access()
        if not discovery:
            raise DisplayError("discovery_unavailable", 503)
        display = discovery.get(request.form.get("service", ""))
        if not display:
            raise DisplayError("discovered_display_expired", 409)
        if display.paired:
            raise DisplayError("already_paired", 409)
        return paired(pair_limited(lambda: controller.pair(
            g.workspace_id, display.agent_url, display.fingerprint, display.display_id,
            request.form.get("code", ""), f"{display.host_name} · {display.display_id}")))

    @app.post("/remote/tokens")
    def remote_token():
        check_admin()
        token = remote_hub.create_enrolment_token(g.workspace_id)
        lan_notice = "" if public_url else """<p class="card-note">DISPLAY_PUBLIC_URL n’est pas défini sur
le contrôleur : l’adresse affichée ci-dessus est son adresse sur le réseau local. Remplacez-la par
l’adresse publique du proxy ou du tunnel que l’agent distant peut joindre.</p>
"""
        card = f"""<h2 class="card-title">Jeton d’enrôlement</h2>
<p class="card-note">Ajoutez ces deux lignes à la configuration de l’agent, puis démarrez-le.
Le jeton n’est affiché qu’une fois, ne sert qu’une fois et expire dans quinze minutes.</p>
<pre class="token-block" style="white-space:pre-wrap;overflow-wrap:anywhere">DISPLAY_REMOTE_URL={html.escape(remote_hub.public_url)}
DISPLAY_ENROLMENT_TOKEN={html.escape(token)}</pre>
{lan_notice}<p class="state-note"><a class="button" href="/">Retour au tableau de bord</a></p>"""
        return access_page("Jeton d’enrôlement", "Écran distant", "Ajoutez<br>un écran distant.",
                           "L’agent s’enrôle seul dès qu’il démarre avec ce jeton.", card,
                           show_clock=False, show_status=False)

    @app.post("/remote/claim")
    def remote_claim():
        check_admin()

        def look_up():
            pending = remote_hub.claimable(g.workspace_id, request.form.get("code", ""))
            if pending is None:
                raise DisplayError("invalid_enrolment_code", 403)
            return pending

        pending = pair_limited(look_up)
        age = elapsed(controller.clock() - pending.created)
        facts = (f"Ordinateur : {html.escape(pending.hostname or 'inconnu')} · "
                 f"sortie : {html.escape(pending.output)} · "
                 f"adresse vue par le contrôleur : {html.escape(pending.ip)} · "
                 f"demande faite il y a {age}.")
        fields = f'<input type="hidden" name="code" value="{html.escape(pending.code, quote=True)}">'
        return access_page("Confirmer l’écran", "Nouvel écran distant", "Est-ce bien<br>votre écran ?",
                           "Vérifiez que ces informations correspondent à l’écran devant vous.",
                           form_card("Confirmer l’écran", facts, "/remote/claim/confirm", fields,
                                     "Ajouter cet écran"),
                           show_clock=False, show_status=False)

    @app.post("/remote/claim/confirm")
    def remote_claim_confirm():
        check_admin()
        return paired(pair_limited(
            lambda: remote_hub.claim(g.workspace_id, request.form.get("code", ""))))

    if reader_url:
        @app.get("/claim")
        def web_claim():
            return reader_page(session.pop("web_claim", {}))

        def reader_page(pending: Mapping[str, str], failure: str = "") -> str:
            code = html.escape(pending.get("code", ""), quote=True)
            replacement = pending.get("replace_surface_id", request.args.get("replace", ""))
            options = ""
            selected_name = ""
            if logged_in():
                restored = [row for row in controller.rows(g.workspace_id)
                            if row["transport"] == "web" and row["restore_pending"]]
                if replacement and replacement not in {row["id"] for row in restored}:
                    if not failure:
                        raise DisplayError("unknown_display", 404)
                    replacement = ""
                for row in restored:
                    selected = ' selected' if row["id"] == replacement else ''
                    options += (f'<option value="{html.escape(row["id"], quote=True)}"{selected}>'
                                f'{html.escape(row["label"])}</option>')
                    if selected:
                        selected_name = row["label"]
            name = html.escape(pending.get("name") or selected_name, quote=True)
            fields = (f'<div><label for="reader-code">Code de l’écran</label>'
                      f'<input id="reader-code" name="code" value="{code}" maxlength="10" '
                      'autocomplete="off" autocapitalize="characters" required></div>'
                      f'<div><label for="reader-name">Nom de l’écran</label>'
                      f'<input id="reader-name" name="name" value="{name}" maxlength="100" required></div>')
            if options:
                fields += ('<div><label for="reader-replace">Association</label>'
                           '<select id="reader-replace" name="replace_surface_id">'
                           '<option value="">Ajouter un nouvel écran</option>' + options + '</select>'
                           '<p class="card-note">Réassocier conserve la page et la place du lecteur restauré.</p></div>')
            elif replacement:
                fields += (f'<input type="hidden" name="replace_surface_id" '
                           f'value="{html.escape(replacement, quote=True)}">')
            script = ('var code=/^#([23456789ABCDEFGHJKMNPQRSTUVWXYZ]{8})$/i.exec(location.hash);'
                      'if(code){document.getElementById("reader-code").value=code[1];'
                      'history.replaceState(null,"",location.pathname);}'
                      'var replace=document.getElementById("reader-replace");'
                      'if(replace){var name=document.getElementById("reader-name");'
                      'var adjust=function(){name.required=!replace.value;};'
                      'replace.addEventListener("change",adjust);adjust();}')
            return access_page("Ajouter un lecteur", "Lecteur web expérimental", "Ajoutons<br>votre écran.",
                               "Saisissez le code affiché sur votre écran, puis vérifiez ses informations.",
                               form_card("Votre écran", "Une connexion à votre compte est nécessaire.",
                                         "/reader/claim", fields, "Continuer",
                                         failure=html.escape(failure)),
                               script=script, show_clock=False, show_status=False)

        @app.post("/reader/claim")
        def web_claim_preview():
            if not csrf_valid():
                raise DisplayError("invalid_csrf", 403)
            code, name = request.form.get("code", ""), request.form.get("name", "")
            replacement = request.form.get("replace_surface_id", "")
            if not logged_in():
                # Only the non-secret pairing code crosses the login, never a
                # tenant id. No reservation or quota is consumed by this step.
                session["web_claim"] = {"code": code[:32], "name": name[:100],
                                        "replace_surface_id": replacement[:100]}
                return redirect(url_for("login"), 303)

            def lookup():
                facts = controller.reader_service.claimable(code)
                if facts is None:
                    raise DisplayError("invalid_enrolment_code", 403)
                return facts

            facts = pair_limited(lookup)
            note = (f'Navigateur : {html.escape(facts["browser_family"])} · '
                    f'adresse vue par le contrôleur : {html.escape(facts["ip"])} · '
                    f'demande faite il y a {elapsed(facts["age"])}.')
            fields = (f'<input type="hidden" name="code" value="{html.escape(code, quote=True)}">'
                      f'<input type="hidden" name="name" value="{html.escape(name, quote=True)}">'
                      f'<input type="hidden" name="replace_surface_id" value="{html.escape(replacement, quote=True)}">')
            if replacement:
                old = controller.row(g.workspace_id, replacement)
                if old["transport"] != "web" or not old["restore_pending"]:
                    raise DisplayError("unknown_display", 404)
                note += (f' Vous allez réassocier {html.escape(old["label"])} et conserver sa page '
                         'sans ajouter de place à votre quota.')
            return access_page("Confirmer l’écran", "Lecteur web expérimental", "Est-ce bien<br>votre écran ?",
                               "Vérifiez que ces informations correspondent à l’écran devant vous.",
                               form_card("Confirmer l’écran", note, "/reader/claim/confirm", fields,
                                         "Ajouter cet écran"), show_clock=False, show_status=False)

        @app.post("/reader/claim/confirm")
        def web_claim_confirm():
            check_admin()
            return paired(pair_limited(lambda: controller.reader_service.claim(
                g.workspace_id, request.form.get("code", ""), request.form.get("name", ""),
                replace_surface_id=request.form.get("replace_surface_id", ""))))

    @app.post("/displays/<ident>/<action>")
    def display_action(ident, action):
        check_admin()
        row = controller.row(g.workspace_id, ident)
        name = f"« {row['label']} »"
        if action == "revoke":
            controller.revoke(g.workspace_id, ident)
            return done("", f"{name} est dissocié.")
        value = request.form.get("value", "")
        controller.command(g.workspace_id, ident, action, value)
        text = {"url": f"Page envoyée à {name}.",
                "refresh": f"Rafraîchissement demandé pour {name}.",
                "power": f"{'Extinction demandée' if value == 'off' else 'Allumage demandé'} pour {name}.",
                }.get(action, f"Commande envoyée à {name}.")
        offline = (row["transport"] == "remote" and not remote_hub.online(ident)
                   or row["transport"] == "web" and controller.reader_hub.observation(
                       g.workspace_id, ident)["presence"] != "online")
        return done(f"display:{ident}", text, queued=offline)

    if simple_websocket is not None:
        from simple_websocket.errors import SimpleWebsocketError
        from wsproto.utilities import RemoteProtocolError

        from . import remote_socket
        from .remote_socket import serve_socket

        class UpgradedResponse(Response):
            """The socket was upgraded: Werkzeug must not write an HTTP response on it. An empty
            iterable would still make it write headers; it silently ignores a dropped connection."""

            def __call__(self, *args, **kwargs):
                raise ConnectionError("websocket closed")

        @app.route(WS_PATH, websocket=True)
        def agent_socket():
            ip = request_ip()
            refuse_if_blocked(ip)
            # Before the library starts its reader thread, so that thread's reads are bounded too.
            sock = request.environ.get("werkzeug.socket")
            if sock is not None:
                sock.settimeout(remote_socket.SOCKET_TIMEOUT_SECONDS)
            try:
                ws = simple_websocket.Server(request.environ, max_message_size=MAX_FRAME_BYTES)
            except (RemoteProtocolError, SimpleWebsocketError):
                return Response(status=400)
            serve_socket(remote_hub, ws, ip, lambda: limiter.record_failure(ip))
            return UpgradedResponse()

    reader_http = None
    if reader_url:
        reader_http = ReaderHTTP(app, controller, reader_url, public_url,
                                 entitlements=entitlements, local_addresses=local_addresses,
                                 request_ip=request_ip, max_days=reader_max_days)
    if simple_websocket is not None:
        from . import docker_socket, reader_socket

        @app.route("/v2/readers/ws", websocket=True)
        def reader_socket_route():
            # Presence, not truthiness: an empty or null Origin is still a web
            # upgrade. Cookies never select or authenticate the Docker profile.
            web = "Origin" in request.headers
            if web:
                if (reader_http is None or not getattr(g, "reader_host", False)
                        or request.headers.get("Origin") != reader_url):
                    raise DisplayError("origin_refused", 403)
                cookie = request.cookies.get("__Host-reader", "")
                identity = reader_http.service.authenticate(cookie)
            else:
                ip = request_ip()
                refuse_if_blocked(ip)
                if reader_http is None:
                    try:
                        host = urlsplit("//" + request.host).hostname
                        host = host.rstrip(".").lower() if host else None
                    except ValueError:
                        host = None
                    known = {name.encode("idna").decode("ascii").rstrip(".").lower() for name in (
                        urlsplit(public_url).hostname, urlsplit(controller.public_url).hostname,
                        *local_addresses) if name}
                    if host not in known:
                        return Response(status=404)
            sock = request.environ.get("werkzeug.socket")
            if sock is not None:
                sock.settimeout(reader_socket.SOCKET_TIMEOUT_SECONDS if web
                                else docker_socket.SOCKET_TIMEOUT_SECONDS)
                if not web:
                    request.environ["werkzeug.socket"] = docker_socket.WriteSocket(
                        sock, timeout=docker_socket.WRITE_TIMEOUT_SECONDS)
            try:
                ws = simple_websocket.Server(request.environ, max_message_size=READER_MAX_FRAME_BYTES)
            except (RemoteProtocolError, SimpleWebsocketError):
                return Response(status=400)
            if web:
                reader_socket.serve_socket(reader_http.hub, ws, identity, cookie)
            else:
                docker_socket.serve_socket(remote_hub, ws, ip, lambda: limiter.record_failure(ip))
            return UpgradedResponse()

    return app


def create_server_metrics_app(controller: Controller) -> Flask:
    app = Flask("display-control-server-metrics")

    @app.get("/metrics")
    def metrics():
        lines = ["# TYPE display_controller_up gauge", "display_controller_up 1",
                 "# TYPE display_controller_displays gauge",
                 f"display_controller_displays {controller.display_count()}"]
        return Response("\n".join(lines) + "\n", mimetype="text/plain")

    return app
