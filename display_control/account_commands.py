"""Commandes locales de compte sur une base existante, sans initialisation d'instance."""

from __future__ import annotations

import sqlite3
import time
import uuid
from contextlib import closing
from dataclasses import dataclass
from pathlib import Path

from werkzeug.security import generate_password_hash

from . import schema

DATABASE_ERROR = "La base du contrôleur est absente, inaccessible ou incompatible avec cette version."
PASSWORD_ERROR = "Le mot de passe n'a pas pu être réinitialisé."
READER_REVOCATION_SECONDS = 30 * 86400


class AccountCommandError(ValueError):
    """Message opérateur statique, sans chemin, adresse, mot de passe ni détail SQLite."""


@dataclass(frozen=True)
class DeletionResult:
    deleted: bool
    workspace_id: str | None = None
    displays: tuple[dict[str, object], ...] = ()
    replacement_origin_id: str | None = None


def reset_password(directory: Path, email: str, password: str) -> bool:
    """Replace one local password and invalidate its login credentials atomically.

    Unknown accounts return False. Configuration-managed accounts must instead be
    changed at their source. The account's TOTP and backup codes are preserved.
    """
    from .server import DATABASE_NAME, normalize_email, password_problem, valid_email

    if not isinstance(email, str):
        raise AccountCommandError("Adresse e-mail invalide.")
    email = normalize_email(email)
    if not valid_email(email):
        raise AccountCommandError("Adresse e-mail invalide.")
    if not isinstance(password, str):
        raise AccountCommandError("Le mot de passe doit comporter au moins 12 caractères.")
    problem = password_problem(password, password)
    if problem:
        raise AccountCommandError(problem)
    try:
        # Password derivation must not hold the controller's SQLite writer lock.
        hashed = generate_password_hash(password)
    except Exception:
        raise AccountCommandError(PASSWORD_ERROR) from None
    try:
        uri = (Path(directory) / DATABASE_NAME).absolute().as_uri() + "?mode=rw"
        with closing(sqlite3.connect(uri, uri=True, timeout=10, isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            try:
                if db.execute("PRAGMA user_version").fetchone()[0] != schema.LATEST:
                    raise AccountCommandError(DATABASE_ERROR)
                row = db.execute("SELECT id, config_managed FROM users WHERE email = ?",
                                 (email,)).fetchone()
                if row is None:
                    db.rollback()
                    return False
                if row[1]:
                    raise AccountCommandError("Ce compte est géré par la configuration ; "
                                              "modifiez le mot de passe dans sa configuration.")
                account = row[0]
                db.execute("UPDATE users SET password_hash = ? WHERE id = ?", (hashed, account))
                db.execute("DELETE FROM auth_sessions WHERE account = ?", (account,))
                db.execute("DELETE FROM auth_challenges WHERE account = ?", (account,))
                db.execute("DELETE FROM email_tokens WHERE user_id = ? AND purpose = ?",
                           (account, "recovery"))
                db.execute("COMMIT")
            except BaseException:
                db.rollback()
                raise
    except AccountCommandError:
        raise
    except (OSError, sqlite3.Error, ValueError):
        raise AccountCommandError(DATABASE_ERROR) from None
    return True


def delete_account_rows(db: sqlite3.Connection, user_id: str, *, now: int) -> DeletionResult:
    """Delete a resolved account and workspace without committing or performing I/O.

    The caller owns the transaction and may close the returned display links only
    after its commit. A savepoint also restores this operation if a caller catches
    an error. Anonymous reader requests have no owner and are left unchanged.
    """
    if not db.in_transaction:
        raise AccountCommandError("La suppression exige une transaction déjà ouverte.")
    if (not isinstance(user_id, str) or not user_id or type(now) is not int
            or not 0 <= now <= 2 ** 63 - 1 - READER_REVOCATION_SECONDS):
        raise AccountCommandError("Identifiant ou date de suppression invalide.")
    try:
        if db.execute("PRAGMA user_version").fetchone()[0] != schema.LATEST:
            raise AccountCommandError(DATABASE_ERROR)
        user = db.execute("SELECT email, workspace_id, config_managed FROM users WHERE id = ?",
                          (user_id,)).fetchone()
        if user is None:
            return DeletionResult(False)
        email, workspace_id, managed = user
        if managed:
            raise AccountCommandError("Ce compte est géré par la configuration ; "
                                      "retirez-le de sa configuration.")
        workspace = db.execute("SELECT lan_access FROM workspaces WHERE id = ?",
                               (workspace_id,)).fetchone()
        if workspace is None:
            raise AccountCommandError(DATABASE_ERROR)
        cursor = db.execute("SELECT * FROM displays WHERE workspace_id = ? ORDER BY id", (workspace_id,))
        columns = tuple(column[0] for column in cursor.description)
        displays = tuple(dict(zip(columns, row)) for row in cursor.fetchall())
        db.execute("SAVEPOINT account_delete")
        try:
            db.execute("DELETE FROM reader_revocations WHERE workspace_id = ? AND expires_at <= ?",
                       (workspace_id, now))
            secrets = db.execute("SELECT id_hash, surface_id FROM reader_session_secrets "
                                 "WHERE workspace_id = ?", (workspace_id,)).fetchall()
            for secret_hash, surface_id in secrets:
                db.execute("INSERT OR IGNORE INTO reader_revocations "
                           "(id_hash,surface_id,workspace_id,revoked_at,expires_at) VALUES (?,?,?,?,?)",
                           (secret_hash, surface_id, workspace_id, now, now + READER_REVOCATION_SECONDS))
                # Never replace a same-hash row owned by another workspace.
                db.execute("UPDATE reader_revocations SET revoked_at = ?, expires_at = ? "
                           "WHERE id_hash = ? AND surface_id = ? AND workspace_id = ?",
                           (now, now + READER_REVOCATION_SECONDS, secret_hash, surface_id, workspace_id))
            db.execute("DELETE FROM reader_pairings WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM reader_tickets WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM reader_session_secrets WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM reader_sessions WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM commands WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM enrolment_tokens WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM workspace_plans WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM relay_assignments WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM relay_resources WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM displays WHERE workspace_id = ?", (workspace_id,))
            db.execute("DELETE FROM auth_sessions WHERE account = ?", (user_id,))
            db.execute("DELETE FROM auth_challenges WHERE account = ?", (user_id,))
            db.execute("DELETE FROM recovery_codes WHERE user_id = ?", (user_id,))
            db.execute("DELETE FROM email_tokens WHERE user_id = ? OR email = ?", (user_id, email))
            db.execute("DELETE FROM users WHERE id = ? AND workspace_id = ?", (user_id, workspace_id))
            db.execute("DELETE FROM workspaces WHERE id = ?", (workspace_id,))
            replacement_origin_id = str(uuid.uuid4()) if workspace[0] else None
            if replacement_origin_id is not None:
                db.execute("INSERT INTO workspaces (id, created_at, lan_access) VALUES (?, ?, 1)",
                           (replacement_origin_id, now))
        except BaseException:
            db.execute("ROLLBACK TO SAVEPOINT account_delete")
            db.execute("RELEASE SAVEPOINT account_delete")
            raise
        db.execute("RELEASE SAVEPOINT account_delete")
        return DeletionResult(True, workspace_id, displays, replacement_origin_id)
    except AccountCommandError:
        raise
    except sqlite3.Error:
        raise AccountCommandError(DATABASE_ERROR) from None


def delete_account(directory: Path, email: str) -> bool:
    """Offline deletion: existing current database only; cannot close another process's links."""
    from .server import DATABASE_NAME, normalize_email, valid_email

    if not isinstance(email, str) or not valid_email(normalize_email(email)):
        raise AccountCommandError("Adresse e-mail invalide.")
    email = normalize_email(email)
    try:
        uri = (Path(directory) / DATABASE_NAME).absolute().as_uri() + "?mode=rw"
        with closing(sqlite3.connect(uri, uri=True, timeout=10, isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            try:
                if db.execute("PRAGMA user_version").fetchone()[0] != schema.LATEST:
                    raise AccountCommandError(DATABASE_ERROR)
                user = db.execute("SELECT id FROM users WHERE email = ?", (email,)).fetchone()
                if user is None:
                    db.rollback()
                    return False
                result = delete_account_rows(db, user[0], now=int(time.time()))
                db.execute("COMMIT")
                return result.deleted
            except BaseException:
                db.rollback()
                raise
    except AccountCommandError:
        raise
    except (OSError, sqlite3.Error, ValueError):
        raise AccountCommandError(DATABASE_ERROR) from None
