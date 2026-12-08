"""Client agent: pairing, authenticated screen commands, and offline state."""

from __future__ import annotations

import html
import ipaddress
import logging
import math
import secrets
import subprocess
import threading
import time
import uuid
from collections import OrderedDict
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import urlencode, urlsplit

import segno
from flask import Flask, Response, jsonify, make_response, request

from . import RELEASE_LABEL
from .common import DisplayError, atomic_json, normalize_http_url, pinned_request, read_json
from .remote import PENDING_SECONDS
from .relay_config import load_configuration
from .screens import screen_page, status_screen

REMOTE_OFFLINE_SECONDS = 30
REMOTE_COMMAND_LIMIT = 256
REMOTE_COMMAND_TTL = 90
# Welcome/heartbeat time is quantized to seconds and reaches the client later.
# This bounded slack tolerates that anchor without accepting an expired command.
REMOTE_COMMAND_CLOCK_MARGIN = 3
REMOTE_RESULT_SECONDS = 120
REMOTE_V2_CAPABILITIES = ("content.navigate", "content.reload",
                          "display.power.on", "display.power.off")
LOG = logging.getLogger("display_control.remote")
PAIRING_FAILURES_PER_BLOCK = 5
PAIRING_FIRST_BLOCK_SECONDS = 60
PAIRING_MAX_BLOCK_SECONDS = 300
PAIRING_IDLE_SECONDS = 15 * 60


@dataclass(slots=True)
class _PairingAttempt:
    failures: int = 0
    block_delay: int = 0
    blocked_until: float = 0.0
    expires_at: float = 0.0


def _is_loopback(address: str | None) -> bool:
    try:
        return ipaddress.ip_address(address or "").is_loopback
    except ValueError:
        return False


class NullAdapter:
    """Adapter used by API tests and headless diagnostics."""

    def __init__(self, displays: list[str]):
        self.displays = displays
        self.events: list[tuple[str, str, str | None]] = []

    def apply(self, display_id: str, action: str, value: str | None = None) -> None:
        self.events.append((display_id, action, value))


