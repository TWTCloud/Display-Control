"""Persisted relay approvals bound to server-authenticated remote surfaces.

This service enables neither a route nor a negotiated capability. The hub owns
all live attachments; announced names never authenticate a provider. SQL and
memory changes are serialized by hub.lock; broker invalidations follow commit.
"""

from __future__ import annotations

import base64
import hmac
import json
import os
import re
import secrets
import uuid
from collections import deque
from dataclasses import dataclass, field

from .common import DisplayError
from .reader_protocol import MAX_SAFE_INTEGER
from .relay_broker import RelayAuthorization
from .relay_catalogue import ResourceAnnouncement, parse_catalogue
from .relay_policy import DEFAULT_CONTROL_PORTS, InvalidResource, control_ports as configured_control_ports
from .relay_protocol import PROVIDE_CAPABILITY
from .remote import ProtocolError

_HOST = re.compile(r"[a-z2-7]{16}")
_MAC = re.compile(r"[0-9a-f]{64}")


@dataclass(frozen=True)
class RelayAccess:
    workspace_id: str
    consumer_id: str
    resource_key: str
    generation: int
    nonce: bytes = field(repr=False)


@dataclass(frozen=True)
class RelayResolution:
    authorization: RelayAuthorization
    announcement: ResourceAnnouncement = field(repr=False)


@dataclass
class _Catalogue:
    owner_id: str | None = None
    entries: dict = field(default_factory=dict, repr=False)
    attempts: deque = field(default_factory=deque, repr=False)


def _next_generation(row):
    value = row["generation"]
    if type(value) is not int or not 1 <= value < MAX_SAFE_INTEGER:
        raise DisplayError("relay_generation_exhausted", 409)
    return value + 1


def _delete_resource(db, workspace_id, resource_key):
    db.execute("DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key=?",
               (workspace_id, resource_key))
    db.execute("DELETE FROM relay_resources WHERE workspace_id=? AND id=?", (workspace_id, resource_key))


def remove_display_rows(db, workspace_id, surface_id):
    """Inside the caller's transaction only; no memory or network side effect."""
    owned = [row[0] for row in db.execute(
        "SELECT id FROM relay_resources WHERE workspace_id=? AND owner_id=?", (workspace_id, surface_id))]
    for resource_key in owned:
        _delete_resource(db, workspace_id, resource_key)
    db.execute("DELETE FROM relay_assignments WHERE workspace_id=? AND screen_id=?", (workspace_id, surface_id))


