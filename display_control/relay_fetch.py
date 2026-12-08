"""Récupération d'une ressource du relais par l'agent (lot 4, T2).

L'agent est seul à connaître la cible : il applique la politique de `relay_policy` (méthode,
chemin, adresses), résout le nom une seule fois, se connecte aux adresses validées et ne suit
aucune redirection. Une requête par connexion, HTTP/1.1 avec `Connection: close`, plafonds du §3.8
de la spec (valeurs de départ de Q11).

Ce module ne journalise rien. Ses refus sont des `RelayError` au vocabulaire fixe, sans adresse,
chemin ni en-tête : l'appelant (T7) les traduit en `relay_error` et en lignes de journal.
"""

from __future__ import annotations

import errno
import hashlib
import hmac
import http.client
import ipaddress
import math
import re
import selectors
import socket
import ssl
import threading
import time

from .relay_policy import (RelayError, Resource, check_address, check_method, check_target,
                           rewrite_location)

CONNECT_SECONDS = 5
SILENCE_SECONDS = 15
TOTAL_SECONDS = 60
MAX_RESPONSE_BYTES = 16 * 1024 * 1024
MAX_RESPONSE_HEADERS = 40
MAX_RESPONSE_HEADER_BYTES = 8 * 1024
MAX_REQUEST_HEADER_BYTES = 8 * 1024
# Un morceau `relay_data` porte au plus 8 Kio bruts (spec §3.5).
CHUNK_BYTES = 8 * 1024
MAX_TARGET_COOKIES = 20
MAX_TARGET_COOKIE_BYTES = 4 * 1024
RELAY_COOKIE = "__Host-relay"
# Les résolutions système ne sont pas annulables ; borner leurs fils même si elles restent bloquées.
_RESOLVER_SLOTS = threading.BoundedSemaphore(8)
CANCEL_POLL_SECONDS = .05


class FetchCancelled(Exception):
    """Internal request cancellation, never an additional relay.error wire code."""


class FetchCancellation:
    """One request's cancellation signal and retained pre-TLS socket handle.

    The control thread signals and shuts down a separate descriptor lease. Only
    the request worker releases the retained handle and closes buffered readers.
    Each cancellation lease owns its descriptor until shutdown returns, so a
    concurrent worker close cannot target a descriptor reused by another job.
    """

    def __init__(self):
        self.cancelled = threading.Event()
        self._lock = threading.Lock()
        self._handle = None
        self._closed = False

    def raise_if_cancelled(self):
        if self.cancelled.is_set():
            raise FetchCancelled()

    def _bind(self, sock):
        self.raise_if_cancelled()
        handle = sock.dup()
        with self._lock:
            if self._closed or self.cancelled.is_set():
                rejected, previous = True, None
            else:
                rejected, previous = False, self._handle
                self._handle = handle
        if previous is not None:
            previous.close()
        if rejected:
            handle.close()
            raise FetchCancelled()

    def _clear_handle(self):
        with self._lock:
            handle, self._handle = self._handle, None
        if handle is not None:
            handle.close()

    def cancel(self):
        with self._lock:
            if self.cancelled.is_set():
                return
            self.cancelled.set()
            try:
                lease = self._handle.dup() if self._handle is not None else None
            except OSError:
                lease = None
        if lease is not None:
            try:
                try:
                    lease.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
            finally:
                lease.close()

    def close(self):
        """Release the retained handle from the owning request worker only."""
        with self._lock:
            self._closed = True
        self._clear_handle()


def _check_cancel(cancel):
    if cancel is not None:
        cancel.raise_if_cancelled()


def _remaining(deadline_at):
    now = time.monotonic()
    if deadline_at <= now:
        raise RelayError("target_timeout", "deadline")
    return deadline_at - now


def _canonical(*names: str) -> dict[str, str]:
    return {name.lower(): name for name in names}


# Spec §4.6. `Content-Type` n'y figure pas : sans corps de requête (Q6 suspendue, GET et HEAD
# seulement), il ne décrit rien.
_REQUEST_HEADERS = _canonical("Accept", "Accept-Encoding", "Accept-Language", "Cache-Control",
                              "If-Match", "If-None-Match", "If-Modified-Since", "Range",
                              "User-Agent", "Authorization", "Cookie", "Origin")
