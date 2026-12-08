"""T9 real relay chain; execution is reserved for the GitHub ci-runner.

The only timing change is a shorter agent heartbeat interval. TLS verification,
resource policy, socket routes, broker, provider and target fetch stay real.
Pressure, reconnection, old-controller fallback and mixed LAN/remote control
reuse this harness in their dedicated test modules. These tests do not
establish hardware readiness.
"""

import http.client
import json
import socket
import ssl
import tempfile
import threading
import time
import unittest
from collections import Counter
from http.cookies import SimpleCookie
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
from urllib.parse import urlencode, urlsplit

from werkzeug.serving import make_server

from display_control.agent import AgentState, NullAdapter
from display_control.common import ensure_certificate
from display_control.relay_front import create_relay_app
from display_control.relay_http import make_relay_server
from display_control.remote_connector import Client
from display_control.remote_link import RemoteLink
from display_control.remote_v2_link import NegotiatingRemoteLink
from display_control.socket_outbox import SocketOutbox
from support import start_controller, wait_until
from test_relay_fetch import Target

# The first failed v2 attempt doubles the production 1 s backoff: an agent that
# falls back to v1 opens its legacy socket at most two seconds later.
FALLBACK_BACKOFF_SECONDS = 2


class ObservedTarget(Target):
    """Keep the shared HTTP target, and observe termination of its real threads."""

    def __init__(self, case, respond):
        self.case = case
        self.accept_started = threading.Event()
        self.accept_thread = None
        self.condition = threading.Condition()
        self.workers = []
        self.finished = 0
        self.closed = False
        super().__init__(case, respond=respond)
        case.assertTrue(self.accept_started.wait(2), "Target listener did not start")

    def _accept(self):
        self.accept_thread = threading.current_thread()
        self.accept_started.set()
        super()._accept()

    def _handle(self, conn):
        with self.condition:
            self.workers.append(threading.current_thread())
            self.condition.notify_all()
        try:
            super()._handle(conn)
        finally:
            with self.condition:
                self.finished += 1
                self.condition.notify_all()

    def stop(self):
        if self.closed:
            return
        self.closed = True
        super().stop()
        deadline = time.monotonic() + 3
        if self.accept_thread is not None:
            self.accept_thread.join(max(0, deadline - time.monotonic()))
            self.case.assertFalse(self.accept_thread.is_alive(), "Target accept loop leaked")
        with self.condition:
            started = self.condition.wait_for(lambda: len(self.workers) == self.connections,
                                              timeout=max(0, deadline - time.monotonic()))
            workers = tuple(self.workers)
        self.case.assertTrue(started, "Target connection has no observed handler")
        for worker in workers:
            worker.join(max(0, deadline - time.monotonic()))
        self.case.assertFalse(any(worker.is_alive() for worker in workers), "Target handler leaked")
        self.case.assertEqual(self.finished, self.connections)


class WireObservations:
    """Observe successful production dispatch; never implement or fake a reply."""

    def __init__(self):
        self.condition = threading.Condition()
        self.accepted = []
        self.frames = Counter()
        self.agent_frames = Counter()
        self.transports = {}
        self.attempts = []

    def accept(self, original, protocol):
        def observed(link, ip, hello):
            result = original(link, ip, hello)
            with self.condition:
                self.accepted.append((protocol, link))
                self.condition.notify_all()
            return result
        return observed

    def handle(self, original, protocol):
        def observed(link, message):
            result = original(link, message)
            with self.condition:
                self.frames[protocol, message["type"]] += 1
                self.agent_frames[link.agent_id, message["type"]] += 1
                self.condition.notify_all()
            return result
        return observed

    def receive(self, original, protocol, agent_id=None):
        def observed(sender, message, *args, **kwargs):
            outbox = sender if isinstance(sender, SocketOutbox) else None
            ws = outbox._ws if outbox is not None else sender
            # Retain each transport before dispatch, including a failed welcome,
            # so cleanup verifies old epochs as well as the current connection.
            with self.condition:
                self.transports[id(ws)] = (agent_id, ws, outbox)
            result = original(sender, message, *args, **kwargs)
            with self.condition:
                self.frames[protocol, "received." + message["type"]] += 1
                self.agent_frames[agent_id, "received." + message["type"]] += 1
                self.condition.notify_all()
            return result
        return observed

    def heartbeats(self, protocol, count, agent_id=None):
        with self.condition:
            counter = self.frames if agent_id is None else self.agent_frames
            key = protocol if agent_id is None else agent_id
            return self.condition.wait_for(
                lambda: (counter[key, "heartbeat"] >= count
                         and counter[key, "received.heartbeat_ack"] >= count), timeout=3)


