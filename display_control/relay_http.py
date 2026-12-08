"""Dedicated, bounded HTTP transport for the relay's separate WSGI application.

The application owns authentication and HTTP policy. This boundary preserves the
original request target, rejects ambiguous raw headers, limits sockets and input,
and interrupts actual network writes when a bound relay stream stops progressing.
No request value or exception text is passed to any logger.
"""

from __future__ import annotations

import io
import logging
import math
import re
import socket
import ssl
import threading
import time
from http import HTTPStatus
from http.server import HTTPServer

from werkzeug.serving import WSGIRequestHandler

from .relay_headers import security_headers

TRANSPORT_ENV = "display_control.relay.transport"
RAW_TARGET_ENV = "display_control.relay.raw_target"
MAX_CONNECTIONS = 96
READ_TIMEOUT = 5
IDLE_TIMEOUT = 15
WATCH_INTERVAL = .05
SHUTDOWN_TIMEOUT = 6
MAX_REQUEST_LINE = 4096
MAX_HEADER_BYTES = 8192
MAX_HEADERS = 40
MAX_INPUT_BYTES = 65536

LOG = logging.getLogger("display_control.relay")
_METHODS = frozenset({"GET", "HEAD", "POST"})
_TOKEN = re.compile(rb"[!#$%&'*+.^_`|~0-9A-Za-z-]+")
_REQUEST_LINE = re.compile(rb"([!#$%&'*+.^_`|~0-9A-Za-z-]+) ([\x21-\x7e]+) (HTTP/1\.1)\r\n")
_HEADER_VALUE = re.compile(rb"[\t\x20-\x7e]*")


def _log(method="OTHER", status=500, duration=0):
    method = method if method in _METHODS else "OTHER"
    status = status if type(status) is int and 100 <= status <= 599 else 500
    duration = duration if type(duration) is int and duration >= 0 else 0
    LOG.info("relay method=%s status=%03d ms=%d", method, status, duration)


def _shutdown(sock):
    try:
        sock.shutdown(socket.SHUT_RDWR)
    except (OSError, ValueError):
        pass


class _Errors:
    """A WSGI error stream that never buffers or renders its supplied text."""

    encoding = "utf-8"

    def write(self, value):
        _log()
        return len(value)

    def writelines(self, lines):
        for line in lines:
            self.write(line)

    def flush(self):
        pass

    def isatty(self):
        return False


