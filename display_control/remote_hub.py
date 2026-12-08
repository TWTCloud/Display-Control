"""Controller side of the outbound channel: connection registry, enrolment and pushes.

Lock order is always hub, then controller. `Controller.command` and `Controller.revoke` therefore
call the hub without holding `Controller.lock`.

A display's workspace is set by whoever created the enrolment token or confirmed the code,
never by what the agent declares (spec lot 5 §3.2, rule 4). The hub reads a display without a
workspace only when the screen token, or the link it arrived on, already authenticates it."""

from __future__ import annotations

import secrets
import logging
import sqlite3
import threading
import uuid
from dataclasses import dataclass

from .common import DisplayError, normalize_http_url
from .entitlements import AllowAll, Entitlements
from .remote import (CODE_ALPHABET, CODE_LENGTH, ENROLMENT_TOKEN_SECONDS, HEARTBEAT_SECONDS,
                     MAX_ENROLMENT_TOKENS, MAX_PENDING, MAX_PENDING_PER_IP, OFFLINE_AFTER_SECONDS,
                     PENDING_SECONDS, PROTOCOL_VERSION, Hello, ProtocolError, normalize_code, parse_ack)
from .security import AUTH_LOG, token_hash
from .relay_broker import RelayBroker
from .relay_service import remove_display_rows
from .surface_control import CommandJournal, next_generation

# Heartbeats arrive every 20 s: writing each one to SQLite is needless; presence itself stays exact
# in memory.
LAST_SEEN_WRITE_SECONDS = 5
# v1 has no grant or retry: this deadline only bounds correlation of its receipt.
REFRESH_RECEIPT_SECONDS = 90
# MAX_ENROLMENT_TOKENS applies to each workspace; this bounds the table for all of them
# (spec lot 5 §5.4, Q12).
MAX_ENROLMENT_TOKENS_PER_INSTANCE = 1000
ENTITLEMENTS_LOG = logging.getLogger("display_control.entitlements")


class Link:
    """One agent connection as the hub sees it. `WsLink` (remote_socket.py) writes to a real
    socket; tests use a recording fake."""

    def __init__(self):
        # The server creates this identity for each connection. Never accepted from hello
        # or exposed as a new field on the frozen v1 wire protocol.
        self.instance = str(uuid.uuid4())
        self.agent_id = ""
        self.hostname = ""
        self.outputs: dict[str, str] = {}
        # Credentials refused so far, kept here because `accept` can raise after counting some.
        self.refused = 0
        # A mixed hello can keep serving authenticated outputs while a new batch
        # awaits capacity. Credentials stay only on this live link and every retry
        # checks their original expiration in SQLite before creating any output.
        self._enrolment_retry: tuple[str, tuple[str, ...]] | None = None
        self.protocol_major = 1
        self.docker = None
        self.retired = False

    def send(self, message_type: str, **fields) -> bool | None:
        raise NotImplementedError

    def close(self, reason: str = "") -> None:
        raise NotImplementedError


@dataclass
class Pending:
    """An agent waiting on its screen for someone to type its code in the dashboard."""
    code: str
    link: Link
    output: str
    hostname: str
    ip: str
    created: float
    expires: float