_RESPONSE_HEADERS = _canonical("Content-Type", "Content-Encoding", "Content-Language", "ETag",
                               "Last-Modified", "Accept-Ranges", "Content-Range",
                               "Content-Disposition", "Location", "Set-Cookie", "Vary",
                               "Content-Security-Policy", "Content-Security-Policy-Report-Only",
                               "X-Frame-Options", "Permissions-Policy",
                               "Cross-Origin-Opener-Policy", "Cross-Origin-Embedder-Policy",
                               "Cross-Origin-Resource-Policy", "WWW-Authenticate")
_TOKEN = re.compile(r"[!#$%&'*+.^_`|~0-9A-Za-z-]+")
# ASCII visible, espace et tabulation : ni CR, ni LF, ni NUL, ni ligne repliée.
_HEADER_VALUE = re.compile(r"[\t\x20-\x7e]*")


def fetch(resource: Resource, method, target, headers, *,
          resolve=socket.getaddrinfo, cancel=None, deadline_at=None) -> TargetResponse:
    """Exécuter la requête d'un écran vers une ressource déclarée, ou la refuser (`RelayError`).

    Tout refus de la politique survient avant la résolution et avant toute connexion. La réponse
    rendue a déjà son statut et ses en-têtes contrôlés ; son corps se lit par `chunks()`.
    `cancel` belongs to this worker until response.close(); cancellation raises
    FetchCancelled. A finite caller deadline can shorten, never extend, the total budget.
    """
    request_deadline = time.monotonic() + TOTAL_SECONDS
    deadline = body = sock = None
    try:
        _check_cancel(cancel)
        if deadline_at is not None:
            if (not isinstance(deadline_at, (int, float)) or isinstance(deadline_at, bool)
                    or (isinstance(deadline_at, float) and not math.isfinite(deadline_at))):
                raise RelayError("bad_request", "deadline")
            request_deadline = min(request_deadline, deadline_at)
        _remaining(request_deadline)
        check_method(resource, method)
        target = check_target(resource, target)
        outgoing = _request_headers(resource, headers)
        if cancel is None:
            # Preserve historical helper and monkeypatch call signatures when
            # the new cancellation option is absent.
            addresses = _addresses(resource, resolve, request_deadline)
            sock = _open(addresses, resource.port, request_deadline)
            deadline = _Deadline(sock, _remaining(request_deadline))
        else:
            addresses = _addresses(resource, resolve, request_deadline, cancel=cancel)
            sock = _open(addresses, resource.port, request_deadline, cancel=cancel)
            deadline = _Deadline(sock, _remaining(request_deadline), cancel=cancel)
        deadline.check()
        sock.settimeout(SILENCE_SECONDS)
        if resource.scheme == "https":
            sock = _handshake(resource, sock, deadline)
        deadline.check()
        body = _exchange(resource, sock, method, target, outgoing, deadline)
        deadline.check()
        response_headers = _response_headers(resource, target, body)
        deadline.check()
        return TargetResponse(body.status, response_headers, body, sock, deadline, cancel=cancel)
    except BaseException:
        _release(deadline, body, sock, cancel)
        raise


def _release(deadline, body, sock, cancel):
    """Close network/read resources on the request worker, even after failure."""
    try:
        if deadline is not None:
            deadline.stop()
    finally:
        try:
            if body is not None:
                body.close()
        finally:
            try:
                if sock is not None:
                    sock.close()
            finally:
                if cancel is not None:
                    cancel.close()


