"""Validate discovered services before presenting them for pairing."""

import ipaddress
import socket
import threading
import unittest
from unittest.mock import Mock

from zeroconf import ServiceInfo

from display_control.discovery import AgentAnnouncement, DisplayDiscovery, SERVICE_TYPE


class DisplayDiscoveryTests(unittest.TestCase):
    """Exercise the trust boundary between mDNS records and controller links."""

    def setUp(self):
        self.discovery = DisplayDiscovery.__new__(DisplayDiscovery)
        self.discovery.network = ipaddress.ip_network("192.0.2.0/24")
        self.discovery.port = 8781
        self.discovery.lock = threading.RLock()
        self.discovery.displays = {}

    def service(self, address="192.0.2.11", fingerprint="a" * 64,
                port=8781):
        """Build one agent announcement without opening a multicast socket."""
        return ServiceInfo(
            SERVICE_TYPE, f"agent-vga.{SERVICE_TYPE}",
            addresses=[socket.inet_aton(address)], port=port,
            properties={"display_id": "VGA1", "fingerprint": fingerprint,
                        "host_name": "screen-1", "paired": "false"}, server="screen-1.local.")

    def test_valid_service_maps_to_pinned_agent_url(self):
        display = self.discovery._read_service("agent-vga", self.service())
        self.assertEqual(display.agent_url, "https://192.0.2.11:8781")
        self.assertEqual(display.display_id, "VGA1")
        self.assertEqual(display.fingerprint, "a" * 64)

    def test_outside_network_or_wrong_port_is_rejected(self):
        self.assertIsNone(self.discovery._read_service(
            "external", self.service(address="198.51.100.5")))
        self.assertIsNone(self.discovery._read_service(
            "other-service", self.service(port=8780)))

    def test_malformed_fingerprint_is_rejected(self):
        self.assertIsNone(self.discovery._read_service(
            "invalid", self.service(fingerprint="not-a-fingerprint")))

    def test_pairing_state_update_republishes_service(self):
        zeroconf = Mock()
        announcement = AgentAnnouncement(
            zeroconf, "12345678-1234-1234-1234-123456789abc", "192.0.2.11",
            8781, "a" * 64, {"VGA1": True}, "screen-1")
        announcement.refresh({"VGA1": False})
        updated = zeroconf.update_service.call_args.args[0]
        self.assertEqual(updated.properties[b"paired"], b"false")
        self.assertEqual(announcement.services["VGA1"], updated)
        announcement.close()


if __name__ == "__main__":
    unittest.main()
