"""Advertise display agents and discover unpaired screens on the local network."""

from __future__ import annotations

import hashlib
import ipaddress
import re
import socket
import threading
from dataclasses import dataclass

from zeroconf import ServiceBrowser, ServiceInfo, ServiceStateChange, Zeroconf


SERVICE_TYPE = "_display-control._tcp.local."


@dataclass(frozen=True)
class DiscoveredDisplay:
    """An agent output announced on the local network."""

    key: str
    agent_url: str
    fingerprint: str
    display_id: str
    host_name: str
    paired: bool = False


class DisplayDiscovery:
    """Track mDNS announcements within the configured agent network."""

    def __init__(self, zeroconf: Zeroconf, network: str, port: int = 8781):
        self.zeroconf = zeroconf
        self.network = ipaddress.ip_network(network, strict=False)
        self.port = port
        self.lock = threading.RLock()
        self.displays: dict[str, DiscoveredDisplay] = {}
        self.browser = ServiceBrowser(zeroconf, SERVICE_TYPE,
                                      handlers=[self._on_service_change])

    def _on_service_change(self, zeroconf: Zeroconf, service_type: str,
                           name: str, state_change: ServiceStateChange) -> None:
        """Refresh an announcement or remove it after mDNS expiry."""
        if state_change is ServiceStateChange.Removed:
            with self.lock:
                self.displays.pop(name, None)
            return
        info = zeroconf.get_service_info(service_type, name, timeout=1000)
        display = self._read_service(name, info) if info else None
        with self.lock:
            if display:
                self.displays[name] = display
            else:
                self.displays.pop(name, None)

    def _read_service(self, name: str, info: ServiceInfo) -> DiscoveredDisplay | None:
        """Accept only valid output records pointing into the agent network."""
        try:
            display_id = info.properties[b"display_id"].decode("utf-8")
            fingerprint = info.properties[b"fingerprint"].decode("ascii").lower()
            host_name = info.properties[b"host_name"].decode("utf-8")
            paired = info.properties[b"paired"].decode("ascii")
        except (KeyError, UnicodeError):
            return None
        if (info.port != self.port or not 0 < len(display_id) <= 100 or
                not 0 < len(host_name) <= 100 or
                paired not in ("true", "false") or
                not re.fullmatch(r"[0-9a-f]{64}", fingerprint)):
            return None
        for address in info.parsed_addresses():
            try:
                ip = ipaddress.ip_address(address)
            except ValueError:
                continue
            if ip.version == 4 and ip in self.network and not ip.is_loopback:
                return DiscoveredDisplay(name, f"https://{ip}:{info.port}",
                                         fingerprint, display_id, host_name,
                                         paired == "true")
        return None

    def snapshot(self) -> list[DiscoveredDisplay]:
        """Return discovered outputs in a stable display order."""
        with self.lock:
            return sorted(self.displays.values(),
                          key=lambda display: (display.host_name, display.display_id))

    def get(self, key: str) -> DiscoveredDisplay | None:
        """Resolve a submitted service key from the server-side discovery cache."""
        with self.lock:
            return self.displays.get(key)

    def close(self) -> None:
        """Stop browsing before the shared mDNS socket closes."""
        self.browser.cancel()


class AgentAnnouncement:
    """Advertise each locally connected display without exposing pairing codes."""

    def __init__(self, zeroconf: Zeroconf, agent_id: str, host: str, port: int,
                 fingerprint: str, displays: dict[str, bool], host_name: str = ""):
        self.zeroconf = zeroconf
        self.services: dict[str, ServiceInfo] = {}
        self.paired = dict(displays)
        host_name = host_name or socket.gethostname().split(".")[0]
        for display_id, paired in displays.items():
            suffix = hashlib.sha256(display_id.encode("utf-8")).hexdigest()[:12]
            service = ServiceInfo(
                SERVICE_TYPE, f"{agent_id}-{suffix}.{SERVICE_TYPE}",
                addresses=[socket.inet_aton(host)], port=port,
                properties={"display_id": display_id, "fingerprint": fingerprint,
                            "host_name": host_name,
                            "paired": "true" if paired else "false"},
                server=f"display-{agent_id}.local.")
            zeroconf.register_service(service)
            self.services[display_id] = service

    def refresh(self, displays: dict[str, bool]) -> None:
        """Refresh pairing status in mDNS when an output changes state."""
        for display_id, paired in displays.items():
            service = self.services.get(display_id)
            if service and self.paired[display_id] != paired:
                properties = dict(service.properties)
                properties[b"paired"] = b"true" if paired else b"false"
                updated = ServiceInfo(
                    SERVICE_TYPE, service.name, addresses=service.addresses,
                    port=service.port, properties=properties, server=service.server)
                self.zeroconf.update_service(updated)
                self.services[display_id] = updated
                self.paired[display_id] = paired

    def close(self) -> None:
        """Withdraw announcements before the shared mDNS socket closes."""
        for service in self.services.values():
            self.zeroconf.unregister_service(service)
