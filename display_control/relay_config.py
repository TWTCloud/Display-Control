"""Read the provider's private, bounded relay catalogue once at agent startup.

Errors disable this optional provider only. No exception or diagnostic carries
the directory, resource definition, certificate pin or invalid input value.
"""

from __future__ import annotations

import json
import os
import stat
from dataclasses import dataclass, field
from pathlib import Path

from .relay_catalogue import (MAX_RESOURCES, ResourceAnnouncement, announce_catalogue,
                              parse_catalogue)
from .relay_policy import DEFAULT_CONTROL_PORTS, InvalidResource, Resource, parse_resource

MAX_CONFIGURATION_BYTES = 64 * 1024
_PORT_VARIABLES = ("DISPLAY_SERVER_PORT", "DISPLAY_AGENT_PORT", "DISPLAY_SERVER_METRICS_PORT",
                   "DISPLAY_AGENT_METRICS_PORT", "DISPLAY_RELAY_PORT")


@dataclass(frozen=True)
class RelayConfiguration:
    configured: bool = False
    resources: tuple[Resource, ...] = field(default=(), repr=False)
    announcements: tuple[ResourceAnnouncement, ...] = field(default=(), repr=False)
    error: str = ""


def _ports(environ) -> frozenset[int]:
    ports = set(DEFAULT_CONTROL_PORTS)
    for name in _PORT_VARIABLES:
        if name not in environ:
            continue
        text = environ[name]
        if not isinstance(text, str):
            raise ValueError("ports")
        text = text.strip()
        if not text or not text.isascii() or not text.isdecimal():
            raise ValueError("ports")
        significant = text.lstrip("0")
        if not significant or len(significant) > 5 or int(significant) > 65535:
            raise ValueError("ports")
        ports.add(int(significant))
    return frozenset(ports)


def _unique_object(pairs) -> dict:
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("fields")
        result[key] = value
    return result


def _refuse_constant(_value):
    raise ValueError("fields")


def load_configuration(directory, *, environ=None) -> RelayConfiguration:
    """Absent means no capability; an explicit empty file catalogue is announced.

    O_NONBLOCK avoids opening a FIFO indefinitely, and the descriptor's metadata
    is checked before a single bounded read. O_NOFOLLOW rejects symlink targets.
    There is no reload path from any controller frame.
    """
    descriptor = None
    try:
        path = Path(directory) / "relay.json"
        flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOFOLLOW", 0)
        descriptor = os.open(path, flags)
        metadata = os.fstat(descriptor)
        if (not stat.S_ISREG(metadata.st_mode) or
                (os.name == "posix" and metadata.st_mode & 0o077)):
            return RelayConfiguration(error="config_unreadable")
        if metadata.st_size > MAX_CONFIGURATION_BYTES:
            return RelayConfiguration(error="config_invalid")
        with os.fdopen(descriptor, "rb") as stream:
            descriptor = None
            raw = stream.read(MAX_CONFIGURATION_BYTES + 1)
    except FileNotFoundError:
        return RelayConfiguration()
    except (OSError, TypeError, ValueError):
        return RelayConfiguration(error="config_unreadable")
    finally:
        if descriptor is not None:
            os.close(descriptor)
    try:
        if len(raw) > MAX_CONFIGURATION_BYTES:
            raise ValueError("fields")
        value = json.loads(raw.decode("utf-8"), object_pairs_hook=_unique_object,
                           parse_constant=_refuse_constant)
        if not isinstance(value, dict) or set(value) != {"resources"}:
            raise ValueError("fields")
        entries = value["resources"]
        if not isinstance(entries, list) or len(entries) > MAX_RESOURCES:
            raise ValueError("resources")
        ports = _ports(os.environ if environ is None else environ)
        resources = tuple(parse_resource(entry, control_ports=ports) for entry in entries)
        # Both helpers validate IDs and the independent 12 KiB public budget.
        public = announce_catalogue(resources, control_ports=ports)
        announcements = parse_catalogue(public, control_ports=ports)
        return RelayConfiguration(True, resources, announcements)
    except (InvalidResource, ValueError, TypeError, OverflowError, RecursionError):
        return RelayConfiguration(error="config_invalid")
