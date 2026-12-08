"""Host-bound relay cookies; signatures are followed by current DB authorization.

Wire values contain canonical JSON, then a SHA-256 MAC, as unpadded base64url.
No capability, raw input or host is retained in the parsed result. An authentic
expired cookie remains identifiable so its refusal does not punish a kiosk's IP.
"""

from __future__ import annotations

import base64
import binascii
import hmac
import json
import math
import re
import time
import uuid
from dataclasses import dataclass

from .reader_protocol import MAX_SAFE_INTEGER
from .relay_service import RelayAccess

_PURPOSE = b"display-control/relay-cookie/v1\0"
_HOST = re.compile(r"[a-z2-7]{16}")
_IDENTIFIER = re.compile(r"[A-Za-z0-9_-]{1,128}")
_NONCE = re.compile(r"[0-9a-f]{64}")
_ENCODED = re.compile(r"[A-Za-z0-9_-]+")
_MAX_VALUE = 2048
_LIFETIME = 12 * 60 * 60
_RENEW_AFTER = 60 * 60
_ABSOLUTE_LIFETIME = 7 * 24 * 60 * 60


@dataclass(frozen=True)
class CookieResult:
    access: RelayAccess | None = None
    signature_valid: bool = False
    expired: bool = False
    refresh: bool = False
    born_at: int | None = None


_INVALID = CookieResult()


def _host(value):
    return type(value) is str and len(value) == 16 and _HOST.fullmatch(value) is not None


def _identifier(value):
    return type(value) is str and len(value) <= 128 and _IDENTIFIER.fullmatch(value) is not None


def _resource(value):
    if type(value) is not str or len(value) != 36:
        return False
    try:
        return str(uuid.UUID(value)) == value
    except ValueError:
        return False


def _integer(value, minimum=0):
    return type(value) is int and minimum <= value <= MAX_SAFE_INTEGER


def _access(value):
    return (type(value) is RelayAccess and _identifier(value.workspace_id)
            and _identifier(value.consumer_id) and _resource(value.resource_key)
            and _integer(value.generation, 1) and type(value.nonce) is bytes and len(value.nonce) == 32)


def _canonical(claims):
    return json.dumps(claims, separators=(",", ":"), ensure_ascii=True, allow_nan=False).encode("ascii")


def _encode(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")


def _decode(value):
    if not value or _ENCODED.fullmatch(value) is None:
        raise ValueError
    raw = base64.b64decode(value + "=" * (-len(value) % 4), altchars=b"-_", validate=True)
    if _encode(raw) != value:
        raise ValueError  # Reject alternate encodings through nonzero unused bits.
    return raw


def _timestamps(born, issued, expires):
    return (all(_integer(value) for value in (born, issued, expires))
            and born <= MAX_SAFE_INTEGER - _ABSOLUTE_LIFETIME
            and born <= issued < expires
            and expires == min(issued + _LIFETIME, born + _ABSOLUTE_LIFETIME))


class RelayCookies:
    def __init__(self, secret, *, clock=time.time):
        if type(secret) is not bytes or len(secret) != 32:
            raise ValueError("invalid_relay_cookie_key")
        self._secret = secret
        self._clock = clock

    def _now(self):
        value = self._clock()
        if (type(value) not in (int, float) or not 0 <= value <= MAX_SAFE_INTEGER
                or not math.isfinite(value)):
            raise ValueError("invalid_relay_cookie")
        return int(value)

    def _mac(self, raw, host_label):
        return hmac.digest(self._secret, _PURPOSE + host_label.encode("ascii") + b"\0" + raw, "sha256")

    def issue(self, access: RelayAccess, host_label, *, born_at=None) -> str:
        now = self._now()
        born = now if born_at is None else born_at
        if (not _access(access) or not _host(host_label) or not _integer(born)
                or born > MAX_SAFE_INTEGER - _ABSOLUTE_LIFETIME or not born <= now < born + _ABSOLUTE_LIFETIME):
            raise ValueError("invalid_relay_cookie")
        expires = min(now + _LIFETIME, born + _ABSOLUTE_LIFETIME)
        raw = _canonical([1, access.workspace_id, access.consumer_id, access.resource_key,
                          access.generation, access.nonce.hex(), born, now, expires])
        return _encode(raw) + "." + _encode(self._mac(raw, host_label))

    def read(self, value, host_label) -> CookieResult:
        """Authenticate shape and time only. The caller must revalidate DB access."""
        if type(value) is not str or not 1 <= len(value) <= _MAX_VALUE or not _host(host_label):
            return _INVALID
        parts = value.split(".")
        if len(parts) != 2 or len(parts[1]) != 43:
            return _INVALID
        try:
            raw, mac = _decode(parts[0]), _decode(parts[1])
            if not hmac.compare_digest(self._mac(raw, host_label), mac):
                return _INVALID
            claims = json.loads(raw)
            if (type(claims) is not list or len(claims) != 9 or type(claims[0]) is not int
                    or claims[0] != 1 or not _identifier(claims[1]) or not _identifier(claims[2])
                    or not _resource(claims[3]) or not _integer(claims[4], 1)
                    or type(claims[5]) is not str or _NONCE.fullmatch(claims[5]) is None):
                return _INVALID
            born, issued, expires = claims[6:]
            if (not _timestamps(born, issued, expires) or _canonical(claims) != raw):
                return _INVALID
            now = self._now()
            if issued > now:
                return _INVALID
        except (ValueError, TypeError, UnicodeError, binascii.Error, RecursionError, OverflowError):
            return _INVALID
        access = RelayAccess(claims[1], claims[2], claims[3], claims[4], bytes.fromhex(claims[5]))
        expired = now >= expires
        return CookieResult(access, True, expired, not expired and now - issued >= _RENEW_AFTER, born)
