"""Récupération côté agent (lot 4, T2) : cas réseau du corpus SSRF (spec §4.9) laissés à T2.

Vrais sockets sur 127.0.0.1 et AC de test générée avec `cryptography`, sans aucun accès au
réseau extérieur : les noms passent par un résolveur factice, sauf `localhost` (S17, résolution
réelle). Quand la politique refuse, `_connect` est remplacé par un faux qui prouve qu'aucune
connexion n'a été ouverte.
"""

import datetime
import errno
import hashlib
import ipaddress
import os
import socket
import ssl
import tempfile
import threading
import time
import unittest
import warnings
from pathlib import Path
from unittest import mock

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

from display_control import relay_fetch
from display_control.relay_fetch import fetch
from display_control.relay_policy import DEFAULT_CONTROL_PORTS, RelayError, parse_resource
from support import wait_until

MIB = 1024 * 1024
REAL_CONNECT = relay_fetch._connect


def declare(url, **fields):
    return parse_resource({"id": "cible", "url": url, **fields},
                          control_ports=DEFAULT_CONTROL_PORTS)


def resolver(*answers):
    """Résolveur factice : le n-ième appel rend la n-ième liste d'adresses (la dernière ensuite)."""
    calls = []

    def resolve(host, port, type=0):
        calls.append(host)
        addresses = answers[min(len(calls), len(answers)) - 1]
        return [(socket.AF_INET6, socket.SOCK_STREAM, 6, "", (text, port, 0, 0)) if ":" in text
                else (socket.AF_INET, socket.SOCK_STREAM, 6, "", (text, port))
                for text in addresses]

    resolve.calls = calls
    return resolve


def never_resolve(host, port, type=0):
    raise AssertionError("aucune résolution attendue")


def forwarding_to(port, refuse=()):
    """Faux `_connect` : note l'adresse demandée et ouvre en réalité 127.0.0.1:<port>, pour ne
    jamais sortir de la machine. Les adresses de `refuse` échouent comme une machine éteinte."""
    calls = []

    def connect(address, target_port, timeout):
        calls.append((str(address), target_port))
        if str(address) in refuse:
            raise ConnectionRefusedError
        return REAL_CONNECT(ipaddress.ip_address("127.0.0.1"), port, timeout)

    connect.calls = calls
    return connect


def reply(status=200, headers=(), body=b"", reason="OK", length=True):
    lines = [f"HTTP/1.1 {status} {reason}", *(f"{name}: {value}" for name, value in headers)]
    if length:
        lines.append(f"Content-Length: {len(body)}")
    raw = ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1") + body
    return lambda conn, stopping: conn.sendall(raw)


def raw_reply(raw):
    return lambda conn, stopping: conn.sendall(raw)


def drip(head, piece=b"a", interval=0.05):
    """Envoie `head` puis `piece` à intervalle régulier, sans fin : chaque octet arrive bien
    avant le délai de silence."""
    def respond(conn, stopping):
        conn.sendall(head)
        while not stopping.wait(interval):
            conn.sendall(piece)
    return respond


def stall(head=b""):
    def respond(conn, stopping):
        conn.sendall(head)
        stopping.wait(10)
    return respond


def body_of(size, length=True):
    head = b"HTTP/1.1 200 OK\r\n" + (f"Content-Length: {size}\r\n".encode() if length else b"")

    def respond(conn, stopping):
        conn.sendall(head + b"\r\n")
        block = b"x" * 65536
        sent = 0
        while sent < size:
            piece = block[:size - sent]
            conn.sendall(piece)
            sent += len(piece)
    return respond


class Target:
    """Cible factice sur 127.0.0.1 : compte ses connexions, garde l'en-tête de chaque requête
    reçue et répond par un script (`respond`, modifiable entre deux requêtes)."""

    def __init__(self, case, respond=None, tls=None, greeting=b""):
        self.respond = respond or reply(body=b"ok")
        self.tls = tls
        self.greeting = greeting
        self.connections = 0
        self.received: list[bytes] = []
        self.stopping = threading.Event()
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.listener.settimeout(0.05)
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self._accept, daemon=True).start()
        case.addCleanup(self.stop)

    def _accept(self):
        while not self.stopping.is_set():
            try:
                conn, _ = self.listener.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            self.connections += 1
            threading.Thread(target=self._handle, args=(conn,), daemon=True).start()

    def _handle(self, conn):
        head = b""
        try:
            conn.settimeout(5)
            if self.tls is not None:
                conn = self.tls.wrap_socket(conn, server_side=True)
            if self.greeting:
                conn.sendall(self.greeting)
            while b"\r\n\r\n" not in head:
                data = conn.recv(4096)
                if not data:
                    break
                head += data
        except OSError:
            pass
        self.received.append(head)
        try:
            if b"\r\n\r\n" in head:
                self.respond(conn, self.stopping)
        except OSError:
            pass
        finally:
            conn.close()

    def stop(self):
        self.stopping.set()
        self.listener.close()

    def request(self, index=0):
        wait_until(lambda: len(self.received) > index)
        line, *fields = self.received[index].split(b"\r\n\r\n")[0].decode("latin-1").split("\r\n")
        return line, [tuple(field.split(": ", 1)) for field in fields]


class TrackedTarget(Target):
    """Même cible, avec une preuve que tous les handlers ont fermé leur connexion."""

    def __init__(self, *args, **kwargs):
        self.closed = 0
        self.active = self.peak = 0
        self.lock = threading.Lock()
        super().__init__(*args, **kwargs)

    def _handle(self, conn):
        with self.lock:
            self.active += 1
            self.peak = max(self.peak, self.active)
        try:
            super()._handle(conn)
        finally:
            with self.lock:
                self.active -= 1
                self.closed += 1

    def idle(self):
        with self.lock:
            return self.active == 0 and self.closed == self.connections


def _name(text):
    return x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, text)])


class Pki:
    """AC de test et certificats de serveur (EC P-256), écrits dans un dossier temporaire."""

    def __init__(self, directory):
        self.directory = Path(directory)
        self.ca_key = ec.generate_private_key(ec.SECP256R1())
        now = datetime.datetime.now(datetime.timezone.utc)
        usage = x509.KeyUsage(digital_signature=True, content_commitment=False,
                              key_encipherment=False, data_encipherment=False,
                              key_agreement=False, key_cert_sign=True, crl_sign=True,
                              encipher_only=False, decipher_only=False)
        self.ca = (x509.CertificateBuilder().subject_name(_name("display-control test CA"))
                   .issuer_name(_name("display-control test CA"))
                   .public_key(self.ca_key.public_key())
                   .serial_number(x509.random_serial_number())
                   .not_valid_before(now - datetime.timedelta(days=1))
                   .not_valid_after(now + datetime.timedelta(days=1))
                   .add_extension(x509.BasicConstraints(ca=True, path_length=None), critical=True)
                   .add_extension(usage, critical=True)
                   .add_extension(x509.SubjectKeyIdentifier.from_public_key(
                       self.ca_key.public_key()), critical=False)
                   .sign(self.ca_key, hashes.SHA256()))
        self.ca_path = self._write("ca.pem", self.ca.public_bytes(serialization.Encoding.PEM))
        self.count = 0

    def _write(self, name, data):
        path = self.directory / name
        path.write_bytes(data)
        return str(path)

    def server(self, host, *, by_ca=True, expired=False):
        """(certificat, clé, empreinte SHA-256 du DER) d'un serveur nommé `host`."""
        key = ec.generate_private_key(ec.SECP256R1())
        signer, issuer = (self.ca_key, self.ca.subject) if by_ca else (key, _name(host))
        now = datetime.datetime.now(datetime.timezone.utc)
        end = now - datetime.timedelta(days=1) if expired else now + datetime.timedelta(days=1)
        certificate = (x509.CertificateBuilder().subject_name(_name(host)).issuer_name(issuer)
                       .public_key(key.public_key()).serial_number(x509.random_serial_number())
                       .not_valid_before(now - datetime.timedelta(days=2)).not_valid_after(end)
                       .add_extension(x509.SubjectAlternativeName([x509.DNSName(host)]),
                                      critical=False)
                       .add_extension(x509.BasicConstraints(ca=False, path_length=None),
                                      critical=True)
                       .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(
                           signer.public_key()), critical=False)
                       .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]),
                                      critical=False)
                       .sign(signer, hashes.SHA256()))
        self.count += 1
        cert = self._write(f"server-{self.count}.pem",
                           certificate.public_bytes(serialization.Encoding.PEM))
        key_path = self._write(f"server-{self.count}.key", key.private_bytes(
            serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption()))
        der = certificate.public_bytes(serialization.Encoding.DER)
        return cert, key_path, hashlib.sha256(der).hexdigest()


def server_context(cert, key, names=None):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    if names is not None:
        context.sni_callback = lambda _sock, name, _context: names.append(name)
    return context


def deadline_threads():
    return [thread for thread in threading.enumerate()
            if thread.name == "relay-deadline" and thread.is_alive()]