class RelaySocketCase(unittest.TestCase):
    payload = b"real relay body"

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        self.admin_server = None
        self.admin_thread = None
        self.admin_started = threading.Event()

        def observe_server(*args, **kwargs):
            self.prepare_controller(args[2])
            self.admin_server = make_server(*args, **kwargs)
            original = self.admin_server.serve_forever

            def serve_forever(*arguments, **options):
                self.admin_thread = threading.current_thread()
                self.admin_started.set()
                return original(*arguments, **options)

            self.admin_server.serve_forever = serve_forever
            return self.admin_server

        with patch("support.make_server", side_effect=observe_server):
            self.controller, _, self.admin_port = start_controller(self)
        self.addCleanup(self.stop_admin)
        self.assertTrue(self.admin_started.wait(2))
        self.hub = self.controller.remote
        self.workspace = self.controller.origin_workspace()
        self.context = ssl.create_default_context(cafile=str(self.controller.directory / "server.pem"))
        self.target = ObservedTarget(self, self.target_response)
        self.addCleanup(self.hub.relay.shutdown)
        self.wire = WireObservations()
        self.agent_thread = threading.local()
        connect = Client.connect

        def connected(*args, **kwargs):
            agent_id = getattr(self.agent_thread, "agent_id", None)
            with self.wire.condition:
                self.wire.attempts.append((agent_id, urlsplit(args[0]).path, time.monotonic()))
                self.wire.condition.notify_all()
            ws = connect(*args, **kwargs)
            with self.wire.condition:
                self.wire.transports[id(ws)] = (agent_id, ws, None)
            return ws

        initialize_outbox = SocketOutbox.__init__

        def initialized(outbox, ws, *args, **kwargs):
            initialize_outbox(outbox, ws, *args, **kwargs)
            with self.wire.condition:
                entry = self.wire.transports.get(id(ws))
                if entry is not None:
                    self.wire.transports[id(ws)] = (entry[0], ws, outbox)

        # Observe the actual connector and constructor, before decoded welcome.
        # Both wrappers delegate, preserving TLS, I/O and writer behavior.
        for patcher in (patch.object(Client, "connect", side_effect=connected),
                        patch.object(SocketOutbox, "__init__", initialized)):
            patcher.start()
            self.addCleanup(patcher.stop)
        for name, protocol, observer in (("accept", 1, self.wire.accept),
                                         ("accept_v2", 2, self.wire.accept),
                                         ("handle", 1, self.wire.handle),
                                         ("handle_v2", 2, self.wire.handle)):
            original = getattr(self.hub, name)
            patcher = patch.object(self.hub, name, observer(original, protocol))
            patcher.start()
            self.addCleanup(patcher.stop)
        for module in ("display_control.remote_link", "display_control.remote_v2_link"):
            patcher = patch(module + ".HEARTBEAT_SECONDS", .1)
            patcher.start()
            self.addCleanup(patcher.stop)
        self.facade = None
        self.listener = None
        self.listener_thread = None
        self._agent_count = 0

    def prepare_controller(self, app):
        """Variant hook, before the listener serves: by default every route is kept."""

    def stop_admin(self):
        self.admin_server.shutdown()
        self.admin_server.server_close()
        self.admin_thread.join(2)
        self.assertFalse(self.admin_thread.is_alive(), "Controller listener leaked")
        self.assertEqual(self.admin_server.socket.fileno(), -1)

    def target_response(self, conn, stopping):
        head = (b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: "
                + str(len(self.payload)).encode("ascii") + b"\r\nConnection: close\r\n\r\n")
        is_head = self.target.received[-1].startswith(b"HEAD ")
        conn.sendall(head + (b"" if is_head else self.payload))

    def enable_facade(self, *, listener=True):
        self.facade = create_relay_app(self.controller, "relay.example.test",
                                       public_url=self.controller.public_url)
        if not listener:
            return
        cert, key, _ = ensure_certificate(self.directory, "relay-listener", "127.0.0.1")
        self.relay_context = ssl.create_default_context(cafile=str(cert))
        self.listener = make_relay_server(self.facade, "127.0.0.1", 0, cert, key)
        self.listener_thread = threading.Thread(target=self.listener.serve_forever,
                                                daemon=True, name="test-relay-listener")
        self.addCleanup(self.stop_listener)
        self.listener_thread.start()

    def stop_listener(self):
        self.listener.shutdown()
        self.listener.server_close()
        if self.listener_thread.ident is not None:
            self.listener_thread.join(2)
        self.assertFalse(self.listener_thread.is_alive())
        self.assertFalse(self.listener.watcher.is_alive())
        self.assertEqual(self.listener.worker_count, 0)

    def start_agent(self, *, legacy=False, relay=True, fallback=False, enrol=True,
                    outputs=("DP-1",), name=None):
        """fallback observes the legacy session that a negotiating agent opens."""
        self._agent_count += 1
        directory = self.directory / (name or f"agent-{self._agent_count}")
        directory.mkdir()
        if relay:
            path = directory / "relay.json"
            path.write_text(json.dumps({"resources": [{"id": "counted", "label": "Cible comptée",
                            "url": f"http://127.0.0.1:{self.target.port}/d/kiosk",
                            "paths": ["/d"], "allow_loopback": True}]}), encoding="utf-8")
            path.chmod(0o600)
        adapter = NullAdapter(list(outputs))
        state = AgentState(directory, adapter)
        state.remote_url = self.controller.public_url
        self.assertIs(state.relay_configuration.configured, relay)
        link_type = RemoteLink if legacy else NegotiatingRemoteLink
        client = link_type(state, self.controller.public_url,
                           self.hub.create_enrolment_token(self.workspace), self.context)
        agent = SimpleNamespace(client=client, state=state, adapter=adapter, thread=None,
                                websocket=None, outbox=None, screen=None, screens={}, output=outputs[0])
        run_forever = client.run_forever

        def running():
            self.agent_thread.agent_id = state.agent_id
            return run_forever()

        patcher = patch.object(client, "run_forever", side_effect=running)
        patcher.start()
        self.addCleanup(patcher.stop)
        patcher = patch.object(client, "_handle", self.wire.receive(
            client._handle, 1 if legacy else 2, state.agent_id))
        patcher.start()
        self.addCleanup(patcher.stop)
        if fallback:
            patcher = patch.object(client._legacy, "_handle", self.wire.receive(
                client._legacy._handle, 1, state.agent_id))
            patcher.start()
            self.addCleanup(patcher.stop)
        self.addCleanup(self.stop_agent, agent)
        agent.thread = client.start()
        if not enrol:
            return agent
        def enrolled():
            rows = [row for row in self.controller.rows(self.workspace)
                    if row["agent_id"] == state.agent_id]
            agent.screens = {row["display_id"]: row["id"] for row in rows}
            return all(output in agent.screens for output in outputs)

        self.assertTrue(wait_until(enrolled, timeout=5 + (FALLBACK_BACKOFF_SECONDS if fallback else 0)),
                        "Agent did not enrol all its outputs")
        agent.screen = agent.screens[agent.output]
        self.assertTrue(wait_until(lambda: all(output in state.remote_tokens() for output in outputs)),
                        "Agent did not save all its tokens")
        self.assertTrue(wait_until(lambda: self.hub.online(agent.screen)), "Agent did not stay online")
        agent.websocket = (client._legacy if fallback else client)._ws
        agent.outbox = getattr(client, "_outbox", None)
        self.assertIsNotNone(agent.websocket)
        return agent

    def current_link(self, agent):
        with self.hub.lock:
            link = self.hub._links.get(agent.screen)
            return link if link is not None and not link.retired else None

    def stop_agent(self, agent):
        websocket = agent.client._ws or agent.websocket
        outbox = getattr(agent.client, "_outbox", None) or agent.outbox
        agent.client.stop()
        with self.wire.condition:
            transports = [entry for entry in self.wire.transports.values()
                          if entry[0] == agent.state.agent_id]
        if websocket is not None and all(ws is not websocket for _, ws, _ in transports):
            transports.append((agent.state.agent_id, websocket, outbox))
        # Break native I/O even if a regression made graceful stop ineffective.
        # Do this before assertions, so a failed test still owns every transport.
        for _, ws, _ in transports:
            try:
                ws.sock.shutdown(socket.SHUT_RDWR)
            except (OSError, ValueError):
                pass
        if agent.thread is not None:
            agent.thread.join(8)
        provider = getattr(agent.client, "_provider", None)
        if provider is not None:
            # Also owns cleanup if starting the agent thread itself failed.
            provider.shutdown(timeout=2)
        if agent.thread is not None:
            agent.thread.join(1)
        with self.wire.condition:
            for entry in self.wire.transports.values():
                if entry[0] == agent.state.agent_id and all(ws is not entry[1] for _, ws, _ in transports):
                    transports.append(entry)
        for _, ws, owner in transports:
            ws.sock.close()
            ws.thread.join(2)
            if owner is not None:
                owner.finish(timeout=2)
        self.assertFalse(any(ws.thread.is_alive() for _, ws, _ in transports),
                         "Agent WebSocket reader leaked")
        self.assertFalse(any(owner is not None and (owner.writer.is_alive() or owner.interruptor.is_alive())
                             for _, _, owner in transports), "Agent socket outbox leaked")
        if agent.thread is not None:
            self.assertFalse(agent.thread.is_alive(), "Production agent loop leaked")
        if provider is not None:
            with provider._condition:
                self.assertEqual(len(provider._jobs), 0)
                self.assertEqual(len(provider._queue), 0)
                self.assertEqual(provider._resource_counts, {})
            self.assertFalse(any(worker.is_alive() for worker in provider._workers),
                             "Provider worker pool leaked")
        with self.wire.condition:
            links = [link for _, link in self.wire.accepted if link.agent_id == agent.state.agent_id]
        self.assertTrue(wait_until(lambda: all(not link._outbox.writer.is_alive()
                                              and not link._outbox.interruptor.is_alive()
                                              for link in links), timeout=3),
                        "Controller socket outbox leaked")
        for link in links:
            link._ws.thread.join(2)
            self.assertFalse(link._ws.thread.is_alive(), "Controller WebSocket reader leaked")

    def activate(self, agent):
        def owned_resources():
            return [row for row in self.hub.relay_service.resources(self.workspace)
                    if row["owner_id"] in agent.screens.values()]

        self.assertTrue(wait_until(owned_resources),
                        "The production provider did not announce its catalogue")
        resource = owned_resources()[0]
        self.hub.relay_service.enable(self.workspace, resource["id"], resource["announced_digest"])
        capability = self.hub.relay_service.assign(self.workspace, resource["id"], agent.screen)
        self.origin = f'https://{resource["host_label"]}.relay.example.test'
        self.capability = capability
        bootstrap = self.origin + "/_relay/enter#" + capability
        command = self.controller.command(self.workspace, agent.screen, "url", bootstrap)
        self.assertTrue(wait_until(lambda: self.hub.applied(self.workspace, agent.screen) == command["revision"]))
        self.assertIn((agent.output, "navigate", bootstrap), agent.adapter.events)
        return resource

    def request(self, method, path, *, cookie="", body=None, headers=None):
        connection = http.client.HTTPSConnection("127.0.0.1", self.listener.server_port,
                                                  context=self.relay_context, timeout=3)
        self.addCleanup(connection.close)
        fields = {"Host": self.origin.removeprefix("https://"), **(headers or {})}
        if cookie:
            fields["Cookie"] = "__Host-relay=" + cookie + "; theme=light"
        connection.request(method, path, body=body, headers=fields)
        return connection.getresponse()

    def bootstrap(self):
        page = self.request("GET", "/_relay/enter")
        self.assertEqual(page.status, 200)
        self.assertIn(b"location.hash.slice(1)", page.read())
        session = self.request("POST", "/_relay/session",
                               body=urlencode({"capability": self.capability}),
                               headers={"Origin": self.origin,
                                        "Content-Type": "application/x-www-form-urlencoded"})
        self.assertEqual(session.status, 303)
        self.assertEqual(session.headers["Location"], "/d/kiosk")
        self.assertNotIn(self.capability, str(session.headers))
        self.assertNotIn(self.capability.encode(), session.read())
        cookies = SimpleCookie()
        cookies.load(session.headers["Set-Cookie"])
        cookie = cookies["__Host-relay"]
        self.assertTrue(cookie["secure"])
        self.assertTrue(cookie["httponly"])
        self.assertEqual(cookie["path"], "/")
        self.assertEqual(self.target.connections, 0, "Bootstrap fetched the private target")
        return cookie.value

    def idle(self, agent):
        provider = agent.client._provider
        with provider._condition:
            self.assertTrue(provider._condition.wait_for(lambda: not provider._jobs, timeout=3),
                            "Provider did not release its reservation")
            self.assertEqual(provider._resource_counts, {})
            self.assertEqual(len(provider._queue), 0)
        self.assertTrue(wait_until(lambda: self.hub.relay.counts() == {"active": 0, "waiting": 0}, timeout=3),
                        "Broker did not release its reservation")

    def attempt_paths(self, agent):
        with self.wire.condition:
            return [path for agent_id, path, _ in self.wire.attempts if agent_id == agent.state.agent_id]

    def assert_no_relay(self, agent):
        self.assertEqual(self.hub.relay_service.resources(self.workspace), [])
        self.assertEqual(self.target.connections, 0)
        self.assertEqual(self.hub.relay.counts(), {"active": 0, "waiting": 0})
        provider = getattr(agent.client, "_provider", None)
        if provider is not None:
            with provider._condition:
                self.assertEqual(len(provider._sessions), 0)
                self.assertEqual(len(provider._jobs), 0)
        with self.wire.condition:
            self.assertFalse(any("relay." in kind for _, kind in self.wire.frames))

    def assert_control_alive(self, agent, protocol, *, expected_connections=1, output=None):
        output = output or agent.output
        screen = agent.screens[output]
        with self.wire.condition:
            before = self.wire.agent_frames[agent.state.agent_id, "heartbeat"]
        url = "https://content.example.test/after-relay"
        result = self.controller.command(self.workspace, screen, "url", url)
        self.assertTrue(wait_until(lambda: self.hub.applied(self.workspace, screen) == result["revision"]))
        self.assertIn((output, "navigate", url), agent.adapter.events)
        self.assertTrue(self.wire.heartbeats(protocol, before + 2, agent_id=agent.state.agent_id),
                        "Heartbeats stopped")
        self.assertTrue(agent.thread.is_alive())
        self.assertTrue(self.hub.online(agent.screen))
        with self.wire.condition:
            connections = [link for _, link in self.wire.accepted if link.agent_id == agent.state.agent_id]
            self.assertEqual(len(connections), expected_connections,
                             "The agent reconnected instead of keeping control")


