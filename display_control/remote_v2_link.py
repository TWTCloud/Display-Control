"""Docker v2 client, with a single-socket compatibility fallback to explicit v1.

The wire codec grants no identity: an accepted welcome binds only outputs whose
tokens this agent already holds. Persisted receipts and executing transitions
live in AgentState's separate remote journal, before any display effect.
"""

from __future__ import annotations

import hashlib
import logging
import random
import socket
import ssl
import threading
import time
import uuid
from pathlib import Path

from simple_websocket import ConnectionClosed
from simple_websocket.errors import ConnectionError, SimpleWebsocketError

from . import __version__
from .agent import AgentState, REMOTE_V2_CAPABILITIES
from .common import normalize_public_url
from .reader_protocol import (CONTROLLER_MESSAGES, HEARTBEAT_SECONDS, LINK_SILENCE_SECONDS,
                              MAX_FRAME_BYTES, MAX_SURFACES, PROTOCOL_MINOR, WS_PATH, decode,
                              encode, welcome_connection_capabilities)
from .relay_protocol import (PROVIDE_CAPABILITY, RelayRequestError, relay_allowlist)
from .relay_provider import RelayProvider
from .remote import ProtocolError
from .remote_connector import Client
from .remote_link import HANDSHAKE_TIMEOUT, NO_OUTPUT_WAIT_SECONDS, RemoteLink
from .socket_outbox import SocketOutbox
from .socket_writes import WriteSocket as _WriteSocket

LOG = logging.getLogger("display_control.remote")
FALLBACK_SECONDS = 3600
MAX_BACKOFF_SECONDS = 30
MAX_AGENT_QUEUED_FRAMES = 128


class _Connection:
    """Provider lifetime belongs to one socket, including its emitter gate."""

    def __init__(self, outbox):
        self.outbox = outbox
        self.relay_session = None
        self.relay_messages = frozenset()
        self.emitter_open = threading.Event()

    def cancel_provider(self):
        self.emitter_open.clear()
        self.relay_messages = frozenset()
        session, self.relay_session = self.relay_session, None
        if session is not None:
            session.cancel_all()


def _build_id() -> str:
    digest = hashlib.sha256(__version__.encode("utf-8"))
    for name in ("agent.py", "remote_v2_link.py", "remote_connector.py", "reader_protocol.py",
                 "relay_config.py", "relay_provider.py", "relay_policy.py", "relay_catalogue.py",
                 "relay_protocol.py", "relay_fetch.py", "relay_headers.py", "socket_outbox.py",
                 "socket_writes.py"):
        digest.update(Path(__file__).with_name(name).read_bytes())
    return digest.hexdigest()