class RelayTransport:
    """One request's I/O lifetime, retained through WSGI close and input drain."""

    def __init__(self, sock, *, read_timeout, idle_timeout):
        self._socket = sock
        self._lock = threading.Lock()
        self._stream = None
        self._stream_closed = False
        self._aborted = False
        self._writing = False
        self._read_timeout, self._idle_timeout = read_timeout, idle_timeout
        self._read_deadline = time.monotonic() + read_timeout
        self._last_write = time.monotonic()

    def replace_socket(self, sock):
        with self._lock:
            self._socket = sock
            aborted = self._aborted
        if aborted:
            _shutdown(sock)
            raise ConnectionAbortedError("relay connection closed")

    def bind(self, stream):
        with self._lock:
            if self._stream is not None and self._stream is not stream:
                raise RuntimeError("relay stream already bound")
            self._stream = stream
            self._read_deadline = None
            aborted = self._aborted
            close = aborted and not self._stream_closed
            if close:
                self._stream_closed = True
            sock = self._socket
        if close:
            stream.close()
        if not aborted:
            # A socket-wide timeout would also cut a legitimate slow response.
            # Subsequent input reads have their own absolute watchdog budget.
            sock.settimeout(None)

    def writing(self):
        with self._lock:
            if not self._writing:
                self._writing = True
                self._last_write = time.monotonic()
                self._read_deadline = None

    def unbind(self):
        # The handler, rather than the iterable, owns deregistration. Keep the
        # stream observable until its final drain and socket teardown complete.
        pass

    def progress(self, count):
        if count:
            with self._lock:
                self._last_write = time.monotonic()

    def reading(self):
        with self._lock:
            if self._read_deadline is None:
                self._read_deadline = time.monotonic() + self._read_timeout

    def read_complete(self):
        with self._lock:
            self._read_deadline = None

    def check(self, now):
        with self._lock:
            if self._aborted:
                return
            read_deadline = self._read_deadline
            writing, last_write, stream = self._writing, self._last_write, self._stream
        expired = (read_deadline is not None and now >= read_deadline)
        expired = expired or (writing and now - last_write >= self._idle_timeout)
        # Before headers, wait_head/front owns failure and timeout responses.
        # Network interruption begins only once the frontend commits to writing.
        if stream is not None and writing:
            try:
                observed = stream.observe()
                deadline = observed.deadline
                if deadline is not None:
                    if (not isinstance(deadline, (int, float)) or isinstance(deadline, bool)
                            or not math.isfinite(deadline)):
                        raise ValueError("invalid relay deadline")
                    expired = expired or (not observed.done and now >= deadline)
                expired = expired or (writing and observed.failed)
            except Exception:
                expired = True
        if expired:
            self.abort()

    def abort(self):
        with self._lock:
            if self._aborted:
                return
            self._aborted = True
            sock, stream = self._socket, self._stream
            close = stream is not None and not self._stream_closed
            if close:
                self._stream_closed = True
        # Never call the stream/broker or touch a socket under the transport or
        # listener registry lock. Shutdown wakes both blocked reads and writes.
        _shutdown(sock)
        if close:
            try:
                stream.close()
            except Exception:
                _log()


class _Output:
    def __init__(self, output, transport):
        self._output, self._transport = output, transport

    def __getattr__(self, name):
        return getattr(self._output, name)

    def write(self, data):
        count = self._output.write(data)
        if data and count:
            self._transport.progress(count)
        return count

    def flush(self):
        return self._output.flush()


class _Input:
    """Known-length, bounded WSGI body; its drain never allocates a large buffer."""

    def __init__(self, source, transport, length):
        self._source, self._transport, self._remaining = source, transport, length

    def __getattr__(self, name):
        return getattr(self._source, name)

    def _limit(self, size):
        return self._remaining if size is None or size < 0 else min(size, self._remaining)

    def _consume(self, data):
        self._remaining -= len(data)
        if not self._remaining or not data:
            self._transport.read_complete()
        return data

    def read(self, size=-1):
        limit = self._limit(size)
        if not limit:
            return b""
        self._transport.reading()
        return self._consume(self._source.read(limit))

    def readinto(self, buffer):
        data = self.read(len(buffer))
        buffer[:len(data)] = data
        return len(data)

    def readline(self, size=-1):
        limit = self._limit(size)
        if not limit:
            return b""
        self._transport.reading()
        return self._consume(self._source.readline(limit))

    def readlines(self, hint=-1):
        lines, size = [], 0
        for line in self:
            lines.append(line)
            size += len(line)
            if hint >= 0 and size >= hint:
                break
        return lines

    def __iter__(self):
        while line := self.readline():
            yield line

    def drain(self):
        if self._remaining:
            self._transport.reading()
        while self._remaining:
            data = self._source.read1(min(8192, self._remaining))
            if not self._consume(data):
                break