class RelayChainSocketTests(RelaySocketCase):
    def test_verified_https_bootstrap_get_and_head_cross_the_real_production_agent(self):
        self.enable_facade()
        agent = self.start_agent()
        self.activate(agent)
        cookie = self.bootstrap()
        reply = self.request("GET", "/d/kiosk?tab=a%2Fb", cookie=cookie,
                             headers={"Origin": self.origin})
        self.assertEqual(reply.status, 200)
        self.assertEqual(reply.read(), b"real relay body")
        self.assertEqual(reply.headers["Cache-Control"], "private, no-store")
        self.idle(agent)
        head = self.request("HEAD", "/d/kiosk", cookie=cookie)
        self.assertEqual(head.status, 200)
        self.assertEqual(head.read(), b"")
        self.idle(agent)
        self.assertEqual(self.target.connections, 2)
        line, fields = self.target.request(0)
        self.assertEqual(line, "GET /d/kiosk?tab=a%2Fb HTTP/1.1")
        headers = {name.lower(): value for name, value in fields}
        self.assertEqual(headers["host"], f"127.0.0.1:{self.target.port}")
        self.assertEqual(headers["cookie"], "theme=light")
        self.assertEqual(headers["origin"], f"http://127.0.0.1:{self.target.port}")
        self.assertEqual(self.target.request(1)[0], "HEAD /d/kiosk HTTP/1.1")
        for raw in self.target.received:
            self.assertNotIn(b"__Host-relay", raw)
            self.assertNotIn(cookie.encode(), raw)
            self.assertNotIn(self.capability.encode(), raw)
        self.assert_control_alive(agent, 2)

    def test_revocation_cuts_incomplete_https_cancels_target_and_keeps_control_alive(self):
        peer_closed = threading.Event()
        finished = threading.Event()

        def incomplete(conn, stopping):
            try:
                conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n"
                             b"Content-Length: 4096\r\nConnection: close\r\n\r\nprefix")
                conn.settimeout(.1)
                while not stopping.is_set():
                    try:
                        if not conn.recv(1):
                            peer_closed.set()
                            return
                    except TimeoutError:
                        continue
                    except OSError:
                        peer_closed.set()
                        return
            finally:
                finished.set()

        self.target.respond = incomplete
        self.enable_facade()
        agent = self.start_agent()
        resource = self.activate(agent)
        cookie = self.bootstrap()
        reply = self.request("GET", "/d/kiosk", cookie=cookie)
        self.assertEqual(reply.status, 200)
        self.assertEqual(reply.read(6), b"prefix")
        self.hub.relay_service.disable(self.workspace, resource["id"])
        with self.assertRaises((http.client.IncompleteRead, ConnectionError)):
            reply.read()
        self.assertTrue(peer_closed.wait(3), "Revocation did not close the target socket")
        self.assertTrue(finished.wait(3), "Target response handler did not finish")
        self.idle(agent)
        refused = self.request("GET", "/d/kiosk", cookie=cookie)
        self.assertEqual(refused.status, 403)
        self.assertTrue(refused.read())
        self.assertEqual(self.target.connections, 1)
        self.assert_control_alive(agent, 2)


