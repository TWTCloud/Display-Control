"""Transactional mail configuration and delivery, using only local SMTP peers."""

import base64
from dataclasses import FrozenInstanceError
from email import policy
from email.parser import BytesParser
from pathlib import Path
import queue
import socket
import ssl
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

from display_control.common import ensure_certificate
from display_control import mail as mail_module
from display_control.mail import MailDispatcher, SMTPConfig, parse_smtp_config


class MailConfigTests(unittest.TestCase):
    def parse(self, changes=None):
        environment = {"DISPLAY_SMTP_HOST": "smtp.example.test",
                       "DISPLAY_MAIL_FROM": "accounts@example.test"}
        environment.update(changes or {})
        return parse_smtp_config(environment)

    def test_absent_smtp_and_empty_compose_defaults_disable_mail(self):
        self.assertIsNone(parse_smtp_config({}))
        self.assertIsNone(parse_smtp_config({"DISPLAY_SMTP_HOST": "", "DISPLAY_SMTP_PORT": "587",
                                            "DISPLAY_SMTP_SECURITY": "starttls",
                                            "DISPLAY_SMTP_USER": "", "DISPLAY_SMTP_PASSWORD": "",
                                            "DISPLAY_SMTP_PASSWORD_B64": "", "DISPLAY_MAIL_FROM": "",
                                            "DISPLAY_SMTP_CA_FILE": ""}))

    def test_complete_config_defaults_to_starttls_and_port_587(self):
        config = self.parse()
        self.assertEqual((config.host, config.port, config.security, config.sender),
                         ("smtp.example.test", 587, "starttls", "accounts@example.test"))
        self.assertEqual((config.username, config.password, config.ca_file), ("", "", ""))

    def test_tls_credentials_and_explicit_ca_are_kept(self):
        config = self.parse({"DISPLAY_SMTP_SECURITY": "tls", "DISPLAY_SMTP_PORT": "465",
                             "DISPLAY_SMTP_USER": "relay-user",
                             "DISPLAY_SMTP_PASSWORD": "relay-secret",
                             "DISPLAY_SMTP_CA_FILE": "/local/test-ca.pem"})
        self.assertEqual((config.port, config.security, config.username, config.password,
                          config.ca_file),
                         (465, "tls", "relay-user", "relay-secret", "/local/test-ca.pem"))

    def test_password_b64_decodes_without_changing_its_contents(self):
        password = " relay-secret$with spaces "
        encoded = base64.b64encode(password.encode()).decode()
        config = self.parse({"DISPLAY_SMTP_USER": "relay-user",
                             "DISPLAY_SMTP_PASSWORD_B64": encoded})
        self.assertEqual(config.password, password)

    def test_password_and_b64_cannot_be_combined(self):
        with self.assertRaises(ValueError) as raised:
            self.parse({"DISPLAY_SMTP_USER": "relay-user", "DISPLAY_SMTP_PASSWORD": "secret",
                        "DISPLAY_SMTP_PASSWORD_B64": "c2VjcmV0"})
        self.assertNotIn("secret", str(raised.exception))
        self.assertNotIn("c2VjcmV0", str(raised.exception))

    def test_bad_base64_and_non_utf8_secrets_are_rejected_without_echo(self):
        for encoded in ("not base64$secret", "/w=="):
            with self.subTest(encoded=encoded):
                with self.assertRaises(ValueError) as raised:
                    self.parse({"DISPLAY_SMTP_USER": "relay-user",
                                "DISPLAY_SMTP_PASSWORD_B64": encoded})
                self.assertNotIn(encoded, str(raised.exception))

    def test_partial_configuration_without_host_is_rejected(self):
        for key, value in (("DISPLAY_MAIL_FROM", "private@example.test"),
                           ("DISPLAY_SMTP_USER", "private-user"),
                           ("DISPLAY_SMTP_PASSWORD", "private-secret"),
                           ("DISPLAY_SMTP_PASSWORD_B64", "Zml4dHVyZQ=="),
                           ("DISPLAY_SMTP_CA_FILE", "/private/ca.pem"),
                           ("DISPLAY_SMTP_PORT", "465"),
                           ("DISPLAY_SMTP_SECURITY", "tls")):
            with self.subTest(key=key):
                with self.assertRaises(ValueError) as raised:
                    parse_smtp_config({key: value})
                self.assertNotIn(value, str(raised.exception))

    def test_sender_and_paired_credentials_are_required(self):
        for changes in ({"DISPLAY_MAIL_FROM": ""}, {"DISPLAY_SMTP_USER": "private-user"},
                        {"DISPLAY_SMTP_PASSWORD": "private-secret"}):
            with self.subTest(changes=tuple(changes)):
                with self.assertRaises(ValueError) as raised:
                    self.parse(changes)
                self.assertNotIn("private-user", str(raised.exception))
                self.assertNotIn("private-secret", str(raised.exception))

    def test_insecure_security_modes_and_invalid_ports_are_rejected(self):
        for security in ("none", "plain", "false", "TLS", "tls\n"):
            with self.subTest(security=security), self.assertRaises(ValueError):
                self.parse({"DISPLAY_SMTP_SECURITY": security})
        for port in ("0", "65536", "-1", "1.5", "bad-secret", ""):
            with self.subTest(port=port):
                with self.assertRaises(ValueError) as raised:
                    self.parse({"DISPLAY_SMTP_PORT": port})
                self.assertNotIn("bad-secret", str(raised.exception))
        self.assertEqual(self.parse({"DISPLAY_SMTP_PORT": "1"}).port, 1)
        self.assertEqual(self.parse({"DISPLAY_SMTP_PORT": "65535"}).port, 65535)

    def test_sender_and_host_reject_injection_and_multiple_addresses(self):
        for sender in ("a@example.test\r\nBcc: victim@example.test", "a@example.test\n",
                       "a@example.test,b@example.test", "Name <a@example.test>",
                       "missing-at.example.test", "a@", "a@b\x00.example.test"):
            with self.subTest(sender=sender):
                with self.assertRaises(ValueError) as raised:
                    self.parse({"DISPLAY_MAIL_FROM": sender})
                self.assertNotIn(sender, str(raised.exception))
        for host in ("smtp.example.test\n", "smtp.example.test\x00", "https://smtp.example.test"):
            with self.subTest(host=host), self.assertRaises(ValueError):
                self.parse({"DISPLAY_SMTP_HOST": host})

    def test_configuration_is_immutable_and_repr_hides_private_configuration(self):
        config = self.parse({"DISPLAY_SMTP_USER": "private-user",
                             "DISPLAY_SMTP_PASSWORD": "private-secret",
                             "DISPLAY_SMTP_CA_FILE": "/private/ca.pem"})
        with self.assertRaises(FrozenInstanceError):
            config.password = "changed"
        for value in ("smtp.example.test", "accounts@example.test", "private-user",
                      "private-secret", "/private/ca.pem"):
            self.assertNotIn(value, repr(config))

    def test_direct_config_constructor_enforces_the_same_security_boundary(self):
        for changes in ({"security": "plain"}, {"port": 0}, {"port": True},
                        {"sender": "bad\r\nBcc: x@example.test"},
                        {"username": "user-only"}, {"host": ""}):
            fields = {"host": "smtp.example.test", "sender": "accounts@example.test"}
            fields.update(changes)
            with self.subTest(changes=tuple(changes)), self.assertRaises(ValueError):
                SMTPConfig(**fields)