class AgentState:
    def __init__(self, directory: Path, adapter, agent_id: str | None = None):
        self.directory = directory
        self.directory.mkdir(parents=True, exist_ok=True)
        # A local declaration is read once. Invalid relay configuration never
        # disables pairing, commands or the durable control journal.
        self.relay_configuration = load_configuration(directory)
        if self.relay_configuration.error:
            LOG.warning("relay configuration disabled code=%s", self.relay_configuration.error)
        self.path = directory / "agent.json"
        self.lock = threading.RLock()
        stored = read_json(self.path, {})
        self.agent_id = stored.get("agent_id") or agent_id or str(uuid.uuid4())
        self.adapter = adapter
        self.displays: dict[str, dict] = stored.get("displays", {})
        self.commands: dict[str, dict] = stored.get("commands", {})
        # A separate durable journal keeps Docker receipts out of the legacy LAN
        # cache, whose oldest hundred entries are intentionally evicted by _save.
        self.remote_commands_path = directory / "remote-commands.json"
        journal = read_json(self.remote_commands_path, {"version": 1, "commands": {}})
        self._remote_commands = self._load_remote_commands(journal)
        # Grant eligibility is deliberately not restored from disk. After a crash
        # even a received UUID is remembered but never deliberately executed again.
        self._remote_v2_pending: dict[str, float] = {}
        self._codes: dict[str, dict] = {}
        self._health: dict[str, dict] = {}
        self._pairing_attempts: OrderedDict[str, _PairingAttempt] = OrderedDict()
        self.agent_url = ""
        self.agent_fingerprint = ""
        self.controller_url = ""
        self.public_url = ""
        self.remote_url = ""
        self.remote_admin_origin = ""
        # Monotonic time of the last frame from the controller: the link is the health of a remote screen.
        self.link_seen = float("-inf")
        self.update_displays(list(adapter.displays))

    def _save(self):
        atomic_json(self.path, {"agent_id": self.agent_id,
                                "displays": self.displays,
                                "commands": dict(list(self.commands.items())[-100:])})

    def update_displays(self, names: list[str]) -> None:
        with self.lock:
            for name in names:
                if name not in self.displays:
                    self.displays[name] = {"connected": True, "paired": False,
                                           "power": "on", "url": "", "revision": 0,
                                           "server_online": False}
                else:
                    self.displays[name]["connected"] = True
                    if self.displays[name].get("paired"):
                        self.displays[name]["server_online"] = False
                if not self.displays[name].get("paired") and not self.remote_url:
                    self._new_code(name)
            for name, state in self.displays.items():
                if name not in names:
                    state["connected"] = False
            self._save()

    def _new_code(self, name: str) -> None:
        self._codes[name] = {"value": f"{secrets.randbelow(1_000_000):06d}",
                             "expires_at": time.time() + 300}

    def pairing_code(self, name: str) -> tuple[str, int]:
        with self.lock:
            if name not in self.displays:
                raise DisplayError("unknown_display", 404)
            code = self._codes.get(name)
            if self.remote_url:
                # The controller hands the code out: never invent a local one, it would not pair.
                if not code or not code.get("remote"):
                    return "", 0
                if "monotonic_expires_at" in code:
                    remaining = code["monotonic_expires_at"] - time.monotonic()
                    if remaining <= 0:
                        return "", 0
                    # The display's JS clock is local too. Rebuild its absolute
                    # deadline from remaining monotonic time, even after a local
                    # wall-clock adjustment, rather than trusting a server epoch.
                    return code["value"], int(time.time() + remaining)
                if code["expires_at"] <= time.time():
                    return "", 0
                return code["value"], int(code["expires_at"])
            if not code or code["expires_at"] <= time.time():
                self._new_code(name)
                code = self._codes[name]
            return code["value"], int(code["expires_at"])

    def _expire_pairing_attempts(self, now: float) -> None:
        # Entries are ordered by expiry, which is later than the longest block.
        while self._pairing_attempts:
            oldest = next(iter(self._pairing_attempts.values()))
            if oldest.expires_at > now:
                return
            self._pairing_attempts.popitem(last=False)

    def pairing_blocked(self, address: str) -> bool:
        with self.lock:
            now = time.monotonic()
            self._expire_pairing_attempts(now)
            attempt = self._pairing_attempts.get(address)
            return attempt is not None and now < attempt.blocked_until

    def record_pairing_failure(self, address: str) -> None:
        with self.lock:
            now = time.monotonic()
            self._expire_pairing_attempts(now)
            attempt = self._pairing_attempts.get(address)
            if attempt is None:
                attempt = self._pairing_attempts[address] = _PairingAttempt()
            if now < attempt.blocked_until:
                return
            attempt.expires_at = now + PAIRING_IDLE_SECONDS
            self._pairing_attempts.move_to_end(address)
            attempt.failures += 1
            if attempt.failures == PAIRING_FAILURES_PER_BLOCK:
                attempt.failures = 0
                attempt.block_delay = min(PAIRING_MAX_BLOCK_SECONDS,
                                          max(PAIRING_FIRST_BLOCK_SECONDS, attempt.block_delay * 2))
                attempt.blocked_until = now + attempt.block_delay

    def clear_pairing_failures(self, address: str) -> None:
        with self.lock:
            self._pairing_attempts.pop(address, None)

    def pair(self, body: dict, address: str = "") -> dict:
        name = str(body.get("display_id", ""))
        code = str(body.get("code", ""))
        server_url = str(body.get("server_url", "")).rstrip("/")
        success_url = str(body.get("success_url", ""))
        fingerprint = str(body.get("server_fingerprint", "")).lower()
        with self.lock:
            if self.pairing_blocked(address):
                raise DisplayError("pairing_attempts_exhausted", 429)
            if name:
                display = self.displays.get(name)
                if not display or not display["connected"]:
                    raise DisplayError("unknown_display", 404)
                if display["paired"]:
                    raise DisplayError("already_paired", 409)
                candidates = [name]
            else:
                # Chaque sortie a son propre code : sans identifiant, le code désigne la sortie.
                candidates = [output for output, item in self.displays.items()
                              if item["connected"] and not item["paired"]]
                if not candidates:
                    raise DisplayError("unknown_display", 404)
            matched = None
            for candidate in candidates:
                expected, _ = self.pairing_code(candidate)
                attempt = self._codes.get(candidate)
                if self.remote_url or not expected or attempt is None:
                    # Remote mode: the controller alone enrols an output, so no code pairs over
                    # the unauthenticated LAN API, and an empty code never matches an empty one.
                    continue
                if secrets.compare_digest(code, expected):
                    matched = candidate
                    break
            if matched is None:
                self.record_pairing_failure(address)
                raise DisplayError("invalid_pairing_code", 403)
            name = matched
            display = self.displays[name]
            if len(fingerprint) != 64 or any(c not in "0123456789abcdef" for c in fingerprint):
                raise DisplayError("invalid_server_fingerprint", 422)
            server_parts = urlsplit(server_url)
            success_parts = urlsplit(success_url)
            if (server_parts.scheme != "https" or not server_parts.hostname or
                    success_parts.scheme != "https" or
                    success_parts.netloc != server_parts.netloc or
                    not success_parts.path.startswith("/pairing/success/")):
                raise DisplayError("invalid_server_url", 422)
            token = secrets.token_urlsafe(40)
            pairing_id = str(uuid.uuid4())
            display.update({"paired": True, "pairing_id": pairing_id,
                            "server_url": server_url,
                            "server_fingerprint": fingerprint,
                            "success_url": success_url, "token": token,
                            "server_online": True, "revision": 0})
            self._codes.pop(name, None)
            self.clear_pairing_failures(address)
            self._health[name] = {"failures": 0, "successes": 0}
            self._save()
        self.adapter.apply(name, "navigate", success_url)
        return {"agent_id": self.agent_id, "display_id": name,
                "pairing_id": pairing_id, "token": token}

    def authorize(self, name: str, authorization: str | None) -> dict:
        with self.lock:
            display = self.displays.get(name)
            if not display:
                raise DisplayError("unknown_display", 404)
            expected = display.get("token")
            supplied = (authorization or "").removeprefix("Bearer ")
            if not expected or not secrets.compare_digest(supplied, expected):
                raise DisplayError("unauthorized", 401)
            return display

    def command(self, name: str, action: str, body: dict, authorization: str | None) -> dict:
        with self.lock:
            display = self.authorize(name, authorization)
            command_id = str(body.get("command_id", ""))
            revision = body.get("desired_revision")
            try:
                uuid.UUID(command_id)
            except (ValueError, AttributeError):
                raise DisplayError("invalid_command_id", 422)
            if command_id in self.commands:
                return self.commands[command_id]
            if not isinstance(revision, int) or revision <= display["revision"]:
                raise DisplayError("stale_revision", 409)
            if not display["connected"]:
                raise DisplayError("display_disconnected", 409)
            value = None
            updated = display.copy()
            if action == "url":
                value = normalize_http_url(str(body.get("url", "")))
                updated["url"] = value
            elif action == "power":
                value = str(body.get("power", ""))
                if value not in ("on", "off"):
                    raise DisplayError("invalid_power", 422)
                updated["power"] = value
            elif action == "refresh":
                if display["power"] != "on":
                    raise DisplayError("display_off", 409)
            else:
                raise DisplayError("unknown_action", 404)
            updated["revision"] = revision
            result = {"command_id": command_id, "display_id": name,
                      "action": action, "status": "applied", "revision": revision}
            should_apply = updated["server_online"] and updated["power"] == "on"
            current_url = updated["url"] or updated["success_url"]
            try:
                if action == "power":
                    self.adapter.apply(name, "power", value)
                    if value == "on":
                        self.adapter.apply(name, "navigate" if should_apply else "offline",
                                           current_url if should_apply else None)
                elif should_apply and action == "url":
                    self.adapter.apply(name, "navigate", value)
                elif should_apply and action == "refresh":
                    self.adapter.apply(name, "refresh")
            except (OSError, RuntimeError, subprocess.SubprocessError) as error:
                raise DisplayError("display_command_failed", 503) from error
            self.displays[name] = updated
            self.commands[command_id] = result
            self._save()
            return result

    def revoke(self, name: str, authorization: str | None) -> None:
        with self.lock:
            self.authorize(name, authorization)
            self.displays[name] = {"connected": self.displays[name]["connected"],
                                   "paired": False, "power": "on", "url": "",
                                   "revision": 0, "server_online": False}
            self._new_code(name)
            self._save()
        self.adapter.apply(name, "pairing")

    def health_check(self, name: str) -> bool:
        with self.lock:
            display = self.displays.get(name)
            if not display or not display.get("paired"):
                return False
            if display.get("remote"):
                return self._remote_health(name)
            server_url = display["server_url"]
            fingerprint = display["server_fingerprint"]
        try:
            status, _ = pinned_request(server_url + "/v1/health", fingerprint,
                                       timeout=3)
            healthy = status == 200
        except (OSError, DisplayError):
            healthy = False
        with self.lock:
            health = self._health.setdefault(name, {"failures": 0, "successes": 0})
            health["failures"] = 0 if healthy else health["failures"] + 1
            health["successes"] = health["successes"] + 1 if healthy else 0
            was_online = display["server_online"]
            if not healthy and health["failures"] >= 3:
                display["server_online"] = False
            elif healthy and health["successes"] >= 2:
                display["server_online"] = True
            changed = was_online != display["server_online"]
            if changed:
                self._save()
            online = display["server_online"]
            power = display["power"]
            target = display["url"] or display["success_url"]
        if changed and power == "on":
            self.adapter.apply(name, "navigate" if online else "offline",
                               target if online else None)
        return online

    def public_display(self, name: str) -> dict:
        with self.lock:
            display = self.displays[name]
            return {key: display.get(key) for key in
                    ("connected", "paired", "power", "url", "revision", "server_online")}

    def remote_outputs(self) -> list[str]:
        """Outputs the controller should hear about: unpaired ones and those already enrolled."""
        with self.lock:
            return [name for name, display in self.displays.items()
                    if display["connected"] and (display.get("remote") or not display["paired"])]

    def remote_tokens(self) -> dict[str, str]:
        with self.lock:
            return {name: display["screen_token"] for name, display in self.displays.items()
                    if display.get("remote") and display.get("screen_token")}

    @staticmethod
    def _remote_command_identity(command: dict) -> dict:
        try:
            command_id = str(uuid.UUID(command["command_id"]))
            surface_id = str(uuid.UUID(command["surface_id"]))
            output = command["output"]
            generation = command["generation"]
            revision = command["target_revision"]
            expiry = command["expires_at"]
            action = command["action"]
            valid = (isinstance(output, str) and 0 < len(output) <= 100 and output.isprintable()
                     and type(generation) is int and 1 <= generation <= 2 ** 53 - 1
                     and type(revision) is int and 0 <= revision <= 2 ** 53 - 1
                     and isinstance(expiry, (int, float)) and not isinstance(expiry, bool)
                     and 0 <= expiry <= 2 ** 53 - 1 and math.isfinite(expiry)
                     and action in ("reload_content", "reload_player"))
        except (KeyError, ValueError, TypeError, AttributeError):
            raise ValueError("invalid remote command") from None
        if not valid:
            raise ValueError("invalid remote command")
        return {"command_id": command_id, "surface_id": surface_id,
                "output": output, "generation": generation,
                "action": action, "target_revision": revision, "expires_at": expiry}

    @classmethod
    def _load_remote_commands(cls, journal: dict) -> dict:
        if (not isinstance(journal, dict) or journal.get("version") != 1
                or not isinstance(journal.get("commands"), dict)
                or len(journal["commands"]) > REMOTE_COMMAND_LIMIT):
            raise ValueError("invalid remote command journal")
        commands = journal["commands"]
        for command_key, entry in commands.items():
            if not isinstance(entry, dict):
                raise ValueError("invalid remote command journal")
            identity = cls._remote_command_identity(entry)
            received_at = entry.get("received_at")
            if (f"{identity['surface_id']}/{identity['command_id']}" != command_key
                    or entry.get("phase") not in ("received", "executing", "applied", "failed")
                    or not isinstance(received_at, (int, float)) or isinstance(received_at, bool)
                    or not 0 <= received_at <= 2 ** 53 - 1 or not math.isfinite(received_at)):
                raise ValueError("invalid remote command journal")
        return commands

    def clear_remote_v2_pending(self) -> None:
        with self.lock:
            self._remote_v2_pending.clear()

    def _write_remote_commands(self, commands: dict) -> None:
        # Publish the in-memory mutation only after atomic_json has fsynced and
        # replaced the journal. A failed write never authorizes an effect.
        atomic_json(self.remote_commands_path, {"version": 1, "commands": commands})
        self._remote_commands = commands

    def _remote_v2_command_error(self, command: dict, capabilities) -> str:
        display = self.displays.get(command["output"])
        if not display or not display.get("remote"):
            return "unknown_display"
        if not display.get("connected"):
            return "display_disconnected"
        if not display.get("server_online"):
            return "display_offline"
        if command["action"] != "reload_content" or "content.reload" not in capabilities:
            return "capability_missing"
        if display["revision"] != command["target_revision"]:
            return "stale_revision"
        if display["power"] != "on":
            return "display_off"
        return ""

    def receive_remote_v2_command(self, command: dict, capabilities, server_now: float,
                                  *, surface_id: str) -> bool:
        """Persist a new UUID before its receipt; a full store fails closed.

        Entries remain until both their pending TTL and 120-second result window
        have passed. No still executable UUID is evicted to make room. The LAN
        journal and persistent screen tokens are unaffected by this file.
        """
        # Only the validated welcome supplies surface_id. It is never inferred
        # from a mutable physical output name or trusted from a command frame.
        identity = self._remote_command_identity({**command, "surface_id": surface_id})
        command_key = f"{identity['surface_id']}/{identity['command_id']}"
        if not math.isfinite(server_now):
            return False
        with self.lock:
            previous = self._remote_commands.get(command_key)
            if previous is not None:
                if any(previous[key] != value for key, value in identity.items()):
                    raise DisplayError("command_conflict", 409)
                return False
            if (not 0 < identity["expires_at"] - server_now <= (
                    REMOTE_COMMAND_TTL + REMOTE_COMMAND_CLOCK_MARGIN)
                    or self._remote_v2_command_error(identity, capabilities)):
                return False
            retained = {key: entry for key, entry in self._remote_commands.items()
                        if max(entry["expires_at"], entry["received_at"] + REMOTE_RESULT_SECONDS)
                        > server_now}
            if len(retained) >= REMOTE_COMMAND_LIMIT:
                return False
            retained[command_key] = {**identity, "received_at": server_now, "phase": "received"}
            self._write_remote_commands(retained)
            self._remote_v2_pending = {key: deadline for key, deadline in self._remote_v2_pending.items()
                                       if key in retained and deadline > server_now}
            self._remote_v2_pending[command_key] = server_now + REMOTE_RESULT_SECONDS
            return True

    def execute_remote_v2_command(self, output: str, generation: int, command_id: str,
                                  capabilities, server_now: float, *, surface_id: str) -> dict | None:
        """Consume a grant once, persisting executing before the display effect.

        The pending TTL was checked before requesting receipt. A grant already
        represents the server's received transition, so only its result window
        and current output/generation/revision/capability are checked here.
        """
        try:
            command_id = str(uuid.UUID(command_id))
            surface_id = str(uuid.UUID(surface_id))
        except (ValueError, TypeError, AttributeError):
            return None
        with self.lock:
            command_key = f"{surface_id}/{command_id}"
            entry = self._remote_commands.get(command_key)
            deadline = self._remote_v2_pending.get(command_key)
            if (entry is None or deadline is None or entry["phase"] != "received"
                    or entry["output"] != output or entry["generation"] != generation):
                return None
            if not math.isfinite(server_now) or server_now >= deadline:
                self._remote_v2_pending.pop(command_key, None)
                return None
            error = self._remote_v2_command_error(entry, capabilities)
            commands = {**self._remote_commands,
                        command_key: {**entry, "phase": "failed" if error else "executing"}}
            self._write_remote_commands(commands)
            # From this point on no failure path can re-authorize the same UUID.
            self._remote_v2_pending.pop(command_key, None)
            if not error:
                error = self.apply_remote_refresh(output)
                terminal = {**self._remote_commands,
                            command_key: {**entry, "phase": "failed" if error else "applied"}}
                self._write_remote_commands(terminal)
            return {"status": "failed", "error": error} if error else {"status": "applied"}

    def set_remote_admin_origin(self, origin: str) -> bool:
        """Accept the separate HTTPS admin origin solely for pairing QR links."""
        if not isinstance(origin, str) or not origin or not origin.isascii() or not origin.isprintable():
            return False
        try:
            parts = urlsplit(origin)
            port = parts.port
            valid = (parts.scheme == "https" and bool(parts.hostname) and parts.username is None
                     and parts.password is None and not parts.path and not parts.query
                     and not parts.fragment and (port is None or 1 <= port <= 65535)
                     and "\\" not in origin and not any(char.isspace() for char in origin))
        except ValueError:
            return False
        if not valid:
            return False
        with self.lock:
            self.remote_admin_origin = origin
        return True

    def set_remote_code(self, name: str, code: str, expires_at: float,
                        *, server_time: float | None = None) -> bool:
        with self.lock:
            display = self.displays.get(name)
            if not display or display["paired"]:
                return False
            entry = {"value": code, "expires_at": float(expires_at), "remote": True}
            if server_time is not None:
                if (not isinstance(server_time, (int, float)) or isinstance(server_time, bool)
                        or not 0 <= server_time <= 2 ** 53 - 1 or not math.isfinite(server_time)
                        or not 0 < expires_at - server_time <= PENDING_SECONDS):
                    return False
                entry["monotonic_expires_at"] = time.monotonic() + (expires_at - server_time)
            self._codes[name] = entry
            return True

    def enrol_remote(self, name: str, screen_token: str, success_url: str) -> bool:
        with self.lock:
            display = self.displays.get(name)
            if not display or not display["connected"] or display["paired"]:
                return False
            display.update({"paired": True, "remote": True, "screen_token": screen_token,
                            "success_url": success_url, "power": "on", "url": "",
                            "revision": 0, "server_online": True})
            self._codes.pop(name, None)
            self._save()
        self.adapter.apply(name, "navigate", success_url)
        return True

    def forget_remote(self, name: str) -> None:
        with self.lock:
            display = self.displays.get(name)
            if not display or not display.get("remote"):
                return
            self.displays[name] = {"connected": display["connected"], "paired": False,
                                   "power": "on", "url": "", "revision": 0,
                                   "server_online": False}
            self._codes.pop(name, None)
            self._save()
        self.adapter.apply(name, "pairing")

    def apply_remote_state(self, name: str, revision: int, url: str, power: str) -> str:
        """Applies the state the controller wants. Returns "" on success, else an error code."""
        try:
            url = normalize_http_url(url) if url else ""
        except DisplayError as error:
            return error.code
        if power not in ("on", "off"):
            return "invalid_power"
        with self.lock:
            display = self.displays.get(name)
            if not display or not display.get("remote"):
                return "unknown_display"
            if revision < display["revision"]:
                return "stale_revision"
            if not display["connected"]:
                return "display_disconnected"
            changed_power, changed_url = power != display["power"], url != display["url"]
            updated = {**display, "url": url, "power": power, "revision": revision}
            try:
                if changed_power:
                    self.adapter.apply(name, "power", power)
                if power == "on" and (changed_power or changed_url):
                    online = updated["server_online"]
                    self.adapter.apply(name, "navigate" if online else "offline",
                                       (url or updated["success_url"]) if online else None)
            except (OSError, RuntimeError, subprocess.SubprocessError):
                return "display_command_failed"
            self.displays[name] = updated
            self._save()
            return ""

    def apply_remote_refresh(self, name: str) -> str:
        with self.lock:
            display = self.displays.get(name)
            if not display or not display.get("remote"):
                return "unknown_display"
            if not display["connected"]:
                return "display_disconnected"
            if display["power"] != "on":
                return "display_off"
            if display["server_online"]:
                try:
                    self.adapter.apply(name, "refresh")
                except (OSError, RuntimeError, subprocess.SubprocessError):
                    return "display_command_failed"
            return ""

    def _remote_health(self, name: str) -> bool:
        online = time.monotonic() - self.link_seen <= REMOTE_OFFLINE_SECONDS
        with self.lock:
            display = self.displays[name]
            changed = display["server_online"] != online
            display["server_online"] = online
            if changed:
                self._save()
            power, target = display["power"], display["url"] or display["success_url"]
        if changed and power == "on":
            self.adapter.apply(name, "navigate" if online else "offline",
                               target if online else None)
        return online

    def pairing_url(self, name: str, code: str, agent_url: str) -> str:
        """The single URL encoded in the pairing QR (screen page and live refresh)."""
        if self.remote_url:
            return (self.remote_admin_origin or self.remote_url) + "/?" + urlencode({"claim": code})
        if self.public_url:
            return self.public_url + "/?" + urlencode({
                "pair": code, "agent_url": agent_url,
                "agent_fingerprint": self.agent_fingerprint, "display_id": name})
        return agent_url.rstrip("/") + "/?" + urlencode({"pair": code, "display": name})

    def pairing_html(self, name: str, agent_url: str,
                     pairing: tuple[str, int] | None = None) -> str:
        code, expiry = pairing or self.pairing_code(name)
        if self.remote_url and not code:
            return status_screen("connecting", name)
        remote = bool(self.remote_url)
        half = len(code) // 2
        # Keep a four-module quiet zone in the image itself: CSS must not create,
        # crop, round, or otherwise alter this scan-critical margin.
        qr_src = segno.make_qr(self.pairing_url(name, code, agent_url),
                               error="M").png_data_uri(scale=10, border=4)
        controller_address = (self.remote_admin_origin or self.remote_url or self.public_url
                              or self.controller_url)
        reach = ("Depuis votre téléphone, connectez-vous au tableau de bord."
                 if self.public_url or remote
                 else "Sur le même réseau, connectez-vous au tableau de bord.")
        controller = (f'<span class="controller-address">{html.escape(controller_address)}</span>'
                      if controller_address else "Demandez son adresse à votre administrateur.")
        choose = ("Saisissez-le dans « Ajouter un écran distant », sur le tableau de bord."
                  if remote else
                  f"Choisissez {html.escape(name)} dans les écrans détectés, puis saisissez le code.")
        technical = "" if remote else f"""<aside class="technical" aria-label="Informations de connexion manuelle">
<div class="manual-help"><strong>L’écran n’apparaît pas ?</strong>
Saisissez l’adresse ci-dessous et le code dans « Adresse et code ».</div>
<div class="agent-address"><strong>Adresse de l’agent · {html.escape(name)}</strong>
<span>{html.escape(agent_url)}</span></div></aside>"""
        content = f"""<div class="pair-layout"><section class="instructions">
<p class="eyebrow">Bienvenue</p><h1>Connectons<br>votre écran.</h1>
<p class="intro">Votre contenu commence ici.</p>
<ol class="steps">
<li><div><strong>Ouvrez le contrôleur</strong>
{reach}<br>{controller}</div></li>
<li><div><strong>Entrez le code affiché ici</strong>
{choose}</div></li>
</ol>{technical}</section><section class="pair-card" aria-label="Informations d’appairage">
<p class="card-label">Votre code d’appairage</p>
<strong class="code" id="pair-code"><span id="pair-code-first">{code[:half]}</span><span id="pair-code-last">{code[half:]}</span></strong>
<p class="expiry">Expire dans <span id="remaining">—</span></p>
<div class="qr-block"><img class="qr" id="pair-qr" src="{qr_src}" alt="Scanner pour ouvrir l'appairage de {html.escape(name, quote=True)}">
<p class="qr-label"><strong>SCANNEZ POUR APPAIRER</strong>
Avec votre téléphone, connectez-vous au contrôleur et confirmez.</p></div>
</section></div>"""
        script = """
window.updatePairing = (pairing) => {
  const code = String(pairing.code);
  const half = Math.floor(code.length / 2);
  document.getElementById('pair-code-first').textContent = code.slice(0, half);
  document.getElementById('pair-code-last').textContent = code.slice(half);
  document.getElementById('pair-qr').src = pairing.qrSrc;
  window.setPairingExpiry(pairing.expiresAt);
};
"""
        return screen_page("Appairer cet écran", "En attente d’appairage", content,
                           identity=name, script=script, expires_at=expiry * 1000)

    @staticmethod
    def offline_html(name: str = "") -> str:
        return status_screen("offline", name)


