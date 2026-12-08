"""Isolated HTTP facade for approved relay resources (lot 4, T6).

The dedicated listener supplies the original target and physical transport.
This application never reads an admin session, opens a LAN connection, or logs
request material. A current cookie resolves to the same host-bound approval on
every request; the broker revalidates it again before publishing a relay flow.
"""

from __future__ import annotations

import ipaddress
import logging
import re
import secrets
import time
from dataclasses import dataclass
from urllib.parse import parse_qsl, unquote_to_bytes, urlsplit

from flask import Flask, Response, g, request
from werkzeug.exceptions import HTTPException

from .relay_broker import RelayFailure, RelayRequest
from .relay_cookie import RelayCookies
from .relay_headers import (MAX_BODY_BYTES, MAX_HEADER_BYTES, RELAY_COOKIE,
                            HeaderPolicyError, request_headers, response_headers,
                            security_headers)
from .relay_http import RAW_TARGET_ENV, TRANSPORT_ENV
from .relay_policy import RelayError, check_method, check_target
from .security import AttemptLimiter

LOG = logging.getLogger("display_control.relay")
LOG.addHandler(logging.NullHandler())

_DNS_LABEL = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?")
_DEFAULT_CSP = "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
_DELIVERY_ENV = "display_control.relay.delivery"
_COOKIE_SECONDS = 12 * 60 * 60
_COOKIE_ABSOLUTE_SECONDS = 7 * 24 * 60 * 60
_BOOTSTRAP_BYTES = 2048
_ERROR_CLASSES = frozenset({"ValueError", "TypeError", "RuntimeError", "OSError", "KeyError"})
_ERROR_BODIES = {
    400: "Requête invalide.\n",
    403: "Accès refusé.\n",
    404: "Introuvable.\n",
    405: "Méthode refusée.\n",
    413: "Requête trop volumineuse.\n",
    429: "Trop de tentatives.\n",
    500: "Erreur interne.\n",
    502: "Relais indisponible.\n",
    503: "Relais indisponible.\n",
    504: "Relais indisponible.\n",
}


def _log_error(error):
    # Even a custom exception class cannot introduce an arbitrary log value.
    name = type(error).__name__
    LOG.error("relay event=internal_error class=%s", name if name in _ERROR_CLASSES else "Exception")


class _RelayFlask(Flask):
    def log_exception(self, exc_info):
        _log_error(exc_info[1])


def validate_relay_domain(value, public_url="", reader_url="") -> str:
    """Validate the dedicated DNS suffix without resolving or creating state."""
    if not isinstance(value, str):
        raise ValueError("invalid_relay_domain")
    if not value:
        return ""
    domain = value.lower()
    # The public resource label and its dot still need 17 DNS octets.
    if not domain.isascii() or len(domain) > 236:
        raise ValueError("invalid_relay_domain")
    labels = domain.split(".")
    if (len(labels) < 2 or labels[-1].isdigit() or re.fullmatch(r"0x[0-9a-f]+", labels[-1])
            or any(_DNS_LABEL.fullmatch(label) is None for label in labels)):
        raise ValueError("invalid_relay_domain")
    try:
        ipaddress.ip_address(domain)
    except ValueError:
        pass
    else:
        raise ValueError("invalid_relay_domain")
    for origin in (public_url, reader_url):
        if not origin:
            continue
        try:
            parts = urlsplit(origin)
            host = parts.hostname
            parts.port
            if (parts.scheme not in ("https", "http") or not host
                    or parts.username is not None or parts.password is not None
                    or "%" in host or "\\" in host):
                raise ValueError()
            host = host.encode("idna").decode("ascii").rstrip(".").lower()
        except (AttributeError, TypeError, UnicodeError, ValueError):
            raise ValueError("invalid_relay_domain") from None
        if host == domain or host.endswith("." + domain):
            raise ValueError("invalid_relay_domain")
    return domain


def _error(status, *, retry_after=None, allow="GET, HEAD"):
    response = Response(_ERROR_BODIES.get(status, "Relais indisponible.\n"),
                        status=status, mimetype="text/plain")
    if retry_after is not None:
        response.headers["Retry-After"] = str(retry_after)
    if status == 405:
        response.headers["Allow"] = allow
    response.headers["Content-Security-Policy"] = _DEFAULT_CSP
    return response


def _origin(announcement):
    host = f"[{announcement.host}]" if ":" in announcement.host else announcement.host
    port = "" if (announcement.scheme, announcement.port) in (("http", 80), ("https", 443)) \
        else f":{announcement.port}"
    return f"{announcement.scheme}://{host}{port}"


def _reserved(path):
    return path == "/_relay" or path.startswith("/_relay/")