class RemoteHub:
    def __init__(self, controller, public_url: str, *, entitlements: Entitlements | None = None):
        self.controller = controller
        self.public_url = public_url.rstrip("/")
        self.clock = controller.clock
        self.entitlements = entitlements if entitlements is not None else AllowAll()
        self.lock = threading.RLock()
        self._links: dict[str, Link] = {}
        self._seen: dict[str, float] = {}
        self._last_seen_written: dict[str, float] = {}
        # Spec §10: an agent can only acknowledge what was sent to it.
        self._pushed: dict[str, int] = {}
        self._pending: dict[str, Pending] = {}
        # Ephemeral broker only. T5/T6 must install an approval resolver before
        # any request can open; the production capability remains unannounced.
        self.relay = RelayBroker()
        self.relay_enabled = False
        self.relay_domain = ""
        from .relay_service import RelayService
        self.relay_service = RelayService(self)
        self.relay.is_current = self.relay_service.is_current
        from .docker_control import DockerControl
        self.v2 = DockerControl(self)

    def accept_v2(self, link, ip, hello):
        return self.v2.accept(link, ip, hello)

    def handle_v2(self, link, message):
        return self.v2.handle(link, message)

    def create_enrolment_token(self, workspace_id: str) -> str:
        now = int(self.clock())
        with self.controller.lock, self.controller._db() as db:
            db.execute("DELETE FROM enrolment_tokens WHERE expires_at <= ? OR used_at IS NOT NULL",
                       (now,))
            if db.execute("SELECT COUNT(*) FROM enrolment_tokens WHERE workspace_id = ?",
                          (workspace_id,)).fetchone()[0] >= MAX_ENROLMENT_TOKENS:
                raise DisplayError("too_many_enrolment_tokens", 429)
            if (db.execute("SELECT COUNT(*) FROM enrolment_tokens").fetchone()[0]
                    >= MAX_ENROLMENT_TOKENS_PER_INSTANCE):
                raise DisplayError("enrolment_busy", 429)
            token = secrets.token_urlsafe(32)
            db.execute("INSERT INTO enrolment_tokens (id_hash, expires_at, workspace_id) "
                       "VALUES (?, ?, ?)", (token_hash(token), now + ENROLMENT_TOKEN_SECONDS,
                                            workspace_id))
        return token

    def _enrolment_workspace(self, link: Link, token: str, *, db) -> str | None:
        """Resolve the authenticated workspace without consuming its capability."""
        now = int(self.clock())
        row = db.execute(
            "SELECT workspace_id FROM enrolment_tokens "
            "WHERE id_hash=? AND used_at IS NULL AND expires_at > ?",
            (token_hash(token), now)).fetchone()
        if row is None or self._link_workspaces(link) - {row["workspace_id"]}:
            return None
        return row["workspace_id"]

    def accept(self, link: Link, ip: str, hello: Hello) -> int:
        """Answers a hello. Returns how many credentials were refused, for the rate limiter."""
        refused = 0
        with self.lock:
            link.agent_id, link.hostname = hello.agent_id, hello.hostname
            link.send("welcome", v=PROTOCOL_VERSION, heartbeat_seconds=HEARTBEAT_SECONDS)
            to_enrol = []
            for output in hello.outputs:
                token = hello.screen_tokens.get(output)
                if not token:
                    to_enrol.append(output)
                    continue
                authenticated = self._authenticate(token, output)
                if (authenticated is None or
                        self._link_workspaces(link) - {authenticated[1]}):
                    refused += 1
                    link.refused += 1
                    AUTH_LOG.warning("auth event=enrol_refused reason=screen_token ip=%s", ip)
                    link.send("revoked", output=output)
                else:
                    self._attach(authenticated[0], link, output, authenticated[1])
            if to_enrol:
                refused += self._enrol(link, ip, hello, to_enrol)
        return refused

    def _authenticate(self, token: str, output: str) -> tuple[str, str] | None:
        with self.controller.lock, self.controller._db() as db:
            row = db.execute("SELECT id, workspace_id FROM displays WHERE transport='remote' "
                             "AND screen_token_hash=? AND display_id=?",
                             (token_hash(token), output)).fetchone()
        return (row["id"], row["workspace_id"]) if row else None

    def _enrol(self, link: Link, ip: str, hello: Hello, outputs: list[str]) -> int:
        refused = 0
        if hello.enrolment_token:
            try:
                created = self._enrol_outputs(link, outputs, None,
                                              enrolment_token=hello.enrolment_token)
            except DisplayError as error:
                # Capacity and storage failures are not invalid authentication. In
                # particular they must not consume the capability or open fallback codes.
                link.send("error", code=error.code)
                if link.outputs:
                    link._enrolment_retry = (hello.enrolment_token, tuple(outputs))
                return 0
            if created is not None:
                return 0
            AUTH_LOG.warning("auth event=enrol_refused reason=enrolment_token ip=%s", ip)
            link.send("error", code="enrolment_token_invalid")
            refused = 1
            link.refused += 1
        for output in outputs:
            self._open_request(link, ip, output)
        return refused

    def _new_code(self) -> str:
        while True:
            code = "".join(secrets.choice(CODE_ALPHABET) for _ in range(CODE_LENGTH))
            if code not in self._pending:
                return code

    def _open_request(self, link: Link, ip: str, output: str, *, quiet=False) -> None:
        now = self.clock()
        live = [pending for pending in self._pending.values() if pending.expires > now]
        if (len(live) >= MAX_PENDING or
                sum(1 for pending in live if pending.ip == ip) >= MAX_PENDING_PER_IP):
            if link.protocol_major == 2 and link.outputs:
                # Refusing a new output must not tear down its authenticated
                # siblings. The hello bounds this retry map to sixteen outputs.
                link.docker.blocked_codes[output] = ip
                if not quiet:
                    link.send("error", code="too_many_pending")
                return
            raise ProtocolError("too_many_pending")
        pending = Pending(self._new_code(), link, output, link.hostname, ip, now,
                          now + PENDING_SECONDS)
        self._pending[pending.code] = pending
        if link.protocol_major == 2:
            link.docker.blocked_codes.pop(output, None)
        extra = {"admin_origin": self.public_url, "server_time": int(now)} if link.protocol_major == 2 else {}
        link.send("code", output=output, code=pending.code, expires_at=int(pending.expires), **extra)

    def _renew_codes(self, link: Link) -> None:
        now = self.clock()
        for pending in [item for item in self._pending.values()
                        if item.link is link and item.expires <= now]:
            del self._pending[pending.code]
            self._open_request(link, pending.ip, pending.output)

    def find_request(self, code: str) -> Pending | None:
        with self.lock:
            pending = self._pending.get(normalize_code(code))
            if pending is None or pending.expires <= self.clock():
                return None
            return pending

    def claimable(self, workspace_id: str, code: str) -> Pending | None:
        """The request behind a code, unless its link already serves another workspace: one link,
        one workspace (spec lot 5 §3.2, rule 6, Q14). Refused like an unknown code."""
        with self.lock:
            pending = self.find_request(code)
            if pending is None or self._link_workspaces(pending.link) - {workspace_id}:
                return None
            return pending

    def _link_workspaces(self, link: Link) -> set[str]:
        with self.controller.lock, self.controller._db() as db:
            return {row["workspace_id"] for ident in link.outputs.values()
                    for row in db.execute("SELECT workspace_id FROM displays WHERE id = ?",
                                          (ident,))}

    def claim(self, workspace_id: str, code: str) -> dict:
        with self.lock:
            pending = self.claimable(workspace_id, code)
            if pending is None:
                raise DisplayError("invalid_enrolment_code", 403)
            (ident,) = self._enrol_outputs(pending.link, [pending.output], workspace_id,
                                           pending_code=pending.code)
            return self.controller.row(workspace_id, ident)

    def _enrol_outputs(self, link: Link, outputs: list[str], workspace_id: str | None, *,
                      enrolment_token: str = "", pending_code: str = "") -> list[str] | None:
        route = "token" if enrolment_token else "code"
        try:
            # The caller holds hub.lock. This reservation serializes the whole batch
            # with both other enrolments and operator commands in another process.
            with self.controller._write() as db:
                if enrolment_token:
                    workspace_id = self._enrolment_workspace(link, enrolment_token, db=db)
                    if workspace_id is None:
                        return None
                replacing = {output: [row["id"] for row in db.execute(
                    "SELECT id FROM displays WHERE transport='remote' AND agent_id=? "
                    "AND display_id=? AND workspace_id=?",
                    (link.agent_id, output, workspace_id))] for output in outputs}
                decision = self.entitlements.decide_new_screens(
                    workspace_id, len(outputs), sum(map(len, replacing.values())), db=db)
                if not decision.allowed:
                    if decision.code != "entitlements_unavailable":
                        ENTITLEMENTS_LOG.info(
                            "entitlement event=screen_denied reason=%s workspace=%s "
                            "limit=%s used=%s route=%s", decision.code, workspace_id,
                            decision.limit, decision.used, route)
                    raise DisplayError(decision.code,
                                       503 if decision.code == "entitlements_unavailable" else 403)
                if enrolment_token:
                    now = int(self.clock())
                    used = db.execute(
                        "UPDATE enrolment_tokens SET used_at=? WHERE workspace_id=? "
                        "AND id_hash=? AND used_at IS NULL AND expires_at > ?",
                        (now, workspace_id, token_hash(enrolment_token), now))
                    if used.rowcount != 1:
                        return None
                created = [self._create_display(link, output, workspace_id, db=db,
                                                 replaced=replacing[output])
                           for output in outputs]
                prepared = {output: self._prepare_attachment(db, workspace_id, ident, link, output)
                            for output, (ident, _, _) in zip(outputs, created)}
        except sqlite3.Error as error:
            if not isinstance(self.entitlements, AllowAll):
                ENTITLEMENTS_LOG.warning("entitlement event=entitlements_error workspace=%s "
                                         "error=%s", workspace_id or "unknown",
                                         type(error).__name__)
            raise DisplayError("entitlements_unavailable", 503) from None
        # All effects are after commit. A rejected or rolled-back batch leaves the
        # old links and the pending code exactly as they were.
        if pending_code:
            del self._pending[pending_code]
        for old in (ident for group in replacing.values() for ident in group):
            stale = self._drop(old, workspace_id=workspace_id)
            if stale is not None and stale is not link:
                self._retire_link(stale)
        link.send("enrolled", screens=[
            {"output": output, "screen_token": token, "success_url": success_url}
            for output, (_, token, success_url) in zip(outputs, created)])
        for output, (ident, _, _) in zip(outputs, created):
            self._attach(ident, link, output, workspace_id, prepared=prepared[output], defer=True)
            AUTH_LOG.info("auth event=enrol_ok display=%s", ident)
        if link.protocol_major == 2:
            self.v2.publish(link)
        return [ident for ident, _, _ in created]

    def _create_display(self, link: Link, output: str, workspace_id: str, *,
                        db, replaced: list[str]) -> tuple[str, str, str]:
        """Returns (display id, screen token, success URL)."""
        ident, token = str(uuid.uuid4()), secrets.token_urlsafe(40)
        ticket = secrets.token_urlsafe(32)
        label = f"{link.hostname or 'écran distant'} · {output}"[:100]
        for old in replaced:
            remove_display_rows(db, workspace_id, old)
            db.execute("DELETE FROM commands WHERE surface_id=? AND workspace_id=?",
                       (old, workspace_id))
            db.execute("DELETE FROM displays WHERE id=? AND workspace_id=?", (old, workspace_id))
        db.execute(
            "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,"
            "token,state,transport,screen_token_hash,agent_id,last_seen,workspace_id) "
            "VALUES (?,?,?,?,?,?,NULL,'paired','remote',?,?,?,?)",
            (ident, "", "", output, label, ticket, token_hash(token), link.agent_id,
             int(self.clock()), workspace_id))
        return ident, token, f"{self.public_url}/pairing/success/{ticket}"

    def _prepare_attachment(self, db, workspace_id, ident, link, output):
        row = db.execute("SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='remote'",
                         (ident, workspace_id)).fetchone()
        if row is None or row["display_id"] != output:
            raise ProtocolError("revoked")
        if link.protocol_major == 2:
            return self.v2.prepare(db, row, link, output)
        generation = next_generation(row)
        db.execute("UPDATE displays SET generation=?,protocol_major=1,protocol_minor=NULL,"
                   "application_version=NULL,build_id=NULL,capabilities=NULL,render_status='unknown',last_seen=? "
                   "WHERE id=? AND workspace_id=? AND transport='remote'",
                   (generation, int(self.clock()), ident, workspace_id))
        CommandJournal(self.clock).force(db, workspace_id, ident)
        return dict(row, generation=generation, protocol_major=1), None, []

    def _attach(self, ident: str, link: Link, output: str, workspace_id: str, *,
                prepared=None, defer=False) -> None:
        if prepared is None:
            with self.controller._write() as db:
                prepared = self._prepare_attachment(db, workspace_id, ident, link, output)
        previous = self._links.get(ident)
        self._links[ident] = link
        self._pushed.pop(ident, None)
        link.outputs[output] = ident
        self._seen[ident] = self.clock()
        self._last_seen_written[ident] = self._seen[ident]
        if link.protocol_major == 2:
            link.docker.prepared[output] = prepared
        if previous is not None and previous is not link:
            self._retire_link(previous)
        AUTH_LOG.info("auth event=agent_connected display=%s", ident)
        if link.protocol_major == 1:
            self.push_state(ident)
        elif not defer:
            self.v2.publish(link)

    def _retire_link(self, link):
        # These codes and deferred credentials belong to the old connection,
        # not to its self-declared agent id. Invalidate before asynchronous close.
        link.retired = True
        self.relay.disconnect(link)
        for code in [code for code, pending in self._pending.items() if pending.link is link]:
            del self._pending[code]
        link._enrolment_retry = None
        if link.docker is not None:
            link.docker.blocked_codes.clear()
        link.close("replaced")

    def _drop(self, ident: str, *, workspace_id: str) -> Link | None:
        self.relay.invalidate(workspace_id=workspace_id, consumer_id=ident)
        self._seen.pop(ident, None)
        self._last_seen_written.pop(ident, None)
        self._pushed.pop(ident, None)
        link = self._links.pop(ident, None)
        if link is not None:
            link.outputs = {output: known for output, known in link.outputs.items()
                            if known != ident}
            # Conservatively retire this provider's in-flight requests on any
            # attachment removal, including when another output still exists.
            self.relay.disconnect(link)
        return link

    def _touch(self, ident: str) -> None:
        now = self._seen[ident] = self.clock()
        if now - self._last_seen_written.get(ident, float("-inf")) < LAST_SEEN_WRITE_SECONDS:
            return
        self._last_seen_written[ident] = now
        with self.controller.lock, self.controller._db() as db:
            db.execute("UPDATE displays SET last_seen=? WHERE id=?", (int(now), ident))

    def push_state(self, ident: str) -> bool:
        with self.lock:
            link = self._links.get(ident)
            if link is None:
                return False
            row = self.controller.row_unscoped(ident)
            if link.protocol_major == 2:
                link.send("state", **self.v2.state(row))
            else:
                link.send("state", output=row["display_id"], revision=row["revision"],
                          url=row["url"], power=row["power"])
            self._pushed[ident] = row["revision"]
            return True

    def heartbeat(self, link: Link) -> None:
        with self.lock:
            for ident in link.outputs.values():
                if self._links.get(ident) is link:
                    self._touch(ident)
            self._renew_codes(link)
            self._retry_enrolment(link)
            if link.protocol_major == 2:
                self.v2.retry_codes(link)
        extra = {"server_time": int(self.clock())} if link.protocol_major == 2 else {}
        link.send("heartbeat_ack", **extra)

    def _retry_enrolment(self, link: Link) -> None:
        if link._enrolment_retry is None:
            return
        if not link.outputs:
            link._enrolment_retry = None
            return
        token, outputs = link._enrolment_retry
        try:
            created = self._enrol_outputs(link, list(outputs), None, enrolment_token=token)
        except DisplayError:
            return  # The initial refusal was reported; keep existing outputs and retry later.
        link._enrolment_retry = None
        if created is None:
            # Raising capacity must never extend an expired/consumed bearer token.
            # Fresh enrolment credentials are required; current screens keep their link.
            link.send("error", code="enrolment_token_invalid")

    def disconnect(self, link: Link) -> None:
        with self.lock:
            link.retired = True
            self.relay.disconnect(link)
            for ident in list(link.outputs.values()):
                if self._links.get(ident) is link:
                    del self._links[ident]
                    self._pushed.pop(ident, None)
                    AUTH_LOG.info("auth event=agent_disconnected display=%s", ident)
            for code in [code for code, pending in self._pending.items() if pending.link is link]:
                del self._pending[code]
            link.outputs = {}
            link._enrolment_retry = None

    def has_work(self, link: Link) -> bool:
        """Whether the link serves an attached output or waits for its code to be typed in."""
        with self.lock:
            return bool(link.outputs) or any(item.link is link for item in self._pending.values())

    def online(self, ident: str) -> bool:
        with self.lock:
            link = self._links.get(ident)
            if link is not None and link.protocol_major == 2:
                return self.v2.check(link)
            return (ident in self._links and
                    self.clock() - self._seen.get(ident, 0) < OFFLINE_AFTER_SECONDS)

    def applied(self, workspace_id: str, ident: str) -> int:
        row = self.controller.row(workspace_id, ident)
        if row["transport"] != "remote":
            raise DisplayError("unknown_display", 404)
        return row["applied_revision"]

    def last_refresh(self, workspace_id: str, ident: str) -> dict | None:
        """Return the last inserted refresh, even if the wall clock moved backwards."""
        with self.lock, self.controller._write() as db:
            row = self.controller.row(workspace_id, ident)
            if row["transport"] != "remote":
                raise DisplayError("unknown_display", 404)
            if row["protocol_major"] == 2:
                self.v2.commands.sweep(db, workspace_id, ident, row["revision"])
            result = db.execute(
                "SELECT command_id,status,error,created_at,result_at,target_revision FROM commands "
                "WHERE surface_id=? AND workspace_id=? AND action=? "
                "ORDER BY rowid DESC LIMIT 1", (ident, workspace_id,
                    "reload_content" if row["protocol_major"] == 2 else "refresh")).fetchone()
        return dict(result) if result else None

    def command(self, workspace_id: str, ident: str, action: str, value: str = "") -> dict:
        with self.lock:
            row = self.controller.row(workspace_id, ident)
            if row["protocol_major"] == 2:
                return self.v2.command(workspace_id, ident, action, value)
            return self._legacy_command(workspace_id, ident, action, value)

    def _legacy_command(self, workspace_id: str, ident: str, action: str, value: str = "") -> dict:
        self.controller.row(workspace_id, ident)
        if action == "url":
            value = normalize_http_url(value)
        elif action == "power":
            if value not in ("on", "off"):
                raise DisplayError("invalid_power", 422)
        elif action == "refresh":
            return self._refresh(workspace_id, ident)
        else:
            raise DisplayError("unknown_action", 404)
        with self.lock:
            with self.controller.lock, self.controller._db() as db:
                # `action` is "url" or "power" here: a fixed column name, never user input.
                db.execute(f"UPDATE displays SET {action}=?, revision=revision+1, last_error='' "
                           "WHERE id=? AND workspace_id=?", (value, ident, workspace_id))
            delivered = self.push_state(ident)
            revision = self.controller.row(workspace_id, ident)["revision"]
        return {"status": "sent" if delivered else "queued", "revision": revision}

    def _refresh(self, workspace_id: str, ident: str) -> dict:
        with self.lock:
            with self.controller._write() as db:
                row = db.execute("SELECT * FROM displays WHERE id=? AND workspace_id=? "
                                 "AND transport='remote'", (ident, workspace_id)).fetchone()
                if row is None:
                    raise DisplayError("unknown_display", 404)
                if row["power"] != "on":
                    raise DisplayError("display_off", 409)
                link = self._links.get(ident)
                if (not self.online(ident) or link is None or
                        link.outputs.get(row["display_id"]) != ident):
                    raise DisplayError("display_offline", 409)
                command_id, now = str(uuid.uuid4()), int(self.clock())
                db.execute(
                    "INSERT INTO commands (surface_id,command_id,workspace_id,action,"
                    "target_revision,generation,instance,status,created_at,expires_at) "
                    "VALUES (?,?,?,'refresh',?,?,?,'unknown',?,?)",
                    (ident, command_id, workspace_id, row["revision"], row["generation"],
                     link.instance, now, now + REFRESH_RECEIPT_SECONDS))
            # A crash or socket failure after commit leaves the result unknown. There is
            # deliberately no pending queue to drain on this or any later connection.
            link.send("command", output=row["display_id"], command_id=command_id, action="refresh")
        return {"status": "sent"}

    def revoke(self, workspace_id: str, ident: str) -> None:
        row = self.controller.row(workspace_id, ident)
        with self.lock:
            with self.controller._write() as db:
                remove_display_rows(db, workspace_id, ident)
                db.execute("DELETE FROM commands WHERE surface_id=? AND workspace_id=?",
                           (ident, workspace_id))
                db.execute("DELETE FROM displays WHERE id=? AND workspace_id=?",
                           (ident, workspace_id))
            link = self._drop(ident, workspace_id=workspace_id)
            if link is not None:
                link.send("revoked", output=row["display_id"])
        AUTH_LOG.info("auth event=screen_revoked display=%s", ident)

    def handle(self, link: Link, message: dict) -> None:
        if message["type"] == "heartbeat":
            self.heartbeat(link)
        elif message["type"] == "ack":
            self._record_ack(link, parse_ack(message))
        else:
            raise ProtocolError("invalid_message")

    def _record_ack(self, link: Link, ack) -> None:
        with self.lock:
            ident = link.outputs.get(ack.output)
            if ident is None or self._links.get(ident) is not link:
                return
            if ack.command_id is None and ack.revision > self._pushed.get(ident, -1):
                return
            with self.controller._write() as db:
                # This identity was authenticated on the still-active link above. The
                # write reservation keeps its generation stable while correlating results.
                try:
                    row = self.controller.row_unscoped(ident)
                except DisplayError:
                    return  # Account deletion may have committed before its post-commit _drop.
                if row["transport"] != "remote" or row["display_id"] != ack.output:
                    return
                if ack.command_id is not None:
                    # A v1 refresh reports its local revision, which can differ after a
                    # restore. It confirms this command only, never an applied state.
                    now = int(self.clock())
                    db.execute(
                        "UPDATE commands SET status=?,error=?,result_at=? "
                        "WHERE surface_id=? AND command_id=? AND workspace_id=? "
                        "AND action='refresh' AND instance=? AND generation=? "
                        "AND status='unknown' AND expires_at>?",
                        (ack.status, ack.error, now, ident, ack.command_id, row["workspace_id"],
                         link.instance, row["generation"], now))
                elif ack.status == "applied":
                    db.execute("UPDATE displays SET applied_revision=MAX(applied_revision,?), "
                               "last_error=CASE WHEN revision=? THEN '' ELSE last_error END "
                               "WHERE id=? AND workspace_id=? AND transport='remote'",
                               (ack.revision, ack.revision, ident, row["workspace_id"]))
                else:
                    db.execute("UPDATE displays SET last_error=? "
                               "WHERE id=? AND workspace_id=? AND transport='remote' AND revision=?",
                               (ack.error, ident, row["workspace_id"], ack.revision))
