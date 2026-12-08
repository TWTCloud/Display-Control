"""Droits d'ajout d'écrans et échéances génériques, sans service de paiement."""

from __future__ import annotations

import logging
import re
import sqlite3
import time
from collections.abc import Callable
from contextlib import closing
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

from . import schema
from .entitlement_schema import MAX_PERIOD_END

LOG = logging.getLogger("display_control.entitlements")
LOG.addHandler(logging.NullHandler())
DATABASE_ERROR = "La base du contrôleur est absente, inaccessible ou incompatible avec cette version."
LIMIT_ERROR = "La limite doit être un entier positif ou nul, ou illimitée."
SOURCE_ERROR = "La source doit contenir au plus 64 caractères ASCII alphanumériques, '.', '_' ou '-'."
PERIOD_ERROR = "L'échéance doit être un entier epoch UTC entre 0 et 253402300799, ou vide."
GRACE_ERROR = "La durée de grâce doit être un entier positif ou nul."
DEFAULT_GRACE_DAYS = 14  # Technical local default only; this does not define a commercial offer.
DAY_SECONDS = 86_400
_SOURCE = re.compile(r"[A-Za-z0-9_.-]{0,64}\Z")


class PlanError(ValueError):
    """Erreur opérateur dont le message est statique, sans chemin ni donnée SQLite."""


@dataclass(frozen=True)
class Decision:
    allowed: bool
    code: str = ""
    limit: int | None = None
    used: int | None = None


@dataclass(frozen=True)
class Snapshot:
    limit: int | None
    used: int | None
    state: str
    period_end: int | None = None
    code: str = ""


class Entitlements(Protocol):
    def decide_new_screens(self, workspace_id: str, adding: int, replacing: int, *,
                           db: sqlite3.Connection) -> Decision: ...

    def snapshot(self, workspace_id: str) -> Snapshot: ...


class AllowAll:
    """Auto-hébergé : aucun quota, aucune mesure ni lecture SQLite."""

    def decide_new_screens(self, workspace_id: str, adding: int, replacing: int, *,
                           db: sqlite3.Connection) -> Decision:
        return Decision(True)

    def snapshot(self, workspace_id: str) -> Snapshot:
        return Snapshot(None, None, "unlimited")


def _validate_limit(limit: int | None, *, nullable: bool = True) -> None:
    if nullable and limit is None:
        return
    if type(limit) is not int or limit < 0:
        raise PlanError(LIMIT_ERROR)


def _validate_period_end(period_end: int | None) -> None:
    if period_end is not None and (type(period_end) is not int
                                   or not 0 <= period_end <= MAX_PERIOD_END):
        raise PlanError(PERIOD_ERROR)


def _validate_grace_days(grace_days: int) -> None:
    if type(grace_days) is not int or grace_days < 0:
        raise PlanError(GRACE_ERROR)


def _clock_second(clock: Callable[[], float]) -> int:
    value = clock()
    if type(value) not in (int, float) or not 0 <= value <= MAX_PERIOD_END:
        raise PlanError(PERIOD_ERROR)
    return int(value)


def _check_workspace(db: sqlite3.Connection, workspace_id: str) -> None:
    if db.execute("PRAGMA user_version").fetchone()[0] != schema.LATEST:
        raise PlanError(DATABASE_ERROR)
    if db.execute("SELECT 1 FROM workspaces WHERE id = ?", (workspace_id,)).fetchone() is None:
        raise PlanError("Espace de travail inconnu.")


def _read_snapshot(db: sqlite3.Connection, workspace_id: str,
                   default_max_screens: int | None, grace_days: int,
                   clock: Callable[[], float]) -> Snapshot:
    _check_workspace(db, workspace_id)
    row = db.execute("SELECT max_screens, period_end FROM workspace_plans WHERE workspace_id = ?",
                     (workspace_id,)).fetchone()
    limit = row[0] if row is not None else default_max_screens
    period_end = row[1] if row is not None else None
    _validate_limit(limit)
    _validate_period_end(period_end)
    state = "unlimited" if limit is None else "active"
    if period_end is not None:
        now = _clock_second(clock)
        if now >= period_end + grace_days * DAY_SECONDS:
            state, limit = "lapsed", default_max_screens
        elif now >= period_end:
            state = "grace"
    used = 0
    for transport in ("remote", "web"):
        used += db.execute("SELECT COUNT(*) FROM displays "
                           "WHERE workspace_id = ? AND transport = ?",
                           (workspace_id, transport)).fetchone()[0]
    return Snapshot(limit, used, state, period_end)


def _uri(path: Path, mode: str) -> str:
    return Path(path).absolute().as_uri() + f"?mode={mode}"


def _log_read_error(workspace_id: str, error: Exception) -> None:
    LOG.error("entitlement event=entitlements_error workspace=%s error=%s",
              workspace_id, type(error).__name__)


