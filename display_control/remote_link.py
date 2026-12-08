"""Agent side of the outbound channel: one WebSocket to the controller, reconnected forever."""

from __future__ import annotations

import logging
import random
import re
import socket
import ssl
import sys
import threading
import time
from urllib.parse import urlsplit

from simple_websocket import ConnectionClosed
from simple_websocket.errors import SimpleWebsocketError

from .agent import AgentState
from .remote import (CODE_ALPHABET, CODE_LENGTH, CONTROLLER_MESSAGES, HEARTBEAT_SECONDS,
                     LINK_SILENCE_SECONDS, MAX_FRAME_BYTES, PROTOCOL_VERSION, WS_PATH, decode,
                     encode, valid_output)
from .remote_connector import Client

LOG = logging.getLogger("display_control.remote")

_SUCCESS_PATH = re.compile(r"/pairing/success/[A-Za-z0-9_-]+")

# One absolute budget for DNS, all TCP candidates, TLS handshake and WebSocket upgrade.
HANDSHAKE_TIMEOUT = 15.0
# A welcomed session shorter than this and never acknowledged looks like a loop (two clones of one
# agent replacing each other, a revocation): it must not reset the backoff.
USEFUL_SESSION_SECONDS = HEARTBEAT_SECONDS
# With no output to report the controller would close the connection at once: do not connect.
NO_OUTPUT_WAIT_SECONDS = 30.0


def _text(message: dict, key: str, limit: int = 2048) -> str | None:
    value = message.get(key)
    return value if isinstance(value, str) and 0 < len(value) <= limit else None


