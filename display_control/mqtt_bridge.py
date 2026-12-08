"""MQTT and Home Assistant compatibility for Display Control screens.

Only the controller connects to MQTT. Commands go through Controller.command so
the controller remains the owner of desired state and agent authentication.
The bridge is an instance setting: it only sees the origin workspace, the one with the LAN
(spec lot 5 §3.10), never the screens of another account.
"""

from __future__ import annotations

import base64
import json
import logging
import os
import queue
import threading
from pathlib import Path
from urllib.parse import quote, urlsplit

from .common import DisplayError, normalize_http_url, pinned_request

LOG = logging.getLogger(__name__)


class MqttBridge:
    def __init__(self, controller, hosts: dict[str, str], broker: str,
                 port: int = 1883, username: str = "", password: str = "",
                 discovery_prefix: str = "homeassistant", client=None):
        if not hosts or not broker:
            raise ValueError("MQTT broker and at least one display host are required")
        self.controller = controller
        self.workspace_id = controller.origin_workspace()
        self.hosts = hosts
        self.broker = broker
        self.port = port
        self.username = username
        self.password = password
        self.discovery_prefix = discovery_prefix.strip("/")
        self.client = client
        self.commands: queue.Queue[tuple[str, bytes]] = queue.Queue()
        self.stopping = threading.Event()
        self.worker = None
        self.poller = None
        self.known_path = (Path(controller.directory) / "mqtt-screens.json"
                           if hasattr(controller, "directory") else None)
        self.known_screens = set()
        if self.known_path and self.known_path.exists():
            self.known_screens = set(json.loads(self.known_path.read_text()))
        self.published_screens = set()

    @classmethod
    def from_environment(cls, controller):
        hosts = {}
        for entry in os.environ.get("DISPLAY_MQTT_HOSTS", "").split(","):
            if not entry.strip():
                continue
            name, address = entry.split("=", 1)
            name, address = name.strip(), address.strip()
            if not name or not address or "/" in name or "+" in name or "#" in name:
                raise ValueError("Invalid DISPLAY_MQTT_HOSTS entry")
            hosts[name] = address
        encoded = os.environ.get("DISPLAY_MQTT_PASSWORD_B64", "")
        password = base64.b64decode(encoded, validate=True).decode() if encoded else ""
        return cls(controller, hosts, os.environ.get("DISPLAY_MQTT_BROKER", ""),
                   int(os.environ.get("DISPLAY_MQTT_PORT", "1883")),
                   os.environ.get("DISPLAY_MQTT_USERNAME", ""), password,
                   os.environ.get("DISPLAY_MQTT_DISCOVERY_PREFIX", "homeassistant"))

    def start(self):
        if self.client is None:
            import paho.mqtt.client as mqtt

            self.client = mqtt.Client(mqtt.CallbackAPIVersion.VERSION2,
                                      client_id="display-control-mqtt")
        if self.username:
            self.client.username_pw_set(self.username, self.password)
        self.client.will_set("kiosk/display-control/availability", "offline",
                             qos=1, retain=True)
        self.client.on_connect = self.on_connect
        self.client.on_message = self.on_message
        self.client.connect_async(self.broker, self.port, keepalive=60)
        self.client.loop_start()
        self.worker = threading.Thread(target=self._command_loop, daemon=True,
                                       name="display-mqtt-commands")
        self.poller = threading.Thread(target=self._poll_loop, daemon=True,
                                       name="display-mqtt-state")
        self.worker.start()
        self.poller.start()

    def stop(self):
        self.stopping.set()
        if self.client:
            self.publish("kiosk/display-control/availability", "offline")
            self.client.disconnect()
            self.client.loop_stop()

    def publish(self, topic: str, payload: str | dict):
        if isinstance(payload, dict):
            payload = json.dumps(payload, ensure_ascii=False)
        self.client.publish(topic, payload, qos=1, retain=True)

    def on_connect(self, client, userdata, flags, reason_code, properties=None):
        if reason_code != 0:
            LOG.error("MQTT connection rejected: %s", reason_code)
            return
        client.subscribe("kiosk/cmd", qos=1)
        client.subscribe("kiosk/display/+/cmd", qos=1)
        for host in self.hosts:
            client.subscribe(f"kiosk/{host}/cmd", qos=1)
            client.subscribe(f"kiosk/{host}/url", qos=1)
        self.publish("kiosk/display-control/availability", "online")
        self.publish_discovery()
        self.published_screens.clear()
        self.commands.put(("__refresh__", b""))

    def on_message(self, client, userdata, message):
        # A retained command is historical state, not a new user request.
        if message.retain:
            return
        self.commands.put((message.topic, message.payload))

    def _command_loop(self):
        while not self.stopping.is_set():
            try:
                topic, payload = self.commands.get(timeout=1)
            except queue.Empty:
                continue
            try:
                if topic == "__refresh__":
                    self.refresh_states()
                else:
                    self.handle(topic, payload)
            except Exception:
                LOG.exception("MQTT command failed for %s", topic)
            finally:
                self.commands.task_done()

    def _poll_loop(self):
        while not self.stopping.wait(30):
            self.commands.put(("__refresh__", b""))

    def _rows_for(self, host: str) -> list[dict]:
        address = self.hosts[host]
        return [row for row in self.controller.rows(self.workspace_id)
                if row["state"] == "paired" and row["token"] and
                urlsplit(row["agent_url"]).hostname == address]

    @staticmethod
    def screen_key(row: dict) -> str:
        return row["id"].replace("-", "")

    def _save_known_screens(self):
        if self.known_path:
            temporary = self.known_path.with_suffix(".tmp")
            temporary.write_text(json.dumps(sorted(self.known_screens)))
            temporary.replace(self.known_path)

    def handle(self, topic: str, raw: bytes):
        payload = raw.decode("utf-8", errors="replace").strip()
        target_rows = None
        if topic == "kiosk/cmd":
            hosts = list(self.hosts)
            action = "power"
        else:
            parts = topic.split("/")
            if len(parts) == 4 and parts[:2] == ["kiosk", "display"] and parts[3] == "cmd":
                target_rows = [row for host in self.hosts for row in self._rows_for(host)
                               if self.screen_key(row) == parts[2]]
                hosts, action = [], "power"
            elif len(parts) == 3 and parts[0] == "kiosk" and parts[1] in self.hosts:
                hosts = [parts[1]]
                action = "url" if parts[2] == "url" else "power" if parts[2] == "cmd" else ""
            else:
                return
        if action == "url":
            value = normalize_http_url(payload)
        elif action == "power":
            if payload.lower() not in ("on", "off", "toggle"):
                return
            value = payload.lower()
        else:
            return
        rows = (target_rows if target_rows is not None else
                [row for host in hosts for row in self._rows_for(host)])
        if action == "power" and value == "toggle":
            value = "off" if any(row["power"] == "on" for row in rows) else "on"
        for row in rows:
            try:
                self.controller.command(self.workspace_id, row["id"], action, value)
            except (DisplayError, OSError) as error:
                LOG.warning("Display command failed for %s: %s", row["id"], error)
        self.refresh_states()

    def refresh_states(self):
        any_on = False
        any_online = False
        current_screens = set()
        for host in self.hosts:
            rows = self._rows_for(host)
            observed = []
            for row in rows:
                key = self.screen_key(row)
                current_screens.add(key)
                if key not in self.published_screens:
                    self.publish_screen_discovery(host, row)
                    self.published_screens.add(key)
                try:
                    token = self.controller.cipher.decrypt(row["token"]).decode()
                    path = quote(row["display_id"], safe="")
                    status, state = pinned_request(
                        f"{row['agent_url']}/v1/displays/{path}",
                        row["agent_fingerprint"], token=token, timeout=3)
                    if status != 200:
                        raise DisplayError(state.get("error", "agent_query_failed"), status)
                    observed.append(state)
                    self.publish(f"kiosk/display/{key}/availability", "online")
                    self.publish(f"kiosk/display/{key}/state", state.get("power", "off"))
                except (DisplayError, OSError, ValueError) as error:
                    LOG.warning("Display %s unavailable: %s", row["id"], error)
                    self.publish(f"kiosk/display/{key}/availability", "offline")
            online = bool(rows and len(observed) == len(rows))
            self.publish(f"kiosk/{host}/availability", "online" if online else "offline")
            if not online:
                continue
            any_online = True
            powered = any(state.get("power") == "on" for state in observed)
            any_on |= powered
            self.publish(f"kiosk/{host}/state", "on" if powered else "off")
            urls = {state.get("url", "") for state in observed}
            self.publish(f"kiosk/{host}/url/state", urls.pop() if len(urls) == 1 else "")
        if any_online:
            self.publish("kiosk/state", "on" if any_on else "off")
        self.publish("kiosk/all/availability", "online" if any_online else "offline")
        for key in self.known_screens - current_screens:
            self.publish(f"{self.discovery_prefix}/switch/display_control_{key}/config", "")
            self.publish(f"kiosk/display/{key}/availability", "offline")
        if current_screens != self.known_screens:
            self.known_screens = current_screens
            self._save_known_screens()

    def publish_screen_discovery(self, host: str, row: dict):
        key = self.screen_key(row)
        self.publish(f"{self.discovery_prefix}/switch/display_control_{key}/config", {
            "name": f"{host} {row['display_id']}",
            "unique_id": f"display_control_{key}_switch",
            "command_topic": f"kiosk/display/{key}/cmd",
            "state_topic": f"kiosk/display/{key}/state",
            "availability": [
                {"topic": "kiosk/display-control/availability"},
                {"topic": f"kiosk/display/{key}/availability"}],
            "availability_mode": "all", "payload_on": "on", "payload_off": "off",
            "state_on": "on", "state_off": "off", "qos": 1,
            "device": {"identifiers": [f"kiosk_homelab_{host}"],
                       "manufacturer": "homelab", "model": "display-control",
                       "name": f"Kiosk {host}"}})

    def publish_discovery(self):
        prefix = self.discovery_prefix
        common_availability = "kiosk/display-control/availability"
        for host in self.hosts:
            local_availability = f"kiosk/{host}/availability"
            availability = [{"topic": common_availability},
                            {"topic": local_availability}]
            device = {"identifiers": [f"kiosk_homelab_{host}"],
                      "manufacturer": "homelab", "model": "display-control",
                      "name": f"Kiosk {host}"}
            self.publish(f"{prefix}/switch/kiosk_{host}/config", {
                "name": f"Kiosk {host}", "unique_id": f"kiosk_{host}_switch",
                "command_topic": f"kiosk/{host}/cmd",
                "state_topic": f"kiosk/{host}/state",
                "availability": availability, "availability_mode": "all",
                "payload_on": "on", "payload_off": "off",
                "state_on": "on", "state_off": "off", "qos": 1,
                "device": device})
            self.publish(f"{prefix}/text/kiosk_{host}_url/config", {
                "name": f"Kiosk {host} URL", "unique_id": f"kiosk_{host}_url",
                "command_topic": f"kiosk/{host}/url",
                "state_topic": f"kiosk/{host}/url/state",
                "availability": availability, "availability_mode": "all",
                "mode": "text", "qos": 1, "device": device})
            self.publish(f"{prefix}/binary_sensor/kiosk_{host}_availability/config", {
                "name": f"Kiosk {host} agent",
                "unique_id": f"kiosk_{host}_availability",
                "state_topic": local_availability,
                "payload_on": "online", "payload_off": "offline",
                "device_class": "connectivity", "device": device})
        self.publish(f"{prefix}/switch/kiosk_all/config", {
            "name": "Kiosk all screens", "unique_id": "kiosk_all_switch",
            "command_topic": "kiosk/cmd", "state_topic": "kiosk/state",
            "availability": [{"topic": common_availability},
                             {"topic": "kiosk/all/availability"}],
            "availability_mode": "all",
            "payload_on": "on", "payload_off": "off",
            "state_on": "on", "state_off": "off", "qos": 1,
            "device": {"identifiers": ["kiosk_homelab_all"],
                       "manufacturer": "homelab", "model": "display-control",
                       "name": "Kiosk (all screens)"}})