class FetchCase(unittest.TestCase):
    def tearDown(self):
        # Chaque requête arme un minuteur d'échéance : il ne doit jamais survivre à sa réponse.
        self.assertEqual(deadline_threads(), [])

    def get(self, resource, target="/", headers=(), method="GET", resolve=never_resolve):
        response = fetch(resource, method, target, list(headers), resolve=resolve)
        return response, b"".join(response.chunks())

    def refused(self, resource, method="GET", target="/", headers=(), resolve=never_resolve):
        """La requête est refusée sans qu'aucune connexion ne soit tentée."""
        with mock.patch.object(relay_fetch, "_connect") as connect:
            with self.assertRaises(RelayError) as caught:
                fetch(resource, method, target, list(headers), resolve=resolve)
        connect.assert_not_called()
        return caught.exception

    def failed(self, resource, target="/", headers=(), resolve=never_resolve):
        """La cible a été jointe mais sa réponse est refusée avant tout envoi vers l'écran."""
        try:
            response = fetch(resource, "GET", target, list(headers), resolve=resolve)
        except RelayError as error:
            return error
        response.close()
        self.fail("RelayError attendu")

    def failed_in_body(self, response):
        received = 0
        with self.assertRaises(RelayError) as caught:
            for chunk in response.chunks():
                received += len(chunk)
        return caught.exception, received

    def loopback(self, target, **fields):
        return declare(f"http://127.0.0.1:{target.port}/", allow_loopback=True, **fields)


class LimitTests(unittest.TestCase):
    def test_q11_starting_values(self):
        self.assertEqual((relay_fetch.CONNECT_SECONDS, relay_fetch.SILENCE_SECONDS,
                          relay_fetch.TOTAL_SECONDS), (5, 15, 60))
        self.assertEqual(relay_fetch.MAX_RESPONSE_BYTES, 16 * MIB)
        self.assertEqual((relay_fetch.MAX_RESPONSE_HEADERS, relay_fetch.MAX_RESPONSE_HEADER_BYTES),
                         (40, 8 * 1024))
        self.assertEqual(relay_fetch.MAX_REQUEST_HEADER_BYTES, 8 * 1024)
        self.assertEqual(relay_fetch.CHUNK_BYTES, 8 * 1024)


