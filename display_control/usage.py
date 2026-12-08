"""Current operator usage snapshot; no historical billing ledger or payment integration."""

from __future__ import annotations

import sqlite3
import time
import uuid
from collections.abc import Callable
from contextlib import closing
from pathlib import Path

from . import entitlements, schema

DATABASE_ERROR = "Le rapport est indisponible : base absente, inaccessible ou incompatible."
CONFIGURATION_ERROR = "La configuration du rapport d'usage est invalide."


class UsageError(ValueError):
    """Static error with no SQLite detail, path, account, or private screen data."""


def usage_report(path: Path, *, mode: str, default_max_screens: int | None,
                 grace_days: int = entitlements.DEFAULT_GRACE_DAYS,
                 clock: Callable[[], float] = time.time) -> dict:
    """Read a coherent current snapshot through an existing mode=ro database.

    No business rows or DDL are written. On a live WAL database SQLite may update
    its shared-memory bookkeeping; immutable mode would incorrectly ignore WAL.
    Stored plan state remains informative under AllowAll, whose effective limit
    is always None. This report never makes an admission decision.
    """
    try:
        if mode not in ("allow_all", "limits"):
            raise ValueError()
        entitlements._validate_limit(default_max_screens, nullable=mode == "allow_all")
        entitlements._validate_grace_days(grace_days)
    except ValueError:
        raise UsageError(CONFIGURATION_ERROR) from None
    try:
        uri = Path(path).absolute().as_uri() + "?mode=ro"
        with closing(sqlite3.connect(uri, uri=True, timeout=10, isolation_level=None)) as db:
            db.execute("PRAGMA query_only = ON")
            db.execute("BEGIN")
            if db.execute("PRAGMA user_version").fetchone()[0] != schema.LATEST:
                raise UsageError(DATABASE_ERROR)
            # This read anchors the snapshot before the timestamp and every plan/count read.
            workspaces = db.execute("SELECT id FROM workspaces ORDER BY id").fetchall()
            now = entitlements._clock_second(clock)
            rows = []
            for (workspace_id,) in workspaces:
                if not isinstance(workspace_id, str) or str(uuid.UUID(workspace_id)) != workspace_id:
                    raise UsageError(DATABASE_ERROR)
                snapshot = entitlements._read_snapshot(db, workspace_id, default_max_screens,
                                                       grace_days, lambda: now)
                plan = db.execute("SELECT max_screens FROM workspace_plans WHERE workspace_id = ?",
                                  (workspace_id,)).fetchone()
                counts = dict(db.execute("SELECT transport, COUNT(*) FROM displays "
                                         "WHERE workspace_id = ? AND transport IN ('remote', 'web') "
                                         "GROUP BY transport", (workspace_id,)).fetchall())
                remote, web = counts.get("remote", 0), counts.get("web", 0)
                effective = snapshot.limit if mode == "limits" else None
                rows.append({
                    "workspace_id": workspace_id, "remote_screens": remote, "web_screens": web,
                    "used": remote + web, "plan_present": plan is not None,
                    "stored_max_screens": plan[0] if plan is not None else None,
                    "effective_max_screens": effective, "state": snapshot.state,
                    "period_end": snapshot.period_end,
                    "over_limit": effective is not None and remote + web > effective,
                })
            return {"generated_at": now, "mode": mode, "workspaces": rows}
    except UsageError:
        raise
    except Exception:
        raise UsageError(DATABASE_ERROR) from None