def wait_until(predicate, timeout=2):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.01)
    return bool(predicate())


def mail_threads():
    return [thread for thread in threading.enumerate() if thread.name == "display-mail"]


class LocalSMTP:
    """A TLS SMTP peer: records actual commands and message bytes on a loopback socket."""

    def __init__(self, case, cert, key, *, security="starttls", advertise_tls=True,
                 auth_failure=False, data_failure=False, stall_at=None):
        self.security = security
        self.advertise_tls = advertise_tls
        self.auth_failure = auth_failure
        self.data_failure = data_failure
        self.stall_at = stall_at
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.context.load_cert_chain(cert, key)
        self.commands = []
        self.messages = queue.Queue()
        self.attempted = queue.Queue()
        self.accepted = threading.Event()
        self.stalled = threading.Event()
        self.closed = threading.Event()
        self.peer_closed = threading.Event()
        self.stopping = threading.Event()
        self.lock = threading.Lock()
        self.connections = 0
        self.sockets = set()
        self.handlers = []
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.listener.settimeout(0.05)
        self.port = self.listener.getsockname()[1]
        self.thread = threading.Thread(target=self._accept, name="test-smtp-listener", daemon=True)
        self.thread.start()
        case.addCleanup(self.stop)

    def _accept(self):
        while not self.stopping.is_set():
            try:
                sock, _ = self.listener.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            sock.settimeout(3)
            with self.lock:
                self.connections += 1
                self.sockets.add(sock)
                handler = threading.Thread(target=self._handle, args=(sock,),
                                           name="test-smtp-handler", daemon=True)
                self.handlers.append(handler)
            handler.start()

    def _tls(self, sock):
        wrapped = self.context.wrap_socket(sock, server_side=True, do_handshake_on_connect=False)
        with self.lock:
            self.sockets.discard(sock)
            self.sockets.add(wrapped)
        try:
            wrapped.do_handshake()
        except OSError:
            with self.lock:
                self.sockets.discard(wrapped)
            wrapped.close()
            raise
        return wrapped

    def _stall(self, sock):
        self.stalled.set()
        while not self.stopping.is_set():
            try:
                data = sock.recv(65536)
            except ConnectionResetError:
                # A shutdown during STARTTLS can reset an in-flight ClientHello.
                self.peer_closed.set()
                return
            if not data:
                self.peer_closed.set()
                return

    def _handle(self, sock):
        stream = None
        secured = False
        authenticated = False
        self.accepted.set()
        try:
            if self.security == "tls":
                if self.stall_at == "handshake":
                    self._stall(sock)
                    return
                sock = self._tls(sock)
                secured = True
            if self.stall_at == "greeting":
                self._stall(sock)
                return
            sock.sendall(b"220 localhost test SMTP\r\n")
            stream = sock.makefile("rb")
            while not self.stopping.is_set():
                line = stream.readline(8192)
                if not line:
                    self.peer_closed.set()
                    return
                verb, separator, arguments = line.rstrip(b"\r\n").partition(b" ")
                self.commands.append((secured, verb.upper() + separator + arguments))
                command = line.split(b" ", 1)[0].strip().upper()
                if command == b"EHLO":
                    features = b"250-localhost\r\n"
                    if not secured and self.advertise_tls:
                        features += b"250-STARTTLS\r\n"
                    sock.sendall(features + b"250 AUTH PLAIN\r\n")
                elif command == b"STARTTLS":
                    if not self.advertise_tls:
                        sock.sendall(b"502 no TLS\r\n")
                        continue
                    sock.sendall(b"220 begin TLS\r\n")
                    stream.close()
                    stream = None
                    if self.stall_at == "handshake":
                        self._stall(sock)
                        return
                    sock = self._tls(sock)
                    secured = True
                    authenticated = False
                    stream = sock.makefile("rb")
                elif command == b"AUTH":
                    if not secured:
                        sock.sendall(b"538 encryption required\r\n")
                    elif self.auth_failure:
                        sock.sendall(b"535 private@example.test private-secret private-token\r\n")
                    else:
                        credentials = base64.b64decode(line.split()[2]).split(b"\x00")
                        authenticated = credentials == [b"", b"relay-user", b"relay-secret"]
                        sock.sendall(b"235 authenticated\r\n" if authenticated
                                     else b"535 bad credentials\r\n")
                elif command in (b"MAIL", b"RCPT"):
                    sock.sendall(b"250 accepted\r\n" if secured else b"530 TLS required\r\n")
                elif command == b"DATA":
                    sock.sendall(b"354 send data\r\n")
                    parts = []
                    while True:
                        part = stream.readline(8192)
                        if part in (b".\r\n", b""):
                            break
                        parts.append(part[1:] if part.startswith(b"..") else part)
                    raw = b"".join(parts)
                    self.attempted.put(raw)
                    if self.stall_at == "data":
                        self._stall(sock)
                        return
                    if self.data_failure:
                        sock.sendall(b"554 private@example.test private-secret private-token\r\n")
                    else:
                        self.messages.put(raw)
                        sock.sendall(b"250 delivered\r\n")
                elif command == b"RSET":
                    sock.sendall(b"250 reset\r\n")
                elif command == b"QUIT":
                    sock.sendall(b"221 bye\r\n")
                    return
                else:
                    sock.sendall(b"502 unsupported\r\n")
        except OSError:
            # TLS refusal, a network timeout, and cancellation are expected test cases.
            pass
        finally:
            if stream is not None:
                stream.close()
            with self.lock:
                self.sockets.discard(sock)
            sock.close()
            self.closed.set()

    def stop(self):
        self.stopping.set()
        self.listener.close()
        self.thread.join(timeout=2)
        with self.lock:
            sockets, handlers = list(self.sockets), list(self.handlers)
        for sock in sockets:
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            sock.close()
        for handler in handlers:
            handler.join(timeout=2)
        if self.thread.is_alive() or any(handler.is_alive() for handler in handlers):
            raise AssertionError("the local SMTP fixture left a thread running")


class MailDispatcherTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temporary.cleanup)
        cls.cert, cls.key, _ = ensure_certificate(Path(temporary.name), "mail", "localhost")

    def setUp(self):
        self.dispatchers = []
        self.addCleanup(self.close_dispatchers)

    def close_dispatchers(self):
        for dispatcher in self.dispatchers:
            dispatcher.close()
        self.assertEqual(mail_threads(), [], "mail workers outlived their dispatcher")

    def server(self, **options):
        return LocalSMTP(self, str(self.cert), str(self.key), **options)

    def dispatcher(self, peer=None, *, config_changes=None, **options):
        fields = {"host": "localhost", "port": peer.port if peer else 587,
                  "security": peer.security if peer else "starttls",
                  "sender": "accounts@example.test", "ca_file": str(self.cert)}
        fields.update(config_changes or {})
        dispatcher = MailDispatcher(SMTPConfig(**fields), **options)
        self.dispatchers.append(dispatcher)
        return dispatcher

    def assert_private_logs(self, captured):
        logs = "\n".join(captured.output)
        for value in ("@", "localhost", "relay-user", "relay-secret", "private-secret",
                      "private-token", str(self.cert)):
            self.assertNotIn(value, logs)
        return logs

    def test_starttls_delivers_plain_text_after_tls_and_authentication(self):
        peer = self.server()
        dispatcher = self.dispatcher(peer, config_changes={"username": "relay-user",
                                                          "password": "relay-secret"})
        self.assertTrue(dispatcher.enqueue("person@example.test", "Confirmez votre adresse",
                                           "Suivez ce lien :\nhttps://example.test/#t=token\n.texte\n"))
        raw = peer.messages.get(timeout=3)
        message = BytesParser(policy=policy.default).parsebytes(raw)
        self.assertEqual((message["From"], message["To"], message["Subject"]),
                         ("accounts@example.test", "person@example.test", "Confirmez votre adresse"))
        self.assertEqual(message.get_content_type(), "text/plain")
        self.assertFalse(message.is_multipart())
        self.assertEqual(message.get_content().replace("\r\n", "\n"),
                         "Suivez ce lien :\nhttps://example.test/#t=token\n.texte\n")
        self.assertTrue(peer.closed.wait(2))
        commands = [(secure, command.split(b" ", 1)[0]) for secure, command in peer.commands]
        self.assertEqual(commands, [(False, b"EHLO"), (False, b"STARTTLS"), (True, b"EHLO"),
                                    (True, b"AUTH"), (True, b"MAIL"), (True, b"RCPT"),
                                    (True, b"DATA"), (True, b"QUIT")])
        # SMTP keywords are case-insensitive; Python 3.13 spells this FROM
        # argument differently from 3.12. Keep the envelope address exact.
        envelopes = [(secure, line.partition(b":")[0].upper() + b":" + line.partition(b":")[2])
                     for secure, line in peer.commands if b":" in line]
        self.assertIn((True, b"MAIL FROM:<accounts@example.test>"), envelopes)
        self.assertIn((True, b"RCPT TO:<person@example.test>"), envelopes)

    def test_implicit_tls_delivers_without_starttls_or_unconfigured_login(self):
        peer = self.server(security="tls")
        dispatcher = self.dispatcher(peer)
        self.assertTrue(dispatcher.enqueue("person@example.test", "Confirmation", "Lien fixe"))
        self.assertIn(b"Lien fixe", peer.messages.get(timeout=3))
        self.assertTrue(peer.closed.wait(2))
        self.assertTrue(all(secure for secure, _ in peer.commands))
        self.assertFalse(any(command.startswith((b"AUTH", b"STARTTLS"))
                             for _, command in peer.commands))

    def test_supplied_verified_context_can_trust_a_local_ca(self):
        peer = self.server()
        context = ssl.create_default_context(cafile=str(self.cert))
        dispatcher = self.dispatcher(peer, config_changes={"ca_file": ""}, context=context)
        self.assertTrue(dispatcher.enqueue("person@example.test", "Confirmation", "Lien fixe"))
        self.assertIn(b"Lien fixe", peer.messages.get(timeout=3))

    def test_system_ca_store_refuses_an_untrusted_certificate_in_both_modes(self):
        for security in ("tls", "starttls"):
            with self.subTest(security=security):
                peer = self.server(security=security)
                dispatcher = self.dispatcher(peer, config_changes={"ca_file": ""})
                with self.assertLogs("display_control.auth", level="WARNING") as captured:
                    self.assertTrue(dispatcher.enqueue("person@example.test", "Private", "private-token"))
                    self.assertTrue(wait_until(lambda: bool(captured.output)))
                self.assertIn("reason=SSLCertVerificationError", self.assert_private_logs(captured))
                self.assertTrue(peer.messages.empty())
                self.assertFalse(any(command.startswith((b"AUTH", b"MAIL"))
                                     for _, command in peer.commands))
                dispatcher.close()

    def test_explicit_ca_still_verifies_the_smtp_hostname(self):
        peer = self.server(security="tls")
        dispatcher = self.dispatcher(peer, config_changes={"host": "127.0.0.1"})
        with self.assertLogs("display_control.auth", level="WARNING") as captured:
            self.assertTrue(dispatcher.enqueue("person@example.test", "Private", "private-token"))
            self.assertTrue(wait_until(lambda: bool(captured.output)))
        self.assertIn("reason=SSLCertVerificationError", self.assert_private_logs(captured))
        self.assertTrue(peer.messages.empty())

    def test_permissive_tls_contexts_are_rejected_before_worker_start(self):
        no_hostname = ssl.create_default_context()
        no_hostname.check_hostname = False
        no_certificate = ssl.create_default_context()
        no_certificate.check_hostname = False
        no_certificate.verify_mode = ssl.CERT_NONE
        for context in (no_hostname, no_certificate):
            with self.subTest(context=context), self.assertRaises(ValueError):
                self.dispatcher(context=context)
        self.assertEqual(mail_threads(), [])

    def test_missing_starttls_never_falls_back_to_plaintext(self):
        peer = self.server(advertise_tls=False)
        dispatcher = self.dispatcher(peer, config_changes={"username": "relay-user",
                                                          "password": "relay-secret"})
        with self.assertLogs("display_control.auth", level="WARNING") as captured:
            self.assertTrue(dispatcher.enqueue("person@example.test", "Private", "private-token"))
            self.assertTrue(wait_until(lambda: bool(captured.output)))
        self.assertIn("reason=SMTPNotSupportedError", self.assert_private_logs(captured))
        self.assertFalse(any(command.startswith((b"AUTH", b"MAIL", b"DATA"))
                             for _, command in peer.commands))

    def test_authentication_failure_is_private_and_the_next_message_can_succeed(self):
        peer = self.server(auth_failure=True)
        dispatcher = self.dispatcher(peer, config_changes={"username": "relay-user",
                                                          "password": "relay-secret"})
        with self.assertLogs("display_control.auth", level="WARNING") as captured:
            self.assertTrue(dispatcher.enqueue("person@example.test", "Private", "private-token"))
            self.assertTrue(wait_until(lambda: bool(captured.output)))
        self.assertIn("auth event=mail_failed reason=SMTPAuthenticationError",
                      self.assert_private_logs(captured))
        self.assertTrue(peer.messages.empty())
        peer.auth_failure = False
        self.assertTrue(dispatcher.enqueue("other@example.test", "Confirmation", "Lien fixe"))
        self.assertIn(b"other@example.test", peer.messages.get(timeout=3))

    def test_rejected_message_logs_only_the_error_class_and_closes_connection(self):
        peer = self.server(data_failure=True)
        dispatcher = self.dispatcher(peer)
        with self.assertLogs("display_control.auth", level="WARNING") as captured:
            self.assertTrue(dispatcher.enqueue("person@example.test", "Private", "private-token"))
            self.assertTrue(wait_until(lambda: bool(captured.output)))
        self.assertIn("reason=SMTPDataError", self.assert_private_logs(captured))
        self.assertTrue(peer.closed.wait(2))
        self.assertTrue(peer.messages.empty())

    def test_queue_saturation_returns_immediately_and_logs_no_recipient(self):
        peer = self.server(stall_at="greeting")
        dispatcher = self.dispatcher(peer, max_queue=1, timeout=5)
        self.assertTrue(dispatcher.enqueue("first@example.test", "Confirmation", "Lien fixe"))
        self.assertTrue(peer.stalled.wait(2))
        self.assertTrue(dispatcher.enqueue("second@example.test", "Confirmation", "Lien fixe"))
        with self.assertLogs("display_control.auth", level="WARNING") as captured:
            before = time.monotonic()
            self.assertFalse(dispatcher.enqueue("private@example.test", "Private", "private-token"))
            self.assertLess(time.monotonic() - before, 0.2)
        self.assertIn("auth event=mail_dropped", self.assert_private_logs(captured))
        dispatcher.close()
        self.assertTrue(peer.peer_closed.wait(2))
        self.assertEqual(peer.connections, 1, "shutdown sent a queued message")

    def test_recipient_or_subject_injection_is_dropped_without_opening_a_socket(self):
        peer = self.server()
        dispatcher = self.dispatcher(peer)
        with self.assertLogs("display_control.auth", level="WARNING") as captured:
            for recipient, subject in (("person@example.test\r\nBcc: x@example.test", "Private"),
                                       ("person@example.test,x@example.test", "Private"),
                                       ("Name <person@example.test>", "Private"),
                                       ("person@example.test", "Private\r\nBcc: x@example.test"),
                                       ("person@example.test", "Private\n"),
                                       ("person@example.test", "Private\x00"),
                                       ("person@example.test", "Private\x7f")):
                with self.subTest(recipient=recipient, subject=subject):
                    self.assertFalse(dispatcher.enqueue(recipient, subject, "private-token"))
        self.assertIn("auth event=mail_dropped", self.assert_private_logs(captured))
        self.assertEqual(peer.connections, 0)

    def test_one_worker_preserves_message_order_without_parallel_connections(self):
        peer = self.server(security="tls")
        connection_lock = threading.Lock()
        active_connections = 0
        peak_connections = 0
        connection_attempts = 0

        class TrackedSMTPSSL(mail_module._SMTPSSL):
            def connect(self, host="localhost", port=0, source_address=None):
                nonlocal active_connections, peak_connections, connection_attempts
                with connection_lock:
                    active_connections += 1
                    connection_attempts += 1
                    peak_connections = max(peak_connections, active_connections)
                    self._connection_active = True
                return super().connect(host, port, source_address)

            def close(self):
                nonlocal active_connections
                try:
                    return super().close()
                finally:
                    with connection_lock:
                        if getattr(self, "_connection_active", False):
                            self._connection_active = False
                            active_connections -= 1

        with patch.object(mail_module, "_SMTPSSL", TrackedSMTPSSL):
            dispatcher = self.dispatcher(peer)
            self.assertEqual(len(mail_threads()), 1)
            for number in range(8):
                self.assertTrue(dispatcher.enqueue("person@example.test", "Confirmation", str(number)))
            bodies = [BytesParser(policy=policy.default).parsebytes(peer.messages.get(timeout=3))
                      .get_content().strip() for _ in range(8)]
            self.assertEqual(bodies, ["0", "1", "2", "3", "4", "5", "6", "7"])
            dispatcher.close()
        self.assertGreater(connection_attempts, 0)
        self.assertEqual(peak_connections, 1)
        self.assertEqual(active_connections, 0)

    def test_idle_close_is_idempotent_and_future_enqueues_are_refused(self):
        peer = self.server()
        dispatcher = self.dispatcher(peer)
        dispatcher.close()
        dispatcher.close()
        with self.assertLogs("display_control.auth", level="WARNING") as captured:
            self.assertFalse(dispatcher.enqueue("private@example.test", "Private", "private-token"))
        self.assertIn("auth event=mail_dropped", self.assert_private_logs(captured))
        self.assertEqual(peer.connections, 0)
        self.assertEqual(mail_threads(), [])

    def test_close_interrupts_tls_handshakes_and_smtp_reads_with_a_bounded_wait(self):
        for security, stall_at in (("tls", "handshake"), ("starttls", "handshake"),
                                   ("starttls", "greeting"), ("tls", "data")):
            with self.subTest(security=security, stall_at=stall_at):
                peer = self.server(security=security, stall_at=stall_at)
                dispatcher = self.dispatcher(peer, timeout=5)
                self.assertTrue(dispatcher.enqueue("person@example.test", "Confirmation", "Lien fixe"))
                self.assertTrue(peer.stalled.wait(2))
                before = time.monotonic()
                dispatcher.close()
                self.assertLess(time.monotonic() - before, 1.5)
                self.assertTrue(peer.peer_closed.wait(2))
                self.assertEqual(mail_threads(), [])

    def test_network_deadlines_apply_to_tls_greeting_and_data(self):
        for security, stall_at in (("tls", "handshake"), ("starttls", "greeting"),
                                   ("tls", "data")):
            with self.subTest(security=security, stall_at=stall_at):
                peer = self.server(security=security, stall_at=stall_at)
                dispatcher = self.dispatcher(peer, timeout=0.15)
                with self.assertLogs("display_control.auth", level="WARNING") as captured:
                    self.assertTrue(dispatcher.enqueue("person@example.test", "Private", "private-token"))
                    self.assertTrue(peer.stalled.wait(2))
                    self.assertTrue(wait_until(lambda: bool(captured.output)))
                self.assertRegex(self.assert_private_logs(captured),
                                 r"reason=(TimeoutError|SMTPServerDisconnected)")
                self.assertTrue(peer.peer_closed.wait(2))
                dispatcher.close()

    def test_invalid_queue_or_network_timeout_is_rejected_before_worker_start(self):
        for options in ({"max_queue": 0}, {"max_queue": -1}, {"max_queue": True},
                        {"timeout": 0}, {"timeout": -1}, {"timeout": float("inf")},
                        {"timeout": float("nan")}):
            with self.subTest(options=options), self.assertRaises(ValueError):
                self.dispatcher(**options)
        self.assertEqual(mail_threads(), [])

    def test_invalid_ca_path_is_rejected_without_echoing_the_path(self):
        with self.assertRaises(ValueError) as raised:
            self.dispatcher(config_changes={"ca_file": "/private/nonexistent-test-ca.pem"})
        self.assertNotIn("/private/", str(raised.exception))
        self.assertEqual(mail_threads(), [])


if __name__ == "__main__":
    unittest.main()
