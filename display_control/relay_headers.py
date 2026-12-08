"""Pure HTTP policy at the untrusted relay boundary (lot 4, T6).

All fields are checked before filtering, including fields that will be dropped.
Failures carry a fixed reason, never an upstream value. This module does no I/O.
"""

from __future__ import annotations

import re
from dataclasses import dataclass

MAX_HEADERS = 40
MAX_HEADER_BYTES = 8 * 1024
MAX_BODY_BYTES = 16 * 1024 * 1024
MAX_TARGET_COOKIES = 20
MAX_TARGET_COOKIE_BYTES = 4 * 1024
RELAY_COOKIE = "__Host-relay"

_TOKEN = re.compile(r"[!#$%&'*+.^_`|~0-9A-Za-z-]+")
_VALUE = re.compile(r"[\t\x20-\x7e]*")
_REQUEST = {name.lower(): name for name in (
    "Accept", "Accept-Encoding", "Accept-Language", "Cache-Control", "If-Match",
    "If-None-Match", "If-Modified-Since", "Range", "User-Agent", "Authorization", "Cookie",
    "Origin")}
_RESPONSE = {name.lower(): name for name in (
    "Content-Type", "Content-Encoding", "Content-Language", "ETag", "Last-Modified",
    "Accept-Ranges", "Content-Range", "Content-Disposition", "Location", "Set-Cookie", "Vary",
    "Content-Security-Policy", "Content-Security-Policy-Report-Only", "X-Frame-Options",
    "Permissions-Policy", "Cross-Origin-Opener-Policy", "Cross-Origin-Embedder-Policy",
    "Cross-Origin-Resource-Policy", "WWW-Authenticate")}
_FRAME_ANCESTORS = re.compile(r"(?:^|[;,])[ \t]*frame-ancestors(?:[ \t;,]|$)", re.IGNORECASE)


class HeaderPolicyError(Exception):
    def __init__(self, status: int, reason: str):
        self.status = status
        self.reason = reason
        super().__init__(reason)


@dataclass(frozen=True)
class ResponsePolicy:
    headers: list[tuple[str, str]]
    content_length: int | None


def _fields(pairs, *, response: bool) -> list[tuple[str, str, str]]:
    status, reason = (502, "bad_response") if response else (400, "bad_request")
    if not isinstance(pairs, (list, tuple)):
        raise HeaderPolicyError(status, reason)
    if len(pairs) > MAX_HEADERS:
        raise HeaderPolicyError(status, "too_large" if response else reason)
    fields = []
    size = 0
    for pair in pairs:
        if not (isinstance(pair, (list, tuple)) and len(pair) == 2 and
                all(isinstance(part, str) for part in pair)):
            raise HeaderPolicyError(status, reason)
        name, value = pair
        if not _TOKEN.fullmatch(name) or not _VALUE.fullmatch(value):
            raise HeaderPolicyError(status, reason)
        size += len(name) + len(value) + 4
        if size > MAX_HEADER_BYTES:
            raise HeaderPolicyError(status, "too_large" if response else reason)
        fields.append((name.lower(), name, value))
    return fields


def _connection_fields(fields, *, response: bool) -> set[str]:
    nominations = set()
    for key, _, value in fields:
        if key != "connection":
            continue
        for part in value.split(","):
            token = part.strip(" \t")
            if not token:
                continue
            if not _TOKEN.fullmatch(token):
                raise HeaderPolicyError(502 if response else 400,
                                        "bad_response" if response else "bad_request")
            nominations.add(token.lower())
    return nominations


def _is_relay_cookie(pair: str) -> bool:
    return pair.split("=", 1)[0].strip().lower() == RELAY_COOKIE.lower()


