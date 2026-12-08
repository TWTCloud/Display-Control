"""Canonical, public relay announcements; no I/O, persistence or executable target output.

The authenticated controller receives the LAN host, start target and policy it
must approve. The private certificate pin stays on the provider: its full T1
definition is committed to by ``definition_digest``. The public ``digest`` can
be recalculated by the controller, but cannot prove the contents of that private
commitment. Neither digest authenticates a provider; the connection service does.
"""

from __future__ import annotations

import hashlib
import json
import re
from collections.abc import Iterable
from dataclasses import dataclass

from .relay_policy import DEFAULT_CONTROL_PORTS, InvalidResource, Resource, parse_resource

MAX_RESOURCES = 16
MAX_CATALOGUE_BYTES = 12 * 1024
_DIGEST = re.compile(r"[0-9a-f]{64}")
_PUBLIC_FIELDS = frozenset({"id", "label", "scheme", "host", "port", "start", "paths", "methods",
                            "allow_loopback", "networks", "tls_pinned", "definition_digest", "digest"})


@dataclass(frozen=True)
class ResourceAnnouncement:
    id: str
    label: str
    scheme: str
    host: str
    port: int
    start: str
    paths: tuple[str, ...]
    methods: tuple[str, ...]
    allow_loopback: bool
    networks: tuple[str, ...]
    tls_pinned: bool
    definition_digest: str
    digest: str

    def to_wire(self) -> dict:
        """Return a fresh public projection; no private Resource is retained."""
        return {"id": self.id, "label": self.label, "scheme": self.scheme, "host": self.host,
                "port": self.port, "start": self.start, "paths": list(self.paths),
                "methods": list(self.methods), "allow_loopback": self.allow_loopback,
                "networks": list(self.networks), "tls_pinned": self.tls_pinned,
                "definition_digest": self.definition_digest, "digest": self.digest}


def _serialized(value) -> bytes:
    try:
        return json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"),
                          allow_nan=False).encode("utf-8")
    except (TypeError, ValueError, OverflowError, RecursionError, UnicodeError):
        raise InvalidResource("fields") from None


def _hash(value: dict) -> str:
    return hashlib.sha256(_serialized(value)).hexdigest()


def _url(scheme, host, port, start) -> str:
    if not all(isinstance(value, str) for value in (scheme, host, start)):
        raise InvalidResource("url")
    if not isinstance(port, int) or isinstance(port, bool) or not 1 <= port <= 65535:
        raise InvalidResource("url")
    authority = f"[{host}]" if ":" in host else host
    # Retain T1's whole-URL budget: adding an explicit default port would make
    # an already valid 2048-byte declaration fail its own revalidation.
    port_text = "" if (scheme, port) in (("http", 80), ("https", 443)) else f":{port}"
    return f"{scheme}://{authority}{port_text}{start}"


def _projection(resource: Resource) -> dict:
    return {"id": resource.id, "label": resource.label, "scheme": resource.scheme,
            "host": resource.host, "port": resource.port, "start": resource.start,
            "paths": sorted(set(resource.paths)), "methods": sorted(resource.methods),
            "allow_loopback": resource.allow_loopback,
            "networks": sorted({str(network) for network in resource.networks})}


def _definition(resource: Resource, control_ports: frozenset[int]) -> dict:
    if not isinstance(resource, Resource):
        raise InvalidResource("fields")
    try:
        entry = {"id": resource.id, "label": resource.label,
                 "url": _url(resource.scheme, resource.host, resource.port, resource.start),
                 "paths": list(resource.paths), "methods": sorted(resource.methods),
                 "allow_loopback": resource.allow_loopback,
                 "networks": [str(network) for network in resource.networks],
                 "tls_fingerprint": resource.tls_fingerprint}
    except (TypeError, ValueError):
        raise InvalidResource("fields") from None
    checked = parse_resource(entry, control_ports=DEFAULT_CONTROL_PORTS | control_ports)
    if checked.label != resource.label:
        raise InvalidResource("label")
    return {**_projection(checked), "tls_fingerprint": checked.tls_fingerprint}