class WorkspaceLimits:
    """Lecture à chaque décision, sur la transaction d'enrôlement fournie par l'appelant."""

    def __init__(self, db_path: Path, default_max_screens: int, *,
                 grace_days: int = DEFAULT_GRACE_DAYS,
                 clock: Callable[[], float] = time.time):
        _validate_limit(default_max_screens, nullable=False)
        _validate_grace_days(grace_days)
        self.db_path = Path(db_path)
        self.default_max_screens = default_max_screens
        self.grace_days = grace_days
        self.clock = clock

    def decide_new_screens(self, workspace_id: str, adding: int, replacing: int, *,
                           db: sqlite3.Connection) -> Decision:
        try:
            if any(type(count) is not int or count < 0 for count in (adding, replacing)):
                raise ValueError("Dénombrement d'écrans invalide.")
            net = adding - replacing
            # Réparer n'ajoute rien : même une source de droits illisible ne le bloque pas.
            if net <= 0:
                return Decision(True)
            snapshot = _read_snapshot(db, workspace_id, self.default_max_screens,
                                      self.grace_days, self.clock)
            if snapshot.limit is None or snapshot.used + net <= snapshot.limit:
                return Decision(True, limit=snapshot.limit, used=snapshot.used)
            code = "subscription_lapsed" if snapshot.state == "lapsed" else "screen_limit_reached"
            return Decision(False, code, snapshot.limit, snapshot.used)
        except Exception as error:
            _log_read_error(workspace_id, error)
            return Decision(False, "entitlements_unavailable")

    def snapshot(self, workspace_id: str) -> Snapshot:
        try:
            with closing(sqlite3.connect(_uri(self.db_path, "ro"), uri=True,
                                         timeout=10, isolation_level=None)) as db:
                db.execute("PRAGMA query_only = ON")
                db.execute("BEGIN")
                return _read_snapshot(db, workspace_id, self.default_max_screens,
                                      self.grace_days, self.clock)
        except Exception as error:
            _log_read_error(workspace_id, error)
            return Snapshot(None, None, "active", code="entitlements_unavailable")


def set_plan(db_path: Path, workspace_id: str, max_screens: int | None, *,
             source: str = "manual", period_end: int | None = None,
             default_max_screens: int | None = None, grace_days: int = DEFAULT_GRACE_DAYS,
             clock: Callable[[], float] = time.time) -> Snapshot:
    """Remplace le plan (None enlève l'échéance), sans création ni migration de base."""
    _validate_limit(max_screens)
    _validate_limit(default_max_screens)
    _validate_period_end(period_end)
    _validate_grace_days(grace_days)
    if not isinstance(source, str) or _SOURCE.fullmatch(source) is None:
        raise PlanError(SOURCE_ERROR)
    try:
        now = _clock_second(clock)
        with closing(sqlite3.connect(_uri(db_path, "rw"), uri=True, timeout=10,
                                     isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            try:
                _check_workspace(db, workspace_id)
                previous = db.execute(
                    "SELECT max_screens, source, period_end FROM workspace_plans "
                    "WHERE workspace_id = ?",
                    (workspace_id,)).fetchone()
                if previous is None or tuple(previous) != (max_screens, source, period_end):
                    db.execute("""INSERT INTO workspace_plans
                        (workspace_id, max_screens, source, updated_at, period_end)
                        VALUES (?, ?, ?, ?, ?)
                        ON CONFLICT(workspace_id) DO UPDATE SET
                        max_screens = excluded.max_screens, source = excluded.source,
                        updated_at = excluded.updated_at, period_end = excluded.period_end""",
                               (workspace_id, max_screens, source, now, period_end))
                result = _read_snapshot(db, workspace_id, default_max_screens,
                                        grace_days, lambda: now)
                db.execute("COMMIT")
            except BaseException:
                db.rollback()
                raise
    except PlanError:
        raise
    except Exception:
        raise PlanError(DATABASE_ERROR) from None
    over = int(result.limit is not None and result.used > result.limit)
    LOG.info("entitlement event=plan_set workspace=%s max_screens=%s period_end=%s "
             "source=%s used=%d over=%d", workspace_id,
             "unlimited" if max_screens is None else max_screens,
             "none" if period_end is None else period_end, source, result.used, over)
    return result


def show_plan(db_path: Path, workspace_id: str, *,
              default_max_screens: int | None = None, grace_days: int = DEFAULT_GRACE_DAYS,
              clock: Callable[[], float] = time.time) -> Snapshot:
    """Photographie opérateur cohérente, ouverte en mode=ro, sans valeur mise en cache."""
    _validate_limit(default_max_screens)
    _validate_grace_days(grace_days)
    try:
        with closing(sqlite3.connect(_uri(db_path, "ro"), uri=True, timeout=10,
                                     isolation_level=None)) as db:
            db.execute("PRAGMA query_only = ON")
            db.execute("BEGIN")
            return _read_snapshot(db, workspace_id, default_max_screens, grace_days, clock)
    except PlanError:
        raise
    except Exception:
        raise PlanError(DATABASE_ERROR) from None