class TargetResponse:
    """Réponse de la cible : statut, en-têtes filtrés, corps lu par `chunks()`.

    `chunks()` libère la connexion à la fin du corps comme à l'erreur ; `close()` la libère plus
    tôt. Les deux s'appellent depuis le fil qui lit la réponse.
    """

    def __init__(self, status: int, headers: list[tuple[str, str]],
                 body: http.client.HTTPResponse, sock: socket.socket, deadline: _Deadline,
                 *, cancel=None):
        self.status = status
        self.headers = headers
        self._body = body
        self._sock = sock
        self._deadline = deadline
        self._cancel = cancel
        self._closed = False

    def chunks(self):
        expected, received = self._body.length, 0
        try:
            while True:
                self._deadline.check()
                try:
                    data = self._body.read1(CHUNK_BYTES)
                except (OSError, http.client.HTTPException) as error:
                    raise _broken(self._deadline, error) from None
                # Cancellation/deadline-induced EOF is never successful EOF.
                self._deadline.check()
                if not data:
                    # `read1` rend b"" sur un corps tronqué : la longueur annoncée tranche.
                    if expected is not None and received != expected:
                        raise RelayError("target_unreachable", "bad_response")
                    return
                received += len(data)
                if received > MAX_RESPONSE_BYTES:
                    raise RelayError("too_large", "response_body")
                self._deadline.check()
                yield data
        finally:
            self.close()

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        _release(self._deadline, self._body, self._sock, self._cancel)


class _Deadline:
    """Coupe la connexion à l'échéance totale : les délais par socket bornent un silence, pas une
    cible qui envoie ses en-têtes ou son corps au compte-gouttes."""

    def __init__(self, sock: socket.socket, seconds: float, *, cancel=None):
        # Le minuteur coupe un double du descripteur (pris avant TLS, qui ne se duplique pas),
        # fermé seulement après l'arrêt du minuteur : il ne peut jamais viser un numéro de
        # descripteur déjà réattribué à une autre connexion de l'agent.
        self._handle = sock.dup()
        self._cancel = cancel
        self._expires = time.monotonic() + seconds
        self._stopped = False
        self.expired = threading.Event()
        self._timer = threading.Timer(seconds, self._cut)
        self._timer.name = "relay-deadline"
        self._timer.daemon = True
        try:
            self._timer.start()
        except BaseException:
            self._handle.close()
            raise

    def _cut(self) -> None:
        self.expired.set()
        try:
            self._handle.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass  # La cible a déjà fermé : il n'y a plus rien à couper.

    def stop(self) -> None:
        if self._stopped:
            return
        self._stopped = True
        self._timer.cancel()
        self._timer.join()
        self._handle.close()

    def check(self):
        _check_cancel(self._cancel)
        if self.expired.is_set() or time.monotonic() >= self._expires:
            self.expired.set()
            raise RelayError("target_timeout", "deadline")

    def failure(self, error: Exception, code: str, reason: str) -> RelayError:
        """Traduire une erreur d'E/S. L'échéance prime : elle se manifeste comme une fin de flux
        ou une erreur quelconque du fil qui lit."""
        _check_cancel(self._cancel)
        if self.expired.is_set() or time.monotonic() >= self._expires:
            return RelayError("target_timeout", "deadline")
        if isinstance(error, TimeoutError):
            return RelayError("target_timeout", "silence")
        return RelayError(code, reason)


def _broken(deadline: _Deadline, error: Exception) -> RelayError:
    reason = "bad_response" if isinstance(error, http.client.HTTPException) else "connection_lost"
    return deadline.failure(error, "target_unreachable", reason)


def _request_headers(resource: Resource, headers) -> list[tuple[str, str]]:
    """Reconstruire les en-têtes reçus depuis la liste blanche (§4.6). L'agent n'ajoute que `Host`,
    celui de la déclaration, et `Connection: close` : aucun identifiant (Q9)."""
    if not isinstance(headers, (list, tuple)):
        raise RelayError("bad_request")
    outgoing = [("Host", resource.host_header)]
    seen: set[str] = set()
    size = 0
    for pair in headers:
        if not (isinstance(pair, (list, tuple)) and len(pair) == 2 and
                all(isinstance(part, str) for part in pair)):
            raise RelayError("bad_request")
        name, value = pair
        size += len(name) + len(value) + 4
        key = name.lower()
        # Un doublon est refusé plutôt que choisi : la cible pourrait lire l'autre valeur.
        if (not _TOKEN.fullmatch(name) or not _HEADER_VALUE.fullmatch(value) or
                size > MAX_REQUEST_HEADER_BYTES or key in seen):
            raise RelayError("bad_request")
        seen.add(key)
        if key not in _REQUEST_HEADERS:
            continue
        if key == "cookie":
            value = _without_relay_cookie(value)
            if not value:
                continue
        elif key == "origin" and value != resource.origin:
            # Le contrôleur ne transmet qu'une origine déjà réécrite vers celle de la cible (§4.6) ;
            # toute autre valeur vient d'un contrôleur défaillant ou hostile.
            raise RelayError("bad_request")
        outgoing.append((_REQUEST_HEADERS[key], value))
    outgoing.append(("Connection", "close"))
    return outgoing


