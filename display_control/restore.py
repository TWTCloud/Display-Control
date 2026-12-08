"""Invalidate credentials after an offline restore without initializing an instance.

The operator stops the controller, restores the database, runs this operation,
then reviews the restored screen configuration before reopening the service.
This does not restore files or infer changes made after the supplied backup.
"""

from __future__ import annotations

import secrets
import sqlite3
import time
from collections.abc import Callable
from contextlib import closing
from pathlib import Path

from . import schema
from .reader_protocol import MAX_SAFE_INTEGER
from .server import DATABASE_NAME


class RestoreError(ValueError):
    """Static operator-facing error: never expose SQLite details or private paths."""


def restore_invalidate(directory: Path, *, clock: Callable[[], float] = time.time) -> dict:
    """Invalidate an existing latest-schema database; return JSON-safe counts only.

    BEGIN IMMEDIATE excludes other writers while a second read-only connection
    makes the existing runner's verified backup. Backing up the write connection
    itself while its transaction is open would block SQLite's backup operation.
    No directory, certificate, key or database is created by this command.
    """
    path = Path(directory).absolute() / DATABASE_NAME
    db = None
    try:
        db = sqlite3.connect(path.as_uri() + "?mode=rw", uri=True, timeout=10,
                             isolation_level=None)
        db.execute("BEGIN IMMEDIATE")
        version = db.execute("PRAGMA user_version").fetchone()[0]
        if version != schema.LATEST:
            raise RestoreError("La version de la base ne correspond pas à cette version du contrôleur.")
        if db.execute("SELECT 1 FROM displays WHERE typeof(generation)<>'integer' "
                      "OR generation<1 OR generation>=? LIMIT 1", (MAX_SAFE_INTEGER,)).fetchone():
            raise RestoreError("Une génération ne peut pas être incrémentée sans dépasser la limite du protocole.")
        if db.execute("SELECT 1 FROM relay_resources WHERE typeof(generation)<>'integer' "
                      "OR generation<1 OR generation>=? LIMIT 1", (MAX_SAFE_INTEGER,)).fetchone():
            raise RestoreError("Une génération relais ne peut pas être incrémentée.")
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=10,
                                     isolation_level=None)) as source:
            backup = schema._back_up(source, path, version, clock)
        invalidated = {
            "auth_sessions": db.execute("DELETE FROM auth_sessions").rowcount,
            "auth_challenges": db.execute("DELETE FROM auth_challenges").rowcount,
            "reader_sessions": db.execute("DELETE FROM reader_sessions").rowcount,
            "reader_session_secrets": db.execute("DELETE FROM reader_session_secrets").rowcount,
            "reader_tickets": db.execute("DELETE FROM reader_tickets").rowcount,
            "reader_pairings": db.execute("DELETE FROM reader_pairings").rowcount,
            "reader_pairing_requests": db.execute("DELETE FROM reader_pairing_requests").rowcount,
            "email_tokens": db.execute("DELETE FROM email_tokens").rowcount,
            "enrolment_tokens": db.execute("DELETE FROM enrolment_tokens").rowcount,
            "recovery_codes": db.execute("DELETE FROM recovery_codes").rowcount,
        }
        now = int(clock())
        expired = db.execute("UPDATE commands SET status='expired',result_at=? "
                             "WHERE status='pending'", (now,)).rowcount
        unknown = db.execute("UPDATE commands SET status='unknown',result_at=? "
                             "WHERE status='received'", (now,)).rowcount
        surfaces = db.execute("UPDATE displays SET generation=generation+1,restore_pending=CASE "
                              "WHEN transport='web' OR (transport='remote' AND protocol_major=2) "
                              "THEN 1 ELSE 0 END").rowcount
        resources = db.execute("UPDATE relay_resources SET enabled=0,generation=generation+1,updated_at=?",
                               (now,)).rowcount
        assignments = list(db.execute("SELECT workspace_id,screen_id,resource_key FROM relay_assignments"))
        for workspace_id, screen_id, resource_key in assignments:
            db.execute("UPDATE relay_assignments SET nonce=? "
                       "WHERE workspace_id=? AND screen_id=? AND resource_key=?",
                       (secrets.token_bytes(32), workspace_id, screen_id, resource_key))
        db.execute("COMMIT")
        return {"schema_version": version, "backup": backup.name, "invalidated": invalidated,
                "commands": {"expired": expired, "unknown": unknown}, "surfaces": surfaces,
                "relay": {"resources": resources, "assignments": len(assignments)}}
    except RestoreError:
        if db is not None:
            db.rollback()
        raise
    except schema.SchemaError:
        if db is not None:
            db.rollback()
        raise RestoreError("La sauvegarde vérifiée a échoué ; la restauration n’a pas été invalidée.") from None
    except (OSError, sqlite3.Error):
        if db is not None:
            db.rollback()
        raise RestoreError("La base est absente, inaccessible ou incompatible ; aucune invalidation n’a été appliquée.") from None
    finally:
        if db is not None:
            db.close()