def request_headers(pairs, *, method: str, relay_origin: str,
                    target_origin: str) -> list[tuple[str, str]]:
    """Rebuild a bodyless GET/HEAD request after checking its browser context.

    The agent owns Host and Connection. Origin and Fetch checks precede
    Connection nominations, which must not hide an invalid cross-origin request.
    """
    if method not in ("GET", "HEAD"):
        raise HeaderPolicyError(405, "method_not_allowed")
    fields = _fields(pairs, response=False)
    received = {}
    for key, _, value in fields:
        if key in received:
            raise HeaderPolicyError(400, "bad_request")
        received[key] = value
    if "origin" in received and received["origin"] != relay_origin:
        raise HeaderPolicyError(403, "forbidden")
    site = received.get("sec-fetch-site")
    if (site is not None and site not in ("same-origin", "none") and
            received.get("sec-fetch-dest") not in ("document", "iframe", "frame")):
        raise HeaderPolicyError(403, "forbidden")
    nominated = _connection_fields(fields, response=False)
    kept = []
    for key, _, value in fields:
        if key not in _REQUEST or key in nominated:
            continue
        if key == "origin":
            value = target_origin
        elif key == "cookie":
            value = "; ".join(part.strip() for part in value.split(";")
                              if part.strip() and not _is_relay_cookie(part))
            if not value:
                continue
        kept.append((_REQUEST[key], value))
    return kept


def security_headers() -> list[tuple[str, str]]:
    """Policy shared by upstream and locally generated responses, including errors.

    CSP is separate: the bootstrap supplies its nonce policy and upstream
    responses retain each applicable policy without merging Report-Only.
    """
    return [("Cache-Control", "private, no-store"), ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"), ("Strict-Transport-Security", "max-age=31536000")]


def _content_length(fields) -> int | None:
    values = [value for key, _, value in fields if key == "content-length"]
    if not values:
        return None
    if len(values) != 1 or not re.fullmatch(r"[0-9]+", values[0]):
        raise HeaderPolicyError(502, "bad_response")
    # Check the decimal spelling before int(): a hostile field may exceed
    # Python's conversion limit, even while remaining inside the header budget.
    number = values[0].lstrip("0") or "0"
    limit = str(MAX_BODY_BYTES)
    if len(number) > len(limit) or (len(number) == len(limit) and number > limit):
        raise HeaderPolicyError(502, "too_large")
    return int(number)


def _check_locations(fields) -> None:
    values = [value for key, _, value in fields if key == "location"]
    if len(values) > 1:
        raise HeaderPolicyError(502, "redirect_refused")
    for value in values:
        if (not value.startswith("/") or value.startswith("//") or
                any(char in "\\ \t" for char in value)):
            raise HeaderPolicyError(502, "redirect_refused")


def _target_cookie(value: str) -> str | None:
    attributes = value.split(";")
    if _is_relay_cookie(attributes[0]):
        return None
    return ";".join([attributes[0]] + [attribute for attribute in attributes[1:]
                                       if attribute.split("=", 1)[0].strip().lower() != "domain"])


def response_headers(pairs) -> ResponsePolicy:
    """Revalidate an untrusted provider response and add the relay's policy.

    The declared length remains private metadata for the stream consumer, which
    checks actual body bytes and must not copy it into browser headers.
    """
    fields = _fields(pairs, response=True)
    length = _content_length(fields)
    _check_locations(fields)
    cookies = [value for key, _, value in fields if key == "set-cookie"]
    if (len(cookies) > MAX_TARGET_COOKIES or
            any(len(value) > MAX_TARGET_COOKIE_BYTES for value in cookies)):
        raise HeaderPolicyError(502, "too_large")
    nominated = _connection_fields(fields, response=True)
    kept = []
    for key, _, value in fields:
        if key not in _RESPONSE or key in nominated:
            continue
        if key == "set-cookie":
            value = _target_cookie(value)
            if value is None:
                continue
        kept.append((_RESPONSE[key], value))
    has_ancestors = any(name == "Content-Security-Policy" and _FRAME_ANCESTORS.search(value)
                        for name, value in kept)
    kept.extend(security_headers())
    if not has_ancestors:
        kept.append(("Content-Security-Policy", "frame-ancestors 'self'"))
    return ResponsePolicy(kept, length)
