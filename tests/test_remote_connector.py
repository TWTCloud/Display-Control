"""Real TLS upgrade timing, plus deterministic failures at the TCP/DNS boundary."""

import errno
import socket
import ssl
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

from simple_websocket.errors import ConnectionError as UpgradeError
from wsproto import ConnectionType, WSConnection
from wsproto.events import AcceptConnection, Request

from display_control import remote_connector, remote_link
from display_control.agent import AgentState, NullAdapter
from display_control.common import ensure_certificate
from display_control.remote_link import RemoteLink


class UpgradeServer:
    """One IPv4 TLS connection; sends a valid upgrade in delayed pieces, then closes."""

    def __init__(self, test, *, tls_delay=0, chunk_delay=0, chunks=1, hostname="localhost",
                 reject=False):
        directory = tempfile.TemporaryDirectory()
        test.addCleanup(directory.cleanup)
        self.cert, key, _ = ensure_certificate(Path(directory.name), "server", hostname)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(str(self.cert), str(key))
        self._stop = threading.Event()
        self._listener = socket.socket()
        self._listener.bind(("127.0.0.1", 0))
        self._listener.listen()
        self._listener.settimeout(0.1)
        self.port = self._listener.getsockname()[1]
        self._held = None
        self.requests = []
        self.errors = []

        def serve():
            try:
                while not self._stop.is_set():
                    try:
                        sock, _ = self._listener.accept()
                        break
                    except socket.timeout:
                        continue
                else:
                    return
                self._held = sock
                sock.settimeout(2)
                if self._stop.wait(tls_delay):
                    return
                sock = context.wrap_socket(sock, server_side=True)
                self._held = sock
                ws = WSConnection(ConnectionType.SERVER)
                while not self._stop.is_set():
                    raw = sock.recv(4096)
                    if not raw:
                        return
                    ws.receive_data(raw)
                    for event in ws.events():
                        if not isinstance(event, Request):
                            continue
                        self.requests.append(event)
                        response = (b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n"
                                    if reject else ws.send(AcceptConnection()))
                        width = (len(response) + chunks - 1) // chunks
                        for position in range(0, len(response), width):
                            if self._stop.wait(chunk_delay):
                                return
                            sock.sendall(response[position:position + width])
                        return
            except OSError:
                # Timeouts/certificate refusals intentionally disconnect mid-handshake.
                pass
            except Exception as error:
                self.errors.append(error)
            finally:
                if self._held is not None:
                    self._held.close()

        self._thread = threading.Thread(target=serve, daemon=True)
        self._thread.start()
        test.addCleanup(self._thread.join, 3)
        test.addCleanup(self.close)

    def close(self):
        self._stop.set()
        self._listener.close()
        if self._held is not None:
            self._held.close()


class AbsoluteHandshakeTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.state = AgentState(Path(directory.name), NullAdapter(["VGA-1"]))

    def connect(self, server, timeout):
        context = ssl.create_default_context(cafile=str(server.cert))
        link = RemoteLink(self.state, f"https://localhost:{server.port}", ssl_context=context)
        with mock.patch.object(remote_link, "HANDSHAKE_TIMEOUT", timeout):
            return link._session()

    def test_dribbled_upgrade_cannot_renew_the_handshake_deadline(self):
        server = UpgradeServer(self, chunk_delay=0.08, chunks=6)
        addresses = socket.getaddrinfo("127.0.0.1", server.port, type=socket.SOCK_STREAM)
        started = time.monotonic()
        with mock.patch.object(socket, "getaddrinfo", return_value=addresses):
            with self.assertRaises(TimeoutError):
                self.connect(server, 0.3)
        self.assertLess(time.monotonic() - started, 0.6)
        self.assertEqual(server.errors, [])

    def test_dns_and_tls_share_the_same_deadline(self):
        server = UpgradeServer(self, tls_delay=0.22)
        resolve = socket.getaddrinfo

        def slow_dns(*args, **kwargs):
            time.sleep(0.22)
            return resolve("127.0.0.1", server.port, type=socket.SOCK_STREAM)

        started = time.monotonic()
        with mock.patch.object(socket, "getaddrinfo", side_effect=slow_dns):
            with self.assertRaises(TimeoutError):
                self.connect(server, 0.3)
        self.assertLess(time.monotonic() - started, 0.6)
        self.assertEqual(server.errors, [])