def _is_relay_cookie(pair: str) -> bool:
    # Sans égard à la casse, comme les navigateurs lisent le préfixe `__Host-`.
    return pair.split("=", 1)[0].strip().lower() == RELAY_COOKIE.lower()


def _without_relay_cookie(value: str) -> str:
    """Retirer le cookie du relais, qui porte l'accès de l'écran, de ce que voit la cible."""
    pairs = (pair.strip() for pair in value.split(";"))
    return "; ".join(pair for pair in pairs if pair and not _is_relay_cookie(pair))


def _addresses(resource: Resource, resolve, deadline_at: float, *, cancel=None) -> list:
    """Toutes les adresses de la cible, chacune validée : une seule refusée refuse la requête."""
    _check_cancel(cancel)
    if resource.address is not None:
        addresses = [resource.address]
    else:
        try:
            # La seule résolution de la requête. La connexion vise ensuite ces adresses littérales,
            # jamais le nom : une réponse DNS changeante n'a pas de seconde chance (S09).
            answers = (_resolve_before_deadline(resource, resolve, deadline_at) if cancel is None else
                       _resolve_before_deadline(resource, resolve, deadline_at, cancel=cancel))
        except OSError:
            _check_cancel(cancel)
            raise RelayError("target_unreachable", "resolution") from None
        addresses = list(dict.fromkeys(ipaddress.ip_address(answer[4][0]) for answer in answers))
    for address in addresses:
        _check_cancel(cancel)
        check_address(resource, address)
    _check_cancel(cancel)
    return addresses


def _resolve_before_deadline(resource: Resource, resolve, deadline_at: float, *, cancel=None):
    slots = _RESOLVER_SLOTS
    if cancel is None:
        if not slots.acquire(timeout=_remaining(deadline_at)):
            raise RelayError("target_timeout", "deadline")
    else:
        while True:
            _check_cancel(cancel)
            if slots.acquire(timeout=min(CANCEL_POLL_SECONDS, _remaining(deadline_at))):
                break
    done = threading.Event()
    result = {}

    def run():
        try:
            _check_cancel(cancel)
            _remaining(deadline_at)
            _check_cancel(cancel)
            result["answers"] = list(resolve(resource.host, resource.port,
                                             type=socket.SOCK_STREAM))
        except BaseException as error:
            result["error"] = error
        finally:
            slots.release()
            done.set()

    try:
        _check_cancel(cancel)
        _remaining(deadline_at)
        threading.Thread(target=run, name="relay-resolver", daemon=True).start()
    except BaseException:
        slots.release()
        raise
    if cancel is None:
        if not done.wait(max(0, deadline_at - time.monotonic())) or time.monotonic() >= deadline_at:
            raise RelayError("target_timeout", "deadline")
    else:
        while not done.wait(min(CANCEL_POLL_SECONDS, _remaining(deadline_at))):
            _check_cancel(cancel)
        _check_cancel(cancel)
        _remaining(deadline_at)
    if "error" in result:
        raise result["error"]
    return result["answers"]


def _open(addresses: list, port: int, deadline_at: float, *, cancel=None) -> socket.socket:
    _check_cancel(cancel)
    if time.monotonic() >= deadline_at:
        raise RelayError("target_timeout", "deadline")
    connect_until = min(time.monotonic() + CONNECT_SECONDS, deadline_at)
    for address in addresses:
        _check_cancel(cancel)
        remaining = connect_until - time.monotonic()
        if remaining <= 0:
            break
        try:
            sock = (_connect(address, port, remaining) if cancel is None else
                    _connect(address, port, remaining, cancel=cancel))
        except OSError:
            _check_cancel(cancel)
            continue
        try:
            _check_cancel(cancel)
        except FetchCancelled:
            sock.close()
            raise
        if time.monotonic() >= deadline_at:
            sock.close()
            raise RelayError("target_timeout", "deadline")
        return sock
    if time.monotonic() >= deadline_at:
        raise RelayError("target_timeout", "deadline")
    raise RelayError("target_unreachable", "connect")