class RelayRequestHandler(WSGIRequestHandler):
    protocol_version = "HTTP/1.1"

    def __init__(self, request, client_address, server, transport):
        self._transport = transport
        self._started = time.monotonic()
        self._status = 500
        self._headers_started = False
        self._raw_target = ""
        super().__init__(request, client_address, server)

    def setup(self):
        super().setup()
        self.wfile = _Output(self.wfile, self._transport)

    def handle(self):
        try:
            self.handle_one_request()
        except (ConnectionError, OSError, ssl.SSLError):
            pass
        except Exception:
            if not self._headers_started:
                try:
                    self.send_error(500)
                except OSError:
                    pass
            self._transport.abort()
        finally:
            elapsed = max(0, int((time.monotonic() - self._started) * 1000))
            _log(getattr(self, "command", "OTHER"), self._status, elapsed)

    def handle_one_request(self):
        self.close_connection = True
        self.command = ""
        self.request_version = "HTTP/1.1"
        self.requestline = ""
        self.raw_requestline = self.rfile.readline(MAX_REQUEST_LINE + 1)
        if not self.raw_requestline:
            return
        if len(self.raw_requestline) > MAX_REQUEST_LINE:
            self.send_error(414)
            return
        match = _REQUEST_LINE.fullmatch(self.raw_requestline)
        if match is None:
            self.send_error(400)
            return
        self.command = match[1].decode("ascii")
        self._raw_target = match[2].decode("ascii")
        if not self.parse_request():
            return
        self.close_connection = True
        self.run_wsgi()

    def parse_request(self):
        source = self.rfile
        raw_headers, names = bytearray(), set()
        while True:
            # The terminating empty line is framing, outside the 8 KiB fields.
            line = source.readline(MAX_HEADER_BYTES + 3 - len(raw_headers))
            raw_headers.extend(line)
            if line == b"\r\n":
                if len(raw_headers) - 2 > MAX_HEADER_BYTES:
                    self.send_error(431)
                    return False
                break
            if len(raw_headers) > MAX_HEADER_BYTES:
                self.send_error(431)
                return False
            if not line.endswith(b"\r\n") or b":" not in line:
                self.send_error(400)
                return False
            name, value = line[:-2].split(b":", 1)
            key = name.lower()
            if (not _TOKEN.fullmatch(name) or not _HEADER_VALUE.fullmatch(value)
                    or key in names):
                self.send_error(400)
                return False
            names.add(key)
            if len(names) > MAX_HEADERS:
                self.send_error(431)
                return False
        self.rfile = io.BytesIO(raw_headers)
        try:
            accepted = super().parse_request()
        finally:
            self.rfile = source
        if not accepted:
            return False
        # The bootstrap has a small known-length body. Streaming request bodies
        # and Expect handshakes are outside the relay's GET/HEAD transport.
        if "Transfer-Encoding" in self.headers or "Expect" in self.headers:
            self.send_error(400)
            return False
        length = self.headers.get("Content-Length", "0")
        normalized = length.lstrip("0") or "0"
        if (not length.isascii() or not length.isdecimal()):
            self.send_error(400)
            return False
        maximum = str(MAX_INPUT_BYTES)
        if len(normalized) > len(maximum) or (len(normalized) == len(maximum) and normalized > maximum):
            self.send_error(413)
            return False
        self.rfile = _Input(source, self._transport, int(normalized))
        return True

    def handle_expect_100(self):
        self.send_error(400)
        return False

    def make_environ(self):
        environ = super().make_environ()
        environ[TRANSPORT_ENV] = self._transport
        environ[RAW_TARGET_ENV] = self._raw_target
        # Werkzeug accepts absolute-form targets and rewrites HTTP_HOST from
        # their authority. Authentication requires the actual Host field.
        environ["HTTP_HOST"] = self.headers.get("Host", "")
        environ["wsgi.errors"] = _Errors()
        return environ

    def send_response(self, code, message=None):
        self._status = code
        try:
            reason = HTTPStatus(code).phrase
        except ValueError:
            reason = "Status"
        super().send_response(code, reason)

    def end_headers(self):
        self._headers_started = True
        return super().end_headers()

    def send_error(self, code, message=None, explain=None):
        code = code if type(code) is int and 400 <= code <= 599 else 400
        body = b"Request rejected.\n"
        self.close_connection = True
        self.send_response(code)
        for name, value in security_headers():
            self.send_header(name, value)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        if getattr(self, "command", "") != "HEAD":
            self.wfile.write(body)
        self.wfile.flush()

    def log_request(self, code="-", size="-"):
        # Access duration is emitted once the handler, including drain, ends.
        pass

    def log(self, type, message, *args):
        _log(getattr(self, "command", "OTHER"), getattr(self, "_status", 500))

    def run_wsgi(self):
        environ = self.make_environ()
        self.environ = environ
        response = {}
        sent = False
        chunked = False
        body_allowed = True
        iterator = None

        def start_response(status, headers, exc_info=None):
            nonlocal response
            if exc_info is not None and sent:
                raise exc_info[1].with_traceback(exc_info[2])
            if response and exc_info is None:
                raise RuntimeError("response already started")
            code = int(status.split(" ", 1)[0])
            if not 100 <= code <= 599:
                raise ValueError("invalid response status")
            checked = []
            for name, value in headers:
                if (not isinstance(name, str) or not isinstance(value, str)
                        or not name.isascii() or not value.isascii()
                        or not _TOKEN.fullmatch(name.encode())
                        or not _HEADER_VALUE.fullmatch(value.encode())):
                    raise ValueError("invalid response header")
                checked.append((name, value))
            response = {"code": code, "headers": checked}
            return write

        def write(data):
            nonlocal sent, chunked, body_allowed
            if not isinstance(data, bytes) or not response:
                raise RuntimeError("invalid WSGI write")
            if not sent:
                code, headers = response["code"], response["headers"]
                fixed = security_headers()
                replaced = {name.lower() for name, _ in fixed} | {"connection", "transfer-encoding"}
                headers = [(name, value) for name, value in headers if name.lower() not in replaced]
                body_allowed = self.command != "HEAD" and code not in (204, 304) and code >= 200
                chunked = body_allowed and not any(name.lower() == "content-length" for name, _ in headers)
                self.send_response(code)
                for name, value in [*headers, *fixed]:
                    self.send_header(name, value)
                if chunked:
                    self.send_header("Transfer-Encoding", "chunked")
                self.send_header("Connection", "close")
                self.end_headers()
                sent = True
            if data and body_allowed:
                if chunked:
                    self.wfile.write(f"{len(data):x}\r\n".encode("ascii"))
                self.wfile.write(data)
                if chunked:
                    self.wfile.write(b"\r\n")
            # Completion of this function means the actual socket write and
            # flush succeeded. Only then may the caller ACK a head or chunk.
            self.wfile.flush()

        try:
            iterator = self.server.app(environ, start_response)
            for data in iterator:
                write(data)
            if not sent:
                write(b"")
            if chunked:
                self.wfile.write(b"0\r\n\r\n")
                self.wfile.flush()
        except (ConnectionError, OSError):
            self._transport.abort()
        except Exception:
            if not self._headers_started:
                self.send_error(500)
            else:
                self._transport.abort()
        finally:
            try:
                if iterator is not None and hasattr(iterator, "close"):
                    iterator.close()
            except Exception:
                self._transport.abort()
            # No unbounded Werkzeug drain: at most the declared 64 KiB body,
            # under one absolute read deadline, while the watchdog remains live.
            self.rfile.drain()


