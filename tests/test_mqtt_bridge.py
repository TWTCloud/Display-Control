"""MQTT compatibility routes only paired Display Control screens."""

import json
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from display_control.common import DisplayError
from display_control.mqtt_bridge import MqttBridge

ORIGIN = "origin-workspace"


class FakeController:
    def __init__(self):
        self.displays = [
            dict(id="screen-a", agent_url="https://192.0.2.11:8781",
                 agent_fingerprint="a" * 64, display_id="VGA-0", state="paired",
                 token=b"token", power="off", url=""),
            dict(id="screen-b", agent_url="https://192.0.2.10:8781",
                 agent_fingerprint="b" * 64, display_id="HDMI-1", state="paired",
                 token=b"token", power="off", url=""),
            dict(id="unpaired", agent_url="https://192.0.2.11:8781",
                 agent_fingerprint="a" * 64, display_id="VGA-2", state="pending",
                 token=None, power="off", url=""),
        ]
        self.calls = []
        self.cipher = SimpleNamespace(decrypt=lambda value: value)

    def origin_workspace(self):
        return ORIGIN

    def rows(self, workspace_id):
        # The bridge reads and drives the origin workspace only (spec lot 5 §3.10).
        assert workspace_id == ORIGIN
        return self.displays

    def command(self, workspace_id, ident, action, value):
        assert workspace_id == ORIGIN
        self.calls.append((ident, action, value))
        row = next(item for item in self.displays if item["id"] == ident)
        row[action] = value


class FakeClient:
    def __init__(self):
        self.messages = {}
        self.subscriptions = []

    def publish(self, topic, payload, qos, retain):
        assert qos == 1 and retain
        self.messages[topic] = payload

    def subscribe(self, topic, qos):
        self.subscriptions.append(topic)


class MqttBridgeTests(unittest.TestCase):
    def setUp(self):
        self.controller = FakeController()
        self.client = FakeClient()
        self.bridge = MqttBridge(self.controller,
                                 {"screen1": "192.0.2.11", "controller": "192.0.2.10"},
                                 "broker.local", client=self.client)
        self.query = patch("display_control.mqtt_bridge.pinned_request",
                           side_effect=self.agent_state)
        self.query.start()
        self.addCleanup(self.query.stop)

    def agent_state(self, url, fingerprint, token, timeout):
        row = next(item for item in self.controller.displays
                   if item["display_id"] in url)
        return 200, {"power": row["power"], "url": row["url"]}

    def test_local_global_and_url_commands(self):
        self.bridge.handle("kiosk/screen1/cmd", b"on")
        self.assertEqual(self.controller.calls, [("screen-a", "power", "on")])
        self.assertEqual(self.client.messages["kiosk/screen1/state"], "on")
        self.assertEqual(self.client.messages["kiosk/state"], "on")
        self.bridge.handle("kiosk/controller/url", b"https://example.org/dashboard")
        self.assertEqual(self.controller.calls[-1],
                         ("screen-b", "url", "https://example.org/dashboard"))
        self.assertEqual(self.client.messages["kiosk/controller/url/state"],
                         "https://example.org/dashboard")
        self.bridge.handle("kiosk/cmd", b"off")
        self.assertEqual(self.controller.calls[-2:],
                         [("screen-a", "power", "off"),
                          ("screen-b", "power", "off")])
        self.assertEqual(self.client.messages["kiosk/state"], "off")

    def test_invalid_and_retained_commands_are_ignored(self):
        self.bridge.on_message(self.client, None, SimpleNamespace(
            topic="kiosk/screen1/cmd", payload=b"off", retain=True))
        self.assertTrue(self.bridge.commands.empty())
        self.bridge.handle("kiosk/ipad/cmd", b"on")
        self.bridge.handle("kiosk/screen1/cmd", b"invalid")
        with self.assertRaises(DisplayError):
            self.bridge.handle("kiosk/screen1/url", b"file:///etc/passwd")
        self.assertEqual(self.controller.calls, [])

    def test_each_screen_has_its_own_switch_and_command(self):
        self.controller.displays.append(dict(
            id="second-a", agent_url="https://192.0.2.11:8781",
            agent_fingerprint="a" * 64, display_id="HDMI-2", state="paired",
            token=b"token", power="off", url=""))
        self.bridge.refresh_states()
        first = json.loads(self.client.messages[
            "homeassistant/switch/display_control_screena/config"])
        second = json.loads(self.client.messages[
            "homeassistant/switch/display_control_seconda/config"])
        self.assertEqual(first["command_topic"], "kiosk/display/screena/cmd")
        self.assertEqual(second["command_topic"], "kiosk/display/seconda/cmd")
        self.bridge.handle(first["command_topic"], b"on")
        self.assertEqual(self.controller.calls, [("screen-a", "power", "on")])
        self.assertEqual(self.client.messages["kiosk/display/screena/state"], "on")
        self.assertEqual(self.client.messages["kiosk/display/seconda/state"], "off")
        self.assertEqual(self.client.messages["kiosk/screen1/state"], "on")
        self.controller.displays = [row for row in self.controller.displays
                                    if row["id"] != "second-a"]
        self.bridge.refresh_states()
        self.assertEqual(self.client.messages[
            "homeassistant/switch/display_control_seconda/config"], "")

    def test_discovery_and_offline_state(self):
        self.bridge.on_connect(self.client, None, None, 0)
        self.assertEqual(set(self.client.subscriptions),
                         {"kiosk/cmd", "kiosk/display/+/cmd",
                          "kiosk/screen1/cmd", "kiosk/screen1/url",
                          "kiosk/controller/cmd", "kiosk/controller/url"})
        self.assertFalse(any("ipad" in topic for topic in self.client.messages))
        config = json.loads(self.client.messages[
            "homeassistant/switch/kiosk_screen1/config"])
        self.assertEqual(config["command_topic"], "kiosk/screen1/cmd")
        with patch("display_control.mqtt_bridge.pinned_request",
                   side_effect=OSError("offline")):
            self.bridge.refresh_states()
        self.assertEqual(self.client.messages["kiosk/screen1/availability"], "offline")
        self.assertEqual(self.client.messages["kiosk/controller/availability"], "offline")
        self.assertEqual(self.client.messages["kiosk/all/availability"], "offline")


if __name__ == "__main__":
    unittest.main()