def _connect(address, port: int, timeout: float, *, cancel=None) -> socket.socket:
    """Connexion TCP à une adresse littérale déjà validée, sans résolution."""
    connect_deadline = time.monotonic() + min(timeout, CONNECT_SECONDS)
    family = socket.AF_INET6 if address.version == 6 else socket.AF_INET
    sock = socket.socket(family, socket.SOCK_STREAM)
    try:
        if cancel is None:
            sock.settimeout(timeout)
            sock.connect((str(address), port))
        else:
            cancel._bind(sock)
            sock.setblocking(False)
            cancel.raise_if_cancelled()
            status = sock.connect_ex((str(address), port))
            if status not in (0, errno.EINPROGRESS, errno.EWOULDBLOCK, errno.EALREADY, errno.EINTR):
                raise OSError(status, "relay connect failed")
            with selectors.DefaultSelector() as selector:
                if status:
                    selector.register(sock, selectors.EVENT_WRITE)
                while status:
                    cancel.raise_if_cancelled()
                    remaining = connect_deadline - time.monotonic()
                    if remaining <= 0:
                        raise TimeoutError("relay connect timed out")
                    ready = selector.select(min(CANCEL_POLL_SECONDS, remaining))
                    cancel.raise_if_cancelled()
                    if ready:
                        error = sock.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR)
                        if error:
                            raise OSError(error, "relay connect failed")
                        status = 0
            cancel.raise_if_cancelled()
            sock.setblocking(True)
    except BaseException:
        sock.close()
        if cancel is not None:
            cancel._clear_handle()
        raise
    return sock


def _tls_context(resource: Resource) -> ssl.SSLContext:
    if resource.tls_fingerprint:
        # L'empreinte du certificat remplace les AC, jamais la vérification (Q8) : elle est
        # comparée dans `_handshake`, avant toute écriture.
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
    else:
        context = ssl.create_default_context()
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    return context


def _handshake(resource: Resource, sock: socket.socket, deadline: _Deadline) -> ssl.SSLSocket:
    tls = None
    try:
        deadline.check()
        context = _tls_context(resource)
        deadline.check()
        tls = context.wrap_socket(sock, server_hostname=resource.host)
        deadline.check()
        if resource.tls_fingerprint:
            presented = hashlib.sha256(tls.getpeercert(binary_form=True) or b"").hexdigest()
            # Pin verification always precedes the first HTTP byte.
            if not hmac.compare_digest(presented, resource.tls_fingerprint):
                raise RelayError("target_tls_error", "fingerprint")
        deadline.check()
        return tls
    except BaseException as error:
        if tls is not None:
            tls.close()
        if isinstance(error, OSError):
            raise deadline.failure(error, "target_tls_error", "handshake") from None
        raise


class _RawHeaderReader:
    """Valide les lignes reçues avant que le parseur HTTP puisse en ignorer une."""

    def __init__(self, stream, deadline=None):
        self.stream = stream
        self.deadline = deadline
        self.bytes = 0
        self.headers = 0
        self.status_line = True

    def readline(self, size=-1):
        if self.deadline is not None:
            self.deadline.check()
        remaining = MAX_RESPONSE_HEADER_BYTES - self.bytes
        limit = remaining + 1 if size < 0 else min(size, remaining + 1)
        line = self.stream.readline(limit)
        if self.deadline is not None:
            self.deadline.check()
        self.bytes += len(line)
        if self.bytes > MAX_RESPONSE_HEADER_BYTES:
            raise RelayError("too_large", "response_headers")
        if not line.endswith(b"\r\n"):
            raise RelayError("target_unreachable", "bad_response")
        if b"\r" in line[:-2] or b"\n" in line[:-2]:
            raise RelayError("target_unreachable", "bad_response")
        if self.status_line:
            self.status_line = False
        elif line == b"\r\n":
            self.status_line = True
        else:
            self.headers += 1
            if self.headers > MAX_RESPONSE_HEADERS:
                raise RelayError("too_large", "response_headers")
            name, separator, _value = line[:-2].partition(b":")
            if not separator or not name.isascii() or not _TOKEN.fullmatch(name.decode("ascii")):
                raise RelayError("target_unreachable", "bad_response")
        return line

    def close(self):
        self.stream.close()