def create_agent_app(state: AgentState) -> Flask:
    app = Flask("display-control-agent")

    @app.get("/view")
    @app.get("/preview")
    def preview():
        """Show the local pairing page in a browser for kiosk diagnostics."""
        # La page porte le code d'appairage : elle ne se lit que sur la machine de l'écran.
        if not _is_loopback(request.remote_addr):
            return "Disponible seulement sur la machine de l'écran.", 403
        name = request.args.get("display", "")
        if not name:
            available = [display_id for display_id, display in state.displays.items()
                         if display.get("connected") and not display.get("paired")]
            if len(available) != 1:
                return "Précisez la sortie à prévisualiser avec ?display=…", 400
            name = available[0]
        display = state.displays.get(name)
        if not display or not display.get("connected") or display.get("paired"):
            return "Écran introuvable ou déjà appairé.", 404
        response = make_response(state.pairing_html(name, state.agent_url))
        response.headers["Cache-Control"] = "no-store"
        return response

    @app.get("/")
    def pairing_link():
        name = request.args.get("display", "")
        code = request.args.get("pair", "")
        address = request.remote_addr or ""
        with state.lock:
            display = state.displays.get(name)
            if not display or display.get("paired"):
                return "Écran introuvable ou déjà appairé.", 404
            expected, _ = state.pairing_code(name)
            if state.remote_url or not expected:
                return "Écran introuvable ou déjà appairé.", 404
            if state.pairing_blocked(address):
                return "Trop d'essais : patienter avant de rescanner le QR code.", 429
            if not secrets.compare_digest(code, expected):
                # Compter l'échec avant qu'une requête concurrente puisse consulter le blocage.
                state.record_pairing_failure(address)
                return "Code expiré : rescanner le QR code affiché sur l'écran.", 410
        destination = state.controller_url.rstrip("/") + "/?" + urlencode({
            "pair": code,
            "agent_url": state.agent_url,
            "agent_fingerprint": state.agent_fingerprint,
            "display_id": name,
        })
        response = make_response(f"""<!doctype html><html lang=fr><meta charset=utf-8>
<meta name=viewport content='width=device-width,initial-scale=1'>
<meta name=theme-color content='#0b1020'>
<title>Appairer {html.escape(name)} · Display Control</title>
<style>
*{{box-sizing:border-box}}body{{min-height:100vh;margin:0;padding:1.25rem;display:grid;place-items:center;
background:radial-gradient(circle at 10% 0%,#1d305a,transparent 40%),#0b1020;
color:#f3f5fb;font:16px/1.5 ui-sans-serif,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}}
.card{{width:min(100%,520px);padding:clamp(1.5rem,5vw,2.5rem);border:1px solid #3a4864;
border-radius:1.2rem;background:linear-gradient(145deg,#1d2944,#141c2e);box-shadow:0 24px 70px #03071055}}
.brand{{color:#aebeff;font-size:.75rem;font-weight:800;letter-spacing:.15em}}h1{{font-size:clamp(2rem,7vw,2.7rem);
letter-spacing:-.04em;line-height:1.1;margin:1rem 0 .7rem}}p{{color:#b6c2d9}}.code{{display:block;
margin:1.4rem 0;padding:1rem;border:1px solid #47577c;border-radius:.8rem;background:#10192c;
color:white;font-size:clamp(2.2rem,9vw,3.5rem);font-weight:800;letter-spacing:.14em;text-align:center;
font-variant-numeric:tabular-nums}}.button{{display:block;padding:.9rem 1rem;border-radius:.7rem;background:#afbeff;
color:#101a37;text-align:center;text-decoration:none;font-weight:800}}.button:hover{{background:#c8d2ff}}
.details{{margin-top:1.4rem;padding-top:1.2rem;border-top:1px solid #35415b;color:#9aa9c4;font-size:.78rem}}
.details code{{display:block;margin:.25rem 0 .8rem;color:#d2daf0;overflow-wrap:anywhere}}.note{{font-size:.8rem}}
</style><main class=card><div class=brand>DISPLAY CONTROL · APPAIRAGE · {RELEASE_LABEL}</div>
<h1>Appairer {html.escape(name)}</h1>
<p>Le code affiché sur l'écran est prêt. Continue dans le contrôleur pour terminer l'appairage.</p>
<strong class=code>{code[:3]} {code[3:]}</strong>
<a class=button href="{html.escape(destination, quote=True)}" rel=noreferrer>Continuer vers le contrôleur →</a>
<div class=details>Adresse de l'agent<code>{html.escape(state.agent_url)}</code>
Empreinte TLS<code>{html.escape(state.agent_fingerprint)}</code></div>
<p class=note>Si le code expire, scanne à nouveau le QR code affiché sur l'écran.</p>
</main></html>""")
        response.headers["Cache-Control"] = "no-store"
        response.headers["Referrer-Policy"] = "no-referrer"
        return response

    @app.errorhandler(DisplayError)
    def display_error(error: DisplayError):
        return jsonify({"error": error.code}), error.status

    @app.get("/v1/health")
    def health():
        return jsonify({"ok": True, "api_version": 1, "agent_id": state.agent_id})

    @app.get("/v1/displays")
    def displays():
        token = request.headers.get("Authorization")
        names = [name for name, display in state.displays.items()
                 if display.get("token") and secrets.compare_digest(
                     token or "", "Bearer " + display["token"])]
        if not names:
            raise DisplayError("unauthorized", 401)
        return jsonify({name: state.public_display(name) for name in names})

    @app.get("/v1/displays/<display_id>")
    def display(display_id):
        state.authorize(display_id, request.headers.get("Authorization"))
        return jsonify(state.public_display(display_id))

    @app.post("/v1/pairings")
    def pair():
        return jsonify(state.pair(request.get_json(silent=True) or {}, request.remote_addr or "")), 201

    @app.delete("/v1/pairings/<display_id>")
    def revoke(display_id):
        state.revoke(display_id, request.headers.get("Authorization"))
        return "", 204

    @app.put("/v1/displays/<display_id>/<action>")
    def durable(display_id, action):
        if action not in ("url", "power"):
            raise DisplayError("unknown_action", 404)
        result = state.command(display_id, action, request.get_json(silent=True) or {},
                               request.headers.get("Authorization"))
        return jsonify(result)

    @app.post("/v1/displays/<display_id>/refresh")
    def refresh(display_id):
        result = state.command(display_id, "refresh", request.get_json(silent=True) or {},
                               request.headers.get("Authorization"))
        return jsonify(result)

    @app.get("/v1/commands/<command_id>")
    def command(command_id):
        result = state.commands.get(command_id)
        if not result:
            raise DisplayError("unknown_command", 404)
        state.authorize(result["display_id"], request.headers.get("Authorization"))
        return jsonify(result)

    return app


def create_agent_metrics_app(state: AgentState) -> Flask:
    app = Flask("display-control-metrics")

    @app.get("/metrics")
    def metrics():
        lines = ["# TYPE display_agent_up gauge", "display_agent_up 1"]
        for name in state.displays:
            display = state.public_display(name)
            label = name.replace('\\', '\\\\').replace('"', '\\"')
            lines.append(f'display_connected{{display="{label}"}} {int(bool(display["connected"]))}')
            lines.append(f'display_power_on{{display="{label}"}} {int(display["power"] == "on")}')
            lines.append(f'display_server_online{{display="{label}"}} {int(bool(display["server_online"]))}')
        return Response("\n".join(lines) + "\n", mimetype="text/plain")

    return app
