"""T9 real WSS interruption/reconnect contracts; run only on GitHub ci-runner.

Observers delegate to production admission and socket handlers. The interrupted
target remains open until its real peer closes it; no fetcher, transport reply,
TLS verification, policy, quota or reconnect deadline is replaced here.
Writing these tests is not evidence that they pass.
"""

import http.client
import json
import socket
import threading
import uuid
from types import SimpleNamespace
from unittest.mock import patch

from display_control.reader_protocol import encode
from support import wait_until
from test_relay_socket import RelaySocketCase


class RelayReconnectSocketTests(RelaySocketCase):
    def observe_reconnect(self, agent):
        """Keep decoded identities only after the real methods have returned."""
        trace = SimpleNamespace(condition=threading.Condition(), hellos=[], frames=[], requests=[])

        def record(collection, value):
            with trace.condition:
                collection.append(value)
                trace.condition.notify_all()

        original_accept = self.hub.accept_v2
        original_handle = self.hub.handle_v2
        original_request = agent.client._provider._request

        def accept(link, ip, hello):
            result = original_accept(link, ip, hello)
            record(trace.hellos, (link, hello))
            return result

        def handle(link, message):
            result = original_handle(link, message)
            record(trace.frames, (link, dict(message)))
            return result

        def request(session, message):
            result = original_request(session, message)
            record(trace.requests, (session, dict(message)))
            return result

        for owner, name, observer in ((self.hub, "accept_v2", accept),
                                       (self.hub, "handle_v2", handle),
                                       (agent.client._provider, "_request", request)):
            patcher = patch.object(owner, name, observer)
            patcher.start()
            self.addCleanup(patcher.stop)
        return trace

    def interrupted_reconnect(self):
        """Cut one real provider epoch after the consumer receives a body prefix."""
        peer_closed = threading.Event()
        response_finished = threading.Event()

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
                response_finished.set()

        self.target.respond = incomplete
        self.enable_facade()
        agent = self.start_agent()
        resource = self.activate(agent)
        cookie = self.bootstrap()
        provider = agent.client._provider
        trace = self.observe_reconnect(agent)
        old_connection = agent.client._connection
        old_session = old_connection.relay_session
        old_sender = old_connection.outbox
        old_websocket = agent.client._ws
        old_link = self.current_link(agent)
        workers = tuple(provider._workers)
        tokens = agent.state.remote_tokens()
        saved = json.loads(agent.state.path.read_text(encoding="utf-8"))
        self.assertEqual(saved["agent_id"], agent.state.agent_id)
        self.assertEqual({output: saved["displays"][output]["screen_token"] for output in tokens},
                         tokens)
        screen_ids = {row["id"] for row in self.controller.rows(self.workspace)}
        assignments = self.hub.relay_service.assignments(self.workspace)
        approved = self.hub.relay_service.resources(self.workspace)[0]
        self.assertEqual(approved["id"], resource["id"])
        self.assertTrue(approved["enabled"])
        self.assertEqual(approved["approved_digest"], approved["announced_digest"])

        reply = self.request("GET", "/d/kiosk?epoch=interrupted", cookie=cookie)
        self.assertEqual(reply.status, 200)
        self.assertEqual(reply.read(6), b"prefix")
        with provider._condition:
            self.assertEqual(len(provider._jobs), 1)
            old_job = next(iter(provider._jobs))
            self.assertIs(old_job.session, old_session)
            old_request = dict(old_job.message)
            self.assertFalse(old_job.token.cancelled.is_set())
        with trace.condition:
            self.assertTrue(trace.condition.wait_for(lambda: len(trace.requests) == 1, timeout=3))
            self.assertEqual(trace.requests[0], (old_session, old_request))

        # Break the actual verified WSS transport without stopping the reconnect
        # loop, changing credentials, disabling the resource or replacing a fetch.
        old_websocket.sock.shutdown(socket.SHUT_RDWR)
        with self.assertRaises((http.client.IncompleteRead, ConnectionError)):
            reply.read()
        self.assertTrue(peer_closed.wait(3), "WSS loss did not close the private target")
        self.assertTrue(response_finished.wait(3), "Interrupted target responder did not finish")
        with self.target.condition:
            self.assertTrue(self.target.condition.wait_for(lambda: self.target.finished == 1,
                                                          timeout=3), "Target handler leaked")
        self.idle(agent)
        with provider._condition:
            self.assertFalse(old_session._active)
            self.assertNotIn(old_session, provider._sessions)
            self.assertFalse(old_session._jobs)
            self.assertTrue(old_job.cancelled)
        self.assertTrue(old_job.token.cancelled.is_set(), "Old fetch token was not cancelled")
        with old_job.token._lock:
            self.assertTrue(old_job.token._closed)
            self.assertIsNone(old_job.token._handle, "Cancelled fetch retained a socket handle")
        self.target.respond = self.target_response

        def reattached():
            link = self.current_link(agent)
            connection = agent.client._connection
            return (link is not None and link is not old_link and connection is not None
                    and connection is not old_connection and connection.relay_session is not None
                    and getattr(link, "relay_catalogue", None) is not None
                    and "counted" in link.relay_catalogue.entries)

        self.assertTrue(wait_until(reattached, timeout=8), "Agent did not automatically reconnect")
        new_link = self.current_link(agent)
        new_connection = agent.client._connection
        with trace.condition:
            self.assertTrue(trace.condition.wait_for(
                lambda: any(link is new_link for link, _ in trace.hellos), timeout=3))
            hellos = [(link, hello) for link, hello in trace.hellos if link.agent_id == agent.state.agent_id]
            self.assertEqual(len(hellos), 1, "Reconnect loop created extra provider epochs")
            self.assertIs(hellos[0][0], new_link)
            hello = hellos[0][1]
        self.assertEqual(hello.agent_id, agent.state.agent_id)
        self.assertEqual(hello.enrolment_token, "", "Reconnect used fresh enrolment")
        self.assertEqual({surface.output: surface.screen_token for surface in hello.surfaces}, tokens)
        self.assertEqual(agent.state.remote_tokens(), tokens)
        self.assertEqual({row["id"] for row in self.controller.rows(self.workspace)}, screen_ids)
        self.assertEqual(new_link.outputs[agent.output], agent.screen)
        self.assertEqual(self.hub.relay_service.assignments(self.workspace), assignments)
        resumed = self.hub.relay_service.resources(self.workspace)[0]
        for key in ("id", "owner_id", "resource_id", "definition", "announced_digest",
                    "approved_digest", "enabled", "generation", "host_label"):
            self.assertEqual(resumed[key], approved[key], key)
        self.assertIsNot(new_connection.relay_session, old_session)
        self.assertIs(agent.client._provider, provider)
        self.assertEqual(tuple(provider._workers), workers)
        self.assertTrue(all(worker.is_alive() for worker in workers), "Reconnect replaced/stopped pool")
        self.assertEqual(self.target.connections, 1, "Reconnect replayed the interrupted request")

        # Each old queue and reader must actually terminate, including the peer
        # queue. A subsequent successful request will prove reuse of the pool.
        for outbox in (old_sender, old_link._outbox):
            self.assertTrue(outbox.closed_event.wait(3), "Old socket outbox did not close")
            outbox.writer.join(2)
            outbox.interruptor.join(2)
            self.assertFalse(outbox.writer.is_alive() or outbox.interruptor.is_alive())
            self.assertEqual(outbox.queued_count, 0)
        for websocket in (old_websocket, old_link._ws):
            websocket.thread.join(2)
            self.assertFalse(websocket.thread.is_alive(), "Old WebSocket reader survived reconnect")

        return SimpleNamespace(agent=agent, provider=provider, trace=trace, cookie=cookie,
                               old_session=old_session, old_sender=old_sender,
                               old_connection=old_connection, old_request=old_request,
                               new_link=new_link, new_connection=new_connection)

    def assert_cookie_request_and_barrier(self, epoch, *, excluded_rids=()):
        """Real request, terminal pool cleanup and bidirectional control barrier."""
        reply = self.request("GET", "/d/kiosk?epoch=reconnected", cookie=epoch.cookie)
        self.assertEqual(reply.status, 200, "Existing cookie stopped authorizing the approved resource")
        self.assertEqual(reply.read(), self.payload)
        self.assertNotIn("Set-Cookie", reply.headers, "Reconnect replaced the existing cookie")
        self.idle(epoch.agent)
        self.assertEqual(self.target.connections, 2)
        self.assertEqual(self.target.request(0)[0], "GET /d/kiosk?epoch=interrupted HTTP/1.1")
        self.assertEqual(self.target.request(1)[0], "GET /d/kiosk?epoch=reconnected HTTP/1.1")
        self.assert_control_alive(epoch.agent, 2, expected_connections=2)
        with epoch.trace.condition:
            self.assertTrue(epoch.trace.condition.wait_for(
                lambda: len(epoch.trace.requests) == 2
                and any(link is epoch.new_link and frame["type"] == "heartbeat"
                        for link, frame in epoch.trace.frames), timeout=3))
            requests = list(epoch.trace.requests)
            new_frames = [frame for link, frame in epoch.trace.frames if link is epoch.new_link]
        self.assertEqual(requests[0], (epoch.old_session, epoch.old_request))
        self.assertIs(requests[1][0], epoch.new_connection.relay_session)
        new_rid = requests[1][1]["rid"]
        self.assertNotEqual(new_rid, epoch.old_request["rid"])
        self.assertEqual([message["rid"] for _, message in requests].count(epoch.old_request["rid"]), 1)
        for frame in new_frames:
            self.assertNotIn(frame.get("rid"), (epoch.old_request["rid"], *excluded_rids),
                             "A stale epoch emitted into the new WSS link")
        self.assertEqual(sum(frame["type"] == "relay.resources" for frame in new_frames), 1,
                         "A retired session reannounced its catalogue")
        self.assertTrue(any(frame["type"] == "relay.response" and frame["rid"] == new_rid
                            for frame in new_frames))
        self.assertTrue(any(frame["type"] == "relay.data" and frame["rid"] == new_rid
                            and frame["last"] for frame in new_frames))

    def test_mid_body_wss_loss_cancels_target_and_reconnects_with_existing_approval_and_cookie(self):
        epoch = self.interrupted_reconnect()
        self.assert_cookie_request_and_barrier(epoch)

    def test_retired_emitter_sender_session_and_violation_cannot_cross_reconnected_epoch(self):
        epoch = self.interrupted_reconnect()
        old_session = epoch.old_session
        stale_rid = str(uuid.uuid4())
        late_request = {**epoch.old_request, "rid": stale_rid, "path": "/d/kiosk?epoch=stale"}

        # These are the captured production callbacks and objects of the retired
        # epoch, invoked after a distinct verified WSS session is live. Inactive
        # admission returns synchronously; empty job/queue state proves there is
        # no latent worker waiting to open a target after the assertion.
        self.assertFalse(epoch.old_connection.emitter_open.is_set())
        self.assertFalse(old_session._emit("relay.error", rid=stale_rid, code="target_unreachable"))
        self.assertFalse(epoch.old_sender.send(encode("relay.error", rid=stale_rid,
                                                     code="target_unreachable")))
        self.assertFalse(epoch.provider._emit(old_session, "relay.error", rid=stale_rid,
                                              code="target_unreachable"))
        old_session.handle(late_request)
        old_session.refuse(stale_rid, "bad_request")
        old_session.announce()
        old_session._on_violation()
        with epoch.provider._condition:
            self.assertFalse(old_session._active)
            self.assertNotIn(old_session, epoch.provider._sessions)
            self.assertFalse(old_session._jobs)
            self.assertFalse(epoch.provider._jobs)
            self.assertFalse(epoch.provider._queue)
            self.assertEqual(epoch.provider._resource_counts, {})
            self.assertEqual(epoch.provider._sessions, {epoch.new_connection.relay_session})
        with epoch.trace.condition:
            self.assertEqual(len(epoch.trace.requests), 1, "Retired session reached production admission")
        self.assertEqual(self.target.connections, 1, "Retired callback reopened the target")
        self.assertFalse(epoch.new_connection.outbox.closed_event.is_set(),
                         "An old violation callback closed the new transport")
        self.assert_cookie_request_and_barrier(epoch, excluded_rids=(stale_rid,))
