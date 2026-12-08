"""Origin-free Docker v2 socket with bounded queued writes, separate from web auth."""

from __future__ import annotations

from simple_websocket import ConnectionClosed

from .common import DisplayError
from .reader_protocol import (CLIENT_MESSAGES, HELLO_TIMEOUT, OFFLINE_AFTER_SECONDS,
                              ProtocolError, decode, encode, parse_hello)
from .remote_hub import Link
from .remote_socket import release_socket
from .socket_outbox import MAX_QUEUED_FRAMES, SocketOutbox
from .socket_writes import WriteSocket as WriteSocket

SOCKET_TIMEOUT_SECONDS = OFFLINE_AFTER_SECONDS + 10
WRITE_TIMEOUT_SECONDS = 5
LIVENESS_CHECK_SECONDS = 1


class WsLink(Link):
    """The sole writer never holds the registry or a SQLite transaction.

    A stuck write is interrupted by shutdown rather than changing a socket-wide
    timeout under simple-websocket's reader. Overflow closes this connection;
    it cannot stall the hub or grow an unbounded outbound queue.
    """

    def __init__(self, ws):
        super().__init__()
        self._ws = ws
        self._outbox = SocketOutbox(ws, max_queued=MAX_QUEUED_FRAMES,
                                    write_timeout=WRITE_TIMEOUT_SECONDS, name="docker-v2-writer")
        self._closed = self._outbox.closed_event
        self._writer = self._outbox.writer

    def send(self, message_type, **fields):
        if message_type == "error" and fields.get("code") == "relay_flow_violation":
            self.close("relay_flow_violation")
            return False
        return self._outbox.send(encode(message_type, **fields))

    def close(self, reason=""):
        self._outbox.close(reason)

    @property
    def close_reason(self):
        return self._outbox.close_reason

    def finish(self):
        self._outbox.finish()


def serve_socket(hub, ws, ip, record_failure):
    link = WsLink(ws)
    try:
        raw = ws.receive(timeout=HELLO_TIMEOUT)
        if raw is None:
            raise ProtocolError("hello_timeout")
        hello = parse_hello(decode(raw, CLIENT_MESSAGES))
        if hello.client_kind != "docker":
            raise ProtocolError("origin_refused")
        try:
            hub.accept_v2(link, ip, hello)
        finally:
            for _ in range(link.refused):
                record_failure()
        if not hub.has_work(link):
            raise ProtocolError("nothing_to_serve")
        while hub.v2.check(link):
            raw = ws.receive(timeout=LIVENESS_CHECK_SECONDS)
            if raw is not None:
                hub.handle_v2(link, decode(raw, hub.v2.message_types(link)))
    except (ProtocolError, DisplayError) as error:
        if error.code != "relay_flow_violation":
            link.send("error", code=error.code)
        link.close("relay_flow_violation" if error.code == "relay_flow_violation" else "protocol_error")
    except (ConnectionClosed, OSError):
        pass
    finally:
        hub.disconnect(link)
        link.finish()
        release_socket(ws)
