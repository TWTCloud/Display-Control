"""Protocol v2 wire validation for web readers and future Docker clients.

This codec validates shapes and transmission budgets only. The connection service
authenticates cookies/tickets, negotiates extension message allowlists, resolves
surfaces and enforces capabilities, leases, revisions and command transitions.
The existing Docker protocol stays on its separate v1 route and codec.
"""

from __future__ import annotations

import json
import math
import re
import uuid
from collections.abc import Collection
from dataclasses import dataclass

from . import relay_protocol
from .remote import CODE_ALPHABET, CODE_LENGTH, ProtocolError, valid_output

PROTOCOL_VERSION = 2
PROTOCOL_MINOR = 0
WS_PATH = "/v2/readers/ws"
MAX_FRAME_BYTES = 128 * 1024
MAX_ENVELOPE_BYTES = 2 * 1024
MAX_ANNOUNCEMENT_BYTES = 3 * 1024
MAX_STATE_BYTES = 5 * 1024
MAX_SURFACES = 16
MAX_CAPABILITIES = 32
MAX_CAPABILITY_CHARS = 64
MAX_VERSION_BYTES = 100
MAX_URL_BYTES = 4096
MAX_TOKEN_CHARS = 200
MAX_SAFE_INTEGER = 2 ** 53 - 1
HELLO_TIMEOUT = 5
HEARTBEAT_SECONDS = 20
OFFLINE_AFTER_SECONDS = 60
LINK_SILENCE_SECONDS = 45

CLIENT_MESSAGES = frozenset({"hello", "heartbeat", "release", "state_ack",
                             "command_received", "command_result"})
# Docker and web are both clients of v2; this alias keeps the direction explicit
# for callers that also use the unchanged v1 AGENT_MESSAGES constant.
AGENT_MESSAGES = CLIENT_MESSAGES
CONTROLLER_MESSAGES = frozenset({"welcome", "code", "enrolled", "snapshot", "state",
                                 "heartbeat_ack", "command", "execute_grant", "revoked", "error"})
MESSAGE_TYPES = CLIENT_MESSAGES | CONTROLLER_MESSAGES
ERROR_CODES = frozenset({
    "invalid_message", "message_too_large", "unsupported_version", "hello_timeout",
    "nothing_to_serve", "too_many_pending", "enrolment_token_invalid", "origin_refused",
    "invalid_ticket", "session_expired", "revoked", "already_open", "stale_generation",
    "invalid_csrf", "too_many_attempts", "too_many_pairings", "capability_missing",
    "stale_revision", "invalid_url", "url_credentials_forbidden", "https_url_required",
    "url_forbidden_origin", "display_offline", "display_off", "command_conflict", "command_unknown",
    "screen_limit_reached", "subscription_lapsed", "entitlements_unavailable",
})

_EXTENSION_TYPE = re.compile(r"[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*)+")
_CONNECTION_MESSAGES = frozenset({"hello", "welcome", "heartbeat", "heartbeat_ack", "release"})


@dataclass(frozen=True)
class SurfaceAnnouncement:
    output: str
    capabilities: tuple[str, ...]
    applied_revision: int
    screen_token: str = ""


@dataclass(frozen=True)
class HelloV2:
    client_kind: str
    protocol_minor: int
    application_version: str
    build_id: str
    instance: str
    surfaces: tuple[SurfaceAnnouncement, ...]
    agent_id: str = ""
    hostname: str = ""
    enrolment_token: str = ""
    ticket: str = ""
    connection_capabilities: tuple[str, ...] = ()


def _require(valid: bool, code: str = "invalid_message") -> None:
    if not valid:
        raise ProtocolError(code)


def _safe_integer(value, minimum: int = 0) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and minimum <= value <= MAX_SAFE_INTEGER


def _timestamp(value) -> bool:
    return (isinstance(value, (int, float)) and not isinstance(value, bool)
            and 0 <= value <= MAX_SAFE_INTEGER and math.isfinite(value))