def _cookie_value(value):
    # Cookie parsers commonly keep only the last duplicate. Authentication must
    # instead refuse ambiguity, including two identical relay cookie values.
    candidates = []
    for item in value.split(";"):
        name, separator, token = item.strip(" \t").partition("=")
        if name == RELAY_COOKIE:
            candidates.append(token if separator else "")
    return candidates[0] if len(candidates) == 1 else None


def _content_length(environ):
    value = environ.get("CONTENT_LENGTH", "")
    if value == "":
        return None
    if not isinstance(value, str) or re.fullmatch(r"[0-9]+", value) is None:
        raise ValueError("bad_request")
    number = value.lstrip("0") or "0"
    # Only comparisons with the bootstrap budget are needed here. Never feed a
    # hostile decimal header to int() beyond that small bound.
    if len(number) > 5:
        return _BOOTSTRAP_BYTES + 1
    return int(number)


def _address(value):
    try:
        address = ipaddress.ip_address(value)
    except (TypeError, ValueError):
        return None
    if isinstance(address, ipaddress.IPv6Address) and address.ipv4_mapped is not None:
        return address.ipv4_mapped
    return address


def _client_bucket(environ, headers, trusted_proxies, header_name):
    """Resolve proxy addresses quietly; rejected header material is never logged."""
    peer = _address(environ.get("REMOTE_ADDR", ""))
    if peer is None:
        return "unknown"

    def trusted(address):
        return any(address in network for network in trusted_proxies)

    if trusted(peer) and header_name:
        value = headers.get(header_name)
        if isinstance(value, str) and len(value) <= MAX_HEADER_BYTES:
            for item in reversed(value.split(",")):
                candidate = _address(item.strip(" \t"))
                if candidate is not None and not trusted(candidate):
                    peer = candidate
                    break
    if isinstance(peer, ipaddress.IPv6Address):
        return str(ipaddress.ip_network(f"{peer}/64", strict=False))
    return str(peer)


@dataclass(frozen=True)
class _Delivery:
    stream: object
    head: object
    transport: object


def _target_body(stream, content_length):
    size = 0
    while True:
        chunk = stream.next_chunk()
        if chunk is None:
            stream.reject_provider()
            raise ConnectionAbortedError("relay_closed")
        if not isinstance(chunk.data, bytes) or type(chunk.last) is not bool:
            stream.reject_provider()
            raise ConnectionAbortedError("relay_closed")
        size += len(chunk.data)
        if (size > MAX_BODY_BYTES or (content_length is not None and (
                size > content_length or (chunk.last and size != content_length)))):
            stream.reject_provider()
            raise ConnectionAbortedError("relay_closed")
        yield chunk.data
        # Resumption means that the server's real write and flush returned.
        # Generator close or an exception at the yield never grants credit.
        if not stream.acknowledge(chunk):
            raise ConnectionAbortedError("relay_closed")
        if chunk.last:
            return


class _StreamingResponse:
    """WSGI iterator whose close also works before its first next() call."""

    def __init__(self, app_iter, delivery, write):
        self.app_iter, self.delivery, self.write = app_iter, delivery, write
        self.closed = False
        self.iterator = self._send()

    def __iter__(self):
        return self

    def _send(self):
        self.delivery.transport.writing()
        # start_response alone writes nothing. This commits and flushes the real
        # head before the broker can release its head slot, including for HEAD.
        self.write(b"")
        if not self.delivery.stream.acknowledge(self.delivery.head):
            raise ConnectionAbortedError("relay_closed")
        yield from self.app_iter

    def __next__(self):
        try:
            return next(self.iterator)
        except StopIteration:
            self.close()
            raise
        except Exception as error:
            try:
                self.delivery.transport.abort()
            except Exception as abort_error:
                _log_error(abort_error)
            self.close()
            if not isinstance(error, (ConnectionError, RelayFailure)):
                _log_error(error)
            raise ConnectionAbortedError("relay_closed") from None

    def close(self):
        if self.closed:
            return
        self.closed = True
        for close in (self.iterator.close, getattr(self.app_iter, "close", None),
                      self.delivery.stream.close):
            if close is not None:
                try:
                    close()
                except Exception as error:
                    _log_error(error)
        # Do not unbind here: the listener watches the final WSGI drain too.


class _RelayWSGI:
    def __init__(self, application):
        self.application = application

    def __call__(self, environ, start_response):
        writer = None

        def capture(status, headers, exc_info=None):
            nonlocal writer
            writer = start_response(status, headers, exc_info)
            return writer

        app_iter = self.application(environ, capture)
        delivery = environ.pop(_DELIVERY_ENV, None)
        return app_iter if delivery is None else _StreamingResponse(app_iter, delivery, writer)