class RelayService:
    def __init__(self, hub, *, control_ports=None):
        self.hub = hub
        self.controller = hub.controller
        self.control_ports = (configured_control_ports(os.environ) if control_ports is None
                              else DEFAULT_CONTROL_PORTS | frozenset(control_ports))

    def _attachments(self, db, link):
        if (getattr(link, "retired", False) or link.protocol_major != 2 or link.docker is None
                or link.docker.opening or not self.hub.v2.check(link)
                or PROVIDE_CAPABILITY not in link.docker.hello.connection_capabilities):
            raise ProtocolError("invalid_message")
        rows = []
        for output, ident in link.outputs.items():
            prepared = link.docker.prepared.get(output)
            if self.hub._links.get(ident) is not link or prepared is None:
                continue
            binding = prepared[1]
            if binding.surface_id != ident or binding.output != output:
                continue
            row = db.execute(
                "SELECT id,workspace_id,display_id,generation FROM displays "
                "WHERE id=? AND workspace_id=? AND transport='remote' AND protocol_major=2 "
                "AND generation=? AND display_id=? AND restore_pending=0",
                (ident, binding.workspace_id, binding.generation, output)).fetchone()
            if row is not None:
                rows.append(row)
        if not rows or len({row["workspace_id"] for row in rows}) != 1:
            raise ProtocolError("invalid_message")
        return rows

    @staticmethod
    def _state(link):
        state = getattr(link, "relay_catalogue", None)
        if state is None:
            state = link.relay_catalogue = _Catalogue()
        return state

    def _owner(self, db, state, rows):
        if state.owner_id is not None:
            return next((row for row in rows if row["id"] == state.owner_id), None)
        prior = []
        for row in rows:
            if db.execute("SELECT id FROM relay_resources WHERE workspace_id=? AND owner_id=? LIMIT 1",
                          (row["workspace_id"], row["id"])).fetchone() is not None:
                prior.append(row)
        if len(prior) > 1:
            return None  # No implicit merge of independently approved catalogues.
        return prior[0] if prior else min(rows, key=lambda row: row["display_id"].encode("utf-8"))

    def _insert(self, db, workspace_id, owner_id, entry, now):
        ident = str(uuid.uuid4())
        definition = json.dumps(entry.to_wire(), sort_keys=True, separators=(",", ":"), ensure_ascii=False)
        for _ in range(5):
            label = base64.b32encode(secrets.token_bytes(10)).decode("ascii").lower()
            cursor = db.execute(
                "INSERT INTO relay_resources "
                "(id,workspace_id,owner_id,resource_id,definition,announced_digest,host_label,created_at,updated_at) "
                "VALUES (?,?,?,?,?,?,?,?,?) ON CONFLICT(host_label) DO NOTHING",
                (ident, workspace_id, owner_id, entry.id, definition, entry.digest, label, now, now))
            if cursor.rowcount:
                return
        raise DisplayError("relay_busy", 503)

    def announce(self, link, entries) -> bool:
        try:
            catalogue = parse_catalogue(entries, control_ports=self.control_ports)
        except InvalidResource:
            raise ProtocolError("invalid_message") from None
        changed = []
        with self.hub.lock:
            state = self._state(link)
            monotonic = self.hub.v2.clock()
            while state.attempts and state.attempts[0] <= monotonic - 60:
                state.attempts.popleft()
            if len(state.attempts) >= 6:
                raise ProtocolError("invalid_message")
            state.attempts.append(monotonic)
            with self.controller._write() as db:
                rows = self._attachments(db, link)
                owner = self._owner(db, state, rows)
                if owner is None:
                    return False
                workspace_id, owner_id = owner["workspace_id"], owner["id"]
                previous = {row["resource_id"]: row for row in db.execute(
                    "SELECT * FROM relay_resources WHERE workspace_id=? AND owner_id=?",
                    (workspace_id, owner_id))}
                current_ids = {entry.id for entry in catalogue}
                for resource_id, row in previous.items():
                    if resource_id not in current_ids:
                        _delete_resource(db, workspace_id, row["id"])
                        changed.append(row["id"])
                now = int(self.controller.clock())
                for entry in catalogue:
                    row = previous.get(entry.id)
                    if row is None:
                        self._insert(db, workspace_id, owner_id, entry, now)
                        continue
                    different = row["announced_digest"] != entry.digest
                    generation = _next_generation(row) if different else row["generation"]
                    definition = json.dumps(entry.to_wire(), sort_keys=True, separators=(",", ":"), ensure_ascii=False)
                    db.execute(
                        "UPDATE relay_resources SET definition=?,announced_digest=?,enabled=?,generation=?,updated_at=? "
                        "WHERE id=? AND workspace_id=? AND owner_id=?",
                        (definition, entry.digest, 0 if different else row["enabled"], generation,
                         now, row["id"], workspace_id, owner_id))
                    if different:
                        changed.append(row["id"])
            state.owner_id = owner_id
            state.entries = {entry.id: entry for entry in catalogue}
            for resource_key in changed:
                self.hub.relay.invalidate(workspace_id=workspace_id, resource_key=resource_key)
        return True

    def resources(self, workspace_id):
        with self.controller.lock, self.controller._db() as db:
            rows = [dict(row) for row in db.execute(
                "SELECT * FROM relay_resources WHERE workspace_id=? ORDER BY owner_id,resource_id", (workspace_id,))]
        for row in rows:
            row["definition"] = json.loads(row["definition"])
        return rows

    def assignments(self, workspace_id) -> list[dict]:
        """Return the workspace's assigned pairs without capability material."""
        with self.controller.lock, self.controller._db() as db:
            return [dict(row) for row in db.execute(
                "SELECT resource_key,screen_id FROM relay_assignments WHERE workspace_id=? "
                "ORDER BY resource_key,screen_id", (workspace_id,))]

    @staticmethod
    def _resource(db, workspace_id, resource_key):
        row = db.execute("SELECT * FROM relay_resources WHERE id=? AND workspace_id=?",
                         (resource_key, workspace_id)).fetchone()
        if row is None:
            raise DisplayError("relay_resource_unknown", 404)
        return row

    def enable(self, workspace_id, resource_key, displayed_digest):
        with self.hub.lock, self.controller._write() as db:
            row = self._resource(db, workspace_id, resource_key)
            if displayed_digest != row["announced_digest"]:
                raise DisplayError("relay_definition_changed", 409)
            db.execute("UPDATE relay_resources SET approved_digest=announced_digest,enabled=1,updated_at=? "
                       "WHERE id=? AND workspace_id=? AND announced_digest=?",
                       (int(self.controller.clock()), resource_key, workspace_id, displayed_digest))

    def disable(self, workspace_id, resource_key):
        with self.hub.lock:
            with self.controller._write() as db:
                row = self._resource(db, workspace_id, resource_key)
                if not row["enabled"]:
                    return
                db.execute("UPDATE relay_resources SET enabled=0,generation=?,updated_at=? "
                           "WHERE id=? AND workspace_id=?",
                           (_next_generation(row), int(self.controller.clock()), resource_key, workspace_id))
            self.hub.relay.invalidate(workspace_id=workspace_id, resource_key=resource_key)

    def _mac(self, screen_id, resource_key, generation, nonce):
        value = json.dumps(["relay-v1", screen_id, resource_key, generation, nonce.hex()],
                           separators=(",", ":"), ensure_ascii=True).encode("ascii")
        return hmac.digest(self.controller.relay_secret, value, "sha256").hex()

    def assign(self, workspace_id, resource_key, screen_id) -> str:
        with self.hub.lock:
            with self.controller._write() as db:
                row = self._resource(db, workspace_id, resource_key)
                if not row["enabled"] or row["approved_digest"] != row["announced_digest"]:
                    raise DisplayError("relay_resource_disabled", 409)
                screen = db.execute("SELECT id FROM displays WHERE id=? AND workspace_id=? AND transport='remote'",
                                    (screen_id, workspace_id)).fetchone()
                if screen is None:
                    raise DisplayError("relay_remote_required", 400)
                nonce = secrets.token_bytes(32)
                db.execute("DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key=? AND screen_id=?",
                           (workspace_id, resource_key, screen_id))
                db.execute("INSERT INTO relay_assignments (workspace_id,screen_id,resource_key,nonce,created_at) "
                           "VALUES (?,?,?,?,?)", (workspace_id, screen_id, resource_key, nonce,
                                                int(self.controller.clock())))
                token = screen_id + "." + self._mac(screen_id, resource_key, row["generation"], nonce)
            self.hub.relay.invalidate(workspace_id=workspace_id, resource_key=resource_key, consumer_id=screen_id)
        return token

    def unassign(self, workspace_id, resource_key, screen_id):
        with self.hub.lock:
            with self.controller._write() as db:
                self._resource(db, workspace_id, resource_key)
                db.execute("DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key=? AND screen_id=?",
                           (workspace_id, resource_key, screen_id))
            self.hub.relay.invalidate(workspace_id=workspace_id, resource_key=resource_key, consumer_id=screen_id)

    @staticmethod
    def _access_row(db, workspace_id, resource_key, screen_id):
        return db.execute(
            "SELECT r.*,a.nonce FROM relay_resources r "
            "JOIN relay_assignments a ON a.resource_key=r.id AND a.workspace_id=r.workspace_id "
            "JOIN displays s ON s.id=a.screen_id AND s.workspace_id=a.workspace_id "
            "WHERE r.id=? AND r.workspace_id=? AND a.workspace_id=? AND a.screen_id=? "
            "AND s.workspace_id=? AND s.transport='remote'",
            (resource_key, workspace_id, workspace_id, screen_id, workspace_id)).fetchone()

    def verify_capability(self, host_label, capability) -> RelayAccess | None:
        if (not isinstance(host_label, str) or not _HOST.fullmatch(host_label)
                or not isinstance(capability, str) or len(capability) > 200):
            return None
        parts = capability.split(".")
        if len(parts) != 2 or not parts[0] or not _MAC.fullmatch(parts[1]):
            return None
        screen_id, mac = parts
        with self.hub.lock, self.controller.lock, self.controller._db() as db:
            # Public host is the sole tenantless ingress lookup. All subsequent
            # assignment/consumer queries are scoped to this returned workspace.
            resource = db.execute("SELECT id,workspace_id FROM relay_resources WHERE host_label=?",
                                  (host_label,)).fetchone()
            if resource is None:
                return None
            row = self._access_row(db, resource["workspace_id"], resource["id"], screen_id)
            if row is None:
                return None
            expected = self._mac(screen_id, row["id"], row["generation"], row["nonce"])
            if not hmac.compare_digest(mac, expected):
                return None
            access = RelayAccess(row["workspace_id"], screen_id, row["id"], row["generation"], bytes(row["nonce"]))
            return access if self._authorize(db, access) is not None else None

    def _authorize(self, db, access, *, host_label=None):
        row = self._access_row(db, access.workspace_id, access.resource_key, access.consumer_id)
        if (row is None or (host_label is not None and row["host_label"] != host_label)
                or not row["enabled"] or row["approved_digest"] != row["announced_digest"]
                or row["generation"] != access.generation or not hmac.compare_digest(bytes(row["nonce"]), access.nonce)):
            return None
        link = self.hub._links.get(row["owner_id"])
        if link is None:
            return None
        try:
            attachments = self._attachments(db, link)
        except ProtocolError:
            return None
        if not any(item["id"] == row["owner_id"] and item["workspace_id"] == access.workspace_id for item in attachments):
            return None
        state = getattr(link, "relay_catalogue", None)
        entry = state.entries.get(row["resource_id"]) if state is not None else None
        if (state is None or state.owner_id != row["owner_id"] or entry is None
                or entry.digest != row["announced_digest"]):
            return None
        return RelayAuthorization(link, link.instance, access.workspace_id, access.consumer_id, row["id"],
                                  row["resource_id"], row["announced_digest"], row["generation"], access.nonce)

    @staticmethod
    def _valid_access(access):
        return (isinstance(access, RelayAccess) and type(access.generation) is int
                and isinstance(access.nonce, bytes) and len(access.nonce) == 32)

    def authorize(self, access) -> RelayAuthorization | None:
        if not self._valid_access(access):
            return None
        with self.hub.lock, self.controller.lock, self.controller._db() as db:
            return self._authorize(db, access)

    def resolve(self, access, host_label) -> RelayResolution | None:
        """Return one current, host-bound authorization and public announcement.

        Keep both reads inside the registry lock so a catalogue replacement
        cannot pair an approved authorization with another target's metadata.
        The broker still revalidates the authorization when reserving a flow.
        """
        if (not self._valid_access(access) or not isinstance(host_label, str)
                or _HOST.fullmatch(host_label) is None):
            return None
        with self.hub.lock, self.controller.lock, self.controller._db() as db:
            authorization = self._authorize(db, access, host_label=host_label)
            if authorization is None:
                return None
            announcement = authorization.link.relay_catalogue.entries[authorization.resource_id]
            return RelayResolution(authorization, announcement)

    def is_current(self, authorization) -> bool:
        if not isinstance(authorization, RelayAuthorization):
            return False
        access = RelayAccess(authorization.workspace_id, authorization.consumer_id,
                             authorization.resource_key, authorization.generation, authorization.assignment_nonce)
        current = self.authorize(access)
        return (current is not None and current.link is authorization.link
                and current.link_instance == authorization.link_instance and current.digest == authorization.digest
                and current.resource_id == authorization.resource_id)
