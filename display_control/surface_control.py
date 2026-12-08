"""Transactional surface operations shared by web and Docker v2 receivers.

The caller authenticates the binding and owns its transaction and locks. These
operations only read/write that transaction and return draft message fields;
network effects must wait until the caller's commit has succeeded.
"""

from __future__ import annotations

import uuid
from dataclasses import dataclass

from .common import DisplayError
from .reader_protocol import MAX_SAFE_INTEGER, ProtocolError

COMMAND_SECONDS = 90
RESULT_SECONDS = 120
COMMAND_CAPABILITIES = {"reload_content": "content.reload", "reload_player": "player.reload"}


@dataclass(frozen=True)
class CommandBinding:
    workspace_id: str
    surface_id: str
    output: str
    generation: int
    instance: str
    capabilities: tuple[str, ...]

    def __post_init__(self):
        object.__setattr__(self, "capabilities", tuple(self.capabilities))


def next_generation(row) -> int:
    if row["generation"] >= MAX_SAFE_INTEGER:
        raise ProtocolError("stale_generation")
    return row["generation"] + 1


def adopt_revision(db, row, applied_revision):
    """Consume the explicit restore's single reconciliation, never routine input.

    Reserving half the integer range leaves ordinary administrator revisions
    enough headroom even if a restored client's report is hostile.
    """
    if not row["restore_pending"]:
        if applied_revision > row["revision"]:
            raise ProtocolError("stale_revision")
        return row
    if applied_revision > MAX_SAFE_INTEGER // 2:
        raise ProtocolError("stale_revision")
    revision = max(applied_revision, row["revision"]) + 1
    if revision > MAX_SAFE_INTEGER:
        raise ProtocolError("stale_revision")
    db.execute("UPDATE displays SET revision=?,restore_pending=0 "
               "WHERE id=? AND workspace_id=? AND restore_pending=1",
               (revision, row["id"], row["workspace_id"]))
    return dict(row, revision=revision, restore_pending=0)