class RemoteLink:
    def __init__(self, state: AgentState, remote_url: str, enrolment_token: str = "",
                 ssl_context: ssl.SSLContext | None = None):
        self.state = state
        netloc = urlsplit(remote_url).netloc
        self._origin = "https://" + netloc
        self.url = "wss://" + netloc + WS_PATH
        self.enrolment_token = enrolment_token
        self.ssl_context = ssl_context or ssl.create_default_context()
        self._stop = threading.Event()
        self._ws = None
        self._token_refused = False

    def start(self) -> threading.Thread:
        thread = threading.Thread(target=self.run_forever, daemon=True, name="remote-link")
        thread.start()
        return thread

    def stop(self) -> None:
        self._stop.set()
        ws = self._ws
        if ws is not None:
            try:
                ws.close()
            except (OSError, SimpleWebsocketError):
                pass

    def run_forever(self) -> None:
        delay = 1.0
        while not self._stop.is_set():
            if not self.state.remote_outputs():
                self._stop.wait(NO_OUTPUT_WAIT_SECONDS)
                continue
            try:
                useful = self._session()
            except Exception as error:
                # Whatever the controller or the display commands throw, the link must come back:
                # a dead thread would leave the screen up with no way to reach it again.
                # Never the message: it could carry a URL or a token.
                LOG.warning("remote link lost: %s", type(error).__name__)
                useful = False
            delay = 1.0 if useful else min(delay * 2, 60.0)
            self._stop.wait(delay * random.uniform(0.5, 1.0))

    def _hello(self) -> str:
        outputs, tokens = self.state.remote_outputs(), self.state.remote_tokens()
        fields = {"v": PROTOCOL_VERSION, "agent_id": self.state.agent_id,
                  "hostname": socket.gethostname()[:100], "outputs": outputs,
                  "screen_tokens": tokens}
        if (self.enrolment_token and not self._token_refused and
                any(name not in tokens for name in outputs)):
            fields["enrolment_token"] = self.enrolment_token
        return encode("hello", **fields)

    def _session(self) -> bool:
        """One connection. Returns whether it was worth keeping, which resets the backoff: welcomed,
        then acknowledged by the controller or alive for a full heartbeat period. A close by the
        peer is a normal end, not an error."""
        ws = None
        try:
            ws = Client.connect(self.url, max_message_size=MAX_FRAME_BYTES,
                                ssl_context=self.ssl_context,
                                handshake_timeout=HANDSHAKE_TIMEOUT)
            # The connector already resets the timeout before its reader starts. Keep the socket
            # mode explicit here too; receive(timeout=...) owns the established session's idle time.
            ws.sock.settimeout(None)
            self._ws = ws
            started = time.monotonic()
            welcomed = acknowledged = False
            try:
                ws.send(self._hello())
                last_heartbeat = last_frame = time.monotonic()
                while not self._stop.is_set():
                    wait = max(0.05, HEARTBEAT_SECONDS - (time.monotonic() - last_heartbeat))
                    raw = ws.receive(timeout=wait)
                    now = time.monotonic()
                    if raw is not None:
                        last_frame = self.state.link_seen = now
                        message = decode(raw, CONTROLLER_MESSAGES)
                        welcomed = welcomed or message["type"] == "welcome"
                        acknowledged = acknowledged or message["type"] == "heartbeat_ack"
                        if self._handle(ws, message):
                            break
                    if now - last_heartbeat >= HEARTBEAT_SECONDS:
                        ws.send(encode("heartbeat"))
                        last_heartbeat = now
                    if now - last_frame > LINK_SILENCE_SECONDS:
                        break
            except (ConnectionClosed, OSError) as error:
                LOG.info("remote link closed: %s", type(error).__name__)
            return welcomed and (acknowledged or
                                 time.monotonic() - started >= USEFUL_SESSION_SECONDS)
        finally:
            self._ws = None
            initial_error = sys.exc_info()[0] is not None
            try:
                if ws is not None:
                    try:
                        ws.close()
                    except (OSError, SimpleWebsocketError):
                        pass
                    except Exception:
                        if not initial_error:
                            raise
            finally:
                if ws is not None:
                    try:
                        ws.sock.close()
                    except OSError:
                        pass

    def _handle(self, ws, message: dict) -> bool:
        """Applies one controller message. Returns True when the session must restart."""
        kind = message["type"]
        if kind == "welcome":
            self._check_health()
        elif kind == "code":
            output, code, expires = (_text(message, "output", 100), _text(message, "code", 16),
                                     message.get("expires_at"))
            # Chained comparisons also refuse NaN, infinities and ints too big for a float.
            if (output and valid_output(output) and code and len(code) == CODE_LENGTH and
                    all(char in CODE_ALPHABET for char in code) and
                    isinstance(expires, (int, float)) and not isinstance(expires, bool) and
                    0 < expires < 2 ** 40 and self.state.set_remote_code(output, code, expires)):
                self.state.adapter.apply(output, "pairing")
        elif kind == "enrolled":
            screens = message.get("screens")
            for screen in screens if isinstance(screens, list) else []:
                if not isinstance(screen, dict):
                    continue
                output, token = _text(screen, "output", 100), _text(screen, "screen_token", 200)
                success = self._success_url(_text(screen, "success_url"))
                if output and token and success:
                    self.state.enrol_remote(output, token, success)
        elif kind == "state":
            self._apply_state(ws, message)
        elif kind == "command":
            self._apply_command(ws, message)
        elif kind == "revoked":
            output = _text(message, "output", 100)
            if output:
                self.state.forget_remote(output)
            return True
        elif kind == "error":
            code = _text(message, "code", 100)
            if code == "enrolment_token_invalid":
                self._token_refused = True
            LOG.warning("controller refused the connection: %s", code)
        return False

    def _success_url(self, url: str | None) -> str | None:
        """Only the path of the controller's success page is trusted: the controller may know
        itself under another address than the one this agent was given (LAN address, proxy, port),
        and a screen must never be sent anywhere but to that address."""
        if not url:
            return None
        parts = urlsplit(url)
        if (parts.scheme != "https" or parts.query or parts.fragment or
                not _SUCCESS_PATH.fullmatch(parts.path)):
            return None
        return self._origin + parts.path

    def _check_health(self) -> None:
        for name in self.state.remote_tokens():
            self.state.health_check(name)

    def _apply_state(self, ws, message: dict) -> None:
        output, revision = _text(message, "output", 100), message.get("revision")
        url, power = message.get("url"), message.get("power")
        if (not output or not valid_output(output) or not isinstance(revision, int) or
                isinstance(revision, bool) or not isinstance(url, str) or not isinstance(power, str)):
            return
        error = self.state.apply_remote_state(output, revision, url, power)
        ws.send(encode("ack", output=output, revision=revision, command_id=None,
                       status="failed" if error else "applied", error=error))
        self.state.health_check(output)

    def _apply_command(self, ws, message: dict) -> None:
        output, command_id = _text(message, "output", 100), _text(message, "command_id", 64)
        if not output or not valid_output(output) or not command_id or \
                message.get("action") != "refresh":
            return
        error = self.state.apply_remote_refresh(output)
        revision = self.state.displays.get(output, {}).get("revision", 0)
        ws.send(encode("ack", output=output, revision=revision, command_id=command_id,
                       status="failed" if error else "applied", error=error))
