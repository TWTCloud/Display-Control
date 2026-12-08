"""Bounded, asynchronous transactional SMTP delivery; configuration is never logged."""

from __future__ import annotations

import base64
import binascii
from collections.abc import Mapping
from dataclasses import dataclass, field
from email import policy
from email.message import EmailMessage
import math
import queue
import re
import smtplib
import socket
import ssl
import threading

from .security import AUTH_LOG


_MAILBOX = re.compile(r"[A-Za-z0-9!#$%&'*+/=?^_`{|}~.-]+@"
                      r"[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?\Z")
_DOMAIN_LABEL = re.compile(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\Z")


def _valid_mailbox(value: str) -> bool:
    if not isinstance(value, str) or len(value) > 254 or not _MAILBOX.fullmatch(value):
        return False
    local, domain = value.rsplit("@", 1)
    return (len(local) <= 64 and not local.startswith(".") and not local.endswith(".")
            and ".." not in local
            and all(_DOMAIN_LABEL.fullmatch(label) for label in domain.split(".")))


@dataclass(frozen=True)
class SMTPConfig:
    host: str = field(repr=False)
    port: int = 587
    security: str = "starttls"
    username: str = field(default="", repr=False)
    password: str = field(default="", repr=False)
    sender: str = field(default="", repr=False)
    ca_file: str = field(default="", repr=False)

    def __post_init__(self):
        if (not isinstance(self.host, str) or not self.host
                or any(char.isspace() or ord(char) < 32 or ord(char) == 127
                       or char in "/@?#" for char in self.host)):
            raise ValueError("invalid DISPLAY_SMTP_HOST")
        if type(self.port) is not int or not 1 <= self.port <= 65535:
            raise ValueError("invalid DISPLAY_SMTP_PORT")
        if self.security not in ("starttls", "tls"):
            raise ValueError("DISPLAY_SMTP_SECURITY must be starttls or tls")
        if not _valid_mailbox(self.sender):
            raise ValueError("DISPLAY_MAIL_FROM must be a single e-mail address")
        if (not isinstance(self.username, str) or not isinstance(self.password, str)
                or bool(self.username) != bool(self.password)):
            raise ValueError("DISPLAY_SMTP_USER and password must be configured together")
        if not isinstance(self.ca_file, str) or "\x00" in self.ca_file:
            raise ValueError("invalid DISPLAY_SMTP_CA_FILE")


def parse_smtp_config(environment: Mapping[str, str]) -> SMTPConfig | None:
    """Return None for an unused relay; reject partial settings without echoing values."""
    host = environment.get("DISPLAY_SMTP_HOST", "")
    port = environment.get("DISPLAY_SMTP_PORT", "587")
    security = environment.get("DISPLAY_SMTP_SECURITY", "starttls")
    username = environment.get("DISPLAY_SMTP_USER", "")
    password = environment.get("DISPLAY_SMTP_PASSWORD", "")
    encoded = environment.get("DISPLAY_SMTP_PASSWORD_B64", "")
    sender = environment.get("DISPLAY_MAIL_FROM", "")
    ca_file = environment.get("DISPLAY_SMTP_CA_FILE", "")
    if not host:
        if (any((username, password, encoded, sender, ca_file))
                or port not in ("", "587") or security not in ("", "starttls")):
            raise ValueError("incomplete SMTP configuration: DISPLAY_SMTP_HOST is required")
        return None
    if password and encoded:
        raise ValueError("configure only DISPLAY_SMTP_PASSWORD or DISPLAY_SMTP_PASSWORD_B64")
    if encoded:
        try:
            password = base64.b64decode(encoded, validate=True).decode("utf-8")
        except (ValueError, binascii.Error, UnicodeError):
            raise ValueError("invalid DISPLAY_SMTP_PASSWORD_B64") from None
    try:
        port_number = int(port)
    except (ValueError, TypeError):
        raise ValueError("invalid DISPLAY_SMTP_PORT") from None
    return SMTPConfig(host, port_number, security, username, password, sender, ca_file)


def _require_verified_tls(context: ssl.SSLContext) -> None:
    if (not isinstance(context, ssl.SSLContext) or not context.check_hostname
            or context.verify_mode != ssl.CERT_REQUIRED):
        raise ValueError("SMTP TLS must verify the server certificate and hostname")


class _TrackedTLS:
    """Publish the TLS socket before its blocking handshake so close() can interrupt it."""

    def __init__(self, context, track_socket):
        self.context = context
        self.track_socket = track_socket

    def wrap_socket(self, sock, **options):
        _require_verified_tls(self.context)
        wrapped = self.context.wrap_socket(sock, do_handshake_on_connect=False, **options)
        try:
            self.track_socket(wrapped)
            wrapped.do_handshake()
            return wrapped
        except BaseException:
            wrapped.close()
            raise


class _TrackSMTPSocket:
    def __init__(self, *, track_socket, **options):
        self.track_socket = track_socket
        super().__init__(**options)

    def connect(self, host="localhost", port=0, source_address=None):
        # smtplib only sets _host in __init__; deferred connect still needs the TLS name.
        self._host = host
        return super().connect(host, port, source_address)

    def _get_socket(self, host, port, timeout):
        sock = super()._get_socket(host, port, timeout)
        self.track_socket(sock)
        return sock


class _SMTP(_TrackSMTPSocket, smtplib.SMTP):
    pass


class _SMTPSSL(_TrackSMTPSocket, smtplib.SMTP_SSL):
    pass


class MailDispatcher:
    """One worker, a finite in-memory queue, and TLS on every SMTP connection.

    enqueue() never waits for SMTP or queue capacity. close() discards pending mail and
    interrupts an active socket; its join is bounded even if DNS has not returned yet.
    """

    def __init__(self, config: SMTPConfig, *, max_queue: int = 100, timeout: float = 10,
                 context: ssl.SSLContext | None = None):
        if type(max_queue) is not int or max_queue < 1:
            raise ValueError("mail queue size must be a positive integer")
        if (not isinstance(timeout, (int, float)) or isinstance(timeout, bool)
                or not math.isfinite(timeout) or timeout <= 0):
            raise ValueError("SMTP timeout must be finite and positive")
        if context is None:
            try:
                context = ssl.create_default_context(cafile=config.ca_file or None)
            except (OSError, ValueError):
                raise ValueError("invalid DISPLAY_SMTP_CA_FILE") from None
        _require_verified_tls(context)
        self._config = config
        self._timeout = float(timeout)
        self._queue: queue.Queue[EmailMessage | None] = queue.Queue(max_queue)
        self._lock = threading.Lock()
        self._stopping = threading.Event()
        self._socket: socket.socket | None = None
        self._tls = _TrackedTLS(context, self._track_socket)
        self._worker = threading.Thread(target=self._run, name="display-mail", daemon=True)
        self._worker.start()

    def enqueue(self, recipient: str, subject: str, body: str) -> bool:
        if (not _valid_mailbox(recipient) or not isinstance(subject, str)
                or any(ord(char) < 32 or ord(char) == 127 for char in subject)
                or not isinstance(body, str)):
            AUTH_LOG.warning("auth event=mail_dropped")
            return False
        try:
            message = EmailMessage(policy=policy.SMTP)
            message["From"] = self._config.sender
            message["To"] = recipient
            message["Subject"] = subject
            message.set_content(body)
        except (ValueError, TypeError, UnicodeError):
            AUTH_LOG.warning("auth event=mail_dropped")
            return False
        with self._lock:
            if not self._stopping.is_set():
                try:
                    self._queue.put_nowait(message)
                    return True
                except queue.Full:
                    pass
        AUTH_LOG.warning("auth event=mail_dropped")
        return False

    def _track_socket(self, sock: socket.socket) -> None:
        with self._lock:
            if not self._stopping.is_set():
                self._socket = sock
                return
        sock.close()
        raise smtplib.SMTPServerDisconnected("mail dispatcher is closed")

    @staticmethod
    def _ehlo(client) -> None:
        code, response = client.ehlo()
        if code != 250:
            raise smtplib.SMTPHeloError(code, response)

    def _send(self, message: EmailMessage) -> None:
        config = self._config
        options = {"timeout": self._timeout, "local_hostname": "localhost",
                   "track_socket": self._track_socket}
        client = (_SMTPSSL(context=self._tls, **options) if config.security == "tls"
                  else _SMTP(**options))
        try:
            if self._stopping.is_set():
                return
            code, response = client.connect(config.host, config.port)
            if code != 220:
                raise smtplib.SMTPConnectError(code, response)
            self._ehlo(client)
            if config.security == "starttls":
                client.starttls(context=self._tls)
                self._ehlo(client)
            if config.username:
                client.login(config.username, config.password)
            client.send_message(message, from_addr=config.sender, to_addrs=[str(message["To"])])
            client.quit()
        finally:
            client.close()
            with self._lock:
                self._socket = None

    def _run(self) -> None:
        while True:
            message = self._queue.get()
            try:
                if message is None:
                    return
                if not self._stopping.is_set():
                    self._send(message)
            except Exception as error:
                if not self._stopping.is_set():
                    # SMTP error text often contains the recipient or the server's reply.
                    AUTH_LOG.warning("auth event=mail_failed reason=%s", type(error).__name__)
            finally:
                self._queue.task_done()

    def close(self) -> None:
        with self._lock:
            if not self._stopping.is_set():
                self._stopping.set()
                while True:
                    try:
                        self._queue.get_nowait()
                    except queue.Empty:
                        break
                    self._queue.task_done()
                self._queue.put_nowait(None)
            sock = self._socket
        if sock is not None:
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
        self._worker.join(timeout=min(self._timeout, 1.0))
        # Let the worker close its file/socket after shutdown unblocks its current TLS call.
        # Closing the descriptor while OpenSSL is still using it risks descriptor reuse.
        if sock is not None and self._worker.is_alive():
            sock.close()