def definition_digest(resource: Resource, *, control_ports: frozenset[int] = DEFAULT_CONTROL_PORTS) -> str:
    """Commit to the complete normalized T1 definition, including the private pin."""
    return _hash(_definition(resource, control_ports))


def announce_resource(resource: Resource, *, control_ports: frozenset[int] = DEFAULT_CONTROL_PORTS) -> dict:
    definition = _definition(resource, control_ports)
    public = {key: value for key, value in definition.items() if key != "tls_fingerprint"}
    public.update(tls_pinned=bool(definition["tls_fingerprint"]), definition_digest=_hash(definition))
    return {**public, "digest": _hash(public)}


def _public_projection(entry, control_ports: frozenset[int]) -> dict:
    if not isinstance(entry, dict) or set(entry) != _PUBLIC_FIELDS:
        raise InvalidResource("fields")
    for field in ("definition_digest", "digest"):
        if not isinstance(entry[field], str) or not _DIGEST.fullmatch(entry[field]):
            raise InvalidResource(field)
    if not isinstance(entry["tls_pinned"], bool):
        raise InvalidResource("tls_pinned")
    # A sentinel only exercises T1's pin/scheme rule. The real pin is unavailable,
    # never reconstructed, and no executable Resource leaves this parser.
    checked = parse_resource({
        "id": entry["id"], "label": entry["label"],
        "url": _url(entry["scheme"], entry["host"], entry["port"], entry["start"]),
        "paths": entry["paths"], "methods": entry["methods"],
        "allow_loopback": entry["allow_loopback"], "networks": entry["networks"],
        "tls_fingerprint": "0" * 64 if entry["tls_pinned"] else "",
    }, control_ports=DEFAULT_CONTROL_PORTS | control_ports)
    public = _projection(checked)
    # Set-like lists have a canonical order; scalar normalization must already
    # match T1, so a malicious label or authority is never displayed as approved.
    for field in ("id", "label", "scheme", "host", "port", "start", "allow_loopback"):
        if public[field] != entry[field]:
            raise InvalidResource(field)
    return {**public, "tls_pinned": entry["tls_pinned"], "definition_digest": entry["definition_digest"]}


def announcement_digest(entry: dict, *, control_ports: frozenset[int] = DEFAULT_CONTROL_PORTS) -> str:
    """Recalculate the public approval digest after T1 policy revalidation."""
    return _hash(_public_projection(entry, control_ports))


def parse_announcement(entry, *, control_ports: frozenset[int] = DEFAULT_CONTROL_PORTS) -> ResourceAnnouncement:
    public = _public_projection(entry, control_ports)
    if _hash(public) != entry["digest"]:
        raise InvalidResource("digest")
    return ResourceAnnouncement(**{**public, "paths": tuple(public["paths"]),
                                   "methods": tuple(public["methods"]), "networks": tuple(public["networks"]),
                                   "digest": entry["digest"]})


def _catalogue_budget(value) -> None:
    if not isinstance(value, list) or len(value) > MAX_RESOURCES:
        raise InvalidResource("resources")
    if len(_serialized(value)) > MAX_CATALOGUE_BYTES:
        raise InvalidResource("resources")


def parse_catalogue(value, *, control_ports: frozenset[int] = DEFAULT_CONTROL_PORTS) -> tuple[ResourceAnnouncement, ...]:
    _catalogue_budget(value)
    parsed = tuple(parse_announcement(entry, control_ports=control_ports) for entry in value)
    if len({entry.id for entry in parsed}) != len(parsed):
        raise InvalidResource("resources")
    return parsed


def announce_catalogue(resources: Iterable[Resource], *, control_ports: frozenset[int] = DEFAULT_CONTROL_PORTS) -> list[dict]:
    announced = []
    for resource in resources:
        if len(announced) >= MAX_RESOURCES:
            raise InvalidResource("resources")
        announced.append(announce_resource(resource, control_ports=control_ports))
    _catalogue_budget(announced)
    if len({entry["id"] for entry in announced}) != len(announced):
        raise InvalidResource("resources")
    return announced
