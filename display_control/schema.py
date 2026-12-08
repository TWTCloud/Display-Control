"""Numbered SQLite migrations.

`PRAGMA user_version` is the schema version, independent of the protocol version. Steps run in
order, each in its own transaction. Before the first step applied to an existing database, an
online copy is written next to it and checked; the migration is refused if either fails. A
database newer than this release is refused untouched: the way back is restoring a copy."""

from __future__ import annotations

import logging
import os
import sqlite3
import time
import uuid
from collections.abc import Callable, Sequence
from pathlib import Path

from .reader_schema import migrate_readers
from .entitlement_schema import migrate_plan_period
from .restore_schema import migrate_restore_state
from .relay_schema import migrate_relay

LOG = logging.getLogger(__name__)


class SchemaError(RuntimeError):
    pass


def _base(db: sqlite3.Connection, now: int) -> None:
    """Lots 1 and 2 as released: their databases are at version 0 and may lack the lot 2 part."""
    db.execute("""CREATE TABLE IF NOT EXISTS displays (
        id TEXT PRIMARY KEY, agent_url TEXT NOT NULL, agent_fingerprint TEXT NOT NULL,
        display_id TEXT NOT NULL, label TEXT NOT NULL, ticket TEXT NOT NULL UNIQUE,
        token BLOB, state TEXT NOT NULL, url TEXT NOT NULL DEFAULT '',
        power TEXT NOT NULL DEFAULT 'on', revision INTEGER NOT NULL DEFAULT 0,
        last_error TEXT NOT NULL DEFAULT '', success_views INTEGER NOT NULL DEFAULT 0)""")
    db.execute("""CREATE TABLE IF NOT EXISTS users (
        id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL,
        totp_secret BLOB, totp_last_step INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL)""")
    db.execute("""CREATE TABLE IF NOT EXISTS auth_sessions (
        id_hash TEXT PRIMARY KEY, account TEXT NOT NULL,
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL)""")
    db.execute("""CREATE TABLE IF NOT EXISTS auth_challenges (
        id_hash TEXT PRIMARY KEY, account TEXT NOT NULL, expires_at INTEGER NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0)""")
    columns = {row[1] for row in db.execute("PRAGMA table_info(displays)")}
    # LAN rows keep working untouched: transport defaults to 'lan'.
    for name, definition in (("transport", "TEXT NOT NULL DEFAULT 'lan'"),
                             ("screen_token_hash", "TEXT"),
                             ("agent_id", "TEXT"),
                             ("last_seen", "INTEGER")):
        if name not in columns:
            db.execute(f"ALTER TABLE displays ADD COLUMN {name} {definition}")
    db.execute("""CREATE TABLE IF NOT EXISTS enrolment_tokens (
        id_hash TEXT PRIMARY KEY, expires_at INTEGER NOT NULL, used_at INTEGER)""")


WORKSPACE_TABLES = ("displays", "enrolment_tokens", "users")


def _workspaces(db: sqlite3.Connection, now: int) -> None:
    """Lot 5a: every screen, enrolment token and account belongs to a workspace. What existed
    goes to a single origin workspace, the only one allowed on the LAN (spec lot 5 §3.13)."""
    db.execute("""CREATE TABLE workspaces (
        id TEXT PRIMARY KEY, created_at INTEGER NOT NULL,
        lan_access INTEGER NOT NULL DEFAULT 0)""")
    origin = str(uuid.uuid4())
    db.execute("INSERT INTO workspaces (id, created_at, lan_access) VALUES (?, ?, 1)",
               (origin, now))
    for name in WORKSPACE_TABLES:
        db.execute(f"ALTER TABLE {name} ADD COLUMN workspace_id TEXT REFERENCES workspaces(id)")
        db.execute(f"UPDATE {name} SET workspace_id = ?", (origin,))
        # Foreign keys are not enforced on these connections: the triggers are what keeps a
        # future row out of every workspace (invisible) or moving to another one.
        db.execute(f"""CREATE TRIGGER {name}_workspace_insert BEFORE INSERT ON {name}
            WHEN NEW.workspace_id IS NULL
            BEGIN SELECT RAISE(ABORT, 'workspace_id is required'); END""")
        db.execute(f"""CREATE TRIGGER {name}_workspace_update
            BEFORE UPDATE OF workspace_id ON {name}
            WHEN NEW.workspace_id IS NOT OLD.workspace_id
            BEGIN SELECT RAISE(ABORT, 'workspace_id never changes'); END""")
    db.execute("ALTER TABLE users ADD COLUMN config_managed INTEGER NOT NULL DEFAULT 0")
    # Before this release sync_admin rewrote or deleted every account: the existing one keeps
    # that status, so an address removed from the configuration still stops working.
    db.execute("UPDATE users SET config_managed = 1")
    db.execute("CREATE INDEX displays_workspace ON displays (workspace_id)")
    db.execute("CREATE UNIQUE INDEX users_workspace ON users (workspace_id)")


