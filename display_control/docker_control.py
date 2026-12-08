"""Docker v2 domain operations over RemoteHub's sole authenticated registry.

This service owns neither credentials nor a second connection registry. Per-link
bindings describe only surfaces that RemoteHub has authenticated and attached.
Socket links queue their writes; every grant is published after its transaction.
"""

from __future__ import annotations

import json
import time
from dataclasses import dataclass, field

from .common import DisplayError, normalize_http_url
from .reader_protocol import (CLIENT_MESSAGES, HEARTBEAT_SECONDS, OFFLINE_AFTER_SECONDS,
                              ProtocolError, decode, encode)
from .remote import Hello
from .relay_protocol import BROKER_CAPABILITY, RELAY_AGENT_MESSAGES, relay_allowlist
from .security import AUTH_LOG
from .surface_control import CommandBinding, CommandJournal, adopt_revision, next_generation

DOCKER_CAPABILITIES = ("content.navigate", "content.reload", "display.power.on", "display.power.off")


@dataclass
class _Connection:
    hello: object
    seen: float
    opening: bool = True
    prepared: dict = field(default_factory=dict)
    blocked_codes: dict = field(default_factory=dict)
    controller_capabilities: tuple[str, ...] = ()


class DockerControl:
    def __init__(self, hub, *, clock=time.monotonic):
        self.hub = hub
        self.controller = hub.controller
        self.clock = clock
        self.commands = CommandJournal(self.controller.clock)

    def message_types(self, link):
        """Connection-local policy; the global v1/web/v2 sets stay closed.

        The registry and accepted welcome are authoritative. This path is also
        used for body frames, so it performs no SQLite access.
        """
        with self.hub.lock:
            state = link.docker
            if (not self.hub.relay_enabled or state is None or link.retired
                    or not self.check(link)):
                return CLIENT_MESSAGES
            attached = [output for output, ident in link.outputs.items()
                        if self.hub._links.get(ident) is link]
            extra = relay_allowlist(direction="agent", client_kind=state.hello.client_kind,
                                    authenticated=True, attached_outputs=attached,
                                    agent_capabilities=state.hello.connection_capabilities,
                                    controller_capabilities=state.controller_capabilities)
            return CLIENT_MESSAGES | extra

    def prepare(self, db, row, link, output):
        """Prepare an authenticated attachment inside its caller's transaction."""
        hello = link.docker.hello
        announcement = next(surface for surface in hello.surfaces if surface.output == output)
        row = adopt_revision(db, row, announcement.applied_revision)
        generation = next_generation(row)
        capabilities = tuple(cap for cap in DOCKER_CAPABILITIES if cap in announcement.capabilities)
        updated = dict(row, generation=generation, capabilities=json.dumps(capabilities),
                       protocol_major=2, protocol_minor=hello.protocol_minor,
                       application_version=hello.application_version, build_id=hello.build_id,
                       render_status="unknown")
        encode("state", **self.state(updated))
        db.execute("UPDATE displays SET generation=?,protocol_major=2,protocol_minor=?,"
                   "application_version=?,build_id=?,capabilities=?,last_seen=?,"
                   "applied_revision=MAX(applied_revision,?),render_status='unknown' "
                   "WHERE id=? AND workspace_id=? AND transport='remote'",
                   (generation, hello.protocol_minor, hello.application_version, hello.build_id,
                    json.dumps(capabilities), int(self.controller.clock()), announcement.applied_revision,
                    row["id"], row["workspace_id"]))
        binding = self.binding(updated, link)
        pending = self.commands.resume(db, updated, binding)
        return updated, binding, pending

    @staticmethod
    def binding(row, link):
        return CommandBinding(row["workspace_id"], row["id"], row["display_id"], row["generation"],
                              link.docker.hello.instance, tuple(json.loads(row["capabilities"] or "[]")))

    @staticmethod
    def state(row):
        result = {"output": row["display_id"], "generation": row["generation"],
                  "revision": row["revision"], "content": (
                      {"kind": "web_url", "url": row["url"]} if row["url"] else None)}
        if f"display.power.{row['power']}" in json.loads(row["capabilities"] or "[]"):
            result["power"] = row["power"]
        return result

    def publish(self, link):
        if link.docker.opening:
            return
        attached = []
        for output, ident in link.outputs.items():
            if self.hub._links.get(ident) is not link:
                continue
            prepared = link.docker.prepared.get(output)
            if prepared is not None:
                row = self.controller.row(prepared[1].workspace_id, ident)
                attached.append((row, prepared[1], prepared[2]))
        if not attached:
            return
        link.docker.controller_capabilities = ((BROKER_CAPABILITY,)
                                                if self.hub.relay_enabled else ())
        link.send("welcome", protocol_minor=0, server_time=int(self.controller.clock()),
                  heartbeat_seconds=HEARTBEAT_SECONDS, silence_seconds=OFFLINE_AFTER_SECONDS,
                  admin_origin=self.hub.public_url,
                  capabilities=list(link.docker.controller_capabilities), surfaces=[{
                      "output": row["display_id"], "surface_id": row["id"],
                      "generation": binding.generation, "capabilities": list(binding.capabilities)}
                      for row, binding, _ in attached])
        link.send("snapshot", surfaces=[self.state(row) for row, _, _ in attached])
        for row, _, pending in attached:
            self.hub._pushed[row["id"]] = row["revision"]
            for command in pending:
                link.send("command", **command)
            prepared = link.docker.prepared[row["display_id"]]
            link.docker.prepared[row["display_id"]] = (prepared[0], prepared[1], [])

    def accept(self, link, ip, hello):
        if hello.client_kind != "docker":
            raise ProtocolError("origin_refused")
        if any(not surface.screen_token and surface.applied_revision for surface in hello.surfaces):
            raise ProtocolError("stale_revision")
        legacy = Hello(hello.agent_id, hello.hostname, tuple(surface.output for surface in hello.surfaces),
                       {surface.output: surface.screen_token for surface in hello.surfaces if surface.screen_token},
                       hello.enrolment_token)
        with self.hub.lock:
            link.protocol_major = 2
            link.docker = _Connection(hello, self.clock())
            link.agent_id, link.hostname = hello.agent_id, hello.hostname
            authenticated, refused, waiting = [], [], []
            workspace = None
            for output in legacy.outputs:
                token = legacy.screen_tokens.get(output)
                if not token:
                    waiting.append(output)
                    continue
                resolved = self.hub._authenticate(token, output)
                if resolved is None or (workspace is not None and resolved[1] != workspace):
                    refused.append(output)
                else:
                    workspace = resolved[1]
                    authenticated.append((output, resolved[0], resolved[1]))
            # A stale/invalid announcement cannot replace any old receiver before
            # every authenticated output in this hello has committed its metadata.
            prepared = {}
            with self.controller._write() as db:
                for output, ident, owner in authenticated:
                    prepared[output] = self.hub._prepare_attachment(db, owner, ident, link, output)
            for output, ident, owner in authenticated:
                self.hub._attach(ident, link, output, owner, prepared=prepared[output], defer=True)
            for output in refused:
                link.refused += 1
                AUTH_LOG.warning("auth event=enrol_refused reason=screen_token ip=%s", ip)
                link.send("revoked", output=output)
            try:
                if waiting:
                    self.hub._enrol(link, ip, legacy, waiting)
            finally:
                link.docker.opening = False
                self.publish(link)
        return link.refused

    def check(self, link):
        with self.hub.lock:
            return (link.docker is not None and self.clock() - link.docker.seen < OFFLINE_AFTER_SECONDS
                    and self.hub.has_work(link))

    def retry_codes(self, link):
        for output, ip in tuple(link.docker.blocked_codes.items()):
            if output in link.outputs:
                link.docker.blocked_codes.pop(output, None)
            else:
                self.hub._open_request(link, ip, output, quiet=True)

    def _current(self, db, link, output):
        ident = link.outputs.get(output)
        prepared = link.docker.prepared.get(output)
        if ident is None or prepared is None or self.hub._links.get(ident) is not link:
            raise ProtocolError("stale_generation")
        binding = prepared[1]
        row = db.execute("SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='remote'",
                         (ident, binding.workspace_id)).fetchone()
        if row is None:
            raise DisplayError("revoked", 403)
        if row["generation"] != binding.generation or row["protocol_major"] != 2:
            raise ProtocolError("stale_generation")
        return row, binding

    def handle(self, link, message):
        message = decode(json.dumps(message, ensure_ascii=False, separators=(",", ":")),
                         self.message_types(link))
        kind = message["type"]
        if kind == "hello":
            raise ProtocolError("invalid_message")
        if kind in RELAY_AGENT_MESSAGES:
            with self.hub.lock:
                if kind not in self.message_types(link):
                    raise ProtocolError("relay_flow_violation")
                link.docker.seen = self.clock()
            # No hub lock or surface transaction is held on the data path.
            if kind == "relay.resources":
                if not self.hub.relay_service.announce(link, message["resources"]):
                    raise ProtocolError("relay_flow_violation")
            else:
                self.hub.relay.receive(link, message)
            return
        actions, failure = [], None
        with self.hub.lock:
            if not self.check(link):
                raise ProtocolError("stale_generation")
            if kind == "heartbeat":
                self.hub.heartbeat(link)
            elif kind == "release":
                self.hub.disconnect(link)
            else:
                with self.controller._write() as db:
                    row, binding = self._current(db, link, message["output"])
                    if message["generation"] != binding.generation:
                        raise ProtocolError("stale_generation")
                    self.commands.sweep(db, binding.workspace_id, binding.surface_id, row["revision"])
                    try:
                        if kind == "state_ack":
                            self._state_ack(db, link, row, binding, message)
                        elif kind in ("command_received", "command_result"):
                            grant = self.commands.receive(db, binding, message)
                            if grant is not None:
                                actions.append(("execute_grant", grant))
                        else:
                            raise ProtocolError("invalid_message")
                    except DisplayError as error:
                        failure = error
                if failure is None:
                    self.hub._touch(binding.surface_id)
            if failure is None:
                link.docker.seen = self.clock()
        for kind, fields in actions:
            with self.hub.lock:
                if (link.outputs.get(fields["output"]) is not None
                        and self.hub._links.get(link.outputs[fields["output"]]) is link):
                    link.send(kind, **fields)
        if failure is not None:
            raise failure

    def _state_ack(self, db, link, row, binding, message):
        revision = message["revision"]
        if revision > min(self.hub._pushed.get(row["id"], -1), row["revision"]):
            raise ProtocolError("stale_revision")
        if revision < row["revision"]:
            return
        render = message.get("render", "unknown")
        if render == "ready_cooperative" and "render.cooperative-report" not in binding.capabilities:
            raise ProtocolError("capability_missing")
        if message["status"] == "applied":
            db.execute("UPDATE displays SET applied_revision=MAX(applied_revision,?),render_status=?,last_error=? "
                       "WHERE id=? AND workspace_id=? AND transport='remote'",
                       (revision, render, message.get("error", ""), binding.surface_id, binding.workspace_id))
        else:
            db.execute("UPDATE displays SET render_status=?,last_error=? "
                       "WHERE id=? AND workspace_id=? AND transport='remote' AND revision=?",
                       (render, message.get("error", ""), binding.surface_id, binding.workspace_id, revision))

    def command(self, workspace_id, ident, action, value="", *, command_id=None, expected_revision=None):
        actions = []
        with self.hub.lock, self.controller._write() as db:
            row = db.execute("SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='remote'",
                             (ident, workspace_id)).fetchone()
            if row is None:
                raise DisplayError("unknown_display", 404)
            capabilities = tuple(json.loads(row["capabilities"] or "[]"))
            action = "reload_content" if action == "refresh" else action
            link = self.hub._links.get(ident)
            if action in ("reload_content", "reload_player"):
                def resolve_binding():
                    if link is None or getattr(link, "protocol_major", 1) != 2 or not self.check(link):
                        raise DisplayError("display_offline", 409)
                    if row["power"] != "on":
                        raise DisplayError("display_off", 409)
                    return self._current(db, link, row["display_id"])[1]
                result, created = self.commands.create(
                    db, row, action, value, command_id=command_id, expected_revision=expected_revision,
                    capabilities=capabilities, resolve_binding=resolve_binding)
                if created:
                    actions.append((link, "command", self.commands.message(result, row["display_id"])))
            else:
                if action == "url":
                    value = normalize_http_url(value)
                    capability = "content.navigate"
                elif action == "power" and value in ("on", "off"):
                    capability = f"display.power.{value}"
                else:
                    raise DisplayError("unknown_action", 404)
                if capability not in capabilities:
                    raise DisplayError("capability_missing", 409)
                if expected_revision is not None and expected_revision != row["revision"]:
                    raise DisplayError("stale_revision", 409)
                revision = row["revision"] + 1
                updated = dict(row, **{action: value, "revision": revision, "render_status": "unknown"})
                state = self.state(updated)
                encode("state", **state)
                if action == "url":
                    db.execute("UPDATE displays SET url=?,revision=?,last_error='',render_status='unknown' "
                               "WHERE id=? AND workspace_id=? AND transport='remote'",
                               (value, revision, ident, workspace_id))
                else:
                    db.execute("UPDATE displays SET power=?,revision=?,last_error='',render_status='unknown' "
                               "WHERE id=? AND workspace_id=? AND transport='remote'",
                               (value, revision, ident, workspace_id))
                self.commands.sweep(db, workspace_id, ident, revision)
                delivered = link is not None and getattr(link, "protocol_major", 1) == 2 and self.check(link)
                if delivered:
                    actions.append((link, "state", state))
                result = {"status": "sent" if delivered else "queued", "revision": revision}
        for receiver, kind, fields in actions:
            with self.hub.lock:
                if self.hub._links.get(ident) is receiver:
                    receiver.send(kind, **fields)
                    if kind == "state":
                        self.hub._pushed[ident] = result["revision"]
        return result