class RelayVersionSocketTests(RelaySocketCase):
    """Agent and current-controller crossings; older controllers are in test_relay_compat."""

    def test_legacy_remote_link_keeps_url_and_heartbeats_with_an_active_relay_controller(self):
        self.enable_facade(listener=False)
        agent = self.start_agent(legacy=True)
        self.assertEqual(self.controller.row(self.workspace, agent.screen)["protocol_major"], 1)
        self.assert_control_alive(agent, 1)
        self.assert_no_relay(agent)

    def test_legacy_remote_link_keeps_control_with_a_controller_without_broker(self):
        self.assertFalse(self.hub.relay_enabled)
        agent = self.start_agent(legacy=True)
        self.assertEqual(self.controller.row(self.workspace, agent.screen)["protocol_major"], 1)
        self.assert_control_alive(agent, 1)
        self.assertEqual(self.attempt_paths(agent), ["/v1/agent/ws"])
        self.assert_no_relay(agent)

    def test_configured_new_agent_without_broker_keeps_control_without_announcing_or_fetching(self):
        self.assertFalse(self.hub.relay_enabled)
        agent = self.start_agent()
        self.assertIsNotNone(agent.client._provider)
        self.assert_control_alive(agent, 2)
        with self.hub.lock:
            server_link = self.hub._links[agent.screen]
            self.assertEqual(server_link.docker.controller_capabilities, ())
        self.assert_no_relay(agent)

    def test_new_agent_without_relay_configuration_ignores_an_offered_broker(self):
        self.enable_facade(listener=False)
        agent = self.start_agent(relay=False)
        self.assertIsNone(agent.client._provider)
        self.assertEqual(self.controller.row(self.workspace, agent.screen)["protocol_major"], 2)
        self.assert_control_alive(agent, 2)
        with self.hub.lock:
            server_link = self.hub._links[agent.screen]
            self.assertEqual(server_link.docker.controller_capabilities, ("relay.http.broker",))
            self.assertEqual(server_link.docker.hello.connection_capabilities, ())
        self.assertEqual(self.attempt_paths(agent), ["/v2/readers/ws"])
        self.assert_no_relay(agent)