class RelayHTTPServer(HTTPServer):
    multithread = True
    multiprocess = False
    allow_reuse_address = True
    request_queue_size = 128

    def __init__(self, app, host, port, ssl_context):
        self.address_family = socket.AF_INET6 if ":" in host else socket.AF_INET
        self.app = app
        self.host = host
        self.ssl_context = ssl_context
        self._server_version = "DisplayControlRelay"
        self.passthrough_errors = False
        self._maximum = MAX_CONNECTIONS
        self._read_timeout, self._idle_timeout = READ_TIMEOUT, IDLE_TIMEOUT
        self._watch_interval = WATCH_INTERVAL
        self._registry = {}
        self._registry_lock = threading.Lock()
        self._stopping = threading.Event()
        self._watch_stopping = threading.Event()
        self._serving = threading.Event()
        self.watcher = None
        super().__init__((host, port), RelayRequestHandler)
        self.port = self.server_port
        self.watcher = threading.Thread(target=self._watch, daemon=True, name="relay-http-watch")
        self.watcher.start()

    def _prune_locked(self):
        for transport, worker in tuple(self._registry.items()):
            if not worker.is_alive():
                del self._registry[transport]

    @property
    def worker_count(self):
        with self._registry_lock:
            self._prune_locked()
            return len(self._registry)

    @property
    def connection_count(self):
        return self.worker_count

    def process_request(self, request, client_address):
        admitted = False
        with self._registry_lock:
            self._prune_locked()
            if not self._stopping.is_set() and len(self._registry) < self._maximum:
                transport = RelayTransport(request, read_timeout=self._read_timeout,
                                            idle_timeout=self._idle_timeout)
                worker = threading.Thread(target=self._worker, args=(request, client_address, transport),
                                           daemon=True, name="relay-http-request")
                self._registry[transport] = worker
                try:
                    worker.start()
                    admitted = True
                except RuntimeError:
                    del self._registry[transport]
        if not admitted:
            _shutdown(request)
            request.close()

    def _worker(self, request, client_address, transport):
        connection = request
        try:
            request.settimeout(self._read_timeout)
            if self.ssl_context is not None:
                connection = self.ssl_context.wrap_socket(request, server_side=True,
                                                          do_handshake_on_connect=False)
                transport.replace_socket(connection)
                connection.do_handshake()
            self.RequestHandlerClass(connection, client_address, self, transport)
        except (ConnectionError, OSError, ssl.SSLError):
            pass
        except Exception:
            self.handle_error(connection, client_address)
        finally:
            transport.abort()
            connection.close()

    def _watch(self):
        while not self._watch_stopping.wait(self._watch_interval):
            with self._registry_lock:
                self._prune_locked()
                transports = tuple(self._registry)
            now = time.monotonic()
            for transport in transports:
                transport.check(now)

    def serve_forever(self, poll_interval=.05):
        if self._stopping.is_set():
            return
        self._serving.set()
        try:
            if self._stopping.is_set():
                return
            return super().serve_forever(poll_interval=poll_interval)
        except (OSError, ValueError):
            if not self._stopping.is_set():
                raise
        finally:
            self._serving.clear()

    def _abort_all(self):
        self._stopping.set()
        with self._registry_lock:
            transports = tuple(self._registry)
        for transport in transports:
            transport.abort()

    def shutdown(self):
        self._abort_all()
        if self._serving.is_set():
            super().shutdown()
        self._close_resources()

    def server_close(self):
        self._abort_all()
        if self._serving.is_set():
            super().shutdown()
        self._close_resources()

    def _close_resources(self):
        super().server_close()
        self._watch_stopping.set()
        deadline = time.monotonic() + SHUTDOWN_TIMEOUT
        with self._registry_lock:
            workers = tuple(self._registry.values())
        for worker in workers:
            if worker is not threading.current_thread():
                worker.join(timeout=max(0, deadline - time.monotonic()))
        if self.watcher is not None and self.watcher is not threading.current_thread():
            self.watcher.join(timeout=max(0, deadline - time.monotonic()))
        with self._registry_lock:
            self._prune_locked()

    def log(self, type, message, *args):
        _log()

    def handle_error(self, request, client_address):
        _log()


def make_relay_server(app, host, port, cert=None, key=None):
    """Create the isolated listener; TLS handshakes occur only in admitted workers."""
    if (cert is None) != (key is None):
        raise ValueError("relay TLS requires certificate and key")
    context = None
    if cert is not None:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(str(cert), str(key))
    return RelayHTTPServer(app, host, port, context)
