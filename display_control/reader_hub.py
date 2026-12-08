"""One web-reader lease and durable desired state, shared by WSS and HTTPS.

Lock order is hub, then controller. Socket writes and closes happen only after
both locks and SQLite transactions have been released. Reader credentials never
enter this registry: the authenticated session id is enough to recheck liveness.
"""

from __future__ import annotations

import ipaddress
import json
import threading
import time
import uuid
from dataclasses import dataclass, replace
from urllib.parse import urlsplit

from .common import DisplayError
from .reader_protocol import (CLIENT_MESSAGES, HEARTBEAT_SECONDS, MAX_URL_BYTES,
                              MAX_FRAME_BYTES, MAX_SAFE_INTEGER, OFFLINE_AFTER_SECONDS,
                              HelloV2, ProtocolError, decode, encode)
from .reader_service import Identity
from .surface_control import (COMMAND_CAPABILITIES, CommandBinding, CommandJournal,
                              adopt_revision, next_generation)

WEB_CAPABILITIES = ("content.navigate", "content.reload", "player.reload", "render.cooperative-report")


def _origin(value: str) -> tuple[str, str, int]:
    parsed = urlsplit(value)
    host = (parsed.hostname or "").lower().encode("idna").decode("ascii").rstrip(".")
    return parsed.scheme.lower(), host, parsed.port or 443


def normalize_web_url(value: str, *forbidden_origins: str) -> str:
    """Reject browser/parser ambiguities before comparing privileged origins.

    This validates a navigation target without fetching it from the controller.
    Existing Docker and LAN URL rules deliberately remain in their own paths.
    """
    if not isinstance(value, str):
        raise DisplayError("invalid_url", 422)
    try:
        if (not value or value != value.strip() or len(value.encode("utf-8")) > MAX_URL_BYTES
                or "\\" in value or any(ord(char) < 32 or ord(char) == 127 for char in value)):
            raise ValueError
        parsed = urlsplit(value)
        if parsed.scheme.lower() != "https":
            raise DisplayError("https_url_required", 422)
        if parsed.username is not None or parsed.password is not None:
            raise DisplayError("url_credentials_forbidden", 422)
        if not parsed.hostname or "%" in parsed.netloc or parsed.port == 0:
            raise ValueError
        host = parsed.hostname.lower().rstrip(".")
        try:
            address = ipaddress.ip_address(host)
        except ValueError:
            # The browser accepts shortened, octal, hexadecimal and integer IPv4.
            # Reject numeric final labels so none can masquerade as a DNS name.
            label = host.rsplit(".", 1)[-1]
            if not label or label.isdigit() or label.startswith("0x") or ":" in host:
                raise ValueError
            host.encode("idna")
            if any(char.isspace() for char in host):
                raise ValueError
        else:
            if host != str(address):
                raise ValueError
        if _origin(value) in {_origin(origin) for origin in forbidden_origins}:
            raise DisplayError("url_forbidden_origin", 422)
    except (ValueError, UnicodeError):
        raise DisplayError("invalid_url", 422) from None
    return value


@dataclass
class _Lease:
    identity: Identity
    instance: str
    generation: int
    capabilities: tuple[str, ...]
    link: object | None
    transport: str
    seen: float
    pushed_revision: int
    connected: bool = True


class _BufferedReply:
    """One HTTPS response, never a second receiver or a second command queue."""

    def __init__(self):
        self.messages = []

    def send(self, kind, **fields):
        self.messages.append(json.loads(encode(kind, **fields)))

    def close(self, reason=""):
        pass


