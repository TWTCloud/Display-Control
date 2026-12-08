"""Access log that never writes one-time codes or tickets (lot 2 spec, 5.3)."""

from __future__ import annotations

import re
from urllib.parse import unquote_plus

from werkzeug.serving import WSGIRequestHandler

SENSITIVE_PARAMETERS = frozenset({"claim", "pair", "t", "token", "ticket"})
MASK = "***"

# Everything after the first "?" or "#": the fragment is masked too, because a crafted request
# line may carry one even though browsers never send it.
_QUERY = re.compile(r"[?#][^\s'\"\x1b]*")
_TICKET_PATH = re.compile(r"(/pairing(?:/|%2f)success(?:/|%2f))[^\s?#'\"\x1b]+", re.IGNORECASE)


def _mask_part(part: str) -> str:
    name, equals, _ = part.partition("=")
    if equals and unquote_plus(name).lower() in SENSITIVE_PARAMETERS:
        return f"{name}={MASK}"
    return part


def _mask_query(match: re.Match) -> str:
    return "".join(_mask_part(part) for part in re.split(r"([?&#])", match.group()))


def redact(text: str) -> str:
    return _QUERY.sub(_mask_query, _TICKET_PATH.sub(rf"\1{MASK}", text))


class RedactingRequestHandler(WSGIRequestHandler):
    """Every access and error line goes through `log`, whatever shape the request line had."""

    def log(self, type: str, message: str, *args) -> None:
        super().log(type, message, *(redact(arg) if isinstance(arg, str) else arg
                                     for arg in args))