class ConcurrencyTests(FetchCase):
    """Récupération après saturation DNS et connexions HTTP/TLS réellement simultanées."""

    def parallel(self, calls):
        ready = threading.Barrier(len(calls) + 1)
        results = [None] * len(calls)

        def run(index, call):
            try:
                ready.wait(3)
                results[index] = call()
            except Exception as error:
                results[index] = error

        threads = [threading.Thread(target=run, args=(index, call), daemon=True)
                   for index, call in enumerate(calls)]
        try:
            for thread in threads:
                thread.start()
            ready.wait(3)
            until = time.monotonic() + 3
            for thread in threads:
                thread.join(max(0, until - time.monotonic()))
            self.assertTrue(all(not thread.is_alive() for thread in threads),
                            "une requête survit à son échéance")
            return results
        finally:
            ready.abort()
            until = time.monotonic() + 1
            for thread in threads:
                if thread.ident is not None:
                    thread.join(max(0, until - time.monotonic()))

    def test_all_resolver_slots_recover_after_their_callers_time_out(self):
        target = TrackedTarget(self)
        resource = declare(f"http://grafana.test:{target.port}/", allow_loopback=True)
        release = threading.Event()
        entered = threading.Barrier(8)
        all_entered = threading.Event()

        def blocked(host, port, type=0):
            entered.wait(2)
            all_entered.set()
            release.wait(3)
            return resolver(["127.0.0.1"])(host, port, type=type)

        def expired_request():
            try:
                fetch(resource, "GET", "/", [], resolve=blocked)
            except RelayError as error:
                return error.code
            return "unexpected success"

        try:
            with mock.patch.object(relay_fetch, "TOTAL_SECONDS", 0.5):
                self.assertEqual(self.parallel([expired_request] * 8),
                                 ["target_timeout"] * 8)
            self.assertTrue(all_entered.is_set(), "les huit résolveurs doivent avoir été occupés")
            self.assertEqual(target.connections, 0)
            release.set()
            self.assertTrue(wait_until(lambda: not any(
                thread.name == "relay-resolver" for thread in threading.enumerate())))
            # Les huit nouvelles résolutions doivent entrer ensemble : une seule place
            # récupérée ne suffirait pas. Après la barrière, de vrais sockets répondent.
            recovered = threading.Barrier(8)

            def resolve_together(host, port, type=0):
                recovered.wait(2)
                return resolver(["127.0.0.1"])(host, port, type=type)

            with mock.patch.object(relay_fetch, "TOTAL_SECONDS", 3):
                results = self.parallel([
                    lambda: self.get(resource, resolve=resolve_together)[1]] * 8)
            self.assertEqual(results, [b"ok"] * 8)
            self.assertTrue(wait_until(target.idle))
            self.assertEqual(target.closed, 8)
        finally:
            release.set()
            entered.abort()

    def test_concurrent_http_and_tls_requests_close_and_allow_the_next_wave(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        certificate = Pki(temporary.name).server("grafana.test", by_ca=False)
        tls = server_context(*certificate[:2])
        early_eof = threading.Semaphore(0)

        def wait_for_client_close(conn, stopping):
            conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n")
            while conn.recv(1024):
                pass
            early_eof.release()

        targets = [
            TrackedTarget(self, reply(body=b"ok"), tls=tls),
            TrackedTarget(self, drip(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n",
                                     interval=0.02)),
            TrackedTarget(self, raw_reply(b"HTTP/1.1 200 OK\r\nBad Header: no\r\n\r\n")),
            TrackedTarget(self, wait_for_client_close, tls=tls),
        ]
        resources = [declare(
            f"{'https' if index in (0, 3) else 'http'}://grafana.test:{target.port}/",
            allow_loopback=True, **({"tls_fingerprint": certificate[2]}
                                   if index in (0, 3) else {}))
            for index, target in enumerate(targets)]
        # Linux fournit la mesure de descripteurs ; ailleurs les connexions et fils
        # restent vérifiés par les mêmes requêtes. Les quatre listeners sont inclus.
        descriptor_directory = Path("/proc/self/fd")
        descriptors_before = (len(list(descriptor_directory.iterdir()))
                              if descriptor_directory.is_dir() else None)
        responses = []
        response_lock = threading.Lock()

        def request(index):
            try:
                response = fetch(resources[index], "GET", "/", [],
                                 resolve=resolver(["127.0.0.1"]))
                # Garder la réponse vivante jusqu'aux assertions : sans cela, le refcount
                # CPython fermerait une socket oubliée et masquerait un close() défectueux.
                with response_lock:
                    responses.append(response)
                if index == 3:
                    response.close()
                    return response.status, "closed early"
                return response.status, b"".join(response.chunks())
            except RelayError as error:
                return error.code, error.reason

        with mock.patch.multiple(relay_fetch, TOTAL_SECONDS=0.75, SILENCE_SECONDS=0.4):
            for wave in range(4):
                try:
                    results = self.parallel([lambda index=index: request(index)
                                             for _ in range(3) for index in range(4)])
                    self.assertEqual(results, [(200, b"ok"),
                                               ("target_timeout", "deadline"),
                                               ("target_unreachable", "bad_response"),
                                               (200, "closed early")] * 3, f"vague {wave + 1}")
                    self.assertTrue(all(early_eof.acquire(timeout=1) for _ in range(3)),
                                    "la cible TLS doit constater les trois fermetures précoces")
                    self.assertTrue(wait_until(lambda: all(target.idle() for target in targets)))
                    self.assertEqual(deadline_threads(), [])
                    self.assertTrue(wait_until(lambda: not any(
                        thread.name == "relay-resolver" for thread in threading.enumerate())))
                    if descriptors_before is not None:
                        self.assertEqual(len(list(descriptor_directory.iterdir())),
                                         descriptors_before)
                finally:
                    for response in responses:
                        response.close()
                    responses.clear()
        self.assertEqual([target.closed for target in targets], [12, 12, 12, 12])
        self.assertGreaterEqual(targets[1].peak, 2)


class CancellationTests(FetchCase):
    """T7 contracts written without execution while ci-runner is unavailable."""

    def worker(self, call, cancel=None):
        outcomes = []

        def run():
            try:
                outcomes.append(call())
            except BaseException as error:
                outcomes.append(error)

        worker = threading.Thread(target=run, daemon=True)
        worker.start()
        def cleanup():
            if cancel is not None:
                cancel.cancel()
            worker.join(2)
            self.assertFalse(worker.is_alive(), "request worker survived cleanup")

        self.addCleanup(cleanup)
        return worker, outcomes

    def test_cancellation_before_fetch_never_resolves_or_connects(self):
        token = relay_fetch.FetchCancellation()
        token.cancel()
        token.cancel()
        with mock.patch.object(relay_fetch, "_connect") as connect:
            resolve = mock.Mock(side_effect=AssertionError("DNS after cancellation"))
            with self.assertRaises(relay_fetch.FetchCancelled):
                fetch(declare("http://grafana.test/"), "GET", "/", [], resolve=resolve, cancel=token)
        self.assertTrue(token.cancelled.is_set())
        resolve.assert_not_called()
        connect.assert_not_called()
        token.close()
        token.close()

    def test_cancel_shuts_down_without_releasing_the_workers_retained_handle(self):
        sender, peer = socket.socketpair()
        self.addCleanup(sender.close)
        self.addCleanup(peer.close)
        peer.settimeout(1)
        token = relay_fetch.FetchCancellation()
        token._bind(sender)
        retained = token._handle
        token.cancel()
        token.cancel()
        self.assertEqual(peer.recv(1), b"")
        self.assertGreaterEqual(retained.fileno(), 0)
        with self.assertRaises(relay_fetch.FetchCancelled):
            token.raise_if_cancelled()
        token.close()
        token.close()
        self.assertEqual(retained.fileno(), -1)

    def test_cancel_during_dns_returns_quickly_and_discards_late_answers(self):
        entered, release, resolver_done = threading.Event(), threading.Event(), threading.Event()
        token = relay_fetch.FetchCancellation()

        def resolve(host, port, type=0):
            entered.set()
            try:
                release.wait(2)
                return resolver(["127.0.0.1"])(host, port, type=type)
            finally:
                resolver_done.set()

        try:
            with mock.patch.object(relay_fetch, "_connect") as connect:
                worker, outcomes = self.worker(lambda: fetch(
                    declare("http://grafana.test/", allow_loopback=True), "GET", "/", [],
                    resolve=resolve, cancel=token), token)
                self.assertTrue(entered.wait(1))
                started = time.monotonic()
                token.cancel()
                worker.join(.5)
                self.assertFalse(worker.is_alive())
                self.assertLess(time.monotonic() - started, .5)
                self.assertIsInstance(outcomes[0], relay_fetch.FetchCancelled)
                release.set()
                self.assertTrue(resolver_done.wait(1))
                connect.assert_not_called()
        finally:
            token.cancel()
            release.set()

    def test_waiting_for_a_resolver_slot_can_be_cancelled_without_spawning_a_worker(self):
        slots = threading.BoundedSemaphore(1)
        slots.acquire()
        entered = threading.Event()
        wrapped_slots = mock.Mock(wraps=slots)

        def acquire(*args, **kwargs):
            entered.set()
            return slots.acquire(*args, **kwargs)

        wrapped_slots.acquire.side_effect = acquire
        token = relay_fetch.FetchCancellation()
        resolve = mock.Mock(side_effect=AssertionError("No DNS slot was admitted"))
        try:
            with mock.patch.object(relay_fetch, "_RESOLVER_SLOTS", wrapped_slots), \
                    mock.patch.object(relay_fetch, "_connect") as connect:
                worker, outcomes = self.worker(lambda: fetch(
                    declare("http://grafana.test/"), "GET", "/", [], resolve=resolve, cancel=token), token)
                self.assertTrue(entered.wait(1))
                token.cancel()
                worker.join(.5)
                self.assertFalse(worker.is_alive())
                self.assertIsInstance(outcomes[0], relay_fetch.FetchCancelled)
                resolve.assert_not_called()
                connect.assert_not_called()
        finally:
            token.cancel()
            slots.release()

    def test_pending_tcp_connect_registers_its_handle_before_connect_and_cancels(self):
        token = relay_fetch.FetchCancellation()
        entered = threading.Event()
        handles = []

        class Handle:
            def __init__(self):
                self.closed = False
                handles.append(self)

            def dup(self):
                return Handle()

            def shutdown(self, _how):
                pass

            def close(self):
                self.closed = True

        class PendingSocket:
            def __init__(self):
                self.closed = False

            def dup(self):
                return Handle()

            def setblocking(self, _blocking):
                pass

            def connect_ex(self, _address):
                if not handles:
                    raise AssertionError("TCP connect began before a cancellation handle existed")
                entered.set()
                return errno.EINPROGRESS

            def close(self):
                self.closed = True

        raw = PendingSocket()
        selector = mock.MagicMock()
        selector.__enter__.return_value = selector
        selector.select.side_effect = lambda timeout: (token.cancelled.wait(timeout), [])[1]

        def connect():
            try:
                return relay_fetch._connect(ipaddress.ip_address("127.0.0.1"), 8080, 5, cancel=token)
            finally:
                token.close()

        with mock.patch.object(relay_fetch.socket, "socket", return_value=raw), \
                mock.patch.object(relay_fetch.selectors, "DefaultSelector", return_value=selector):
            worker, outcomes = self.worker(connect, token)
            self.assertTrue(entered.wait(1))
            token.cancel()
            worker.join(.5)
        self.assertFalse(worker.is_alive())
        self.assertIsInstance(outcomes[0], relay_fetch.FetchCancelled)
        self.assertTrue(raw.closed)
        self.assertTrue(handles and all(handle.closed for handle in handles))

    def test_cancelling_tls_stops_before_any_http_or_credentials_are_written(self):
        listener = socket.create_server(("127.0.0.1", 0))
        listener.settimeout(1)
        self.addCleanup(listener.close)
        handshake_seen, peer_closed = threading.Event(), threading.Event()
        received = []

        def target():
            connection = None
            try:
                connection, _ = listener.accept()
                connection.settimeout(2)
                received.append(connection.recv(4096))
                handshake_seen.set()
                while data := connection.recv(4096):
                    received.append(data)
            except OSError:
                pass
            finally:
                if connection is not None:
                    connection.close()
                peer_closed.set()

        peer = threading.Thread(target=target, daemon=True)
        peer.start()
        self.addCleanup(peer.join, 2)
        token = relay_fetch.FetchCancellation()
        self.addCleanup(token.cancel)
        resource = declare(f"https://127.0.0.1:{listener.getsockname()[1]}/", allow_loopback=True,
                           tls_fingerprint="a" * 64)
        worker, outcomes = self.worker(lambda: fetch(
            resource, "GET", "/", [("Authorization", "Bearer CREDENTIAL")], cancel=token), token)
        self.assertTrue(handshake_seen.wait(1))
        started = time.monotonic()
        token.cancel()
        worker.join(.5)
        self.assertFalse(worker.is_alive())
        self.assertLess(time.monotonic() - started, .5)
        self.assertIsInstance(outcomes[0], relay_fetch.FetchCancelled)
        self.assertTrue(peer_closed.wait(1))
        peer.join(1)
        self.assertFalse(peer.is_alive())
        self.assertNotIn(b"GET /", b"".join(received))
        self.assertNotIn(b"CREDENTIAL", b"".join(received))

    def test_status_headers_and_body_waits_cancel_without_closing_the_reader_on_control_thread(self):
        original_close = relay_fetch.http.client.HTTPResponse.close
        original_begin = relay_fetch._BoundedHTTPResponse.begin
        for prefix in (b"", b"HTTP/1.1 200 OK\r\nContent-Type: text",
                       b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n"):
            with self.subTest(prefix=prefix):
                entered, closed = threading.Event(), threading.Event()
                reader_started = threading.Event()
                close_threads = []

                def respond(connection, stopping):
                    try:
                        connection.sendall(prefix)
                        entered.set()
                        while connection.recv(1024):
                            pass
                    finally:
                        closed.set()

                target = TrackedTarget(self, respond)
                token = relay_fetch.FetchCancellation()

                def request():
                    response = None
                    try:
                        response = fetch(self.loopback(target), "GET", "/", [], cancel=token)
                        return b"".join(response.chunks())
                    finally:
                        if response is not None:
                            response.close()
                        token.close()

                def close_response(response):
                    close_threads.append(threading.get_ident())
                    return original_close(response)

                def begin_reader(response):
                    reader_started.set()
                    return original_begin(response)

                with mock.patch.object(relay_fetch.http.client.HTTPResponse, "close", close_response), \
                        mock.patch.object(relay_fetch._BoundedHTTPResponse, "begin", begin_reader):
                    worker, outcomes = self.worker(request, token)
                    self.assertTrue(entered.wait(1))
                    # Cancel only once the reader exists: before getresponse there is nothing to close.
                    self.assertTrue(reader_started.wait(1))
                    caller = threading.get_ident()
                    started = time.monotonic()
                    token.cancel()
                    token.cancel()
                    self.assertLess(time.monotonic() - started, .1)
                    worker.join(.5)
                    self.assertFalse(worker.is_alive())
                    self.assertIsInstance(outcomes[0], relay_fetch.FetchCancelled)
                    self.assertTrue(closed.wait(1))
                self.assertTrue(wait_until(target.idle))
                self.assertTrue(close_threads)
                self.assertNotIn(caller, close_threads)

    def test_cancellation_after_a_body_read_prevents_yielding_that_chunk(self):
        target = TrackedTarget(self, reply(body=b"x"))
        token = relay_fetch.FetchCancellation()
        response = fetch(self.loopback(target), "GET", "/", [], cancel=token)
        original_read = response._body.read1

        def read_then_cancel(size):
            result = original_read(size)
            token.cancel()
            return result

        response._body.read1 = read_then_cancel
        with self.assertRaises(relay_fetch.FetchCancelled):
            next(response.chunks())
        response.close()
        token.close()
        self.assertTrue(wait_until(target.idle))

    def test_normal_eof_releases_the_token_without_cancelling_the_terminal_frame(self):
        target = TrackedTarget(self, reply(body=b"ok"))
        token = relay_fetch.FetchCancellation()
        response = fetch(self.loopback(target), "GET", "/", [], cancel=token)
        self.assertEqual(b"".join(response.chunks()), b"ok")
        self.assertFalse(token.cancelled.is_set())
        token.raise_if_cancelled()
        self.assertIsNone(token._handle)
        response.close()
        token.close()

    def test_request_deadlines_are_independent_and_do_not_mutate_the_global_budget(self):
        release = threading.Event()

        def respond(connection, stopping):
            connection.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\na")
            release.wait(2)
            connection.sendall(b"bcd")

        target = TrackedTarget(self, respond)
        resource = self.loopback(target)

        def request(deadline):
            response = fetch(resource, "GET", "/", [], deadline_at=deadline)
            return b"".join(response.chunks())

        try:
            short, short_result = self.worker(lambda: request(time.monotonic() + .15))
            long, long_result = self.worker(lambda: request(time.monotonic() + 1.5))
            short.join(.7)
            self.assertFalse(short.is_alive())
            self.assertIsInstance(short_result[0], RelayError)
            self.assertEqual(short_result[0].code, "target_timeout")
            self.assertTrue(long.is_alive())
            self.assertEqual(relay_fetch.TOTAL_SECONDS, 60)
            release.set()
            long.join(1)
            self.assertFalse(long.is_alive())
            self.assertEqual(long_result, [b"abcd"])
            self.assertTrue(wait_until(target.idle))
        finally:
            release.set()

    def test_a_caller_deadline_cannot_extend_the_default_total_budget(self):
        target = TrackedTarget(self, reply(body=b"ok"))
        for deadline in (time.monotonic() + 3600, 10 ** 400):
            with self.subTest(deadline=deadline):
                response = fetch(self.loopback(target), "GET", "/", [], deadline_at=deadline)
                try:
                    self.assertGreater(response._deadline._timer.interval, 0)
                    self.assertLessEqual(response._deadline._timer.interval, 60)
                    self.assertEqual(b"".join(response.chunks()), b"ok")
                finally:
                    response.close()
        self.assertEqual(relay_fetch.TOTAL_SECONDS, 60)

    def test_invalid_or_expired_individual_deadlines_never_connect(self):
        resource = declare("http://grafana.test/")
        for deadline in (float("nan"), float("inf"), -float("inf"), True, "soon"):
            with self.subTest(deadline=deadline), mock.patch.object(relay_fetch, "_connect") as connect:
                resolve = mock.Mock()
                with self.assertRaises(RelayError):
                    fetch(resource, "GET", "/", [], resolve=resolve, deadline_at=deadline)
                resolve.assert_not_called()
                connect.assert_not_called()
        for deadline in (time.monotonic() - 1, -(10 ** 400)):
            with self.subTest(deadline=deadline), mock.patch.object(relay_fetch, "_connect") as connect:
                with self.assertRaises(RelayError) as caught:
                    fetch(resource, "GET", "/", [], deadline_at=deadline)
                self.assertEqual(caught.exception.code, "target_timeout")
                connect.assert_not_called()


class PolicyBeforeConnectionTests(FetchCase):
    """La politique de T1 s'applique avant toute résolution et toute connexion."""

    def test_undeclared_methods_never_reach_the_network(self):
        resource = declare("http://grafana.lan/", methods=["GET"])
        for method in ("HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "TRACE", "CONNECT",
                       "get"):
            with self.subTest(method=method):
                self.assertEqual(self.refused(resource, method=method).code, "method_not_allowed")

    def test_refused_targets_never_reach_the_network(self):
        resource = declare("http://grafana.lan/app", paths=["/app"])
        cases = {"//evil.example/x": "bad_request", "/app/../admin": "bad_request",
                 "/app/%2e%2e/admin": "bad_request", "http://127.0.0.1/": "bad_request",
                 "/admin": "target_denied", "/app-admin": "target_denied"}
        for target, code in cases.items():
            with self.subTest(target=target):
                self.assertEqual(self.refused(resource, target=target).code, code)

    def test_s01_s02_s03_names_resolving_to_the_host_or_to_metadata(self):
        cases = [
            (declare("http://grafana.lan:8080/"), "127.0.0.1", "loopback"),
            (declare("http://grafana.lan:8080/"), "::1", "loopback"),
            (declare("http://grafana.lan:8080/", networks=["127.0.0.0/8", "::1/128"]),
             "127.0.0.1", "loopback"),
            (declare("http://grafana.lan/", allow_loopback=True, networks=["128.0.0.0/1"]),
             "169.254.169.254", "link_local"),
            (declare("http://grafana.lan/", allow_loopback=True), "fd00:ec2::254", "metadata"),
            (declare("http://grafana.lan/", allow_loopback=True, networks=["::/1"]),
             "::ffff:127.0.0.1", "loopback"),
            (declare("http://grafana.lan/", allow_loopback=True, networks=["::/1"]),
             "64:ff9b::7f00:1", "reserved"),
        ]
        for resource, address, reason in cases:
            with self.subTest(address=address, networks=resource.networks):
                resolve = resolver([address])
                error = self.refused(resource, resolve=resolve)
                self.assertEqual((error.code, error.reason), ("target_denied", reason))
                self.assertEqual(resolve.calls, ["grafana.lan"])

    def test_s09b_one_refused_address_refuses_the_whole_request(self):
        resource = declare("http://grafana.lan/")
        cases = {("192.168.1.20", "127.0.0.1"): "loopback",
                 ("127.0.0.1", "192.168.1.20"): "loopback",
                 ("192.168.1.20", "8.8.8.8"): "outside_networks",
                 ("8.8.8.8", "192.168.1.20"): "outside_networks",
                 ("fd12::1", "fd00:ec2::254"): "metadata",
                 ("192.168.1.20", "169.254.169.254"): "link_local"}
        for addresses, reason in cases.items():
            with self.subTest(addresses=addresses):
                resolve = resolver(list(addresses))
                error = self.refused(resource, resolve=resolve)
                self.assertEqual((error.code, error.reason), ("target_denied", reason))
                self.assertEqual(len(resolve.calls), 1)

    def test_s17_names_are_judged_by_their_resolved_address(self):
        for host, address in (("localhost.", "127.0.0.1"), ("foo.localhost", "127.0.0.1"),
                              ("127.0.0.1.nip.io", "127.0.0.1"), ("localtest.me", "127.0.0.1"),
                              ("localtest.me", "::1")):
            with self.subTest(host=host, address=address):
                error = self.refused(declare(f"http://{host}/"), resolve=resolver([address]))
                self.assertEqual((error.code, error.reason), ("target_denied", "loopback"))
        metadata = declare("http://metadata.google.internal/", allow_loopback=True,
                           networks=["128.0.0.0/1"])
        error = self.refused(metadata, resolve=resolver(["169.254.169.254"]))
        self.assertEqual((error.code, error.reason), ("target_denied", "link_local"))

    def test_an_unresolvable_or_empty_name_is_unreachable(self):
        def failing(host, port, type=0):
            raise socket.gaierror(socket.EAI_NONAME, "unknown")

        for resolve in (failing, resolver([])):
            error = self.refused(declare("http://grafana.lan/"), resolve=resolve)
            self.assertEqual(error.code, "target_unreachable")

    def test_malformed_or_oversized_screen_headers_are_refused(self):
        resource = declare("http://grafana.lan/")
        cases = [
            [("Accept", "a\r\nX-Injected: 1")], [("Accept", "a\nb")], [("Accept", "a\rb")],
            [("Accept", "a\x00")], [("Accept", "\x7f")], [("Accept", "é")],
            [("Bad Name", "x")], [("Bad:Name", "x")], [("", "x")], [("Accept\r\n", "x")],
            [("Accept", "a"), ("accept", "b")],
            [("X-Forwarded-For", "1"), ("X-FORWARDED-FOR", "2")],
            [("Origin", "null")], [("Origin", "https://sibling.relay.example")],
            [("Origin", "http://grafana.lan:80")], [("Origin", "http://GRAFANA.lan")],
            [("Accept",)], [("Accept", 1)], [["Accept", "x", "y"]], ["Accept: x"],
            [("User-Agent", "x" * (8 * 1024))],
        ]
        for headers in cases:
            with self.subTest(headers=headers):
                self.assertEqual(self.refused(resource, headers=headers).code, "bad_request")
        for headers in ("Accept: x", None, {"Accept": "x"}):
            with self.subTest(headers=headers):
                with mock.patch.object(relay_fetch, "_connect") as connect:
                    with self.assertRaises(RelayError) as caught:
                        fetch(resource, "GET", "/", headers, resolve=never_resolve)
                self.assertEqual(caught.exception.code, "bad_request")
                connect.assert_not_called()

    def test_errors_never_carry_the_address_the_path_or_a_header(self):
        resource = declare("http://grafana.lan/")
        error = self.refused(resource, resolve=resolver(["8.8.4.4"]))
        error_header = self.refused(resource, headers=[("Authorization", "SECRET\n")])
        for caught in (error, error_header):
            self.assertNotIn("8.8.4.4", str(caught) + caught.reason)
            self.assertNotIn("SECRET", str(caught) + caught.reason)


class ResolutionTests(FetchCase):
    """S09, S17 : une seule résolution par requête, connexion à l'adresse validée seulement."""

    def test_dns_is_cut_by_the_total_deadline_without_a_late_connection(self):
        entered = threading.Event()
        release = threading.Event()
        finished = threading.Event()

        def blocked(host, port, type=0):
            entered.set()
            release.wait(0.8)
            finished.set()
            return resolver(["192.168.1.20"])(host, port, type=type)

        started = time.monotonic()
        try:
            with mock.patch.object(relay_fetch, "TOTAL_SECONDS", 0.1):
                with mock.patch.object(relay_fetch, "_connect",
                                       side_effect=ConnectionRefusedError) as connect:
                    error = self.failed(declare("http://grafana.lan/"), resolve=blocked)
                    elapsed = time.monotonic() - started
                    self.assertEqual(error.code, "target_timeout")
                    self.assertLess(elapsed, 0.5)
                    self.assertTrue(entered.wait(1))
                    release.set()
                    self.assertTrue(finished.wait(1))
                    connect.assert_not_called()
        finally:
            release.set()

    def test_concurrent_blocked_dns_has_bounded_resolver_workers(self):
        release = threading.Event()
        lock = threading.Lock()
        active = peak = 0
        results = []

        def blocked(host, port, type=0):
            nonlocal active, peak
            with lock:
                active += 1
                peak = max(peak, active)
            try:
                release.wait(0.8)
                return resolver(["192.168.1.20"])(host, port, type=type)
            finally:
                with lock:
                    active -= 1

        resource = declare("http://grafana.lan/")

        def worker():
            try:
                fetch(resource, "GET", "/", [], resolve=blocked)
                results.append("unexpected success")
            except RelayError as error:
                results.append(error.code)

        workers = [threading.Thread(target=worker) for _ in range(20)]
        try:
            with mock.patch.object(relay_fetch, "TOTAL_SECONDS", 0.1):
                with mock.patch.object(relay_fetch, "_connect",
                                       side_effect=ConnectionRefusedError) as connect:
                    for thread in workers:
                        thread.start()
                    for thread in workers:
                        thread.join(1)
                    self.assertTrue(all(not thread.is_alive() for thread in workers))
                    self.assertEqual(results, ["target_timeout"] * 20)
                    self.assertLessEqual(peak, 8)
                    release.set()
                    connect.assert_not_called()
        finally:
            release.set()
            for thread in workers:
                if thread.ident is not None:
                    thread.join(1)

    def test_s09_rebinding_one_resolution_and_the_validated_address_only(self):
        target = Target(self)
        resource = declare("http://grafana.lan:3000/")
        resolve = resolver(["192.168.1.20"], ["127.0.0.1"])
        connect = forwarding_to(target.port)
        with mock.patch.object(relay_fetch, "_connect", connect):
            response, body = self.get(resource, resolve=resolve)
            self.assertEqual((response.status, body), (200, b"ok"))
            self.assertEqual(resolve.calls, ["grafana.lan"])
            self.assertEqual(connect.calls, [("192.168.1.20", 3000)])
            self.assertEqual(target.request()[1][0], ("Host", "grafana.lan:3000"))
            # La requête suivante résout à nouveau, une fois, et la nouvelle réponse est jugée.
            with self.assertRaises(RelayError) as caught:
                fetch(resource, "GET", "/", [], resolve=resolve)
        self.assertEqual((caught.exception.code, caught.exception.reason),
                         ("target_denied", "loopback"))
        self.assertEqual(resolve.calls, ["grafana.lan", "grafana.lan"])
        self.assertEqual(connect.calls, [("192.168.1.20", 3000)])
        self.assertEqual(target.connections, 1)

    def test_a_literal_address_is_never_resolved(self):
        target = Target(self)
        response, body = self.get(self.loopback(target))
        self.assertEqual((response.status, body), (200, b"ok"))
        self.assertEqual(target.request()[1][0], ("Host", f"127.0.0.1:{target.port}"))

    def test_the_next_validated_address_is_tried_without_resolving_again(self):
        target = Target(self)
        resolve = resolver(["192.168.1.20", "192.168.1.21"])
        connect = forwarding_to(target.port, refuse={"192.168.1.20"})
        with mock.patch.object(relay_fetch, "_connect", connect):
            response, _ = self.get(declare("http://grafana.lan/"), resolve=resolve)
        self.assertEqual(response.status, 200)
        self.assertEqual(connect.calls, [("192.168.1.20", 80), ("192.168.1.21", 80)])
        self.assertEqual(len(resolve.calls), 1)

    def test_connection_failures_are_unreachable_within_the_connect_budget(self):
        timeouts = []

        def connect(address, port, timeout):
            timeouts.append(timeout)
            raise TimeoutError

        resolve = resolver(["192.168.1.20", "fd12::1"])
        with mock.patch.object(relay_fetch, "_connect", connect):
            error = self.failed(declare("http://grafana.lan/"), resolve=resolve)
        self.assertEqual(error.code, "target_unreachable")
        self.assertTrue(timeouts and all(0 < value <= relay_fetch.CONNECT_SECONDS
                                         for value in timeouts))

    def test_total_deadline_expiring_during_tcp_is_a_timeout(self):
        def connect(address, port, timeout):
            time.sleep(timeout + 0.01)
            raise TimeoutError

        resource = declare("http://127.0.0.1/", allow_loopback=True)
        with mock.patch.multiple(relay_fetch, TOTAL_SECONDS=0.03, CONNECT_SECONDS=5):
            with mock.patch.object(relay_fetch, "_connect", connect):
                error = self.failed(resource)
        self.assertEqual((error.code, error.reason), ("target_timeout", "deadline"))

    def test_connect_budget_expiring_before_total_deadline_stays_unreachable(self):
        def connect(address, port, timeout):
            time.sleep(timeout + 0.01)
            raise TimeoutError

        resource = declare("http://127.0.0.1/", allow_loopback=True)
        with mock.patch.multiple(relay_fetch, TOTAL_SECONDS=1, CONNECT_SECONDS=0.03):
            with mock.patch.object(relay_fetch, "_connect", connect):
                error = self.failed(resource)
        self.assertEqual((error.code, error.reason), ("target_unreachable", "connect"))

    def test_socket_returned_after_total_deadline_is_closed(self):
        late_socket = socket.socket()

        def connect(address, port, timeout):
            time.sleep(timeout + 0.01)
            return late_socket

        try:
            with mock.patch.object(relay_fetch, "_connect", connect):
                with self.assertRaises(RelayError) as caught:
                    relay_fetch._open([ipaddress.ip_address("127.0.0.1")], 80,
                                      time.monotonic() + 0.03)
            self.assertEqual((caught.exception.code, caught.exception.reason),
                             ("target_timeout", "deadline"))
            self.assertEqual(late_socket.fileno(), -1)
        finally:
            late_socket.close()

    def test_a_closed_port_is_unreachable(self):
        with socket.create_server(("127.0.0.1", 0)) as listener:
            port = listener.getsockname()[1]
        error = self.failed(declare(f"http://127.0.0.1:{port}/", allow_loopback=True))
        self.assertEqual(error.code, "target_unreachable")

    def test_s17_localhost_with_the_real_resolver(self):
        target = Target(self)
        for host in ("localhost", "LOCALHOST"):
            with self.subTest(host=host):
                error = self.refused(declare(f"http://{host}:{target.port}/"),
                                     resolve=socket.getaddrinfo)
                self.assertEqual((error.code, error.reason), ("target_denied", "loopback"))
        self.assertEqual(target.connections, 0)
        opened = declare(f"http://localhost:{target.port}/", allow_loopback=True)
        response, body = self.get(opened, resolve=socket.getaddrinfo)
        self.assertEqual((response.status, body), (200, b"ok"))
        self.assertEqual(target.request()[1][0], ("Host", f"localhost:{target.port}"))


class RequestTests(FetchCase):
    """S13 et Q9 : seuls les en-têtes de la liste blanche passent ; l'agent n'ajoute que `Host`
    (celui de la déclaration) et `Connection: close`."""

    ALLOWED = [("Accept", "text/html"), ("Accept-Encoding", "gzip, br"),
               ("Accept-Language", "fr-FR"), ("Cache-Control", "no-cache"), ("If-Match", '"a"'),
               ("If-None-Match", '"b"'), ("If-Modified-Since", "Wed, 01 Oct 2026 10:00:00 GMT"),
               ("Range", "bytes=0-99"), ("User-Agent", "kiosque/1"),
               ("Authorization", "Basic dTpw")]
    HOSTILE = [("Host", "127.0.0.1"), ("X-Forwarded-For", "10.9.9.9"),
               ("X-Forwarded-Host", "evil.example"), ("X-Forwarded-Proto", "https"),
               ("Forwarded", "for=10.9.9.9"), ("X-Real-IP", "10.9.9.9"),
               ("CF-Connecting-IP", "10.9.9.9"), ("True-Client-IP", "10.9.9.9"),
               ("Proxy-Authorization", "Basic eDp5"), ("Expect", "100-continue"),
               ("Content-Length", "5"), ("Transfer-Encoding", "chunked"),
               ("Connection", "keep-alive, Upgrade"), ("Upgrade", "websocket"), ("TE", "trailers"),
               ("Keep-Alive", "timeout=5"), ("Proxy-Connection", "keep-alive"),
               ("Via", "1.1 edge"), ("Referer", "https://abc.relay.example/p?api_key=SECRET"),
               ("Sec-Fetch-Site", "same-origin"), ("Sec-Fetch-Dest", "document"),
               ("Content-Type", "text/plain"), ("X-Custom", "1")]

    def test_s13_only_allowed_headers_reach_the_target(self):
        target = Target(self)
        resource = self.loopback(target)
        cookie = ("Cookie", "__Host-relay=CAPABILITY; session=abc; __host-RELAY=CAPABILITY2")
        self.get(resource, "/page?x=1",
                 self.ALLOWED + self.HOSTILE + [cookie, ("Origin", resource.origin)])
        line, fields = target.request()
        self.assertEqual(line, "GET /page?x=1 HTTP/1.1")
        self.assertEqual(fields, [("Host", f"127.0.0.1:{target.port}")] + self.ALLOWED +
                         [("Cookie", "session=abc"), ("Origin", resource.origin),
                          ("Connection", "close")])
        self.assertNotIn(b"CAPABILITY", target.received[0])
        self.assertNotIn(b"SECRET", target.received[0])

    def test_q9_nothing_is_added_beyond_host_and_connection_close(self):
        target = Target(self)
        self.get(self.loopback(target))
        self.assertEqual(target.request(), ("GET / HTTP/1.1", [
            ("Host", f"127.0.0.1:{target.port}"), ("Connection", "close")]))

    def test_a_cookie_header_left_empty_is_dropped(self):
        target = Target(self)
        self.get(self.loopback(target), headers=[("Cookie", "__Host-relay=CAPABILITY")])
        self.assertEqual([name for name, _ in target.request()[1]], ["Host", "Connection"])

    def test_the_validated_target_is_sent_byte_for_byte(self):
        target = Target(self)
        self.get(self.loopback(target), "/ap%69/x;v=1?q=%2Fhome&r[]=1|2")
        self.assertEqual(target.request()[0], "GET /ap%69/x;v=1?q=%2Fhome&r[]=1|2 HTTP/1.1")

    def test_one_connection_per_request(self):
        target = Target(self)
        resource = self.loopback(target)
        self.get(resource)
        self.get(resource)
        self.assertEqual(target.connections, 2)

    def test_head_reads_no_body(self):
        target = Target(self, raw_reply(b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n"))
        response, body = self.get(self.loopback(target), method="HEAD")
        self.assertEqual((response.status, body), (200, b""))
        self.assertEqual(target.request()[0], "HEAD / HTTP/1.1")

    def test_the_request_header_budget_is_8_kio(self):
        target = Target(self)
        resource = self.loopback(target)
        fitting = [("User-Agent", "x" * (8 * 1024 - len("User-Agent") - 4))]
        self.get(resource, headers=fitting)
        self.assertEqual(target.request()[1][1], fitting[0])
        over = [("User-Agent", fitting[0][1] + "x")]
        self.assertEqual(self.refused(resource, headers=over).code, "bad_request")
        self.assertEqual(target.connections, 1)


class ResponseTests(FetchCase):
    """Réponse de la cible : statut, liste blanche, cookies, redirections (S10), plafonds."""

    KEPT = [("Content-Type", "text/html"), ("Content-Encoding", "gzip"),
            ("Content-Language", "fr"), ("ETag", '"v1"'),
            ("Last-Modified", "Wed, 01 Oct 2026 10:00:00 GMT"), ("Accept-Ranges", "bytes"),
            ("Content-Range", "bytes 0-1/2"), ("Content-Disposition", "inline"),
            ("Vary", "Accept-Encoding"), ("Content-Security-Policy", "default-src 'self'"),
            ("Content-Security-Policy", "frame-ancestors 'none'"),
            ("Content-Security-Policy-Report-Only", "default-src 'none'"),
            ("X-Frame-Options", "SAMEORIGIN"), ("Permissions-Policy", "camera=()"),
            ("Cross-Origin-Opener-Policy", "same-origin"),
            ("Cross-Origin-Embedder-Policy", "require-corp"),
            ("Cross-Origin-Resource-Policy", "same-origin"),
            ("WWW-Authenticate", 'Basic realm="stats"')]
    DROPPED = [("Server", "nginx"), ("X-Powered-By", "PHP"),
               ("Strict-Transport-Security", "max-age=1"), ("Alt-Svc", 'h3=":443"'),
               ("Public-Key-Pins", 'pin-sha256="x"'), ("Clear-Site-Data", '"*"'),
               ("Refresh", "0; url=http://127.0.0.1:8783/"), ("Content-Location", "/x"),
               ("Cache-Control", "public, max-age=86400"),
               ("Expires", "Thu, 01 Oct 2099 10:00:00 GMT"), ("Age", "10"),
               ("CDN-Cache-Control", "max-age=1"), ("Cloudflare-CDN-Cache-Control", "max-age=1"),
               ("Surrogate-Control", "max-age=1"), ("Connection", "keep-alive"),
               ("Keep-Alive", "timeout=5"), ("Upgrade", "h2c"), ("Trailer", "X"),
               ("Proxy-Authenticate", "Basic"), ("Access-Control-Allow-Origin", "*"),
               ("Link", "</x>; rel=preload"),
               ("X-Forwarded-For", "1.2.3.4")]

    def test_allowed_response_headers_pass_under_their_canonical_name(self):
        lowered = [(name.lower(), value) for name, value in self.KEPT]
        target = Target(self, reply(headers=lowered, body=b"ok"))
        response, body = self.get(self.loopback(target))
        self.assertEqual((response.status, response.headers, body), (200, self.KEPT, b"ok"))

    def test_other_response_headers_are_dropped(self):
        target = Target(self, reply(headers=self.DROPPED, body=b"ok"))
        response, _ = self.get(self.loopback(target))
        self.assertEqual(response.headers, [])

    def test_target_cookies_lose_domain_and_never_overwrite_the_relay_cookie(self):
        cookies = [("Set-Cookie", "__Host-relay=forged; Path=/; Secure"),
                   ("Set-Cookie", "__HOST-Relay=forged"),
                   ("Set-Cookie", "sid=1; Domain=.relay.example; Path=/; HttpOnly"),
                   ("Set-Cookie", "pref=a; domain=relay.example"), ("Set-Cookie", "plain=2")]
        target = Target(self, reply(headers=cookies))
        response, _ = self.get(self.loopback(target))
        self.assertEqual(response.headers, [("Set-Cookie", "sid=1; Path=/; HttpOnly"),
                                            ("Set-Cookie", "pref=a"), ("Set-Cookie", "plain=2")])

    def test_cookie_limits(self):
        target = Target(self)
        resource = self.loopback(target)
        target.respond = reply(headers=[("Set-Cookie", f"c{n}=1") for n in range(21)])
        self.assertEqual(self.failed(resource).code, "too_large")
        target.respond = reply(headers=[("Set-Cookie", "c=" + "x" * 4095)])
        self.assertEqual(self.failed(resource).code, "too_large")
        target.respond = reply(headers=[("Set-Cookie", f"c{n}=1") for n in range(20)])
        self.assertEqual(len(self.get(resource)[0].headers), 20)

    def test_q4_status_outside_200_599_is_refused(self):
        target = Target(self)
        resource = self.loopback(target)
        for status in (101, 103, 199, 600, 999):
            with self.subTest(status=status):
                target.respond = reply(status)
                error = self.failed(resource)
                self.assertEqual((error.code, error.reason), ("target_unreachable", "bad_response"))
        for raw in (b"SSH-2.0-OpenSSH_9.9\r\n\r\n", b"HTTP/1.1 2000 OK\r\n\r\n",
                    b"HTTP/1.1 abc OK\r\n\r\n", b"\r\n\r\n"):
            with self.subTest(raw=raw):
                target.respond = raw_reply(raw)
                self.assertEqual(self.failed(resource).code, "target_unreachable")
        for status in (200, 204, 304, 404, 599):
            with self.subTest(status=status):
                target.respond = reply(status)
                self.assertEqual(self.get(resource)[0].status, status)

    def test_forwarded_header_values_are_visible_ascii(self):
        target = Target(self)
        resource = self.loopback(target)
        for raw in (b"Content-Type: text/html\x01", b"Content-Type: text/html\r\n ; charset=x",
                    b"Content-Disposition: inline; filename=\xe9.pdf"):
            with self.subTest(raw=raw):
                target.respond = raw_reply(b"HTTP/1.1 200 OK\r\n" + raw +
                                           b"\r\nContent-Length: 0\r\n\r\n")
                error = self.failed(resource)
                self.assertEqual((error.code, error.reason), ("target_unreachable", "bad_response"))
        target.respond = raw_reply(b"HTTP/1.1 200 OK\r\nServer: \xe9\x01\r\n"
                                   b"Content-Length: 0\r\n\r\n")
        self.assertEqual(self.get(resource)[0].headers, [])

    def test_s10_redirects_to_internal_or_foreign_targets_are_refused_never_followed(self):
        internal = Target(self)
        target = Target(self)
        resource = declare(f"http://127.0.0.1:{target.port}/app/", allow_loopback=True,
                           paths=["/app"])
        same = f"http://127.0.0.1:{target.port}"
        locations = (f"http://127.0.0.1:{internal.port}/app/metrics",
                     "http://127.0.0.1:8783/metrics", "http://169.254.169.254/latest/meta-data/",
                     "//127.0.0.1/", f"//127.0.0.1:{internal.port}/app/", "/\\127.0.0.1",
                     "/\\evil.example", f"{same}/\\evil.example", f"{same}//evil.example/",
                     "/app/a b", "/app/a\tb", "/app/\x01", f"http://grafana.lan:{target.port}@127.0.0.1/",
                     "http://other.lan/app/", "/../admin", "/autre/", f"https://127.0.0.1:{target.port}/app/",
                     "/app/x#frag", "javascript:alert(1)")
        fetches = 0
        for status in (301, 302, 303, 307, 308):
            for location in locations:
                with self.subTest(status=status, location=location):
                    target.respond = reply(status, [("Location", location)])
                    self.assertEqual(self.failed(resource, "/app/page").code, "redirect_refused")
                    fetches += 1
        self.assertEqual(internal.connections, 0)
        self.assertEqual(target.connections, fetches)

    def test_a_same_origin_redirect_is_rewritten_relative_and_not_followed(self):
        target = Target(self)
        resource = declare(f"http://127.0.0.1:{target.port}/app/", allow_loopback=True,
                           paths=["/app"])
        cases = {"/app/next?x=1": "/app/next?x=1", "next": "/app/next",
                 f"http://127.0.0.1:{target.port}/app/login": "/app/login"}
        for location, rewritten in cases.items():
            with self.subTest(location=location):
                target.respond = reply(302, [("Location", location)])
                response, _ = self.get(resource, "/app/page")
                self.assertEqual((response.status, response.headers),
                                 (302, [("Location", rewritten)]))
        self.assertEqual(target.connections, len(cases))

    def test_location_is_checked_whatever_the_status_and_only_once(self):
        target = Target(self)
        resource = self.loopback(target)
        target.respond = reply(201, [("Location", "/created")])
        self.assertEqual(self.get(resource)[0].headers, [("Location", "/created")])
        target.respond = reply(200, [("Location", "http://169.254.169.254/")])
        self.assertEqual(self.failed(resource).code, "redirect_refused")
        target.respond = reply(302, [("Location", "/a"), ("Location", "/b")])
        self.assertEqual(self.failed(resource).code, "redirect_refused")

    def test_response_header_limits(self):
        target = Target(self)
        resource = self.loopback(target)
        target.respond = reply(headers=[(f"X-H{n}", "v") for n in range(39)])
        self.assertEqual(self.get(resource)[0].status, 200)
        target.respond = reply(headers=[(f"X-H{n}", "v") for n in range(40)])
        self.assertEqual(self.failed(resource).code, "too_large")
        target.respond = reply(headers=[("X-Big", "x" * (8 * 1024))])
        self.assertEqual(self.failed(resource).code, "too_large")

    def test_malformed_raw_header_lines_are_refused_before_parsing(self):
        target = Target(self)
        resource = self.loopback(target)
        for line in (b"invalid header", b" continued", b"Bad Name: value"):
            with self.subTest(line=line):
                target.respond = raw_reply(b"HTTP/1.1 200 OK\r\n" + line +
                                           b"\r\nContent-Length: 0\r\n\r\n")
                error = self.failed(resource)
                self.assertEqual((error.code, error.reason),
                                 ("target_unreachable", "bad_response"))
        target.respond = raw_reply(b"HTTP/1.1 200 OK\r\n" + b"invalid header\r\n" * 40 +
                                   b"Content-Length: 0\r\n\r\n")
        self.assertEqual(self.failed(resource).code, "target_unreachable")

    def test_internal_carriage_returns_are_refused_before_parsing(self):
        target = Target(self)
        resource = self.loopback(target)
        cases = (
            b"HTTP/1.1 200 OK\r\nX-Test: ok\rinvalid header\r\n"
            b"Content-Length: 0\r\n\r\nextra",
            b"HTTP/1.1 200 OK\r\nX-Test: ok\r folded\r\n"
            b"Content-Length: 0\r\n\r\n",
            b"HTTP/1.1 100 Continue\r\nX-Test: ok\rinvalid header\r\n\r\n"
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        )
        for raw in cases:
            with self.subTest(raw=raw):
                target.respond = raw_reply(raw)
                error = self.failed(resource)
                self.assertEqual((error.code, error.reason),
                                 ("target_unreachable", "bad_response"))

    def test_raw_header_count_and_bytes_are_bounded(self):
        target = Target(self)
        resource = self.loopback(target)
        cases = (
            b"X-A: x\r\n" * 40 + b"Content-Length: 0\r\n",
            b"X-A: " + b"x" * (8 * 1024) + b"\r\n",
            (b"X-A: " + b"x" * 500 + b"\r\n") * 17,
        )
        for headers in cases:
            with self.subTest(size=len(headers)):
                target.respond = raw_reply(b"HTTP/1.1 200 OK\r\n" + headers + b"\r\n")
                self.assertEqual(self.failed(resource).code, "too_large")

    def test_interim_responses_share_the_raw_header_budget(self):
        target = Target(self)
        resource = self.loopback(target)
        target.respond = raw_reply((b"HTTP/1.1 100 Continue\r\nX-A: x\r\n\r\n" * 40) +
                                   b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
        self.assertEqual(self.failed(resource).code, "too_large")

    def test_a_declared_length_over_16_mib_is_refused_before_any_byte(self):
        target = Target(self, stall(f"HTTP/1.1 200 OK\r\nContent-Length: {16 * MIB + 1}\r\n\r\n"
                                    .encode()))
        started = time.monotonic()
        self.assertEqual(self.failed(self.loopback(target)).code, "too_large")
        self.assertLess(time.monotonic() - started, 2)

    def test_the_body_is_cut_at_16_mib(self):
        target = Target(self, body_of(16 * MIB + 1, length=False))
        response = fetch(self.loopback(target), "GET", "/", [], resolve=never_resolve)
        error, received = self.failed_in_body(response)
        self.assertEqual(error.code, "too_large")
        self.assertLessEqual(received, 16 * MIB)
        target.respond = body_of(16 * MIB)
        self.assertEqual(len(self.get(self.loopback(target))[1]), 16 * MIB)

    def test_chunks_are_at_most_8_kio(self):
        target = Target(self, body_of(100 * 1024))
        response = fetch(self.loopback(target), "GET", "/", [], resolve=never_resolve)
        chunks = list(response.chunks())
        self.assertEqual(sum(map(len, chunks)), 100 * 1024)
        self.assertLessEqual(max(map(len, chunks)), relay_fetch.CHUNK_BYTES)
        target.respond = raw_reply(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                                   b"4e20\r\n" + b"y" * 20000 + b"\r\n0\r\n\r\n")
        response = fetch(self.loopback(target), "GET", "/", [], resolve=never_resolve)
        self.assertEqual(response.headers, [])
        chunks = list(response.chunks())
        self.assertEqual(b"".join(chunks), b"y" * 20000)
        self.assertLessEqual(max(map(len, chunks)), relay_fetch.CHUNK_BYTES)

    def test_a_truncated_body_is_an_error_not_a_short_success(self):
        target = Target(self, raw_reply(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n"
                                        b"0123456789"))
        response = fetch(self.loopback(target), "GET", "/", [], resolve=never_resolve)
        error, received = self.failed_in_body(response)
        self.assertEqual((error.code, received), ("target_unreachable", 10))
        target.respond = raw_reply(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                                   b"64\r\n0123456789")
        response = fetch(self.loopback(target), "GET", "/", [], resolve=never_resolve)
        self.assertEqual(self.failed_in_body(response)[0].code, "target_unreachable")

    def test_closing_early_releases_the_connection(self):
        target = Target(self, body_of(MIB))
        response = fetch(self.loopback(target), "GET", "/", [], resolve=never_resolve)
        next(response.chunks())
        response.close()
        response.close()


class DeadlineTests(FetchCase):
    """Silence de 15 s et durée totale de 60 s, réduits ici pour la vitesse du test."""

    def setUp(self):
        self.target = Target(self)
        self.resource = self.loopback(self.target)

    def timed_out(self, respond, **limits):
        self.target.respond = respond
        started = time.monotonic()
        with mock.patch.multiple(relay_fetch, **limits):
            error = self.failed(self.resource)
        self.assertEqual(error.code, "target_timeout")
        return time.monotonic() - started

    def test_silence_before_the_status_line(self):
        self.assertLess(self.timed_out(stall(), SILENCE_SECONDS=0.3), 3)

    def test_silence_inside_the_body(self):
        self.target.respond = stall(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n01")
        with mock.patch.object(relay_fetch, "SILENCE_SECONDS", 0.3):
            response = fetch(self.resource, "GET", "/", [], resolve=never_resolve)
            error, received = self.failed_in_body(response)
        self.assertEqual((error.code, received), ("target_timeout", 2))

    def test_the_total_deadline_cuts_a_target_that_drips_its_headers(self):
        # Chaque octet arrive bien avant le délai de silence : seul le minuteur total coupe.
        elapsed = self.timed_out(drip(b"HTTP/1.1 200 OK\r\nX-Slow: "), TOTAL_SECONDS=0.5)
        self.assertLess(elapsed, 3)

    def test_the_deadline_is_not_mistaken_for_the_end_of_a_body_without_length(self):
        self.target.respond = drip(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n", b"x")
        started = time.monotonic()
        with mock.patch.object(relay_fetch, "TOTAL_SECONDS", 0.5):
            response = fetch(self.resource, "GET", "/", [], resolve=never_resolve)
            error, received = self.failed_in_body(response)
        self.assertEqual(error.code, "target_timeout")
        self.assertGreater(received, 0)
        self.assertLess(time.monotonic() - started, 3)

    def test_the_total_deadline_covers_the_tls_handshake(self):
        silent = Target(self, stall())
        resource = declare(f"https://127.0.0.1:{silent.port}/", allow_loopback=True,
                           tls_fingerprint="ab" * 32)
        started = time.monotonic()
        with mock.patch.object(relay_fetch, "TOTAL_SECONDS", 0.5):
            error = self.failed(resource)
        self.assertEqual(error.code, "target_timeout")
        self.assertLess(time.monotonic() - started, 3)


class TlsTests(FetchCase):
    """S24 et Q8 : AC du système avec nom = hôte déclaré, ou empreinte du certificat comparée
    avant le premier octet de la requête ; jamais « ne pas vérifier » ; TLS 1.2 au moins."""

    @classmethod
    def setUpClass(cls):
        cls.directory = tempfile.TemporaryDirectory()
        cls.pki = Pki(cls.directory.name)
        cls.trusted = cls.pki.server("grafana.test")
        cls.other_name = cls.pki.server("other.test")
        cls.expired = cls.pki.server("grafana.test", expired=True)
        cls.self_signed = cls.pki.server("grafana.test", by_ca=False)

    @classmethod
    def tearDownClass(cls):
        cls.directory.cleanup()

    def setUp(self):
        # Les AC « du système » sont remplacées par l'AC de test (lue par OpenSSL à chaque
        # contexte créé), jamais par un paramètre du code de production.
        self.enterContext(mock.patch.dict(os.environ, {"SSL_CERT_FILE": self.pki.ca_path}))
        self.names = []

    def serve(self, certificate, **options):
        return Target(self, tls=server_context(*certificate[:2], names=self.names), **options)

    def https(self, target, **fields):
        return declare(f"https://grafana.test:{target.port}/", allow_loopback=True, **fields)

    def assert_refused_before_any_request_byte(self, target, resource):
        error = self.failed(resource, resolve=resolver(["127.0.0.1"]))
        self.assertEqual(error.code, "target_tls_error")
        self.assertTrue(wait_until(lambda: len(target.received) == 1))
        self.assertEqual(target.received, [b""])

    def test_s24_a_trusted_certificate_for_the_declared_name(self):
        target = self.serve(self.trusted)
        response, body = self.get(self.https(target), resolve=resolver(["127.0.0.1"]))
        self.assertEqual((response.status, body), (200, b"ok"))
        self.assertEqual(self.names, ["grafana.test"])
        self.assertEqual(target.request()[1][0], ("Host", f"grafana.test:{target.port}"))

    def test_s24_wrong_name_expired_or_self_signed_without_pin(self):
        for certificate in (self.other_name, self.expired, self.self_signed):
            with self.subTest(certificate=certificate[0]):
                target = self.serve(certificate)
                self.assert_refused_before_any_request_byte(target, self.https(target))

    def test_s24_a_pinned_certificate_needs_no_authority(self):
        target = self.serve(self.self_signed)
        resource = self.https(target, tls_fingerprint=self.self_signed[2].upper())
        response, body = self.get(resource, resolve=resolver(["127.0.0.1"]))
        self.assertEqual((response.status, body), (200, b"ok"))
        self.assertEqual(self.names, ["grafana.test"])

    def test_s24_a_fingerprint_mismatch_stops_before_the_first_request_byte(self):
        # Une empreinte déclarée remplace les AC : un certificat valide pour l'AC mais d'une autre
        # empreinte est refusé, sans repli.
        for certificate in (self.self_signed, self.trusted):
            with self.subTest(certificate=certificate[0]):
                target = self.serve(certificate)
                resource = self.https(target, tls_fingerprint=self.other_name[2])
                self.assert_refused_before_any_request_byte(target, resource)

    def test_tls_1_2_is_the_explicit_minimum_in_both_modes(self):
        # Fixé dans le code, pas laissé au niveau de sécurité par défaut d'OpenSSL, qui varie
        # selon la distribution (§4.3, étape 9).
        for fields in ({}, {"tls_fingerprint": self.trusted[2]}):
            with self.subTest(fields=fields):
                context = relay_fetch._tls_context(declare("https://grafana.test/", **fields))
                self.assertEqual(context.minimum_version, ssl.TLSVersion.TLSv1_2)
                self.assertEqual(context.verify_mode,
                                 ssl.CERT_NONE if fields else ssl.CERT_REQUIRED)
                self.assertEqual(context.check_hostname, not fields)

    def test_tls_below_1_2_is_refused(self):
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", DeprecationWarning)
            try:
                old = server_context(*self.trusted[:2])
                old.set_ciphers("DEFAULT:@SECLEVEL=0")
                old.minimum_version = ssl.TLSVersion.TLSv1
                old.maximum_version = ssl.TLSVersion.TLSv1_1
                permissive = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
                permissive.check_hostname = False
                permissive.verify_mode = ssl.CERT_NONE
                permissive.set_ciphers("DEFAULT:@SECLEVEL=0")
                permissive.minimum_version = ssl.TLSVersion.TLSv1
            except (ValueError, ssl.SSLError):
                self.skipTest("TLS 1.1 indisponible dans cet OpenSSL")
        target = Target(self, tls=old)
        # Témoin : la cible parle bien TLS 1.1 à un client qui l'accepte.
        try:
            with socket.create_connection(("127.0.0.1", target.port), timeout=3) as raw:
                with permissive.wrap_socket(raw, server_hostname="grafana.test") as tls:
                    self.assertEqual(tls.version(), "TLSv1.1")
        except ssl.SSLError:
            self.skipTest("TLS 1.1 refusé par cet OpenSSL")
        for fields in ({}, {"tls_fingerprint": self.trusted[2]}):
            with self.subTest(fields=fields):
                error = self.failed(self.https(target, **fields), resolve=resolver(["127.0.0.1"]))
                self.assertEqual(error.code, "target_tls_error")

    def test_a_plain_http_target_behind_an_https_declaration(self):
        target = Target(self, greeting=b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
        for fields in ({}, {"tls_fingerprint": self.trusted[2]}):
            with self.subTest(fields=fields):
                error = self.failed(self.https(target, **fields), resolve=resolver(["127.0.0.1"]))
                self.assertEqual(error.code, "target_tls_error")


if __name__ == "__main__":
    unittest.main()