class CommandJournal:
    def __init__(self, clock):
        self.clock = clock

    def sweep(self, db, workspace_id, surface_id, revision) -> None:
        now = int(self.clock())
        db.execute("UPDATE commands SET status='expired' WHERE surface_id=? AND workspace_id=? "
                   "AND status='pending' AND (expires_at<=? OR target_revision<>?)",
                   (surface_id, workspace_id, now, revision))
        db.execute("UPDATE commands SET status='unknown',result_at=? WHERE surface_id=? AND workspace_id=? "
                   "AND status='received' AND received_at<=?",
                   (now, surface_id, workspace_id, now - RESULT_SECONDS))

    def force(self, db, workspace_id, surface_id) -> None:
        db.execute("UPDATE commands SET status=CASE status WHEN 'pending' THEN 'expired' ELSE 'unknown' END,"
                   "result_at=? WHERE surface_id=? AND workspace_id=? AND status IN ('pending','received')",
                   (int(self.clock()), surface_id, workspace_id))

    @staticmethod
    def message(command, output) -> dict:
        return {"output": output, "generation": command["generation"], "command_id": command["command_id"],
                "action": command["action"], "target_revision": command["target_revision"],
                "expires_at": command["expires_at"]}

    def resume(self, db, row, binding: CommandBinding) -> list[dict]:
        if row["workspace_id"] != binding.workspace_id or row["id"] != binding.surface_id:
            raise ProtocolError("stale_generation")
        self.sweep(db, binding.workspace_id, binding.surface_id, row["revision"])
        db.execute("UPDATE commands SET status='expired' WHERE surface_id=? AND workspace_id=? "
                   "AND status='pending' AND instance<>?",
                   (binding.surface_id, binding.workspace_id, binding.instance))
        db.execute("UPDATE commands SET status='unknown',result_at=? WHERE surface_id=? AND workspace_id=? "
                   "AND status='received' AND generation<>?",
                   (int(self.clock()), binding.surface_id, binding.workspace_id, binding.generation))
        db.execute("UPDATE commands SET generation=? WHERE surface_id=? AND workspace_id=? "
                   "AND status='pending' AND instance=?",
                   (binding.generation, binding.surface_id, binding.workspace_id, binding.instance))
        pending = db.execute("SELECT * FROM commands WHERE surface_id=? AND workspace_id=? "
                             "AND status='pending' AND instance=? ORDER BY created_at,command_id",
                             (binding.surface_id, binding.workspace_id, binding.instance)).fetchall()
        messages = []
        for command in pending:
            if COMMAND_CAPABILITIES.get(command["action"]) not in binding.capabilities:
                db.execute("UPDATE commands SET status='expired' WHERE surface_id=? AND workspace_id=? "
                           "AND command_id=?", (binding.surface_id, binding.workspace_id, command["command_id"]))
            else:
                messages.append(self.message(command, binding.output))
        return messages

    def receive(self, db, binding: CommandBinding, message) -> dict | None:
        if message["type"] not in ("command_received", "command_result"):
            raise ProtocolError("invalid_message")
        if message["output"] != binding.output or message["generation"] != binding.generation:
            raise ProtocolError("stale_generation")
        command = db.execute("SELECT * FROM commands WHERE surface_id=? AND workspace_id=? AND command_id=?",
                             (binding.surface_id, binding.workspace_id, message["command_id"])).fetchone()
        if command is None:
            raise DisplayError("command_unknown", 404)
        if command["generation"] != binding.generation or command["instance"] != binding.instance:
            raise ProtocolError("stale_generation")
        if COMMAND_CAPABILITIES.get(command["action"]) not in binding.capabilities:
            raise DisplayError("capability_missing", 409)
        if message["type"] == "command_received":
            if command["status"] == "pending":
                db.execute("UPDATE commands SET status='received',received_at=? WHERE surface_id=? "
                           "AND workspace_id=? AND command_id=? AND status='pending'",
                           (int(self.clock()), binding.surface_id, binding.workspace_id, command["command_id"]))
                return {"output": binding.output, "generation": binding.generation,
                        "command_id": command["command_id"]}
            if command["status"] == "expired":
                raise DisplayError("command_conflict", 409)
            # Replayed receipts for received or terminal commands never issue a grant.
        elif command["status"] == "received":
            db.execute("UPDATE commands SET status=?,result_at=?,error=? WHERE surface_id=? "
                       "AND workspace_id=? AND command_id=? AND status='received'",
                       (message["status"], int(self.clock()), message.get("error", ""),
                        binding.surface_id, binding.workspace_id, command["command_id"]))
        elif command["status"] != message["status"] or command["error"] != message.get("error", ""):
            raise DisplayError("command_conflict", 409)
        return None

    def create(self, db, row, action, value=None, *, command_id=None, expected_revision=None,
               capabilities, resolve_binding) -> tuple[dict, bool]:
        if (value not in (None, "") or (expected_revision is not None
                                      and (type(expected_revision) is not int
                                           or not 0 <= expected_revision <= MAX_SAFE_INTEGER))):
            raise DisplayError("invalid_message", 422)
        try:
            command_id = str(uuid.UUID(command_id)) if command_id is not None else str(uuid.uuid4())
        except (ValueError, TypeError, AttributeError):
            raise DisplayError("invalid_message", 422) from None
        workspace_id, surface_id = row["workspace_id"], row["id"]
        target_revision = row["revision"] if expected_revision is None else expected_revision
        self.sweep(db, workspace_id, surface_id, row["revision"])
        existing = db.execute("SELECT * FROM commands WHERE surface_id=? AND workspace_id=? AND command_id=?",
                              (surface_id, workspace_id, command_id)).fetchone()
        if existing is not None:
            if existing["action"] != action or existing["target_revision"] != target_revision:
                raise DisplayError("command_conflict", 409)
            return dict(existing), False
        if COMMAND_CAPABILITIES.get(action) not in capabilities:
            raise DisplayError("capability_missing", 409)
        if target_revision != row["revision"]:
            raise DisplayError("stale_revision", 409)
        binding = resolve_binding()
        if (binding.workspace_id != workspace_id or binding.surface_id != surface_id
                or binding.generation != row["generation"]):
            raise ProtocolError("stale_generation")
        if COMMAND_CAPABILITIES.get(action) not in binding.capabilities:
            raise DisplayError("capability_missing", 409)
        now = int(self.clock())
        db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,generation,"
                   "status,created_at,expires_at,instance) VALUES (?,?,?,?,?,?,'pending',?,?,?)",
                   (surface_id, command_id, workspace_id, action, target_revision, binding.generation,
                    now, now + COMMAND_SECONDS, binding.instance))
        command = db.execute("SELECT * FROM commands WHERE surface_id=? AND workspace_id=? AND command_id=?",
                             (surface_id, workspace_id, command_id)).fetchone()
        return dict(command), True
