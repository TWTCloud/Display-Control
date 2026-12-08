"""Full, serialized and deadline-bounded writes over a shared WebSocket socket."""

from __future__ import annotations

import socket
import threading
import time


class WriteSocket:
    """Interrupt stalled writes with socket shutdown, without timing out reads.

    simple-websocket calls sock.send once per frame. This adapter writes that
    frame completely and serializes application frames with its native control
    frames. A deadline failure closes the connection in both directions.
    """

    def __init__(self, sock, timeout=5):
        self._socket, self._timeout = sock, timeout
        self._write_lock = threading.Lock()

    def __getattr__(self, name):
        return getattr(self._socket, name)

    def close(self):
        try:
            self._socket.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self._socket.close()

    def send(self, data):
        deadline = time.monotonic() + self._timeout
        if not self._write_lock.acquire(timeout=self._timeout):
            self.close()
            raise TimeoutError("remote write timed out")
        expired = threading.Event()

        def interrupt():
            expired.set()
            self.close()

        timer = threading.Timer(max(0, deadline - time.monotonic()), interrupt)
        timer.daemon = True
        try:
            timer.start()
            self._socket.sendall(data)
            if expired.is_set():
                raise TimeoutError("remote write timed out")
            return len(data)
        finally:
            timer.cancel()
            try:
                if expired.is_set():
                    # shutdown wakes sendall before the timer finishes close.
                    # Own descriptor cleanup before returning to the caller.
                    self.close()
            finally:
                self._write_lock.release()
