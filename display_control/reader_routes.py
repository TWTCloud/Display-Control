"""Experimental browser reader: host routing and cookie authenticated HTTP.

The admin session is deliberately never consulted by these endpoints. Ownership
comes exclusively from the opaque reader credential and the shared ReaderHub.
"""

from __future__ import annotations

import hashlib
import io
import json
import re
from ipaddress import ip_address
from pathlib import Path
from urllib.parse import urlsplit

from flask import Response, g, jsonify, request, send_file

from . import __version__
from .common import DisplayError, normalize_public_url
from .reader_hub import ReaderHub
from .reader_protocol import MAX_FRAME_BYTES
from .reader_service import (PAIRING_COOKIE, READER_COOKIE, ReaderService,
                             cookie_options)
from .remote import ProtocolError

ASSET_NAMES = frozenset({"reader.css", "main.js", "instance.js", "screens.js", "pairing.js",
                         "player.js", "connection.js", "commands.js"})
READER_CSP = ("default-src 'none'; script-src 'self'; style-src 'self'; "
              "img-src 'self' data:; connect-src 'self' {socket}; frame-src https:; "
              "base-uri 'none'; form-action 'none'; frame-ancestors 'none'")


def canonical_origin(value: str) -> str:
    """Match the browser's serialized HTTPS Origin, including default ports."""
    parts = urlsplit(value)
    try:
        host = parts.hostname.encode("idna").decode("ascii").lower()
    except (AttributeError, UnicodeError):
        raise ValueError("Invalid reader or admin origin") from None
    if "%" in host or "\\" in host:
        raise ValueError("Invalid reader or admin origin")
    try:
        host = str(ip_address(host.rstrip(".")))
    except ValueError:
        labels = host.rstrip(".").split(".")
        if (not labels or len(host) > 254 or labels[-1].isdigit()
                or re.fullmatch(r"0x[0-9a-f]+", labels[-1])
                or any(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label) is None
                       for label in labels)):
            raise ValueError("Invalid reader or admin origin") from None
    host = f"[{host}]" if ":" in host else host
    return f"https://{host}" + (f":{parts.port}" if parts.port not in (None, 443) else "")


def validate_reader_url(reader_url: str, public_url: str) -> str:
    if not reader_url:
        return ""
    try:
        reader = normalize_public_url(reader_url, "DISPLAY_READER_URL")
        admin = normalize_public_url(public_url)
    except SystemExit as error:
        raise ValueError(str(error)) from None
    parts = urlsplit(reader)
    if not admin or parts.path not in ("", "/") or parts.query or parts.fragment:
        raise ValueError("DISPLAY_READER_URL requires a public admin URL and a reader origin")
    reader, admin = canonical_origin(reader), canonical_origin(admin)
    if urlsplit(reader).hostname.rstrip(".") == urlsplit(admin).hostname.rstrip("."):
        raise ValueError("DISPLAY_READER_URL requires a different hostname from the admin")
    return reader