class _BoundedHTTPResponse(http.client.HTTPResponse):
    def __init__(self, *args, deadline=None, **kwargs):
        self._relay_deadline = deadline
        super().__init__(*args, **kwargs)

    def begin(self):
        stream = self.fp
        reader = _RawHeaderReader(stream, self._relay_deadline)
        self.fp = reader
        try:
            super().begin()
        finally:
            # Le corps continue à être lu directement depuis le flux tamponné d'origine.
            if self.fp is reader:
                self.fp = stream


def _exchange(resource: Resource, sock: socket.socket, method: str, target: str,
              outgoing: list[tuple[str, str]], deadline: _Deadline) -> http.client.HTTPResponse:
    connection = http.client.HTTPConnection(resource.host, resource.port)
    # Jamais de reconnexion implicite : `http.client` rouvrirait par le nom, soit une seconde
    # résolution.
    connection.auto_open = 0
    connection.sock = sock
    created = []

    def response_class(*args, **kwargs):
        response = _BoundedHTTPResponse(*args, deadline=deadline, **kwargs)
        created.append(response)
        return response

    connection.response_class = response_class
    try:
        deadline.check()
        # Sans `Host` ni `Accept-Encoding: identity` automatiques : l'agent n'ajoute rien (Q9).
        connection.putrequest(method, target, skip_host=True, skip_accept_encoding=True)
        for name, value in outgoing:
            connection.putheader(name, value)
        deadline.check()
        connection.endheaders()
        deadline.check()
        body = connection.getresponse()
        deadline.check()
    except BaseException as error:
        # HTTPResponse.begin may fail before getresponse returns its reader.
        # Retain and close that partial reader here, on the request worker.
        for response in created:
            response.close()
        connection.close()
        if isinstance(error, RelayError):
            deadline.check()
        elif isinstance(error, (OSError, http.client.HTTPException)):
            raise _broken(deadline, error) from None
        raise
    return body


def _response_headers(resource: Resource, target: str,
                      body: http.client.HTTPResponse) -> list[tuple[str, str]]:
    if not 200 <= body.status <= 599:
        raise RelayError("target_unreachable", "bad_response")
    received = body.getheaders()
    if (len(received) > MAX_RESPONSE_HEADERS or
            sum(len(name) + len(value) + 4 for name, value in received) >
            MAX_RESPONSE_HEADER_BYTES):
        raise RelayError("too_large", "response_headers")
    if body.length is not None and body.length > MAX_RESPONSE_BYTES:
        raise RelayError("too_large", "response_body")
    keys = [name.lower() for name, _ in received]
    if keys.count("location") > 1:
        raise RelayError("redirect_refused")
    if keys.count("set-cookie") > MAX_TARGET_COOKIES:
        raise RelayError("too_large", "cookies")
    kept = []
    for (_, value), key in zip(received, keys):
        if key not in _RESPONSE_HEADERS:
            continue
        if key == "location":
            # Jamais suivie : réécrite en chemin relatif de la ressource, ou refusée (§4.5).
            value = rewrite_location(resource, target, value)
        elif not _HEADER_VALUE.fullmatch(value):
            raise RelayError("target_unreachable", "bad_response")
        elif key == "set-cookie":
            value = _target_cookie(value)
            if value is None:
                continue
        kept.append((_RESPONSE_HEADERS[key], value))
    return kept


def _target_cookie(value: str) -> str | None:
    if len(value) > MAX_TARGET_COOKIE_BYTES:
        raise RelayError("too_large", "cookies")
    attributes = value.split(";")
    if _is_relay_cookie(attributes[0]):
        return None
    # Sans `Domain`, le cookie reste propre à l'hôte relais de la ressource : pas de cookie posé
    # sur le domaine parent pour les ressources sœurs (§4.6).
    return ";".join([attributes[0]] + [attribute for attribute in attributes[1:]
                                       if attribute.split("=", 1)[0].strip().lower() != "domain"])
