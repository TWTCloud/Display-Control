"""T4 broker + production outbox on verified local WSS, without a SaaS route.

The dedicated test-only route supplies an approval stub. It is never imported
by the application and does not implement T5/T6/T7 or enable their capability.
"""

import json
import queue
import ssl
import tempfile
import threading
import time
import unittest
from pathlib import Path

from flask import Flask, Response, request
from simple_websocket import Client, ConnectionClosed, Server
from simple_websocket.errors import SimpleWebsocketError
from werkzeug.serving import make_server

from display_control.common import ensure_certificate
from display_control.docker_socket import WsLink
from display_control.relay_broker import RelayAuthorization, RelayBroker, RelayFailure, RelayRequest
from display_control.remote_socket import release_socket
from display_control.socket_writes import WriteSocket
from support import wait_until
from test_relay_broker import data, response


class UpgradedResponse(Response):
    def __call__(self, *args, **kwargs):
        raise ConnectionError("websocket closed")


class RelayBrokerSocketTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        cert, key, _ = ensure_certificate(Path(directory.name), "fixture", "127.0.0.1")
        self.context = ssl.create_default_context(cafile=str(cert))
        self.broker = RelayBroker(is_current=lambda auth: auth.link.outputs == {"DP-1": "fixture-provider"})
        self.links, self.errors = queue.Queue(), []
        self.routes = {}
        self.stopping = threading.Event()
        app = Flask("relay-broker-fixture")

        @app.route("/test-only-relay", websocket=True)
        def fixture():
            request.environ["werkzeug.socket"] = WriteSocket(request.environ["werkzeug.socket"])
            ws = Server(request.environ, max_message_size=128 * 1024)
            link = WsLink(ws)
            link.outputs = {"DP-1": "fixture-provider"}
            cleanup_finished = threading.Event()
            self.routes[link] = (threading.current_thread(), cleanup_finished)
            self.links.put(link)
            try:
                while ws.connected and not self.stopping.is_set():
                    raw = ws.receive(timeout=.1)
                    if raw is not None:
                        self.broker.receive(link, json.loads(raw))
            except (ConnectionClosed, OSError):
                pass
            except Exception as error:
                self.errors.append(type(error).__name__)
            finally:
                try:
                    self.broker.disconnect(link)
                    link.finish()
                    release_socket(ws)
                finally:
                    cleanup_finished.set()
            return UpgradedResponse()

        self.server = make_server("127.0.0.1", 0, app, threaded=True, ssl_context=(str(cert), str(key)))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self.stop)

    def stop(self):
        self.stopping.set()
        self.broker.shutdown()
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(2)
        self.assertFalse(self.thread.is_alive())
        self.assertEqual(self.errors, [])

    def connect(self):
        ws = Client.connect(f"wss://127.0.0.1:{self.server.server_port}/test-only-relay",
                            ssl_context=self.context)
        self.addCleanup(self.close, ws)
        return ws, self.links.get(timeout=2)

    @staticmethod
    def close(ws):
        try:
            ws.close()
        except (SimpleWebsocketError, OSError):
            pass
        finally:
            ws.sock.close()
            ws.thread.join(2)

    def open(self, link, consumer="fixture-screen"):
        return self.broker.open(RelayAuthorization(link, link.instance, "fixture-workspace", consumer,
                                                  "fixture-resource", "grafana", "a" * 64, 1),
                                RelayRequest(window=1))

    def hear(self, ws):
        raw = ws.receive(timeout=2)
        self.assertIsNotNone(raw)
        return json.loads(raw)

    def assert_route_stopped(self, link):
        # Writer completion signals the interruptor; it does not join it. The
        # route owns finish/release, so observe that boundary before checking
        # that every worker actually terminated, within the existing 2 s bound.
        route_thread, cleanup_finished = self.routes[link]
        deadline = time.monotonic() + 2
        self.assertTrue(cleanup_finished.wait(max(0, deadline - time.monotonic())))
        route_thread.join(timeout=max(0, deadline - time.monotonic()))
        self.assertFalse(route_thread.is_alive())
        self.assertFalse(link._writer.is_alive())
        self.assertFalse(link._outbox.interruptor.is_alive())
        self.assertFalse(link._ws.thread.is_alive())

    def test_window_one_and_eof_wait_for_receipts_over_real_wss(self):
        ws, link = self.connect()
        stream = self.open(link)
        self.assertEqual(self.hear(ws)["rid"], stream.rid)
        ws.send(json.dumps(response(stream.rid)))
        ws.send(json.dumps(data(stream.rid)))
        self.assertTrue(stream.acknowledge(stream.wait_head()))
        chunk = stream.next_chunk()
        self.assertEqual(chunk.data, b"hello")
        self.assertIsNone(ws.receive(timeout=.05))
        self.assertTrue(stream.acknowledge(chunk))
        self.assertEqual(self.hear(ws), {"protocol_version": 2, "type": "relay.credit",
                                         "rid": stream.rid, "chunks": 1})
        ws.send(json.dumps(data(stream.rid, 1, b"", last=True)))
        final = stream.next_chunk()
        self.assertEqual(self.broker.counts()["active"], 1)
        self.assertTrue(stream.acknowledge(final))
        self.assertIsNone(stream.next_chunk())
        self.assertEqual(self.broker.counts()["active"], 0)

    def test_crossed_rid_closes_only_the_offender_with_1008(self):
        first_ws, first_link = self.connect()
        other_ws, other_link = self.connect()
        first, other = self.open(first_link), self.open(other_link, "other-consumer")
        self.hear(first_ws)
        self.hear(other_ws)
        other_ws.send(json.dumps(response(first.rid)))
        with self.assertRaises(ConnectionClosed) as raised:
            other_ws.receive(timeout=2)
        self.assertEqual(int(raised.exception.reason), 1008)
        self.assertEqual(raised.exception.message, "relay_flow_violation")
        with self.assertRaises(RelayFailure) as failed:
            other.wait_head()
        self.assertEqual(failed.exception.code, "flow_violation")
        first_ws.send(json.dumps(response(first.rid, body=False)))
        self.assertTrue(first.acknowledge(first.wait_head()))
        self.assertIsNone(first.next_chunk())
        self.assert_route_stopped(other_link)

    def test_cancel_with_full_queue_then_new_flow_and_disconnect_cleanup(self):
        ws, link = self.connect()
        stream = self.open(link)
        self.hear(ws)
        ws.send(json.dumps(response(stream.rid)))
        ws.send(json.dumps(data(stream.rid)))
        self.assertTrue(stream.acknowledge(stream.wait_head()))
        stream.close()
        self.assertEqual(self.hear(ws)["type"], "relay.cancel")
        ws.send(json.dumps(data(stream.rid, 1, last=True)))
        next_stream = self.open(link)
        self.assertEqual(self.hear(ws)["rid"], next_stream.rid)
        self.close(ws)
        self.assertTrue(wait_until(lambda: self.broker.counts()["active"] == 0, 2))
        self.assert_route_stopped(link)
