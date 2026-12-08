"""Stateless v2 relay schemas and prospective connection negotiation.

These helpers do not announce capabilities or enable a route. Services T4/T7
must authenticate the Docker link and its attached outputs before using a relay
allowlist. Credits, request ownership, ordering and LAN policy remain service
checks; a well-formed frame alone never authorizes a network request.
"""

from __future__ import annotations

import base64
import binascii
import json
import re
import uuid
from collections.abc import Collection

from .relay_catalogue import MAX_CATALOGUE_BYTES, MAX_RESOURCES, parse_catalogue
from .relay_policy import InvalidResource, RelayError
from .remote import ProtocolError, valid_output

MAX_SAFE_INTEGER = 2 ** 53 - 1
MAX_CONNECTION_CAPABILITIES = 8
MAX_CONNECTION_CAPABILITY_CHARS = 32
MAX_HEADERS = 40
MAX_HEADER_BYTES = 8 * 1024
MAX_PATH_BYTES = 2048
MAX_DATA_BYTES = 8192
MAX_WINDOW = 8
MAX_TIMEOUT_MS = 60000
PROVIDE_CAPABILITY = "relay.http.provide"
BROKER_CAPABILITY = "relay.http.broker"
KNOWN_CONNECTION_CAPABILITIES = frozenset({PROVIDE_CAPABILITY, BROKER_CAPABILITY})
RELAY_AGENT_MESSAGES = frozenset({"relay.resources", "relay.response", "relay.data", "relay.error", "relay.cancel"})
RELAY_CONTROLLER_MESSAGES = frozenset({"relay.request", "relay.credit", "relay.cancel"})
RELAY_MESSAGES = RELAY_AGENT_MESSAGES | RELAY_CONTROLLER_MESSAGES
RELAY_ERROR_CODES = frozenset({"unknown_resource", "method_not_allowed", "bad_request", "target_denied",
                               "target_unreachable", "target_timeout", "target_tls_error", "too_large",
                               "redirect_refused", "busy"})
RESERVED_MESSAGES = frozenset({"relay.body"})
_CAPABILITY = re.compile(r"[a-z0-9.]{1,32}")
_RESOURCE_ID = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
_FORBIDDEN_FIELDS = frozenset({"surface_id", "output", "generation", "surfaces", "screens",
                               "host", "port", "scheme", "url", "target_host", "target_port"})
_PAYLOAD_FIELDS = {
    "relay.resources": frozenset({"resources"}),
    "relay.request": frozenset({"headers", "path"}),
    "relay.response": frozenset({"headers"}),
    "relay.data": frozenset({"data"}),
}


class RelayRequestError(RelayError):
    """A correlatable semantic refusal, distinct from ProtocolError/invalid form.

    Future T4/T7 services must catch this and reply ``relay.error`` with this rid
    and code before LAN access, rather than close the authenticated connection.
    """

    def __init__(self, rid: str, code: str = "bad_request"):
        if code != "bad_request":
            raise ValueError("code")
        super().__init__(code)
        self.rid = rid


def _require(valid: bool, code: str = "invalid_message") -> None:
    if not valid:
        raise ProtocolError(code)


def _safe_integer(value, minimum: int = 0) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and minimum <= value <= MAX_SAFE_INTEGER


def _uuid(value) -> bool:
    if not isinstance(value, str):
        return False
    try:
        uuid.UUID(value)
    except ValueError:
        return False
    return True


def parse_connection_capabilities(value, *, malformed_is_empty: bool = False) -> tuple[str, ...]:
    """Validate the root wire list, separate from surface capabilities (32×64).

    Only received welcome fields use the compatibility fallback. Encoding and
    hello validation are strict. Unknown well-formed names remain declarations,
    and are filtered out by negotiation until their semantics are implemented.
    """
    valid = (isinstance(value, list) and len(value) <= MAX_CONNECTION_CAPABILITIES
             and all(isinstance(name, str) and bool(_CAPABILITY.fullmatch(name)) for name in value))
    if not valid and malformed_is_empty:
        return ()
    _require(valid)
    return tuple(value)


def _declared_capabilities(value) -> tuple[str, ...]:
    if not isinstance(value, Collection) or isinstance(value, (str, bytes, dict)):
        return ()
    return parse_connection_capabilities(list(value), malformed_is_empty=True)


def negotiated_connection_capabilities(declared: Collection[str], supported: Collection[str]) -> frozenset[str]:
    return (frozenset(_declared_capabilities(declared)) & frozenset(_declared_capabilities(supported))
            & KNOWN_CONNECTION_CAPABILITIES)


def relay_allowlist(*, direction: str, client_kind: str, authenticated: bool,
                    attached_outputs: Collection[str], agent_capabilities: Collection[str],
                    controller_capabilities: Collection[str]) -> frozenset[str]:
    """Return only relay types emitted in ``agent`` or ``controller`` direction.

    This is a future service integration helper, never a reason to advertise a
    capability. Each service must be ready before passing its own declaration.
    Authentication and attached outputs must come from the shared link registry,
    not an agent_id, hostname, surface capability or untrusted hello assertion.
    """
    if (not isinstance(direction, str) or client_kind != "docker" or authenticated is not True
            or not isinstance(attached_outputs, Collection) or isinstance(attached_outputs, (str, bytes, dict))
            or not attached_outputs or not all(valid_output(output) for output in attached_outputs)):
        return frozenset()
    agent = negotiated_connection_capabilities(agent_capabilities, KNOWN_CONNECTION_CAPABILITIES)
    controller = negotiated_connection_capabilities(controller_capabilities, KNOWN_CONNECTION_CAPABILITIES)
    if PROVIDE_CAPABILITY not in agent or BROKER_CAPABILITY not in controller:
        return frozenset()
    return {"agent": RELAY_AGENT_MESSAGES, "controller": RELAY_CONTROLLER_MESSAGES}.get(direction, frozenset())


