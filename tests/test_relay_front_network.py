"""Facade + broker + real verified HTTPS, without a public domain or LAN fetch."""

import http.client
import importlib
import ssl
import threading
import time

from display_control.common import ensure_certificate
from test_relay_broker import data, response
from test_relay_front import RelayFrontCase


class RelayFrontNetworkTests(RelayFrontCase):
    def setUp(self):
        super().setUp()
        transport = importlib.import_module("display_control.relay_http")
        cert, key, _ = ensure_certificate(self.directory, "relay-listener", "127.0.0.1")
        self.context = ssl.create_default_context(cafile=str(cert))
        self.server = transport.make_relay_server(self.app, "127.0.0.1", 0, cert, key)
        self.server_thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.server_thread.start()
        self.addCleanup(self.stop_server)
        self.stop_provider = threading.Event()
        self.provider_errors = []
        self.handled = set()
        self.payload = b"hello"
        self.reply_length = "5"
        self.hold_response = False
        self.provider_thread = threading.Thread(target=self.provider_loop, daemon=True)
        self.provider_thread.start()
        self.addCleanup(self.finish_provider)

    def stop_server(self):
        self.hub.relay.shutdown()
        self.server.shutdown()
        self.server.server_close()
        self.server_thread.join(3)
        self.assertFalse(self.server_thread.is_alive())
        self.assertFalse(self.server.watcher.is_alive())
        self.assertEqual(self.server.worker_count, 0)

    def finish_provider(self):
        self.stop_provider.set()
        self.provider_thread.join(2)
        self.assertFalse(self.provider_thread.is_alive())
        self.assertEqual(self.provider_errors, [])

    def provider_loop(self):
        try:
            while not self.stop_provider.wait(.005):
                for message in self.provider.of_type("relay.request"):
                    rid = message["rid"]
                    if rid in self.handled:
                        continue
                    self.handled.add(rid)
                    body = message["method"] != "HEAD"
                    headers = [["Content-Type", "text/plain"]]
                    if self.reply_length is not None:
                        headers.append(["Content-Length", self.reply_length])
                    self.hub.relay.receive(self.provider, response(rid, headers=headers, body=body))
                    if body:
                        self.hub.relay.receive(self.provider, data(rid, content=self.payload,
                                                                  last=not self.hold_response))
        except Exception as error:
            self.provider_errors.append(type(error).__name__)

    def connect_http(self):
        connection = http.client.HTTPSConnection("127.0.0.1", self.server.server_port,
                                                  context=self.context, timeout=3)
        self.addCleanup(connection.close)
        return connection

    def begin(self, *, method="GET", host=None, cookie=True, path="/d/kiosk"):
        connection = self.connect_http()
        headers = {"Host": host or self.origin.removeprefix("https://")}
        if cookie:
            headers["Cookie"] = "__Host-relay=" + self.cookie + "; theme=light"
        connection.request(method, path, headers=headers)
        return connection, connection.getresponse()

    def wait_empty(self):
        deadline = time.monotonic() + 2
        while self.hub.relay.counts()["active"] and time.monotonic() < deadline:
            self.stop_provider.wait(.01)
        self.assertEqual(self.hub.relay.counts()["active"], 0)

    def test_verified_https_delivers_body_then_frees_broker_reservation(self):
        _, reply = self.begin(path="/d/kiosk?tab=a%2Fb")
        self.assertEqual(reply.status, 200)
        self.assertEqual(reply.read(), b"hello")
        self.assertEqual(reply.headers["Cache-Control"], "private, no-store")
        self.assertNotIn("Content-Length", reply.headers)
        self.wait_empty()
        requests = self.provider.of_type("relay.request")
        self.assertEqual(len(requests), 1)
        self.assertEqual(requests[0]["path"], "/d/kiosk?tab=a%2Fb")
        fields = dict(requests[0]["headers"])
        self.assertEqual(fields["Cookie"], "theme=light")
        self.assertNotIn(self.cookie, repr(requests[0]))

    def test_head_acknowledges_headers_and_frees_a_bodyless_real_flow(self):
        _, reply = self.begin(method="HEAD")
        self.assertEqual(reply.status, 200)
        self.assertEqual(reply.read(), b"")
        self.wait_empty()
        self.assertEqual(self.provider.of_type("relay.request")[-1]["method"], "HEAD")

    def test_revocation_interrupts_an_incomplete_response_without_a_successful_chunk_terminator(self):
        self.payload = b"prefix"
        self.reply_length = None
        self.hold_response = True
        _, reply = self.begin()
        self.assertEqual(reply.status, 200)
        self.assertEqual(reply.read(6), b"prefix")
        self.service.disable(self.workspace, self.resource["id"])
        started = time.monotonic()
        with self.assertRaises((http.client.IncompleteRead, ConnectionError)):
            reply.read()
        self.assertLess(time.monotonic() - started, 2)
        self.wait_empty()

    def test_a_hostile_final_body_length_cuts_https_and_retires_the_provider(self):
        self.reply_length = "4"
        _, reply = self.begin()
        self.assertEqual(reply.status, 200)
        with self.assertRaises((http.client.IncompleteRead, ConnectionError)):
            reply.read()
        self.wait_empty()
        self.assertEqual(self.provider.closed_with, "relay_flow_violation")

    def test_missing_cookie_and_sibling_host_never_open_a_provider_request(self):
        for host, cookie in ((None, False), ("aaaaaaaaaaaaaaaa.relay.example.test", True)):
            with self.subTest(host=host, cookie=cookie):
                _, reply = self.begin(host=host, cookie=cookie)
                self.assertEqual(reply.status, 403)
                self.assertTrue(reply.read())
                self.assertEqual(reply.headers["Cache-Control"], "private, no-store")
        self.assertEqual(self.provider.of_type("relay.request"), [])
