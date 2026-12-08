"""A multi-address, deadline-bounded transport for simple-websocket 1.1.0.

Client's constructor cannot accept a connected socket and dials only getaddrinfo()[0].
Keep its WebSocket protocol/reader, but own DNS, TCP and TLS before initializing Base.
"""

from __future__ import annotations

import errno
import queue
import selectors
import socket
import ssl
import threading
import time
from collections import deque
from urllib.parse import urlsplit

from simple_websocket import Client as _WebSocketClient
from simple_websocket.ws import Base
from wsproto import ConnectionType


# Bound simultaneous sockets, even if a resolver returns an unusually large answer. Alternate
# families before applying the bound so a long IPv6 answer cannot exclude IPv4 (or vice versa).
MAX_CONNECT_CANDIDATES = 16
_CONNECTING = {errno.EINPROGRESS, errno.EWOULDBLOCK, errno.EALREADY, errno.EINTR}


class _Deadline:
    def __init__(self, timeout):
        self.expires = time.monotonic() + timeout

    def remaining(self):
        remaining = self.expires - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("remote handshake timed out")
        return remaining


class _Resolver:
    """One reusable daemon and one admitted lookup; libc DNS has no cancellable timeout.

    If a lookup outlives its caller, it retains the admission slot until libc returns. Further
    attempts wait within their own deadlines, creating neither workers nor queued lookups.
    """

    def __init__(self):
        self._slot = threading.Lock()
        self._jobs = queue.Queue(maxsize=1)
        self._thread = None

    def resolve(self, host, port, deadline):
        if not self._slot.acquire(timeout=deadline.remaining()):
            raise TimeoutError("remote DNS timed out")
        completed = threading.Event()
        result = []
        try:
            if self._thread is None:
                worker = threading.Thread(target=self._run, name="remote-dns", daemon=True)
                worker.start()
                self._thread = worker
            deadline.remaining()
            self._jobs.put_nowait((host, port, deadline, completed, result))
        except BaseException:
            self._slot.release()
            raise
        if not completed.wait(deadline.remaining()):
            raise TimeoutError("remote DNS timed out")
        deadline.remaining()
        addresses, error = result
        if error is not None:
            raise error
        return addresses

    def _run(self):
        while True:
            host, port, deadline, completed, result = self._jobs.get()
            try:
                # An expired job can be discarded before entering non-cancellable libc code.
                deadline.remaining()
                addresses = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
                result.extend((addresses, None))
            except BaseException as error:
                result.extend((None, error))
            finally:
                self._slot.release()
                completed.set()


_RESOLVER = _Resolver()


def _candidates(addresses):
    families = {}
    seen = set()
    for family, kind, protocol, _, address in addresses:
        identity = (family, kind, protocol, address)
        if family not in (socket.AF_INET, socket.AF_INET6) or identity in seen:
            continue
        seen.add(identity)
        families.setdefault(family, deque()).append((family, kind, protocol, address))
    candidates = []
    while any(families.values()) and len(candidates) < MAX_CONNECT_CANDIDATES:
        for addresses in families.values():
            if addresses and len(candidates) < MAX_CONNECT_CANDIDATES:
                candidates.append(addresses.popleft())
    return candidates


def _connect_tcp(addresses, deadline):
    """Race resolved addresses; one unreachable family cannot consume every TCP attempt."""
    sockets = []
    selected = None
    error = ConnectionError("remote host has no usable address")
    with selectors.DefaultSelector() as selector:
        try:
            for family, kind, protocol, address in _candidates(addresses):
                deadline.remaining()
                sock = None
                try:
                    sock = socket.socket(family, kind, protocol)
                    sockets.append(sock)
                    sock.setblocking(False)
                    status = sock.connect_ex(address)
                    if status == 0:
                        sock.setblocking(True)
                        selected = sock
                        return sock
                    if status not in _CONNECTING:
                        raise OSError(status, "remote TCP connect failed")
                    selector.register(sock, selectors.EVENT_WRITE)
                except OSError as failure:
                    error = failure
                    if sock is not None:
                        sock.close()
            while selector.get_map():
                ready = selector.select(deadline.remaining())
                deadline.remaining()
                for key, _ in ready:
                    sock = key.fileobj
                    selector.unregister(sock)
                    status = sock.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR)
                    if status:
                        error = OSError(status, "remote TCP connect failed")
                        sock.close()
                    else:
                        sock.setblocking(True)
                        selected = sock
                        return sock
            raise error
        finally:
            for sock in sockets:
                if sock is not selected:
                    sock.close()


class _HandshakeSocket:
    """Only used during the inherited upgrade; each I/O consumes the same deadline."""

    def __init__(self, sock, deadline):
        self.sock, self.deadline = sock, deadline

    def send(self, data):
        self.sock.settimeout(self.deadline.remaining())
        self.sock.sendall(data)
        return len(data)

    def recv(self, size):
        self.sock.settimeout(self.deadline.remaining())
        data = self.sock.recv(size)
        if not data:
            raise ConnectionError("remote closed during WebSocket upgrade")
        return data


class Client(_WebSocketClient):
    """The pinned client's protocol with locally owned, bounded connection setup."""

    @classmethod
    def connect(cls, url, *, ssl_context=None, max_message_size=None, handshake_timeout=15.0):
        return cls(url, ssl_context=ssl_context, max_message_size=max_message_size,
                   handshake_timeout=handshake_timeout)

    def __init__(self, url, *, ssl_context=None, max_message_size=None, handshake_timeout=15.0):
        deadline = _Deadline(handshake_timeout)
        parts = urlsplit(url)
        if parts.scheme != "wss" or not parts.hostname:
            raise ValueError("remote WebSocket requires a wss URL")
        self.host = parts.netloc
        self.port = parts.port or 443
        self.path = parts.path or "/"
        if parts.query:
            self.path += "?" + parts.query
        self.subprotocols = []
        # The pinned Client.handshake consumes this (upstream misspelled) attribute.
        self.extra_headeers = []
        self._deadline = deadline
        addresses = _RESOLVER.resolve(parts.hostname, self.port, deadline)
        sock = _connect_tcp(addresses, deadline)
        try:
            sock.settimeout(deadline.remaining())
            context = ssl_context or ssl.create_default_context()
            sock = context.wrap_socket(sock, server_hostname=parts.hostname,
                                       do_handshake_on_connect=False)
            sock.settimeout(deadline.remaining())
            sock.do_handshake()
            deadline.remaining()
            Base.__init__(self, sock, connection_type=ConnectionType.CLIENT,
                          max_message_size=max_message_size)
        except BaseException:
            sock.close()
            raise

    def handshake(self):
        sock = self.sock
        self.sock = _HandshakeSocket(sock, self._deadline)
        try:
            super().handshake()
            self._deadline.remaining()
        finally:
            self.sock = sock
        # Base starts its reader only after handshake returns. Do not race that reader by
        # resetting its timeout from RemoteLink after it has already entered recv().
        sock.settimeout(None)