class ReaderHub:
    def __init__(self, service, *, clock=time.monotonic):
        self.service = service
        self.controller = service.controller
        self.clock = clock
        self.journal = CommandJournal(self.controller.clock)
        self.lock = threading.RLock()
        self._leases: dict[tuple[str, str], _Lease] = {}
        self._links: dict[object, _Lease] = {}

    @staticmethod
    def _key(identity: Identity) -> tuple[str, str]:
        return identity.workspace_id, identity.surface_id

    @staticmethod
    def _deliver(actions) -> None:
        for link, kind, fields in actions:
            if kind == "_close":
                link.close(fields["reason"])
            else:
                link.send(kind, **fields)

    def _row(self, db, workspace_id, surface_id):
        row = db.execute("SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='web'",
                         (surface_id, workspace_id)).fetchone()
        if row is None:
            raise DisplayError("unknown_display", 404)
        return row

    def _identity_row(self, db, identity):
        row = db.execute(
            "SELECT d.*, s.expires_at AS session_expires_at FROM displays d "
            "JOIN reader_sessions s ON s.surface_id=d.id AND s.workspace_id=d.workspace_id "
            "WHERE d.id=? AND d.workspace_id=? AND d.transport='web' AND s.id=?",
            (identity.surface_id, identity.workspace_id, identity.session_id)).fetchone()
        if row is None:
            raise DisplayError("revoked", 403)
        if row["session_expires_at"] <= self.controller.clock():
            raise DisplayError("session_expired", 401)
        return row

    def _active(self, lease):
        return lease.connected and self.clock() - lease.seen < OFFLINE_AFTER_SECONDS

    def _sweep(self, db, workspace_id, surface_id, revision):
        self.journal.sweep(db, workspace_id, surface_id, revision)

    def _force_commands(self, db, identity):
        self.journal.force(db, identity.workspace_id, identity.surface_id)

    def _command_message(self, row):
        return self.journal.message(row, "web")

    @staticmethod
    def _binding(lease):
        return CommandBinding(lease.identity.workspace_id, lease.identity.surface_id, "web",
                              lease.generation, lease.instance, lease.capabilities)

    def _resume_commands(self, db, row, lease, actions, reply=None):
        messages = self.journal.resume(db, row, self._binding(lease))
        receiver = reply if reply is not None else lease.link
        if receiver is not None:
            actions.extend((receiver, "command", message) for message in messages)

    def _detach(self, lease, actions, reason):
        lease.connected = False
        if lease.link is not None:
            self._links.pop(lease.link, None)
            actions.append((lease.link, "_close", {"reason": reason}))
            lease.link = None

    def _state(self, row, generation):
        return {"output": "web", "generation": generation, "revision": row["revision"],
                "content": {"kind": "web_url", "url": row["url"]} if row["url"] else None}

    def _welcome(self, row, lease):
        return {"protocol_minor": 0, "server_time": int(self.controller.clock()),
                "heartbeat_seconds": HEARTBEAT_SECONDS, "silence_seconds": OFFLINE_AFTER_SECONDS,
                "admin_origin": self.service.admin_origin, "surfaces": [{
                    "output": "web", "surface_id": row["id"], "generation": lease.generation,
                    "capabilities": list(lease.capabilities)}]}

    @staticmethod
    def _next_generation(row):
        return next_generation(row)

    @staticmethod
    def _adopt_revision(db, row, applied_revision):
        return adopt_revision(db, row, applied_revision)

    def accept(self, link, identity: Identity, hello: HelloV2) -> int:
        if hello.client_kind != "web":
            raise ProtocolError("origin_refused")
        if len(hello.surfaces) != 1 or hello.surfaces[0].output != "web":
            raise ProtocolError("invalid_message")
        if any(cap.startswith("display.power.") for cap in hello.surfaces[0].capabilities):
            raise ProtocolError("capability_missing")
        actions = []
        committed = False
        try:
            with self.lock:
                with self.controller._write() as db:
                    row = self._identity_row(db, identity)
                    old = self._leases.get(self._key(identity))
                    if old is not None and self._active(old) and old.instance != hello.instance:
                        raise DisplayError("already_open", 409)
                    generation = self._next_generation(row)
                    row = self._adopt_revision(db, row, hello.surfaces[0].applied_revision)
                    capabilities = tuple(cap for cap in WEB_CAPABILITIES if cap in hello.surfaces[0].capabilities)
                    db.execute("UPDATE displays SET generation=?,protocol_major=2,protocol_minor=?,"
                               "application_version=?,build_id=?,capabilities=?,last_seen=?,applied_revision=?,render_status='unknown' "
                               "WHERE id=? AND workspace_id=?",
                               (generation, hello.protocol_minor, hello.application_version, hello.build_id,
                                json.dumps(capabilities), int(self.controller.clock()), hello.surfaces[0].applied_revision, identity.surface_id,
                                identity.workspace_id))
                    lease = _Lease(identity, hello.instance, generation, capabilities, link, "ws",
                                   self.clock(), row["revision"])
                    actions.append((link, "welcome", self._welcome(row, lease)))
                    actions.append((link, "snapshot", {"surfaces": [self._state(row, generation)]}))
                    self._resume_commands(db, row, lease, actions)
                # Keep the previous receiver intact until the new generation is
                # durable. An unsuccessful commit must never publish a live lease.
                if old is not None:
                    closing = []
                    self._detach(old, closing, "replaced" if self._active(old) else "silence_timeout")
                    actions[:0] = closing
                self._leases[self._key(identity)] = lease
                self._links[link] = lease
            committed = True
            return generation
        finally:
            if committed:
                self._deliver(actions)

    def _message(self, message):
        try:
            raw = json.dumps(message, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
        except (ValueError, TypeError, UnicodeError):
            raise ProtocolError("invalid_message") from None
        parsed = decode(raw, CLIENT_MESSAGES)
        if parsed["type"] == "hello":
            raise ProtocolError("invalid_message")
        return parsed

    def _handle(self, db, lease, message, actions, reply=None):
        kind = message["type"]
        reply = reply if reply is not None else lease.link
        row = self._identity_row(db, lease.identity)
        if not self._active(lease) or row["generation"] != lease.generation:
            raise ProtocolError("stale_generation")
        if "output" in message and (message["output"] != "web"
                                    or message["generation"] != lease.generation):
            raise ProtocolError("stale_generation")
        if kind == "state_ack":
            if message["revision"] > min(lease.pushed_revision, row["revision"]):
                raise ProtocolError("stale_revision")
            if message["revision"] < row["revision"]:
                # An in-flight ack may arrive after an administrator assigned a
                # newer URL. It says nothing about that URL's current rendering.
                self._touch(db, lease)
                return
            render = message.get("render", "unknown")
            if render == "ready_cooperative" and "render.cooperative-report" not in lease.capabilities:
                raise ProtocolError("capability_missing")
            if message["status"] == "applied":
                db.execute("UPDATE displays SET applied_revision=MAX(applied_revision,?),render_status=?,"
                           "last_error=? WHERE id=? AND workspace_id=?",
                           (message["revision"], render, message.get("error", ""),
                            lease.identity.surface_id, lease.identity.workspace_id))
            else:
                db.execute("UPDATE displays SET render_status=?,last_error=? WHERE id=? AND workspace_id=?",
                           (render, message.get("error", ""), lease.identity.surface_id,
                            lease.identity.workspace_id))
        elif kind == "heartbeat":
            if reply is not None:
                actions.append((reply, "heartbeat_ack", {"server_time": int(self.controller.clock())}))
        elif kind == "release":
            self._detach(lease, actions, "released")
        elif kind in ("command_received", "command_result"):
            grant = self.journal.receive(db, self._binding(lease), message)
            if grant is not None and reply is not None:
                actions.append((reply, "execute_grant", grant))
        else:
            raise ProtocolError("invalid_message")
        self._touch(db, lease)

    def _touch(self, db, lease):
        lease.seen = self.clock()
        db.execute("UPDATE displays SET last_seen=? WHERE id=? AND workspace_id=?",
                   (int(self.controller.clock()), lease.identity.surface_id, lease.identity.workspace_id))

    def handle(self, link, message) -> None:
        message = self._message(message)
        actions = []
        failure = None
        committed = False
        try:
            with self.lock, self.controller._write() as db:
                lease = self._links.get(link)
                if lease is None:
                    raise ProtocolError("stale_generation")
                row = self._row(db, lease.identity.workspace_id, lease.identity.surface_id) if db.execute(
                    "SELECT 1 FROM displays WHERE id=? AND workspace_id=?",
                    (lease.identity.surface_id, lease.identity.workspace_id)).fetchone() else None
                if row is not None:
                    self._sweep(db, lease.identity.workspace_id, lease.identity.surface_id, row["revision"])
                try:
                    self._handle(db, lease, message, actions)
                except (DisplayError, ProtocolError) as error:
                    if error.code in ("revoked", "session_expired"):
                        self._force_commands(db, lease.identity)
                        self._detach(lease, actions, error.code)
                    failure = error
            committed = True
            if failure is not None:
                raise failure
        finally:
            if committed:
                self._deliver(actions)

    def disconnected(self, link) -> None:
        with self.lock:
            lease = self._links.pop(link, None)
            if lease is not None and lease.link is link:
                lease.connected = False
                lease.link = None

    def check(self, link) -> bool:
        """Periodic socket check; it never refreshes the lease or the long session."""
        actions = []
        failure = None
        alive = False
        committed = False
        try:
            with self.lock, self.controller._write() as db:
                lease = self._links.get(link)
                if lease is not None:
                    try:
                        row = self._identity_row(db, lease.identity)
                        self._sweep(db, lease.identity.workspace_id, lease.identity.surface_id, row["revision"])
                    except DisplayError as error:
                        self._force_commands(db, lease.identity)
                        actions.append((link, "error", {"code": error.code}))
                        self._detach(lease, actions, error.code)
                        failure = error
                    else:
                        alive = self._active(lease) and row["generation"] == lease.generation
                        if not alive:
                            self._detach(lease, actions, "silence_timeout")
            committed = True
            if failure is not None:
                raise failure
            return alive
        finally:
            if committed:
                self._deliver(actions)

    def revoke(self, workspace_id, surface_id) -> bool:
        # Service revocation has its own SQLite transaction. Do not invert the lock
        # order by calling back into this hub while holding the controller lock.
        removed = self.service.revoke(workspace_id, surface_id)
        actions = []
        with self.lock:
            lease = self._leases.pop((workspace_id, surface_id), None)
            if lease is not None:
                if lease.link is not None:
                    actions.append((lease.link, "revoked", {"output": "web"}))
                self._detach(lease, actions, "revoked")
        self._deliver(actions)
        return removed

    def snapshot(self, workspace_id, surface_id) -> dict:
        with self.lock, self.controller._db() as db:
            row = self._row(db, workspace_id, surface_id)
            return json.loads(encode("snapshot", surfaces=[self._state(row, row["generation"])]))

    def validate_sync(self, instance, applied_revision, generation=None, messages=None) -> list[dict]:
        """Pure wire validation, also usable before an HTTP session is refreshed."""
        try:
            valid_instance = isinstance(instance, str) and str(uuid.UUID(instance)) == instance.lower()
        except ValueError:
            valid_instance = False
        if (not valid_instance or type(applied_revision) is not int
                or not 0 <= applied_revision <= MAX_SAFE_INTEGER
                or (generation is not None and (type(generation) is not int
                                                or not 1 <= generation <= MAX_SAFE_INTEGER))
                or not isinstance(messages if messages is not None else [], list)):
            raise DisplayError("invalid_message", 422)
        messages = [] if messages is None else messages
        if len(messages) > 64:
            raise DisplayError("message_too_large", 413)
        # Decode the whole batch before changing the lease or consuming any UUID.
        parsed = [self._message(message) for message in messages]
        if sum(len(json.dumps(message, ensure_ascii=False).encode("utf-8")) for message in parsed) > MAX_FRAME_BYTES:
            raise DisplayError("message_too_large", 413)
        return parsed

    def sync(self, identity, instance, applied_revision, generation=None, messages=None) -> dict:
        parsed = self.validate_sync(instance, applied_revision, generation, messages)
        reply = _BufferedReply()
        actions = []
        snapshot = None
        committed = False
        try:
            with self.lock:
                with self.controller._write() as db:
                    row = self._identity_row(db, identity)
                    old = self._leases.get(self._key(identity))
                    if old is not None and self._active(old) and old.instance != instance:
                        raise DisplayError("already_open", 409)
                    if generation is not None and generation != row["generation"]:
                        raise DisplayError("stale_generation", 409)
                    reuse = (old is not None and old.transport == "https" and self._active(old)
                             and old.generation == row["generation"])
                    next_generation = old.generation if reuse else self._next_generation(row)
                    ceiling = min(old.pushed_revision, row["revision"]) if reuse else row["revision"]
                    adopting = bool(row["restore_pending"])
                    row = self._adopt_revision(db, row, applied_revision)
                    if not adopting and applied_revision > ceiling:
                        raise DisplayError("stale_revision", 409)
                    if any("generation" in message and message["generation"] != next_generation for message in parsed):
                        raise DisplayError("stale_generation", 409)
                    self._sweep(db, identity.workspace_id, identity.surface_id, row["revision"])
                    if reuse:
                        lease = replace(old)
                    else:
                        # HTTPS's fixed shell profile is explicit: the implemented
                        # shell supports these three operations without coop rendering.
                        capabilities = tuple(json.loads(row["capabilities"])) if row["capabilities"] is not None else WEB_CAPABILITIES[:3]
                        lease = _Lease(identity, instance, next_generation, capabilities, None, "https",
                                       self.clock(), row["revision"])
                        db.execute("UPDATE displays SET generation=?,protocol_major=2,protocol_minor=0,capabilities=?,"
                                   "render_status='unknown' WHERE id=? AND workspace_id=?",
                                   (next_generation, json.dumps(capabilities), identity.surface_id, identity.workspace_id))
                        actions.append((reply, "welcome", self._welcome(row, lease)))
                    # Work on a draft lease until the generation and receipts commit.
                    lease.seen = self.clock()
                    db.execute("UPDATE displays SET last_seen=?,applied_revision=? WHERE id=? AND workspace_id=?",
                               (int(self.controller.clock()), applied_revision, identity.surface_id, identity.workspace_id))
                    for message in parsed:
                        # Any semantic error aborts the entire batch before its
                        # grants or draft lease can become visible to the client.
                        self._handle(db, lease, message, actions, reply)
                    lease.pushed_revision = row["revision"]
                    snapshot = json.loads(encode("snapshot", surfaces=[self._state(row, lease.generation)]))
                    if lease.connected:
                        self._resume_commands(db, row, lease, actions, reply)
                    actions.append((reply, "heartbeat_ack", {"server_time": int(self.controller.clock())}))
                if not reuse and old is not None:
                    closing = []
                    self._detach(old, closing, "replaced" if self._active(old) else "silence_timeout")
                    actions[:0] = closing
                self._leases[self._key(identity)] = lease
            committed = True
        finally:
            if committed:
                self._deliver(actions)
        return {"snapshot": snapshot, "messages": reply.messages}

    def observation(self, workspace_id, surface_id) -> dict:
        actions = []
        with self.lock, self.controller._write() as db:
            row = self._row(db, workspace_id, surface_id)
            lease = self._leases.get((workspace_id, surface_id))
            if lease is not None:
                try:
                    self._identity_row(db, lease.identity)
                except DisplayError as error:
                    self._force_commands(db, lease.identity)
                    if lease.link is not None:
                        actions.append((lease.link, "error", {"code": error.code}))
                    self._detach(lease, actions, error.code)
            presence = "online" if lease is not None and self._active(lease) else "offline"
            if lease is not None and lease.transport == "https" and lease.connected:
                age = self.clock() - lease.seen
                if 60 <= age < 120:
                    presence = "stale"
            result = {"presence": presence, "applied_revision": row["applied_revision"],
                    "render_status": row["render_status"], "generation": row["generation"],
                    "capabilities": json.loads(row["capabilities"] or "[]"),
                    "last_seen": row["last_seen"], "revision": row["revision"]}
        self._deliver(actions)
        return result

    def commands(self, workspace_id, surface_id) -> list[dict]:
        with self.lock, self.controller._write() as db:
            row = self._row(db, workspace_id, surface_id)
            self._sweep(db, workspace_id, surface_id, row["revision"])
            return [dict(row) for row in db.execute(
                "SELECT * FROM commands WHERE surface_id=? AND workspace_id=? ORDER BY created_at,command_id",
                (surface_id, workspace_id))]

    def command(self, workspace_id, surface_id, action, value=None, *,
                command_id=None, expected_revision=None) -> dict:
        if (expected_revision is not None and (type(expected_revision) is not int
                                               or not 0 <= expected_revision <= MAX_SAFE_INTEGER)):
            raise DisplayError("invalid_message", 422)
        actions = []
        committed = False
        try:
            with self.lock, self.controller._write() as db:
                row = self._row(db, workspace_id, surface_id)
                capabilities = json.loads(row["capabilities"] or "[]")
                action = "reload_content" if action == "refresh" else action
                if action in COMMAND_CAPABILITIES:
                    result = self._create_command(db, row, workspace_id, surface_id, action, value,
                                                command_id, expected_revision, capabilities, actions)
                else:
                    if action != "url" or "content.navigate" not in capabilities:
                        raise DisplayError("capability_missing", 409)
                    if expected_revision is not None and expected_revision != row["revision"]:
                        raise DisplayError("stale_revision", 409)
                    value = normalize_web_url(value, self.service.reader_origin, self.service.admin_origin)
                    revision = row["revision"] + 1
                    lease = self._leases.get((workspace_id, surface_id))
                    state = {"output": "web", "generation": row["generation"], "revision": revision,
                             "content": {"kind": "web_url", "url": value}}
                    # Even offline, a durable assignment must fit its future frame.
                    encode("state", **state)
                    db.execute("UPDATE displays SET url=?,revision=?,last_error='',render_status='unknown' "
                               "WHERE id=? AND workspace_id=?",
                               (value, revision, surface_id, workspace_id))
                    self._sweep(db, workspace_id, surface_id, revision)
                    if lease is not None and self._active(lease) and lease.link is not None:
                        lease.pushed_revision = revision
                        actions.append((lease.link, "state", state))
                    result = {"status": "pending", "revision": revision, "url": value}
            committed = True
            return result
        finally:
            if committed:
                self._deliver(actions)

    def _create_command(self, db, row, workspace_id, surface_id, action, value, command_id,
                        expected_revision, capabilities, actions):
        lease = None

        def resolve_binding():
            nonlocal lease
            lease = self._leases.get((workspace_id, surface_id))
            if lease is None or not self._active(lease):
                raise DisplayError("display_offline", 409)
            self._identity_row(db, lease.identity)
            return self._binding(lease)

        command, created = self.journal.create(
            db, row, action, value, command_id=command_id, expected_revision=expected_revision,
            capabilities=capabilities, resolve_binding=resolve_binding)
        if created and lease.link is not None:
            actions.append((lease.link, "command", self._command_message(command)))
        return command
