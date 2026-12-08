"""Bounded asynchronous WebSocket writes shared by Docker v1 and v2.

Registry callers only manipulate the queue and events. A dedicated writer owns
application frames; a small interruptor performs shutdown to wake blocked I/O.
Neither enqueue nor close performs socket I/O in the caller's thread.
"""

from __future__ import annotations

import logging
import socket
import threading
import time
from collections import deque

from simple_websocket.errors import SimpleWebsocketError
from wsproto.utilities import LocalProtocolError

from .socket_writes import WriteSocket

LOG = logging.getLogger("display_control.remote")
CLOSED_ERRORS = (SimpleWebsocketError, LocalProtocolError, OSError)
MAX_QUEUED_FRAMES = 64
WRITE_TIMEOUT_SECONDS = 5
FINISH_TIMEOUT_SECONDS = WRITE_TIMEOUT_SECONDS + 1
_POLICY_REASONS = frozenset({"protocol_error", "relay_flow_violation"})


def shut_down(ws) -> None:
    try:
        ws.sock.shutdown(socket.SHUT_RDWR)
    except (OSError, ValueError):
        pass


class SocketOutbox:
    def __init__(self, ws, *, max_queued=MAX_QUEUED_FRAMES,
                 write_timeout=WRITE_TIMEOUT_SECONDS, name="remote-writer"):
        self._ws = ws
        if not isinstance(ws.sock, WriteSocket):
            ws.sock = WriteSocket(ws.sock, timeout=write_timeout)
        self._maximum = max_queued
        self._write_timeout = write_timeout
        self._condition = threading.Condition()
        self._queue: deque[str] = deque()
        self._closing = self._aborting = self._writing = False
        self._close_reason: str | None = None
        self._interrupt = threading.Event()
        self.closed_event = threading.Event()
        self.writer = threading.Thread(target=self._write, daemon=True, name=name)
        self.interruptor = threading.Thread(target=self._interrupt_io, daemon=True,
                                            name=name + "-interrupt")
        self.interruptor.start()
        try:
            self.writer.start()
        except BaseException:
            self._request_abort("writer_unavailable")
            self.interruptor.join(timeout=1)
            raise

    @property
    def close_reason(self) -> str | None:
        with self._condition:
            return self._close_reason

    @property
    def queued_count(self) -> int:
        with self._condition:
            return len(self._queue)

    def send(self, raw: str) -> bool:
        with self._condition:
            if self._closing:
                return False
            if len(self._queue) >= self._maximum:
                self._close_locked("outbox_full", abort=True)
                return False
            self._queue.append(raw)
            self._condition.notify()
            return True

    def _close_locked(self, reason: str, *, abort=False) -> None:
        if not self._closing:
            self._closing = True
            self._close_reason = reason
        if abort:
            self._aborting = True
            self._queue.clear()
            self._interrupt.set()
        self._condition.notify_all()

    def _request_abort(self, reason: str) -> None:
        with self._condition:
            self._close_locked(reason, abort=True)

    def close(self, reason: str = "") -> None:
        with self._condition:
            if self._closing:
                return
            if reason in ("replaced", "relay_flow_violation", "relay_write_failed"):
                # A replacement must not drain old commands. If a frame is
                # already blocked, interrupt it; otherwise preserve a best-effort
                # close frame and its reason on the still writable connection.
                self._queue.clear()
                abort = reason == "relay_write_failed" or (reason == "replaced" and self._writing)
            else:
                abort = False
            self._close_locked(reason, abort=abort)

    def _interrupt_io(self) -> None:
        self._interrupt.wait()
        try:
            shut_down(self._ws)
        finally:
            self.closed_event.set()

    def _write(self) -> None:
        try:
            while True:
                with self._condition:
                    self._condition.wait_for(lambda: self._queue or self._closing)
                    if self._aborting:
                        break
                    raw = self._queue.popleft() if self._queue else None
                    reason = self._close_reason
                    self._writing = True
                try:
                    if raw is None:
                        self._ws.close(reason=1008 if reason in _POLICY_REASONS else 1000,
                                       message=reason or None)
                        break
                    self._ws.send(raw)
                finally:
                    with self._condition:
                        self._writing = False
        except CLOSED_ERRORS:
            pass
        except Exception as error:
            # A failing connection must not leave a live queue with no writer.
            # Never log exception text, which may contain a URL or credential.
            LOG.warning("socket writer stopped: %s", type(error).__name__)
        finally:
            self._request_abort("write_failed")

    def finish(self, timeout=FINISH_TIMEOUT_SECONDS) -> None:
        """Drain/close briefly, then interrupt; the entire join budget is bounded."""
        deadline = time.monotonic() + timeout
        self.close()
        if threading.current_thread() is self.writer:
            self._request_abort("finish_timeout")
            return
        self.writer.join(timeout=min(self._write_timeout, max(0, deadline - time.monotonic())))
        if self.writer.is_alive():
            self._request_abort("finish_timeout")
            self.writer.join(timeout=max(0, deadline - time.monotonic()))
        self.interruptor.join(timeout=max(0, deadline - time.monotonic()))