class ReaderHTTP:
    def __init__(self, app, controller, reader_url, public_url, *, entitlements,
                 local_addresses, request_ip, max_days=None):
        self.controller = controller
        self.origin = validate_reader_url(reader_url, public_url)
        self.admin_origin = canonical_origin(public_url)
        self.service = ReaderService(controller, self.origin, self.admin_origin,
                                     admission=entitlements.decide_new_screens,
                                     max_days=max_days,
                                     code_in_use=lambda code: controller.remote.find_request(code) is not None)
        self.hub = ReaderHub(self.service)
        controller.reader_service, controller.reader_hub = self.service, self.hub
        self.service.startup_cleanup()
        self.request_ip = request_ip
        self.assets = {name: (Path(__file__).with_name("reader") / name).read_bytes()
                       for name in sorted(ASSET_NAMES | {"index.html"})}
        digest = hashlib.sha256()
        for name, data in self.assets.items():
            digest.update(name.encode() + b"\0" + data)
        self.build_id = digest.hexdigest()
        self.policy = READER_CSP.format(socket="wss://" + urlsplit(self.origin).netloc)
        admin_hosts = {name.encode("idna").decode("ascii").rstrip(".").lower() for name in
                       (urlsplit(public_url).hostname, urlsplit(controller.public_url).hostname,
                        *local_addresses) if name}
        reader_host = urlsplit(self.origin).hostname.rstrip(".").lower()
        admin_hosts.discard(reader_host)

        @app.before_request
        def reader_host_boundary():
            # Host is inspected directly: forwarded host headers cannot select a
            # privileged route, and an explicit Origin still checks scheme+port.
            try:
                host = urlsplit("//" + request.host).hostname
                host = host.rstrip(".").lower() if host else None
            except ValueError:
                host = None
            machine = (request.path == "/v1/health" or request.path == "/v1/agent/ws"
                       or request.path == "/v2/readers/ws"
                       or request.path.startswith("/pairing/success/"))
            g.reader_host = host == reader_host
            if host == reader_host:
                if request.path == "/" and request.method in ("GET", "HEAD"):
                    g.reader_shell = True
                    return Response(self.assets["index.html"], mimetype="text/html")
                if machine or request.path.startswith("/v2/reader/") or (
                        request.path.startswith("/reader/") and request.path.rsplit("/", 1)[-1] in ASSET_NAMES):
                    return None
            elif host in admin_hosts:
                if not request.path.startswith("/v2/reader/") and (
                        not request.path.startswith("/reader/") or request.path in
                        ("/reader/claim", "/reader/claim/confirm")):
                    return None
            return Response(status=404)

        @app.after_request
        def reader_response_headers(response):
            if request.path.startswith("/v2/reader/"):
                response.headers["Cache-Control"] = "no-store"
            if getattr(g, "reader_shell", False):
                response.headers["Content-Security-Policy"] = self.policy
            return response

        @app.get("/reader/<name>")
        def reader_asset(name):
            if not getattr(g, "reader_host", False) or name not in ASSET_NAMES:
                return Response(status=404)
            data = self.assets[name]
            response = send_file(io.BytesIO(data), mimetype=("text/css" if name.endswith(".css")
                                                           else "text/javascript"),
                                 etag=hashlib.sha256(data).hexdigest(), conditional=True)
            response.headers["Cache-Control"] = "no-cache"
            return response

        @app.get("/v2/reader/session")
        def reader_session():
            payload = self.service.bootstrap(request.cookies.get(READER_COOKIE, ""),
                                             request.cookies.get(PAIRING_COOKIE, ""))
            return jsonify({**payload, "application_version": __version__, "build_id": self.build_id})

        @app.post("/v2/reader/pairing")
        def reader_pairing():
            self.body(16384)
            old_reader = request.cookies.get(READER_COOKIE, "")
            if old_reader:
                try:
                    self.service.authenticate(old_reader)
                except DisplayError as error:
                    if error.code not in ("session_expired", "revoked"):
                        raise
                else:
                    # Headers may have installed the credential even when the
                    # response body was lost. A pairing retry can safely read
                    # bootstrap with that cookie; it neither slides nor rotates it.
                    return jsonify(self.service.bootstrap(old_reader))
            result = self.service.pairing(request.cookies.get(PAIRING_COOKIE, ""),
                                          request.headers.get("X-CSRF-Token", ""),
                                          request.headers.get("Origin", ""),
                                          content_type=request.content_type or "",
                                          ip=request_ip(), user_agent=request.user_agent.string)
            response = self.result(result)
            if old_reader and result.reader_cookie is None:
                response.delete_cookie(READER_COOKIE, **self.clear_cookie_options())
            return response

        @app.post("/v2/reader/<operation>")
        def reader_operation(operation):
            if operation not in ("renew", "ticket", "sync"):
                return jsonify(error="not_found"), 404
            body = self.body(MAX_FRAME_BYTES if operation == "sync" else 16384)
            if operation == "sync":
                if not {"instance", "applied_revision", "messages"} <= body.keys() or (
                        body.keys() - {"instance", "applied_revision", "messages", "generation"}):
                    raise DisplayError("invalid_message", 400)
                try:
                    self.hub.validate_sync(body["instance"], body["applied_revision"],
                                           body.get("generation"), body["messages"])
                except ProtocolError as error:
                    raise DisplayError(error.code, 400) from None
            cookie = request.cookies.get(READER_COOKIE, "")
            method = {"renew": self.service.renew, "ticket": self.service.ticket,
                      "sync": self.service.refresh}[operation]
            result = method(cookie, request.headers.get("X-CSRF-Token", ""),
                            request.headers.get("Origin", ""),
                            content_type=request.content_type or "", ip=request_ip(),
                            user_agent=request.user_agent.string)
            if operation == "sync":
                try:
                    answer = self.hub.sync(self.service.authenticate(cookie), body["instance"],
                                           body["applied_revision"], body.get("generation"),
                                           messages=body["messages"])
                except ProtocolError as error:
                    # A valid revision that conflicts with controller state is
                    # the same HTTP conflict on ordinary and restored readers.
                    raise DisplayError(error.code, 409 if error.code == "stale_revision" else 400) from None
                # refresh() returns the same secret (rotation belongs to /renew).
                response = jsonify({**answer, "build_id": self.build_id})
                return self.result(result, response)
            return self.result(result)

    def body(self, maximum):
        if request.headers.get("Origin", "") != self.origin:
            raise DisplayError("origin_refused", 403)
        if request.mimetype != "application/json":
            raise DisplayError("invalid_message", 415)
        if request.content_length is not None and request.content_length > maximum:
            raise DisplayError("frame_too_large", 413)
        raw = request.stream.read(maximum + 1)
        if len(raw) > maximum:
            raise DisplayError("frame_too_large", 413)
        try:
            body = json.loads(raw)
        except (ValueError, UnicodeError):
            raise DisplayError("invalid_message", 400) from None
        if not isinstance(body, dict):
            raise DisplayError("invalid_message", 400)
        return body

    @staticmethod
    def clear_cookie_options():
        return {key: value for key, value in cookie_options(0).items() if key != "max_age"}

    @staticmethod
    def result(result, response=None):
        response = response if response is not None else jsonify(result.payload)
        if result.reader_cookie is not None:
            response.set_cookie(READER_COOKIE, result.reader_cookie, **cookie_options(result.cookie_max_age))
        if result.pairing_cookie is not None:
            response.set_cookie(PAIRING_COOKIE, result.pairing_cookie, **cookie_options(result.cookie_max_age))
        if result.clear_pairing:
            response.delete_cookie(PAIRING_COOKIE, **ReaderHTTP.clear_cookie_options())
        return response
