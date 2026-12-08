"""Outbound channel protocol v1: constants and message validation, shared by the controller and
the agent so that both sides refuse the same malformed frames."""

from __future__ import annotations

import json
import re
import uuid
from dataclasses import dataclass

PROTOCOL_VERSION = 1
WS_PATH = "/v1/agent/ws"
MAX_FRAME_BYTES = 16 * 1024
HELLO_TIMEOUT = 5
HEARTBEAT_SECONDS = 20
OFFLINE_AFTER_SECONDS = 60
LINK_SILENCE_SECONDS = 45
# No 0/O/1/I/L: the code is read on a screen and typed on a phone.
CODE_ALPHABET = "23456789ABCDEFGHJKMNPQRSTUVWXYZ"
CODE_LENGTH = 8
ENROLMENT_TOKEN_SECONDS = 900
MAX_ENROLMENT_TOKENS = 10
PENDING_SECONDS = 600
MAX_PENDING = 20
MAX_PENDING_PER_IP = 5
MAX_OUTPUTS = 16

_OUTPUT_NAME = re.compile(r"[\w.:@+\-/ ()]{1,100}")

AGENT_MESSAGES = frozenset({"hello", "heartbeat", "ack"})
CONTROLLER_MESSAGES = frozenset({"welcome", "code", "enrolled", "state", "command", "revoked",
                                 "heartbeat_ack", "error"})


class ProtocolError(Exception):
    def __init__(self, code: str):
        super().__init__(code)
        self.code = code


def encode(message_type: str, **fields) -> str:
    return json.dumps({"type": message_type, **fields}, separators=(",", ":"))


def _refuse_constant(_constant: str):
    raise ValueError("non-finite number")


def decode(raw: str | bytes, allowed: frozenset[str]) -> dict:
    if isinstance(raw, bytes):
        raise ProtocolError("invalid_message")
    if len(raw.encode()) > MAX_FRAME_BYTES:
        raise ProtocolError("message_too_large")
    try:
        message = json.loads(raw, parse_constant=_refuse_constant)
    except (ValueError, RecursionError):
        raise ProtocolError("invalid_message") from None
    message_type = message.get("type") if isinstance(message, dict) else None
    if not isinstance(message_type, str) or message_type not in allowed:
        raise ProtocolError("invalid_message")
    return message


def valid_output(value) -> bool:
    return isinstance(value, str) and bool(_OUTPUT_NAME.fullmatch(value))


def normalize_code(value: str) -> str:
    return "".join(char for char in value.upper() if char.isalnum())


def _is_uuid(value) -> bool:
    try:
        uuid.UUID(value)
    except (ValueError, AttributeError, TypeError):
        return False
    return True


def _is_int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


@dataclass(frozen=True)
class Hello:
    agent_id: str
    hostname: str
    outputs: tuple[str, ...]
    screen_tokens: dict[str, str]
    enrolment_token: str


def parse_hello(message: dict) -> Hello:
    if message.get("type") != "hello":
        raise ProtocolError("invalid_message")
    if not _is_int(message.get("v")) or message["v"] != PROTOCOL_VERSION:
        raise ProtocolError("unsupported_version")
    hostname = message.get("hostname", "")
    outputs = message.get("outputs")
    tokens = message.get("screen_tokens", {})
    enrolment = message.get("enrolment_token", "")
    if (not _is_uuid(message.get("agent_id")) or
            not isinstance(hostname, str) or len(hostname) > 100 or not hostname.isprintable() or
            not isinstance(outputs, list) or len(outputs) > MAX_OUTPUTS or
            not all(valid_output(output) for output in outputs) or
            len(set(outputs)) != len(outputs) or
            not isinstance(tokens, dict) or
            not all(valid_output(key) and isinstance(token, str) and 0 < len(token) <= 200
                    for key, token in tokens.items()) or
            not isinstance(enrolment, str) or len(enrolment) > 200):
        raise ProtocolError("invalid_message")
    return Hello(message["agent_id"], hostname.strip(), tuple(outputs), dict(tokens), enrolment)


@dataclass(frozen=True)
class Ack:
    output: str
    revision: int
    command_id: str | None
    status: str
    error: str


def parse_ack(message: dict) -> Ack:
    output, revision = message.get("output"), message.get("revision")
    command_id, status = message.get("command_id"), message.get("status")
    error = message.get("error", "")
    if (not valid_output(output) or not _is_int(revision) or revision < 0 or
            status not in ("applied", "failed") or
            (command_id is not None and not _is_uuid(command_id)) or
            not isinstance(error, str) or len(error) > 100):
        raise ProtocolError("invalid_message")
    return Ack(output, revision, command_id, status, error)