class RecordingContext:
    def __init__(self, context):
        self.context, self.sockets = context, []

    def wrap_socket(self, sock, **kwargs):
        wrapped = self.context.wrap_socket(sock, **kwargs)
        self.sockets.append(wrapped)
        return wrapped


class TLSFailureTests(unittest.TestCase):
    def test_trust_and_hostname_refusals_close_without_sending_agent_credentials(self):
        for hostname, trust in (("localhost", False), ("wrong.example.test", True)):
            with self.subTest(hostname=hostname, trust=trust):
                server = UpgradeServer(self, hostname=hostname)
                context = RecordingContext(ssl.create_default_context(
                    cafile=str(server.cert) if trust else None))
                directory = tempfile.TemporaryDirectory()
                self.addCleanup(directory.cleanup)
                state = AgentState(Path(directory.name), NullAdapter(["VGA-1"]))
                state.enrol_remote("VGA-1", "private-screen-token",
                                   "https://localhost/pairing/success/ticket")
                link = RemoteLink(state, f"https://localhost:{server.port}",
                                  "private-enrolment-token", ssl_context=context)
                with mock.patch.object(link, "_hello", side_effect=AssertionError(
                        "agent credentials must not be sent before TLS verification")):
                    with self.assertRaises(ssl.SSLCertVerificationError):
                        link._session()
                self.assertEqual(server.requests, [])
                self.assertEqual(len(context.sockets), 1)
                self.assertEqual(context.sockets[0].fileno(), -1)
                self.assertIsNone(link._ws)

    def test_rejected_upgrade_closes_the_verified_tls_socket(self):
        server = UpgradeServer(self, reject=True)
        context = RecordingContext(ssl.create_default_context(cafile=str(server.cert)))
        with self.assertRaises(UpgradeError):
            remote_connector.Client.connect(f"wss://localhost:{server.port}/remote/ws",
                                            ssl_context=context, handshake_timeout=1)
        self.assertEqual(len(server.requests), 1)
        self.assertEqual(len(context.sockets), 1)
        self.assertEqual(context.sockets[0].fileno(), -1)


class ResolverTests(unittest.TestCase):
    def test_repeated_deadlines_admit_only_one_blocked_lookup_and_reuse_the_worker(self):
        resolver = remote_connector._RESOLVER
        entered, release = threading.Event(), threading.Event()
        addresses = [(socket.AF_INET, socket.SOCK_STREAM, socket.IPPROTO_TCP, "",
                      ("127.0.0.1", 443))]

        def stalled(*args, **kwargs):
            entered.set()
            release.wait(2)
            return addresses

        with mock.patch.object(socket, "getaddrinfo", side_effect=stalled) as lookup:
            try:
                for _ in range(4):
                    started = time.monotonic()
                    with self.assertRaises(TimeoutError):
                        resolver.resolve("localhost", 443, remote_connector._Deadline(0.04))
                    self.assertLess(time.monotonic() - started, 0.2)
                self.assertTrue(entered.is_set())
                worker = resolver._thread
                self.assertTrue(worker.is_alive())
                self.assertTrue(worker.daemon)
                self.assertEqual(lookup.call_count, 1)
                self.assertEqual(resolver._jobs.qsize(), 0)
            finally:
                release.set()
            self.assertEqual(resolver.resolve("localhost", 443,
                                              remote_connector._Deadline(1)), addresses)
            self.assertIs(resolver._thread, worker)

    def test_resolver_error_releases_admission_for_the_next_attempt(self):
        resolver = remote_connector._RESOLVER
        error = socket.gaierror("unavailable")
        with mock.patch.object(socket, "getaddrinfo", side_effect=[error, []]):
            with self.assertRaises(socket.gaierror) as raised:
                resolver.resolve("bad.example.test", 443, remote_connector._Deadline(1))
            self.assertIs(raised.exception, error)
            self.assertEqual(resolver.resolve("empty.example.test", 443,
                                              remote_connector._Deadline(1)), [])


class DialSocket:
    """A controllable kernel connect result, backed by a real FD for selector registration."""

    def __init__(self, status, socket_factory=socket.socket):
        self.raw = socket_factory()
        self.status = status
        self.address = None

    def fileno(self):
        return self.raw.fileno()

    def connect_ex(self, address):
        self.address = address
        return self.status

    def setblocking(self, blocking):
        self.raw.setblocking(blocking)

    def close(self):
        self.raw.close()