class NegotiatingRemoteLink:
    def __init__(self, state: AgentState, remote_url: str, enrolment_token: str = "",
                 ssl_context: ssl.SSLContext | None = None):
        origin = normalize_public_url(remote_url, "DISPLAY_REMOTE_URL")
        if not origin:
            raise ValueError("remote origin required")
        self.state = state
        self._origin = origin
        self.url = "wss://" + origin.removeprefix("https://") + WS_PATH
        self.enrolment_token = enrolment_token
        self.ssl_context = ssl_context or ssl.create_default_context()
        self.instance = str(uuid.uuid4())
        self.build_id = _build_id()
        self._stop = threading.Event()
        self._ws = None
        self._outbox = None
        self._connection = None
        self._fallback_until = 0.0
        self._token_refused = False
        self._bindings: dict[str, dict] = {}
        self._synced: set[tuple[str, int]] = set()
        self._advertised = {name: REMOTE_V2_CAPABILITIES for name in state.remote_outputs()}
        self._server_anchor: tuple[float, float] | None = None
        self._legacy = RemoteLink(state, origin, enrolment_token, self.ssl_context)
        self._legacy._stop = self._stop
        configuration = getattr(state, "relay_configuration", None)
        self._provider = None
        if configuration is not None and configuration.configured is True:
            try:
                self._provider = RelayProvider(configuration)
            except Exception as error:
                # Optional network execution must not disable pairing/control.
                # No exception value can reveal a private resource definition.
                LOG.warning("relay provider unavailable class=%s", type(error).__name__)
        self._connection_capabilities = (PROVIDE_CAPABILITY,) if self._provider is not None else ()

    def start(self) -> threading.Thread:
        thread = threading.Thread(target=self.run_forever, daemon=True, name="remote-link-v2")
        thread.start()
        return thread

    def stop(self) -> None:
        self._stop.set()
        self._legacy.stop()
        connection = self._connection
        if connection is not None:
            connection.cancel_provider()
        outbox = self._outbox
        if outbox is not None:
            outbox.send(encode("release"))
            outbox.close()

    def run_forever(self) -> None:
        delay = 1.0
        try:
            while not self._stop.is_set():
                if not self.state.remote_outputs():
                    self._stop.wait(NO_OUTPUT_WAIT_SECONDS)
                    continue
                try:
                    useful = self._session()
                except Exception as error:
                    # No exception message: it can contain credentials or content URLs.
                    LOG.warning("remote v2 link lost: %s", type(error).__name__)
                    useful = False
                delay = 1.0 if useful else min(delay * 2, MAX_BACKOFF_SECONDS)
                self._stop.wait(delay * random.uniform(0.5, 1.0))
        finally:
            if self._provider is not None:
                self._provider.shutdown(timeout=6)

    def _hello(self) -> str:
        outputs, tokens = self.state.remote_outputs(), self.state.remote_tokens()
        if len(outputs) > MAX_SURFACES:
            raise ProtocolError("invalid_message")
        self._advertised = {name: REMOTE_V2_CAPABILITIES for name in outputs}
        surfaces = []
        with self.state.lock:
            for output, capabilities in self._advertised.items():
                surface = {"output": output, "capabilities": list(capabilities),
                           "applied_revision": self.state.displays[output]["revision"]}
                if output in tokens:
                    surface["screen_token"] = tokens[output]
                surfaces.append(surface)
        hostname = socket.gethostname().encode("utf-8", "replace")[:100].decode("utf-8", "ignore")
        hostname = "".join(char for char in hostname if char.isprintable())
        fields = {"protocol_minor": PROTOCOL_MINOR, "client_kind": "docker",
                  "application_version": __version__, "build_id": self.build_id,
                  "instance": self.instance, "agent_id": self.state.agent_id,
                  "hostname": hostname, "surfaces": surfaces}
        if self._connection_capabilities:
            fields["capabilities"] = list(self._connection_capabilities)
        if (self.enrolment_token and not self._token_refused
                and any(output not in tokens for output in self._advertised)):
            fields["enrolment_token"] = self.enrolment_token
        return encode("hello", **fields)

    def _server_now(self) -> float:
        if self._server_anchor is None:
            return float("nan")
        server_time, seen_at = self._server_anchor
        return server_time + time.monotonic() - seen_at

    def _session(self) -> bool:
        if time.monotonic() < self._fallback_until:
            # _session is synchronous: the v2 socket has already been closed in
            # its finally block before the legacy connector can open another.
            self.state.remote_admin_origin = ""
            return self._legacy._session()
        self._bindings.clear()
        self._synced.clear()
        self._server_anchor = None
        self.state.clear_remote_v2_pending()
        ws = outbox = connection = None
        try:
            try:
                ws = Client.connect(self.url, max_message_size=MAX_FRAME_BYTES,
                                    ssl_context=self.ssl_context,
                                    handshake_timeout=HANDSHAKE_TIMEOUT)
            except ConnectionError as error:
                if error.status_code != 404:
                    raise
                self._fallback_until = time.monotonic() + FALLBACK_SECONDS
                return False
            ws.sock.settimeout(None)
            if not isinstance(ws.sock, _WriteSocket):
                ws.sock = _WriteSocket(ws.sock)
            outbox = SocketOutbox(ws, max_queued=MAX_AGENT_QUEUED_FRAMES,
                                  write_timeout=5, name="agent-v2-writer")
            connection = _Connection(outbox)
            self._ws = ws
            self._outbox, self._connection = outbox, connection
            if self._stop.is_set():
                return False
            started = time.monotonic()
            welcomed = acknowledged = False
            outbox.send(self._hello())
            last_heartbeat = last_frame = time.monotonic()
            try:
                while not self._stop.is_set() and not outbox.closed_event.is_set():
                    now = time.monotonic()
                    # The independent silence deadline wakes at 45 s even when
                    # the next 20-second heartbeat would only wake at 60 s.
                    wait = min(HEARTBEAT_SECONDS - (now - last_heartbeat),
                               LINK_SILENCE_SECONDS - (now - last_frame))
                    if wait <= 0:
                        if now - last_frame >= LINK_SILENCE_SECONDS:
                            break
                        outbox.send(encode("heartbeat"))
                        last_heartbeat = now
                        continue
                    raw = ws.receive(timeout=wait)
                    now = time.monotonic()
                    if self._stop.is_set():
                        break
                    if raw is not None:
                        try:
                            message = decode(raw, CONTROLLER_MESSAGES | connection.relay_messages)
                        except RelayRequestError as error:
                            # The RID and frame shape are valid; refuse semantics
                            # without dispatching any network work to the provider.
                            session = connection.relay_session
                            if session is not None:
                                session.refuse(error.rid, "bad_request")
                            message = None
                        last_frame = self.state.link_seen = now
                        if message is not None:
                            welcomed = welcomed or message["type"] == "welcome"
                            acknowledged = acknowledged or message["type"] == "heartbeat_ack"
                            if self._handle(outbox, message, connection):
                                break
                    if now - last_frame >= LINK_SILENCE_SECONDS:
                        break
                    if now - last_heartbeat >= HEARTBEAT_SECONDS:
                        outbox.send(encode("heartbeat"))
                        last_heartbeat = now
            except (ConnectionClosed, OSError) as error:
                LOG.info("remote v2 link closed: %s", type(error).__name__)
            return welcomed and (acknowledged or time.monotonic() - started >= HEARTBEAT_SECONDS)
        except ProtocolError:
            if outbox is not None:
                outbox.close("protocol_error")
            raise
        finally:
            if connection is not None:
                connection.cancel_provider()
            self._ws = None
            self._outbox = self._connection = None
            self.state.clear_remote_v2_pending()
            if ws is not None:
                try:
                    if outbox is not None:
                        outbox.finish(timeout=6)
                    else:
                        ws.close()
                except (OSError, SimpleWebsocketError):
                    pass
                finally:
                    try:
                        ws.sock.close()
                    except OSError:
                        pass

    def _handle(self, sender, message: dict, connection=None) -> bool:
        kind = message["type"]
        if kind.startswith("relay."):
            session = connection.relay_session if connection is not None else None
            if (session is None
                    or kind not in connection.relay_messages):
                raise ProtocolError("invalid_message")
            session.handle(message)
        elif kind in ("welcome", "heartbeat_ack"):
            if kind == "welcome":
                if not self.state.set_remote_admin_origin(message["admin_origin"]):
                    raise ProtocolError("invalid_message")
                tokens = self.state.remote_tokens()
                bindings = {}
                for surface in message["surfaces"]:
                    output = surface["output"]
                    if (output not in tokens or output not in self._advertised
                            or not set(surface["capabilities"]).issubset(self._advertised[output])):
                        raise ProtocolError("invalid_message")
                    bindings[output] = surface
                self._bindings = bindings
                self._synced.clear()
                self.state.clear_remote_v2_pending()
                if connection is not None:
                    self._negotiate_relay(connection, message)
            self._server_anchor = (message["server_time"], time.monotonic())
            self._legacy._check_health()
        elif kind == "code":
            if "admin_origin" in message:
                if not self.state.set_remote_admin_origin(message["admin_origin"]):
                    raise ProtocolError("invalid_message")
            if "server_time" in message:
                if self.state.set_remote_code(message["output"], message["code"],
                                              message["expires_at"], server_time=message["server_time"]):
                    self.state.adapter.apply(message["output"], "pairing")
            else:
                self._legacy._handle(sender, message)
        elif kind in ("enrolled", "revoked"):
            if kind == "revoked" and connection is not None:
                connection.cancel_provider()
            return self._legacy._handle(sender, message)
        elif kind == "snapshot":
            for surface in message["surfaces"]:
                self._apply_state(sender, surface)
        elif kind == "state":
            self._apply_state(sender, message)
        elif kind in ("command", "execute_grant"):
            binding = self._binding(message)
            if (binding is None
                    or (message["output"], message["generation"]) not in self._synced):
                return False
            if kind == "command":
                if self.state.receive_remote_v2_command(message, binding["capabilities"],
                                                       self._server_now(), surface_id=binding["surface_id"]):
                    sender.send(encode("command_received", **self._identity(message)))
            else:
                result = self.state.execute_remote_v2_command(
                    message["output"], message["generation"], message["command_id"],
                    binding["capabilities"], self._server_now(), surface_id=binding["surface_id"])
                if result is not None:
                    sender.send(encode("command_result", **self._identity(message), **result))
        elif kind == "error":
            code = message["code"]
            if code == "unsupported_version":
                self._fallback_until = time.monotonic() + FALLBACK_SECONDS
                return True
            if code == "enrolment_token_invalid":
                self._token_refused = True
            LOG.warning("controller refused the v2 connection: %s", code)
        return False

    def _negotiate_relay(self, connection, message):
        connection.cancel_provider()
        allowed = relay_allowlist(
            direction="controller", client_kind="docker", authenticated=True,
            attached_outputs=tuple(self._bindings),
            agent_capabilities=self._connection_capabilities,
            controller_capabilities=welcome_connection_capabilities(message))
        if not allowed or self._provider is None or self._stop.is_set():
            return
        # Each callback closes over this socket's queue and this attachment's
        # gate. Neither can ever select a newer self._ws or provider session.
        outbox, emitter_open, stopped = connection.outbox, threading.Event(), self._stop
        emitter_open.set()
        connection.emitter_open = emitter_open

        def emit(kind, **fields):
            if not emitter_open.is_set() or stopped.is_set():
                return False
            return outbox.send(encode(kind, **fields))

        def on_violation():
            if emitter_open.is_set():
                emitter_open.clear()
                outbox.close("relay_flow_violation")

        session = self._provider.attach(emit, on_violation)
        connection.relay_session, connection.relay_messages = session, allowed
        session.announce()

    def _binding(self, message: dict) -> dict | None:
        binding = self._bindings.get(message["output"])
        if binding is None or binding["generation"] != message["generation"]:
            return None
        return binding

    @staticmethod
    def _identity(message: dict) -> dict:
        return {key: message[key] for key in ("output", "generation", "command_id")}

    def _apply_state(self, sender, message: dict) -> None:
        binding = self._binding(message)
        if binding is None:
            return
        output = message["output"]
        synced_key = (output, message["generation"])
        self._synced.discard(synced_key)
        with self.state.lock:
            display = self.state.displays.get(output)
            if not display or not display.get("remote"):
                return
            url = message["content"]["url"] if message["content"] is not None else ""
            power = message.get("power", display["power"])
            capabilities = binding["capabilities"]
            error = ""
            if ((url != display["url"] and "content.navigate" not in capabilities)
                    or (power != display["power"] and "display.power." + power not in capabilities)):
                error = "capability_missing"
            elif (message["revision"] == display["revision"]
                  and (url != display["url"] or power != display["power"])):
                error = "stale_revision"
            if not error:
                self.state.health_check(output)
                error = self.state.apply_remote_state(output, message["revision"], url, power)
        fields = {"output": output, "generation": message["generation"],
                  "revision": message["revision"], "status": "failed" if error else "applied",
                  "render": "unknown"}
        if error:
            fields["error"] = error
        sender.send(encode("state_ack", **fields))
        if not error:
            self._synced.add(synced_key)
