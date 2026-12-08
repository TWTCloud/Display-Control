#!/usr/bin/env python3
"""Auditer l'appartenance à un workspace dans une copie SQLite, sans la modifier.

Usage : python3 scripts/check-workspace-integrity.py COPIE.sqlite3
Codes : 0 = aucune anomalie d'appartenance, 1 = anomalies, 2 = audit impossible.
Diagnostic indépendant : aucune migration, réparation ni intégration au démarrage.
La copie doit être figée, autonome, au format classique, sans WAL/SHM/journal.
La préparer hors outil avec sqlite3.Connection.backup vers une destination dédiée,
puis journal_mode=DELETE sur cette destination seulement. Après fermeture, vérifier
le format classique et établir une copie finale autonome sans aucune annexe.
"""

from __future__ import annotations

import json
import sqlite3
import sys
from contextlib import closing
from pathlib import Path

SCHEMA_VERSIONS = (2, 3, 4, 5, 6, 7, 8)
REQUIRED_COLUMNS = {
    "workspaces": {"id"},
    "displays": {"id", "workspace_id"},
    "enrolment_tokens": {"id_hash", "workspace_id"},
    "users": {"id", "workspace_id"},
}
AUDITED_TABLES = ("displays", "enrolment_tokens", "users")
RELAY_COLUMNS = {
    "relay_resources": {"id", "workspace_id", "owner_id"},
    "relay_assignments": {"workspace_id", "screen_id", "resource_key"},
}


class AuditUnavailable(Exception):
    pass


def audit(path: Path) -> dict:
    try:
        path = path.resolve(strict=True)
    except RuntimeError:
        # Python < 3.13 reports symlink loops as RuntimeError, including the path.
        raise AuditUnavailable from None
    if not path.is_file():
        raise AuditUnavailable
    for suffix in ("-wal", "-shm", "-journal"):
        try:
            Path(f"{path}{suffix}").lstat()
        except FileNotFoundError:
            continue
        raise AuditUnavailable
    with path.open("rb") as file:
        header = file.read(20)
    # SQLite file format: bytes 18 and 19 are both 1 in rollback-journal mode.
    # mode=ro can create WAL/SHM files. Refuse WAL before opening SQLite; using
    # immutable=1 instead could silently omit committed rows from a copied WAL.
    if header[:16] != b"SQLite format 3\0" or header[18:20] != b"\x01\x01":
        raise AuditUnavailable
    # as_uri encodes ?, #, %, spaces and non-ASCII names before adding mode=ro.
    uri = path.as_uri() + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True, isolation_level=None, timeout=1)) as db:
        db.execute("PRAGMA query_only = ON")
        db.execute("BEGIN")
        version = db.execute("PRAGMA user_version").fetchone()[0]
        if version not in SCHEMA_VERSIONS:
            raise AuditUnavailable
        tables = {row[0] for row in db.execute(
            "SELECT name FROM sqlite_master WHERE type = 'table'")}
        required_columns = REQUIRED_COLUMNS | (RELAY_COLUMNS if version >= 8 else {})
        for name, required in required_columns.items():
            if name not in tables:
                raise AuditUnavailable
            columns = {row[1] for row in db.execute(f"PRAGMA table_info({name})")}
            if not required <= columns:
                raise AuditUnavailable
        counts = {}
        for name in AUDITED_TABLES:
            total, nulls = db.execute(
                f"SELECT COUNT(*), COALESCE(SUM(workspace_id IS NULL), 0) FROM {name}"
            ).fetchone()
            counts[name] = {"rows": total, "null_workspace_id": nulls}
        relay_anomalies = False
        if version >= 8:
            # Inspect actual relationships even if a damaged copy lost its guards.
            # Only existence is read; the public report remains the three counts.
            relay_anomalies = any(db.execute(sql).fetchone() is not None for sql in (
                "SELECT 1 FROM relay_resources r "
                "LEFT JOIN displays d ON d.id=r.owner_id "
                "LEFT JOIN workspaces w ON w.id=r.workspace_id "
                "WHERE w.id IS NULL OR d.id IS NULL OR d.workspace_id IS NOT r.workspace_id "
                "OR d.transport IS NOT 'remote' LIMIT 1",
                "SELECT 1 FROM relay_assignments a "
                "LEFT JOIN relay_resources r ON r.id=a.resource_key "
                "LEFT JOIN displays d ON d.id=a.screen_id "
                "LEFT JOIN workspaces w ON w.id=a.workspace_id "
                "WHERE w.id IS NULL OR r.id IS NULL OR d.id IS NULL "
                "OR r.workspace_id IS NOT a.workspace_id OR d.workspace_id IS NOT a.workspace_id "
                "OR d.transport IS NOT 'remote' LIMIT 1",
            ))
        return {
            "status": "anomalies" if relay_anomalies or any(row["null_workspace_id"] for row in counts.values())
            else "healthy",
            "tables": counts,
        }


def main(arguments: list[str]) -> int:
    try:
        if len(arguments) != 1:
            raise ValueError
        report = audit(Path(arguments[0]))
    except (OSError, ValueError, sqlite3.Error, AuditUnavailable):
        # SQLite errors can contain file names, identifiers or schema data.
        # Neither their message nor the supplied argument is ever printed.
        print(json.dumps({"status": "audit_impossible"}))
        return 2
    print(json.dumps(report))
    return 1 if report["status"] == "anomalies" else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
