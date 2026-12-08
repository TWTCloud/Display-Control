"""RFC 6238 one-time passwords: HMAC-SHA1, six digits, 30-second steps."""

from __future__ import annotations

import base64
import hashlib
import hmac
import secrets
import struct
import time
from urllib.parse import quote, urlencode

STEP_SECONDS = 30
DIGITS = 6


def generate_secret() -> str:
    return base64.b32encode(secrets.token_bytes(20)).decode().rstrip("=")


def code_at(secret_b32: str, step: int, digits: int = DIGITS) -> str:
    key = base64.b32decode(secret_b32.upper() + "=" * (-len(secret_b32) % 8))
    digest = hmac.new(key, struct.pack(">Q", step), hashlib.sha1).digest()
    offset = digest[-1] & 0x0F
    value = struct.unpack(">I", digest[offset:offset + 4])[0] & 0x7FFFFFFF
    return f"{value % 10 ** digits:0{digits}d}"


def verify(secret_b32: str, code: str, last_step: int, now: float | None = None) -> int | None:
    """Returns the accepted step. A step at or before `last_step` was already used: refused."""
    if len(code) != DIGITS or not (code.isascii() and code.isdigit()):
        return None
    current = int((time.time() if now is None else now) // STEP_SECONDS)
    accepted = None
    for step in (current - 1, current, current + 1):
        if step > last_step and hmac.compare_digest(code_at(secret_b32, step).encode(),
                                                    code.encode()):
            accepted = step
    return accepted


def otpauth_uri(secret_b32: str, email: str, issuer: str = "Display Control") -> str:
    label = quote(issuer, safe="") + ":" + quote(email, safe="@")
    query = urlencode({"secret": secret_b32, "issuer": issuer, "algorithm": "SHA1",
                       "digits": DIGITS, "period": STEP_SECONDS}, quote_via=quote)
    return f"otpauth://totp/{label}?{query}"