def payload_fields(message_type: str) -> frozenset[str]:
    """Only documented payloads of this exact type leave the 2 KiB envelope."""
    return _PAYLOAD_FIELDS.get(message_type, frozenset())


def clamp_request_limits(window, timeout_ms) -> tuple[int, int]:
    """Bound safe nonnegative integers independently of decoding, for providers.

    Invalid parameter values are semantic bad_request refusals; integers outside
    v2 precision are malformed frames. Services still clamp at execution time:
    the decoder preserves incoming declarations and does not mutate requests.
    """
    for value in (window, timeout_ms):
        if isinstance(value, int) and not isinstance(value, bool):
            _require(abs(value) <= MAX_SAFE_INTEGER)
    if not _safe_integer(window) or not _safe_integer(timeout_ms):
        raise RelayError("bad_request")
    return min(MAX_WINDOW, max(1, window)), min(MAX_TIMEOUT_MS, max(1, timeout_ms))


def _headers(value) -> None:
    _require(isinstance(value, list))
    _require(len(value) <= MAX_HEADERS, "message_too_large")
    total = 0
    for pair in value:
        _require(isinstance(pair, list) and len(pair) == 2)
        name, field_value = pair
        _require(isinstance(name, str) and bool(name) and isinstance(field_value, str))
        _require(not any(char in name or char in field_value for char in "\r\n"))
        try:
            # Same accounting as T2: ``name: value\r\n``, before any filtering.
            total += len(name.encode("utf-8")) + len(field_value.encode("utf-8")) + 4
        except UnicodeError:
            raise ProtocolError("invalid_message") from None
        _require(total <= MAX_HEADER_BYTES, "message_too_large")


def _request(message: dict) -> None:
    resource = message.get("resource")
    _require(isinstance(resource, str) and bool(_RESOURCE_ID.fullmatch(resource)))
    method = message.get("method")
    _require(isinstance(method, str) and method in ("GET", "HEAD"))
    _require(message.get("body") is False)
    path = message.get("path")
    _require(isinstance(path, str) and path.startswith("/") and path.isascii()
             and all(33 <= ord(char) <= 126 for char in path))
    _require(len(path) <= MAX_PATH_BYTES, "message_too_large")
    _headers(message.get("headers"))
    _require("window" in message and "timeout_ms" in message)
    try:
        clamp_request_limits(message["window"], message["timeout_ms"])
    except RelayError as error:
        raise RelayRequestError(message["rid"], error.code) from None


def _response(message: dict) -> None:
    _require(_safe_integer(message.get("status"), 200) and message["status"] <= 599)
    _require(isinstance(message.get("body"), bool))
    _headers(message.get("headers"))


def _data(message: dict) -> None:
    _require(_safe_integer(message.get("seq")) and isinstance(message.get("last"), bool))
    encoded = message.get("data")
    _require(isinstance(encoded, str) and encoded.isascii())
    _require(len(encoded) <= 4 * ((MAX_DATA_BYTES + 2) // 3), "message_too_large")
    try:
        decoded = base64.b64decode(encoded, validate=True)
    except (ValueError, binascii.Error):
        raise ProtocolError("invalid_message") from None
    _require(base64.b64encode(decoded).decode("ascii") == encoded)
    _require(len(decoded) <= MAX_DATA_BYTES, "message_too_large")


def validate_message(message: dict) -> None:
    """Validate known relay payloads; reader_protocol owns JSON/frame/envelope.

    Unknown optional metadata stays subject to the envelope budget. It can never
    select a surface or supply an alternate target authority to the provider.
    """
    message_type = message.get("type")
    _require(isinstance(message_type, str) and message_type in RELAY_MESSAGES)
    _require(not (_FORBIDDEN_FIELDS & message.keys()))
    if message_type == "relay.resources":
        resources = message.get("resources")
        # The shared parser also validates policy and IDs. Keep size failures
        # distinguishable from malformed catalogue definitions on the wire.
        _require(isinstance(resources, list))
        _require(len(resources) <= MAX_RESOURCES, "message_too_large")
        # Match reader_protocol's compact UTF-8 contract; the catalogue parser
        # independently enforces the same budget.
        try:
            size = len(json.dumps(resources, ensure_ascii=False, separators=(",", ":"),
                                  allow_nan=False).encode("utf-8"))
        except (TypeError, ValueError, UnicodeError, OverflowError, RecursionError):
            raise ProtocolError("invalid_message") from None
        _require(size <= MAX_CATALOGUE_BYTES, "message_too_large")
        try:
            parse_catalogue(resources)
        except InvalidResource:
            raise ProtocolError("invalid_message") from None
        return
    _require(_uuid(message.get("rid")))
    if message_type == "relay.request":
        _request(message)
    elif message_type == "relay.response":
        _response(message)
    elif message_type == "relay.data":
        _data(message)
    elif message_type == "relay.credit":
        _require(_safe_integer(message.get("chunks"), 1))
    elif message_type == "relay.error":
        code = message.get("code")
        _require(isinstance(code, str) and code in RELAY_ERROR_CODES)