def _enter():
    nonce = secrets.token_urlsafe(24)
    body = ('<!doctype html><html lang="fr"><meta charset="utf-8">'
            '<title>Ouverture de la ressource</title><body><p>Ouverture de la ressource…</p>'
            f'<script nonce="{nonce}">'
            'const capability = location.hash.slice(1);'
            'history.replaceState(null, "", "/_relay/enter");'
            'if (capability) {'
            'const form = document.createElement("form");'
            'form.method = "POST"; form.action = "/_relay/session";'
            'const field = document.createElement("input");'
            'field.type = "hidden"; field.name = "capability"; field.value = capability;'
            'form.appendChild(field); document.body.appendChild(form); form.submit();'
            '}</script></body></html>')
    response = Response(body, mimetype="text/html")
    response.headers["Content-Security-Policy"] = (
        f"default-src 'none'; script-src 'nonce-{nonce}'; base-uri 'none'; "
        "form-action 'self'; frame-ancestors 'none'")
    return response


def create_relay_app(controller, domain, *, public_url, reader_url="", trusted_proxies=(),
                     client_ip_header="CF-Connecting-IP", clock=time.time) -> Flask:
    domain = validate_relay_domain(domain, public_url, reader_url)
    if not domain:
        raise ValueError("invalid_relay_domain")
    host_pattern = re.compile(r"([a-z2-7]{16})\." + re.escape(domain) + r"(?::443)?")
    try:
        networks = tuple(ipaddress.ip_network(value, strict=False) if isinstance(value, str)
                         else value for value in trusted_proxies)
    except (TypeError, ValueError):
        raise ValueError("invalid_relay_proxy") from None
    if not all(isinstance(network, (ipaddress.IPv4Network, ipaddress.IPv6Network))
               for network in networks):
        raise ValueError("invalid_relay_proxy")
    cookies = RelayCookies(controller.relay_secret, clock=clock)
    limiter = AttemptLimiter(clock=clock)
    hub = controller.remote
    service = hub.relay_service
    app = _RelayFlask("display_control.relay", static_folder=None)
    app.config.update(MAX_CONTENT_LENGTH=_BOOTSTRAP_BYTES,
                      MAX_FORM_MEMORY_SIZE=_BOOTSTRAP_BYTES, MAX_FORM_PARTS=1)

    def failure():
        bucket = _client_bucket(request.environ, request.headers, networks, client_ip_header)
        retry = limiter.retry_after(bucket)
        if retry:
            return _error(429, retry_after=retry)
        limiter.record_failure(bucket)
        return _error(403)

    def set_cookie(response, access, label, *, born_at=None):
        value = cookies.issue(access, label, born_at=born_at)
        age = _COOKIE_SECONDS
        if born_at is not None:
            age = max(0, min(age, born_at + _COOKIE_ABSOLUTE_SECONDS - int(clock())))
        response.set_cookie(RELAY_COOKIE, value, secure=True, httponly=True,
                            path="/", samesite="Lax", max_age=age)

    def release_before_head(stream, transport, *, reject=False):
        callbacks = []
        if stream is not None:
            if reject:
                callbacks.append(stream.reject_provider)
            callbacks.append(stream.close)
        callbacks.append(transport.unbind)
        for callback in callbacks:
            try:
                callback()
            except Exception as error:
                _log_error(error)

    def session(label, origin, target):
        if request.headers.get("Origin") != origin:
            return failure()
        if target != "/_relay/session":
            return _error(400)
        if request.mimetype != "application/x-www-form-urlencoded":
            return _error(400)
        if request.environ.get("HTTP_TRANSFER_ENCODING"):
            return _error(400)
        try:
            length = _content_length(request.environ)
        except ValueError:
            return _error(400)
        if length is not None and length > _BOOTSTRAP_BYTES:
            return _error(413)
        body = request.get_data(cache=False)
        if len(body) > _BOOTSTRAP_BYTES:
            return _error(413)
        try:
            fields = parse_qsl(body.decode("ascii"), keep_blank_values=True, strict_parsing=True,
                               encoding="utf-8", errors="strict", max_num_fields=2)
        except (UnicodeError, ValueError):
            return _error(400)
        if len(fields) != 1 or fields[0][0] != "capability":
            return _error(400)
        access = service.verify_capability(label, fields[0][1])
        resolution = service.resolve(access, label) if access is not None else None
        if resolution is None:
            return failure()
        try:
            start = check_target(resolution.announcement, resolution.announcement.start)
            decoded = unquote_to_bytes(start.split("?", 1)[0]).decode("utf-8")
        except (RelayError, UnicodeError):
            return _error(403)
        if _reserved(decoded):
            return _error(403)
        response = Response(status=303, headers={"Location": start})
        set_cookie(response, access, label)
        return response

    def proxy(resolution, target, fields):
        transport = request.environ.get(TRANSPORT_ENV)
        if transport is None:
            return _error(503)
        stream = None
        try:
            stream = hub.relay.open(resolution.authorization,
                                    RelayRequest(request.method, target, tuple(fields)))
            transport.bind(stream)
            head = stream.wait_head()
            policy = response_headers(head.headers)
            if (type(head.status) is not int or not 200 <= head.status <= 599
                    or type(head.body) is not bool
                    or (head.body and (request.method == "HEAD" or head.status in (204, 304)))):
                raise HeaderPolicyError(502, "bad_response")
            if (not head.body and request.method != "HEAD" and head.status not in (204, 304)
                    and policy.content_length not in (None, 0)):
                raise HeaderPolicyError(502, "bad_response")
        except (HeaderPolicyError, RelayFailure, ConnectionError) as error:
            release_before_head(stream, transport, reject=isinstance(error, HeaderPolicyError))
            if isinstance(error, RelayFailure):
                return _error(error.status, retry_after=error.retry_after)
            return _error(502 if isinstance(error, HeaderPolicyError) else 503)
        except Exception:
            release_before_head(stream, transport)
            raise
        request.environ[_DELIVERY_ENV] = _Delivery(stream, head, transport)
        g.upstream_response = True
        body = _target_body(stream, policy.content_length) if head.body else iter(())
        fields = list(policy.headers)
        if not any(name.lower() == "content-type" for name, _ in fields):
            fields.append(("Content-Type", "application/octet-stream"))
        response = Response(body, status=head.status, headers=fields, direct_passthrough=True)
        return response

    @app.before_request
    def dispatch():
        host = request.environ.get("HTTP_HOST", "")
        match = (host_pattern.fullmatch(host.lower())
                 if isinstance(host, str) and len(host) <= 257 and host.isascii() else None)
        if match is None:
            return failure()
        label = match[1]
        origin = f"https://{label}.{domain}"
        # RAW_URI is the test-client fallback. Without the dedicated physical
        # transport a protected request still fails closed before broker.open.
        target = request.environ.get(RAW_TARGET_ENV, request.environ.get("RAW_URI"))
        path = target.split("?", 1)[0] if isinstance(target, str) else None
        if path == "/_relay/enter" and request.method == "GET":
            return _enter() if target == path else _error(400)
        if path == "/_relay/session" and request.method == "POST":
            return session(label, origin, target)
        checked = cookies.read(_cookie_value(request.headers.get("Cookie", "")), label)
        if not checked.signature_valid:
            return failure()
        # Authentic expired/revoked credentials never charge or consult the
        # failed-credential budget, including behind an already blocked NAT.
        if checked.expired:
            return _error(403)
        resolution = service.resolve(checked.access, label)
        if resolution is None:
            return _error(403)
        if path is not None and _reserved(path):
            return _error(404)
        allow = ", ".join(resolution.announcement.methods)
        try:
            fields = request_headers(list(request.headers.items()), method=request.method,
                                     relay_origin=origin, target_origin=_origin(resolution.announcement))
            check_method(resolution.announcement, request.method)
            target = check_target(resolution.announcement, target)
            decoded = unquote_to_bytes(target.split("?", 1)[0]).decode("utf-8")
            if _reserved(decoded):
                return _error(404)
            length = _content_length(request.environ)
            if length not in (None, 0) or request.environ.get("HTTP_TRANSFER_ENCODING"):
                return _error(400)
        except HeaderPolicyError as error:
            return _error(error.status, allow=allow)
        except RelayError as error:
            status = {"method_not_allowed": 405, "target_denied": 403}.get(error.code, 400)
            return _error(status, allow=allow)
        except (UnicodeError, ValueError):
            return _error(400)
        g.cookie_refresh = (checked, label)
        return proxy(resolution, target, fields)

    @app.after_request
    def policy(response):
        for name, value in security_headers():
            response.headers[name] = value
        if not getattr(g, "upstream_response", False) and "Content-Security-Policy" not in response.headers:
            response.headers["Content-Security-Policy"] = _DEFAULT_CSP
        refresh = getattr(g, "cookie_refresh", None)
        if refresh is not None and refresh[0].refresh:
            checked, label = refresh
            try:
                if service.resolve(checked.access, label) is not None:
                    set_cookie(response, checked.access, label, born_at=checked.born_at)
            except Exception as error:
                _log_error(error)
        return response

    @app.errorhandler(Exception)
    def closed_error(error):
        if isinstance(error, HTTPException):
            return _error(error.code or 500)
        _log_error(error)
        return _error(500)

    app.wsgi_app = _RelayWSGI(app.wsgi_app)
    # Only a successfully constructed, explicitly configured relay application
    # enables future Docker welcomes. Existing welcomes are not renegotiated.
    with hub.lock:
        hub.relay_domain = domain
        hub.relay_enabled = True
    return app
