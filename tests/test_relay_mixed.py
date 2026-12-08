"""T9 mixed LAN/remote control beside an active relay; run only on ci-runner.

A LAN screen is a real agent HTTPS API, paired and commanded by the controller
with its pinned certificate. A remote screen is a real negotiating agent that
provides a resource through the real broker and HTTPS relay listener. The relay
remains assignable to remote screens only and never reaches the LAN agent.
"""

import threading
from types import SimpleNamespace

from werkzeug.serving import make_server

from display_control.agent import AgentState, NullAdapter, create_agent_app
from display_control.common import DisplayError, ensure_certificate
from test_relay_socket import RelaySocketCase

LAN_OUTPUT = "HDMI-2"


class RelayMixedSocketTests(RelaySocketCase):
    def start_lan_agent(self):
        directory = self.directory / "lan-agent"
        adapter = NullAdapter([LAN_OUTPUT])
        state = AgentState(directory, adapter)
        self.assertFalse(state.relay_configuration.configured)
        cert, key, fingerprint = ensure_certificate(directory, "agent", "127.0.0.1")
        application = create_agent_app(state)
        lan = SimpleNamespace(state=state, adapter=adapter, requests=[], lock=threading.Lock(),
                              screen=None)

        def observed(environ, start_response):
            fields = " ".join(str(value) for name, value in environ.items() if name.startswith("HTTP_"))
            with lan.lock:
                lan.requests.append((environ["REQUEST_METHOD"], environ.get("PATH_INFO", ""),
                                     environ.get("QUERY_STRING", ""), fields))
            return application(environ, start_response)

        server = make_server("127.0.0.1", 0, observed, threaded=True,
                             ssl_context=(str(cert), str(key)))
        thread = threading.Thread(target=server.serve_forever, daemon=True, name="test-lan-agent")
        thread.start()

        def stop():
            server.shutdown()
            server.server_close()
            thread.join(2)
            self.assertFalse(thread.is_alive(), "LAN agent listener leaked")

        self.addCleanup(stop)
        state.agent_url = f"https://127.0.0.1:{server.server_port}"
        state.agent_fingerprint = fingerprint
        code, _ = state.pairing_code(LAN_OUTPUT)
        row = self.controller.pair(self.workspace, state.agent_url, fingerprint, LAN_OUTPUT,
                                   code, "Salle LAN")
        self.assertEqual((row["transport"], row["state"]), ("lan", "paired"))
        lan.screen = row["id"]
        return lan

    def command_lan(self, lan, url):
        self.controller.command(self.workspace, lan.screen, "url", url)
        self.assertEqual(lan.state.public_display(LAN_OUTPUT)["url"], url)
        self.assertEqual(lan.adapter.events[-1], (LAN_OUTPUT, "navigate", url))
        self.assertEqual(self.controller.row(self.workspace, lan.screen)["url"], url)

    def test_lan_screen_keeps_direct_control_and_never_receives_the_active_relay(self):
        self.enable_facade()
        lan = self.start_lan_agent()
        remote = self.start_agent()
        self.command_lan(lan, "https://content.example.test/lan-before")
        resource = self.activate(remote)

        with self.assertRaises(DisplayError) as refused:
            self.hub.relay_service.assign(self.workspace, resource["id"], lan.screen)
        self.assertEqual(refused.exception.code, "relay_remote_required")
        with self.controller._db() as db:
            assigned = [row["screen_id"] for row in db.execute(
                "SELECT screen_id FROM relay_assignments WHERE workspace_id=?", (self.workspace,))]
        self.assertEqual(assigned, [remote.screen])

        cookie = self.bootstrap()
        reply = self.request("GET", "/d/kiosk", cookie=cookie)
        self.assertEqual(reply.status, 200)
        self.assertEqual(reply.read(), self.payload)
        self.idle(remote)
        with lan.lock:
            before = len(lan.requests)
        # The LAN agent's API is outside the declared prefix: refused before any
        # connection to the target, and never forwarded to the LAN listener.
        denied = self.request("GET", f"/v1/displays/{LAN_OUTPUT}", cookie=cookie)
        self.assertEqual(denied.status, 403)
        denied.read()
        self.assertEqual(self.target.connections, 1)
        with lan.lock:
            self.assertEqual(len(lan.requests), before)

        self.command_lan(lan, "https://content.example.test/lan-after")
        self.assert_control_alive(remote, 2)
        with lan.lock:
            requests = list(lan.requests)
        self.assertEqual({(method, path) for method, path, _, _ in requests}, {
            ("POST", "/v1/pairings"), ("GET", f"/v1/displays/{LAN_OUTPUT}"),
            ("PUT", f"/v1/displays/{LAN_OUTPUT}/url")})
        relay_values = ("relay.example.test", "__Host-relay", self.capability, cookie)
        for request in requests:
            for value in relay_values:
                self.assertNotIn(value, " ".join(request))
        for event in lan.adapter.events:
            for value in relay_values:
                self.assertNotIn(value, str(event))
        self.assertNotIn("relay.example.test", self.controller.row(self.workspace, lan.screen)["url"])
        with self.wire.condition:
            self.assertEqual({link.agent_id for _, link in self.wire.accepted}, {remote.state.agent_id})