Step = Callable[[sqlite3.Connection, int], None]


def _workspace_plans(db: sqlite3.Connection, now: int) -> None:
    """Generic screen limits only: prices, subscriptions and billing belong elsewhere."""
    db.execute("""CREATE TABLE workspace_plans (
        workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id),
        max_screens INTEGER CHECK (max_screens IS NULL OR
            (typeof(max_screens) = 'integer' AND max_screens >= 0)),
        source TEXT NOT NULL DEFAULT '' CHECK (length(source) <= 64),
        updated_at INTEGER NOT NULL)""")


def _account_email(db: sqlite3.Connection, now: int) -> None:
    db.execute("""CREATE TABLE email_tokens (
        id_hash TEXT PRIMARY KEY, purpose TEXT NOT NULL CHECK(purpose IN ('signup', 'recovery')),
        email TEXT NOT NULL, password_hash TEXT, user_id TEXT,
        expires_at INTEGER NOT NULL, used_at INTEGER)""")
    db.execute("CREATE INDEX email_tokens_email ON email_tokens(email, purpose)")
    db.execute("""CREATE TABLE recovery_codes (
        user_id TEXT NOT NULL REFERENCES users(id), code_hmac TEXT NOT NULL,
        used_at INTEGER, PRIMARY KEY(user_id, code_hmac))""")


STEPS: tuple[Step, ...] = (_base, _workspaces, _workspace_plans, _account_email,
                         migrate_readers, migrate_plan_period, migrate_restore_state,
                         migrate_relay)
LATEST = len(STEPS)


def _version(db: sqlite3.Connection) -> int:
    return db.execute("PRAGMA user_version").fetchone()[0]


def _schema(db: sqlite3.Connection) -> list[tuple]:
    return db.execute("SELECT type, name, sql FROM sqlite_master ORDER BY type, name").fetchall()


def _copy_problem(source: sqlite3.Connection, copy: sqlite3.Connection, version: int) -> str:
    if copy.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
        return "integrity_check failed"
    if _version(copy) != version:
        return "schema version differs"
    if _schema(copy) != _schema(source):
        return "schema differs"
    return ""


def _back_up(db: sqlite3.Connection, path: Path, version: int,
             clock: Callable[[], float]) -> Path:
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime(clock()))
    target = path.with_name(f"{path.name}.v{version}-{stamp}.bak")
    try:
        # Created private and exclusive: the copy holds the same hashes and sealed secrets.
        os.close(os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
    except OSError as error:
        raise SchemaError(f"cannot write the copy taken before migrating: {error}") from error
    try:
        copy = sqlite3.connect(target)
        try:
            db.backup(copy)
            problem = _copy_problem(db, copy, version)
        finally:
            copy.close()
    except (OSError, sqlite3.Error) as error:
        target.unlink(missing_ok=True)
        raise SchemaError(f"cannot write the copy taken before migrating: {error}") from error
    if problem:
        target.unlink(missing_ok=True)
        raise SchemaError(f"the copy taken before migrating is not usable: {problem}")
    return target


def migrate(path: Path, *, steps: Sequence[Step] = STEPS,
            clock: Callable[[], float] = time.time) -> Path | None:
    """Brings the database to the last version; returns the copy taken first, if any."""
    db = sqlite3.connect(path, timeout=10, isolation_level=None)
    try:
        current = _version(db)
        if current > len(steps):
            raise SchemaError(f"the database schema (version {current}) is newer than this "
                              f"release (version {len(steps)}): run a newer release or "
                              f"restore the copy taken before its migration")
        if current == len(steps):
            return None
        existing = db.execute("SELECT COUNT(*) FROM sqlite_master").fetchone()[0] > 0
        copy = _back_up(db, path, current, clock) if existing else None
        for number in range(current + 1, len(steps) + 1):
            db.execute("BEGIN IMMEDIATE")
            try:
                if _version(db) != number - 1:
                    raise SchemaError("another process migrated the database at the same time")
                steps[number - 1](db, int(clock()))
                db.execute(f"PRAGMA user_version = {number}")
                db.execute("COMMIT")
            except BaseException:
                db.execute("ROLLBACK")
                raise
        LOG.info("schema event=migrated from=%d to=%d copy=%s", current, len(steps),
                 copy.name if copy else "none")
        return copy
    finally:
        db.close()
