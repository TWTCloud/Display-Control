"""The loop of one real agent connection. The hub never sees the socket, only a `Link`."""

from __future__ import annotations

from collections.abc import Callable

from simple_websocket import ConnectionClosed

from .remote import (AGENT_MESSAGES, HELLO_TIMEOUT, OFFLINE_AFTER_SECONDS, ProtocolError, decode,
                     encode, parse_hello)
from .remote_hub import Link, RemoteHub
from .socket_outbox import CLOSED_ERRORS as CLOSED_ERRORS
from .socket_outbox import MAX_QUEUED_FRAMES, SocketOutbox, shut_down

CLOSE_POLICY_VIOLATION = 1008
CLOSE_NORMAL = 1000
# This socket-wide timeout remains the legacy reader's last-resort idle bound.
# The shared outbox bounds writes independently without changing reader timeouts.
SOCKET_TIMEOUT_SECONDS = OFFLINE_AFTER_SECONDS + 10
WRITE_TIMEOUT_SECONDS = 5


class WsLink(Link):
    def __init__(self, ws):
        super().__init__()
        self._ws = ws
        self._outbox = SocketOutbox(ws, max_queued=MAX_QUEUED_FRAMES,
                                    write_timeout=WRITE_TIMEOUT_SECONDS, name="docker-v1-writer")
        self._closed = self._outbox.closed_event
        self._writer = self._outbox.writer

    def send(self, message_type: str, **fields) -> bool:
        if message_type == "error" and fields.get("code") == "relay_flow_violation":
            self.close("relay_flow_violation")
            return False
        return self._outbox.send(encode(message_type, **fields))

    def close(self, reason: str = "") -> None:
        self._outbox.close(reason)

    @property
    def close_reason(self):
        return self._outbox.close_reason

    def finish(self):
        self._outbox.finish()


def release_socket(ws) -> None:
    """Once the route returns, Werkzeug's keep-alive loop tries to read the same TLS socket while
    the library's reader thread is still reading it: two readers on one TLS object corrupt its
    state (seen as a hard interpreter crash). `shutdown` sets the SSL object to None, so Werkzeug's
    read falls back to a plain `recv` and gets end-of-file, and it wakes the blocked reader, which
    exits and closes the socket itself. Wait for it."""
    shut_down(ws)
    ws.thread.join(timeout=2)


def serve_socket(hub: RemoteHub, ws, ip: str, record_failure: Callable[[], None]) -> None:
    link = WsLink(ws)
    try:
        raw = ws.receive(timeout=HELLO_TIMEOUT)
        if raw is None:
            raise ProtocolError("hello_timeout")
        hello = parse_hello(decode(raw, AGENT_MESSAGES))
        try:
            hub.accept(link, ip, hello)
        finally:
            for _ in range(link.refused):
                record_failure()
        # An unauthenticated connection that serves nothing would stay open for ever on heartbeats.
        if not hub.has_work(link):
            raise ProtocolError("nothing_to_serve")
        while True:
            raw = ws.receive(timeout=OFFLINE_AFTER_SECONDS)
            if raw is None:
                break
            hub.handle(link, decode(raw, AGENT_MESSAGES))
    except ProtocolError as error:
        if error.code != "relay_flow_violation":
            link.send("error", code=error.code)
        link.close("relay_flow_violation" if error.code == "relay_flow_violation" else "protocol_error")
    except (ConnectionClosed, OSError):
        pass
    finally:
        hub.disconnect(link)
        link.finish()
        release_socket(ws)