class TCPFailureTests(unittest.TestCase):
    ADDRESSES = [(socket.AF_INET6, socket.SOCK_STREAM, socket.IPPROTO_TCP, "",
                  ("::1", 443, 0, 0)),
                 (socket.AF_INET, socket.SOCK_STREAM, socket.IPPROTO_TCP, "",
                  ("127.0.0.1", 443))]

    def test_a_pending_first_family_does_not_delay_a_successful_second_family(self):
        pending, connected = DialSocket(errno.EINPROGRESS), DialSocket(0)
        self.addCleanup(pending.close)
        self.addCleanup(connected.close)
        started = time.monotonic()
        with mock.patch.object(socket, "socket", side_effect=[pending, connected]):
            result = remote_connector._connect_tcp(self.ADDRESSES,
                                                    remote_connector._Deadline(0.2))
        self.assertIs(result, connected)
        self.assertLess(time.monotonic() - started, 0.1)
        self.assertEqual(pending.fileno(), -1)
        self.assertGreaterEqual(connected.fileno(), 0)
        self.assertTrue(connected.raw.getblocking())

    def test_all_failed_candidates_close_before_the_error_is_returned(self):
        refused, unreachable = DialSocket(errno.ECONNREFUSED), DialSocket(errno.ENETUNREACH)
        self.addCleanup(refused.close)
        self.addCleanup(unreachable.close)
        with mock.patch.object(socket, "socket", side_effect=[refused, unreachable]):
            with self.assertRaises(OSError):
                remote_connector._connect_tcp(self.ADDRESSES, remote_connector._Deadline(1))
        self.assertEqual(refused.fileno(), -1)
        self.assertEqual(unreachable.fileno(), -1)

    def test_pending_candidates_share_one_deadline_and_close_on_timeout(self):
        pending = [DialSocket(errno.EINPROGRESS), DialSocket(errno.EINPROGRESS)]
        for sock in pending:
            self.addCleanup(sock.close)
        with mock.patch.object(socket, "socket", side_effect=pending), \
                mock.patch.object(remote_connector.selectors, "DefaultSelector") as selectors:
            selector = selectors.return_value.__enter__.return_value
            selector.get_map.return_value = {1: pending[0], 2: pending[1]}
            selector.select.side_effect = lambda timeout: time.sleep(timeout) or []
            started = time.monotonic()
            with self.assertRaises(TimeoutError):
                remote_connector._connect_tcp(self.ADDRESSES, remote_connector._Deadline(0.05))
            self.assertLess(time.monotonic() - started, 0.15)
        self.assertEqual([sock.fileno() for sock in pending], [-1, -1])

    def test_large_answers_still_try_both_families_without_opening_unbounded_sockets(self):
        addresses = [(socket.AF_INET6, socket.SOCK_STREAM, socket.IPPROTO_TCP, "",
                      (f"2001:db8::{index}", 443, 0, 0)) for index in range(1, 40)]
        addresses += self.ADDRESSES[1:] * 30
        opened = []

        def socket_for(family, kind, protocol):
            sock = DialSocket(0 if family == socket.AF_INET else errno.ECONNREFUSED)
            opened.append(sock)
            return sock

        with mock.patch.object(socket, "socket", side_effect=socket_for):
            try:
                result = remote_connector._connect_tcp(addresses, remote_connector._Deadline(1))
                self.assertEqual(len(opened), 2)
                self.assertEqual(opened[0].fileno(), -1)
                self.assertIs(result, opened[1])
            finally:
                for sock in opened:
                    sock.close()

    def test_duplicate_large_answers_have_a_fixed_socket_limit(self):
        addresses = self.ADDRESSES * 30
        addresses += [(socket.AF_INET, socket.SOCK_STREAM, socket.IPPROTO_TCP, "",
                       (f"127.0.0.{index}", 443)) for index in range(2, 40)]
        opened = []

        def refused(*args):
            sock = DialSocket(errno.ECONNREFUSED)
            opened.append(sock)
            return sock

        with mock.patch.object(socket, "socket", side_effect=refused):
            try:
                with self.assertRaises(OSError):
                    remote_connector._connect_tcp(addresses, remote_connector._Deadline(1))
                self.assertLessEqual(len(opened), 16)
                self.assertGreaterEqual(len(opened), 2)
                self.assertEqual(len({sock.address for sock in opened}), len(opened))
                self.assertTrue(all(sock.fileno() == -1 for sock in opened))
            finally:
                for sock in opened:
                    sock.close()


if __name__ == "__main__":
    unittest.main()