def _uuid(value) -> bool:
    if not isinstance(value, str):
        return False
    try:
        uuid.UUID(value)
    except ValueError:
        return False
    return True


def _text(value, maximum: int, *, minimum: int = 0, utf8: bool = False,
          printable: bool = False) -> bool:
    if not isinstance(value, str):
        return False
    length = len(value.encode("utf-8")) if utf8 else len(value)
    return minimum <= length <= maximum and (not printable or not value or value.isprintable())


def _check_object_keys(value) -> None:
    if isinstance(value, dict):
        _require(all(isinstance(key, str) for key in value))
        for child in value.values():
            _check_object_keys(child)
    elif isinstance(value, (list, tuple)):
        for child in value:
            _check_object_keys(child)


def _serialized(message) -> str:
    try:
        raw = json.dumps(message, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
        _check_object_keys(message)
        raw.encode("utf-8")
    except (ValueError, TypeError, RecursionError, OverflowError, UnicodeError):
        raise ProtocolError("invalid_message") from None
    return raw


def _size(message) -> int:
    return len(_serialized(message).encode("utf-8"))


def _check_sizes(message: dict) -> None:
    message_type = message["type"]
    _require(_size(message) <= MAX_FRAME_BYTES, "message_too_large")
    payload_fields = ({"surfaces"} if message_type in ("hello", "welcome", "snapshot")
                      else relay_protocol.payload_fields(message_type))
    envelope = {key: value for key, value in message.items() if key not in payload_fields}
    ceiling = MAX_STATE_BYTES if message_type in ("state", "state_ack") else MAX_ENVELOPE_BYTES
    _require(_size(envelope) <= ceiling, "message_too_large")
    ceiling = {"hello": MAX_ANNOUNCEMENT_BYTES, "snapshot": MAX_STATE_BYTES}.get(message_type)
    if ceiling and isinstance(message.get("surfaces"), list):
        for surface in message["surfaces"]:
            _require(_size(surface) <= ceiling, "message_too_large")


def _capabilities(value) -> bool:
    return (isinstance(value, list) and len(value) <= MAX_CAPABILITIES
            and all(isinstance(name, str) and name.isascii() and len(name) <= MAX_CAPABILITY_CHARS
                    for name in value))


def _surfaces(value, *, empty_code: str = "invalid_message") -> list[dict]:
    _require(isinstance(value, list) and len(value) <= MAX_SURFACES)
    _require(bool(value), empty_code)
    outputs: set[str] = set()
    for surface in value:
        _require(isinstance(surface, dict))
        output = surface.get("output")
        _require(valid_output(output))
        _require(output not in outputs)
        outputs.add(output)
    return value


def _surface(message: dict) -> None:
    _require(valid_output(message.get("output")) and _safe_integer(message.get("generation"), 1))


def _error_field(message: dict) -> None:
    if "error" in message:
        _require(_text(message["error"], 100, printable=True))


def _hello(message: dict) -> None:
    kind = message.get("client_kind")
    _require(kind in ("web", "docker") and _safe_integer(message.get("protocol_minor")))
    if "capabilities" in message:
        relay_protocol.parse_connection_capabilities(message["capabilities"])
    _require(_uuid(message.get("instance")))
    _require(all(_text(message.get(field), MAX_VERSION_BYTES, utf8=True)
                 for field in ("application_version", "build_id")))
    surfaces = _surfaces(message.get("surfaces"),
                         empty_code="nothing_to_serve" if kind == "docker" else "invalid_message")
    for surface in surfaces:
        _require(not any(field in surface for field in
                         ("surface_id", "generation", "revision", "content", "power")))
        _require(_capabilities(surface.get("capabilities"))
                 and _safe_integer(surface.get("applied_revision")))
        if "screen_token" in surface:
            _require(kind == "docker" and _text(surface["screen_token"], MAX_TOKEN_CHARS, minimum=1))
    if kind == "web":
        _require(len(surfaces) == 1 and surfaces[0]["output"] == "web")
        _require(not any(field in message for field in ("agent_id", "hostname", "enrolment_token")))
        _require(not any(name in ("display.power.on", "display.power.off")
                         for name in surfaces[0]["capabilities"]))
        if "ticket" in message:
            _require(_text(message["ticket"], MAX_TOKEN_CHARS))
    else:
        _require("ticket" not in message and _uuid(message.get("agent_id")))
        _require(_text(message.get("hostname"), MAX_VERSION_BYTES, utf8=True, printable=True))
        if "enrolment_token" in message:
            _require(_text(message["enrolment_token"], MAX_TOKEN_CHARS))


def _welcome(message: dict) -> None:
    _require(_safe_integer(message.get("protocol_minor")) and _timestamp(message.get("server_time")))
    _require(_safe_integer(message.get("heartbeat_seconds"), 1)
             and _safe_integer(message.get("silence_seconds"), 1))
    _require(_text(message.get("admin_origin"), MAX_URL_BYTES, minimum=1, utf8=True))
    for surface in _surfaces(message.get("surfaces")):
        _require(_uuid(surface.get("surface_id")) and _safe_integer(surface.get("generation"), 1)
                 and _capabilities(surface.get("capabilities")))


def _state(message: dict) -> None:
    _require(not any(field in message for field in ("capabilities", "applied_revision", "screen_token")))
    _surface(message)
    _require(_safe_integer(message.get("revision")) and "content" in message)
    content = message["content"]
    _require(content is None or (isinstance(content, dict) and content.get("kind") == "web_url"
                                and _text(content.get("url"), MAX_URL_BYTES, minimum=1, utf8=True)))
    if "power" in message:
        _require(message["power"] in ("on", "off"))


def _snapshot(message: dict) -> None:
    for surface in _surfaces(message.get("surfaces")):
        _state(surface)


def _state_ack(message: dict) -> None:
    _surface(message)
    _require(_safe_integer(message.get("revision")) and message.get("status") in ("applied", "failed"))
    if "render" in message:
        _require(message["render"] in ("unknown", "loading", "ready_cooperative", "error_observed"))
    _error_field(message)


def _command_identity(message: dict) -> None:
    _surface(message)
    _require(_uuid(message.get("command_id")))


def _command(message: dict) -> None:
    _command_identity(message)
    _require(message.get("action") in ("reload_content", "reload_player")
             and _safe_integer(message.get("target_revision")) and _timestamp(message.get("expires_at")))


def _command_result(message: dict) -> None:
    _command_identity(message)
    _require(message.get("status") in ("applied", "failed", "unknown"))
    _error_field(message)


def _code(message: dict) -> None:
    code = message.get("code")
    _require(valid_output(message.get("output")) and isinstance(code, str)
             and len(code) == CODE_LENGTH and all(char in CODE_ALPHABET for char in code)
             and _timestamp(message.get("expires_at")))


def _enrolled(message: dict) -> None:
    for screen in _surfaces(message.get("screens")):
        _require(_text(screen.get("screen_token"), MAX_TOKEN_CHARS, minimum=1)
                 and _text(screen.get("success_url"), MAX_URL_BYTES, minimum=1, utf8=True))


def _validate(message, allowed: Collection[str], *, local_encoding: bool = False) -> dict:
    _require(isinstance(message, dict))
    message_type = message.get("type")
    _require(isinstance(message_type, str) and message_type in allowed
             and (message_type in MESSAGE_TYPES or bool(_EXTENSION_TYPE.fullmatch(message_type))))
    _require(message_type not in relay_protocol.RESERVED_MESSAGES)
    _require(_safe_integer(message.get("protocol_version"))
             and message["protocol_version"] == PROTOCOL_VERSION, "unsupported_version")
    _check_sizes(message)
    if message_type in relay_protocol.RELAY_MESSAGES:
        relay_protocol.validate_message(message)
        return message
    if message_type in MESSAGE_TYPES:
        _require("surfaces" not in message or message_type in ("hello", "welcome", "snapshot"))
        _require("screens" not in message or message_type == "enrolled")
    if message_type in CLIENT_MESSAGES:
        _require("surface_id" not in message)
    if message_type in _CONNECTION_MESSAGES:
        _require("output" not in message and "generation" not in message)
    if local_encoding and message_type == "welcome" and "capabilities" in message:
        relay_protocol.parse_connection_capabilities(message["capabilities"])
    validator = {
        "hello": _hello, "welcome": _welcome, "code": _code, "enrolled": _enrolled,
        "snapshot": _snapshot, "state": _state, "state_ack": _state_ack,
        "command": _command, "command_received": _command_identity,
        "execute_grant": _command_identity, "command_result": _command_result,
    }.get(message_type)
    if validator is not None:
        validator(message)
    elif message_type == "heartbeat_ack":
        _require(_timestamp(message.get("server_time")))
    elif message_type == "revoked":
        _require(valid_output(message.get("output")))
    elif message_type == "error":
        _require(isinstance(message.get("code"), str) and message["code"] in ERROR_CODES)
    return message


def _refuse_constant(_constant: str):
    raise ValueError("non-finite number")


def _unique_object(pairs) -> dict:
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate JSON key")
        result[key] = value
    return result


def decode(raw: str | bytes, allowed: Collection[str]) -> dict:
    """Decode one text frame in the caller's direction/negotiated extension allowlist.

    Binary frames are refused, including bytes that happen to contain valid JSON.
    Namespaced extension types must be explicitly added to ``allowed`` by the
    authenticated service after capability negotiation; no extension is implicit.
    """
    _require(isinstance(raw, str))
    try:
        length = len(raw.encode("utf-8"))
    except UnicodeError:
        raise ProtocolError("invalid_message") from None
    _require(length <= MAX_FRAME_BYTES, "message_too_large")
    try:
        message = json.loads(raw, parse_constant=_refuse_constant, object_pairs_hook=_unique_object)
    except (ValueError, RecursionError):
        raise ProtocolError("invalid_message") from None
    return _validate(message, allowed)


def encode(message_type: str, **fields) -> str:
    """Produce compact UTF-8 JSON only when the outgoing v2 frame is well formed."""
    _require(isinstance(message_type, str) and "type" not in fields)
    message = {"protocol_version": PROTOCOL_VERSION, **fields, "type": message_type}
    # Known extension schemas are checked even on the local encoding path.
    _validate(message, MESSAGE_TYPES | {message_type}, local_encoding=True)
    return _serialized(message)


def parse_hello(message: dict) -> HelloV2:
    """Validate a hello even when called without decode, then freeze its declarations.

    An absent web ticket becomes an empty string so that the authenticated service
    can return ``invalid_ticket`` without conflating authentication with JSON form.
    """
    _validate(message, {"hello"})
    surfaces = tuple(SurfaceAnnouncement(surface["output"], tuple(surface["capabilities"]),
                                         surface["applied_revision"], surface.get("screen_token", ""))
                     for surface in message["surfaces"])
    return HelloV2(message["client_kind"], message["protocol_minor"], message["application_version"],
                   message["build_id"], message["instance"], surfaces,
                   message.get("agent_id", ""), message.get("hostname", ""),
                   message.get("enrolment_token", ""), message.get("ticket", ""),
                   relay_protocol.parse_connection_capabilities(message.get("capabilities", [])))


def welcome_connection_capabilities(message: dict) -> tuple[str, ...]:
    """Read connection declarations with welcome's closed compatibility fallback.

    Other malformed welcome fields still fail normally. A service must also
    intersect known support and check the authenticated Docker link before any
    extension type is added to its direction's allowlist.
    """
    _validate(message, {"welcome"})
    return relay_protocol.parse_connection_capabilities(message.get("capabilities", []),
                                                        malformed_is_empty=True)
