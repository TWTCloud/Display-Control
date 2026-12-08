"""One authenticated web v2 connection; HTTP upgrade authorization lives in routes."""

from __future__ import annotations

import threading

from simple_websocket import ConnectionClosed

from .common import DisplayError
from .reader_protocol import (CLIENT_MESSAGES, HELLO_TIMEOUT, OFFLINE_AFTER_SECONDS,
                              ProtocolError, decode, encode, parse_hello)
from .remote_socket import CLOSED_ERRORS, release_socket, shut_down

# Also bounds the library's background socket reads. Keep it above a healthy
# client's heartbeat interval; application silence is checked independently.
SOCKET_TIMEOUT_SECONDS = OFFLINE_AFTER_SECONDS + 10
LIVENESS_CHECK_SECONDS = 1
SEND_LOCK_SECONDS = 1


class WsLink:
    def __init__(self, ws):
        self._ws = ws
        self._send_lock = threading.Lock()
        self._closed = False

    def send(self, message_type, **fields) -> None:
        raw = encode(message_type, **fields)
        if not self._send_lock.acquire(timeout=SEND_LOCK_SECONDS):
            self._closed = True
            shut_down(self._ws)
            return
        try:
            if self._closed:
                return
            try:
                self._ws.send(raw)
            except CLOSED_ERRORS:
                # No credentials, URLs or raw frames are logged on failure.
                self._closed = True
                shut_down(self._ws)
        finally:
            self._send_lock.release()

    def close(self, reason="") -> None:
        if not self._send_lock.acquire(timeout=SEND_LOCK_SECONDS):
            self._closed = True
            shut_down(self._ws)
            return
        try:
            if self._closed:
                return
            self._closed = True
            try:
                self._ws.close(reason=1008 if reason == "protocol_error" else 1000,
                               message=reason or None)
            except CLOSED_ERRORS:
                shut_down(self._ws)
        finally:
            self._send_lock.release()


def serve_socket(hub, ws, identity, cookie) -> None:
    """The route already required its exact Origin and an opaque reader cookie.

    Reauthenticate while consuming the single-use ticket before accepting the
    lease. A Docker hello cannot turn this browser-authenticated upgrade into an
    agent connection. The cookie remains on this stack, never on the Link or hub.
    """
    link = WsLink(ws)
    try:
        raw = ws.receive(timeout=HELLO_TIMEOUT)
        if raw is None:
            raise ProtocolError("hello_timeout")
        hello = parse_hello(decode(raw, CLIENT_MESSAGES))
        if hello.client_kind != "web":
            raise ProtocolError("origin_refused")
        if not hello.ticket:
            raise ProtocolError("invalid_ticket")
        confirmed = hub.service.consume_ticket(cookie, hello.ticket, identity.generation)
        if (confirmed.session_id, confirmed.surface_id, confirmed.workspace_id) != (
                identity.session_id, identity.surface_id, identity.workspace_id):
            raise ProtocolError("invalid_ticket")
        hub.accept(link, confirmed, hello)
        while hub.check(link):
            raw = ws.receive(timeout=LIVENESS_CHECK_SECONDS)
            if raw is not None:
                hub.handle(link, decode(raw, CLIENT_MESSAGES))
    except (ProtocolError, DisplayError) as error:
        link.send("error", code=error.code)
        link.close("protocol_error")
    except (ConnectionClosed, OSError):
        pass
    finally:
        hub.disconnected(link)
        link.close()
        release_socket(ws)
