"""Ephemeral relay ownership and back-pressure; no LAN or public route is enabled."""

import base64
import threading
import unittest
import uuid
from dataclasses import FrozenInstanceError, replace

from display_control.relay_broker import (
    BodyChunk, RelayAuthorization, RelayBroker, RelayFailure, RelayRequest,
)
from support import Clock, FakeLink


def response(rid, **changes):
    return {"protocol_version": 2, "type": "relay.response", "rid": rid, "status": 200,
            "headers": [["Content-Type", "text/plain"]], "body": True, **changes}


def data(rid, seq=0, content=b"hello", last=False):
    return {"protocol_version": 2, "type": "relay.data", "rid": rid, "seq": seq,
            "data": base64.b64encode(content).decode(), "last": last}


class BrokerCase(unittest.TestCase):
    def setUp(self):
        self.clock = Clock(1000)
        self.link = FakeLink()
        self.allowed = True
        self.broker = RelayBroker(clock=self.clock, is_current=lambda auth: self.allowed)
        self.addCleanup(self.broker.shutdown)

    def authorization(self, *, link=None, workspace="workspace-a", consumer="screen-a", resource="internal-a"):
        link = link or self.link
        return RelayAuthorization(link=link, link_instance=link.instance, workspace_id=workspace,
                                  consumer_id=consumer, resource_key=resource, resource_id="grafana",
                                  digest="a" * 64, generation=1)

    def open(self, *, authorization=None, **changes):
        return self.broker.open(authorization or self.authorization(), RelayRequest(**changes))

    def head(self, stream, **changes):
        self.broker.receive(self.link, response(stream.rid, **changes))
        head = stream.wait_head()
        self.assertTrue(stream.acknowledge(head))
        return head

    def assert_failure(self, stream, code):
        with self.assertRaises(RelayFailure) as raised:
            stream.wait_head()
        self.assertEqual(raised.exception.code, code)
        return raised.exception


class RelayFlowTests(BrokerCase):
    def test_window_one_has_separate_head_slot_and_credit_only_after_actual_write(self):
        stream = self.open(window=1)
        request = self.link.of_type("relay.request")[0]
        self.assertEqual((request["resource"], request["window"], request["body"]), ("grafana", 1, False))
        self.broker.receive(self.link, response(stream.rid))
        self.broker.receive(self.link, data(stream.rid))
        head = stream.wait_head()
        self.assertEqual((head.status, head.headers, head.body), (200, (("Content-Type", "text/plain"),), True))
        self.assertTrue(stream.acknowledge(head))
        chunk = stream.next_chunk()
        self.assertEqual((chunk.data, chunk.last), (b"hello", False))
        self.assertEqual(self.link.of_type("relay.credit"), [])
        self.assertTrue(stream.acknowledge(chunk))
        self.assertEqual(self.link.of_type("relay.credit"), [{"rid": stream.rid, "chunks": 1}])
        self.assertFalse(stream.acknowledge(chunk))
        self.assertFalse(stream.acknowledge(BodyChunk(seq=0, data=b"hello", last=False)))
        self.assertEqual(len(self.link.of_type("relay.credit")), 1)
        self.broker.receive(self.link, data(stream.rid, 1, b"", last=True))
        final = stream.next_chunk()
        self.assertEqual(self.broker.counts(), {"active": 1, "waiting": 0})
        self.assertTrue(stream.acknowledge(final))
        self.assertIsNone(stream.next_chunk())
        self.assertEqual(self.broker.counts(), {"active": 0, "waiting": 0})
        self.assertEqual(len(self.link.of_type("relay.credit")), 1)

    def test_head_without_body_stays_active_until_its_delivery_is_acknowledged(self):
        stream = self.open(method="HEAD")
        self.broker.receive(self.link, response(stream.rid, body=False))
        head = stream.wait_head()
        self.assertEqual(self.broker.counts()["active"], 1)
        self.assertTrue(stream.acknowledge(head))
        self.assertFalse(stream.acknowledge(head))
        self.assertIsNone(stream.next_chunk())
        self.assertEqual(self.broker.counts()["active"], 0)

    def test_last_received_does_not_free_buffers_or_counters_before_all_deliveries(self):
        stream = self.open(window=2)
        self.head(stream)
        self.broker.receive(self.link, data(stream.rid, 0))
        self.broker.receive(self.link, data(stream.rid, 1, last=True))
        first, final = stream.next_chunk(), stream.next_chunk()
        self.assertTrue(stream.acknowledge(final))
        self.assertEqual(self.broker.counts()["active"], 1)
        self.assertTrue(stream.acknowledge(first))
        self.assertEqual(self.broker.counts()["active"], 0)
        self.assertEqual(self.link.of_type("relay.credit"), [])

    def test_order_sequence_credit_and_body_violations_close_only_provider(self):
        cases = ("before-head", "duplicate-head", "sequence-gap", "duplicate-sequence", "over-credit",
                 "after-last", "bodyless-data", "head-body")
        for case in cases:
            with self.subTest(case=case):
                link = FakeLink()
                stream = self.open(authorization=self.authorization(link=link, consumer=case), window=1,
                                   method="HEAD" if case == "head-body" else "GET")
                if case != "before-head":
                    self.broker.receive(link, response(stream.rid, body=case != "bodyless-data"))
                if case == "duplicate-head":
                    bad = response(stream.rid)
                elif case in ("duplicate-sequence", "over-credit", "after-last"):
                    self.broker.receive(link, data(stream.rid, last=case == "after-last"))
                    bad = data(stream.rid, seq=0 if case == "duplicate-sequence" else 1)
                else:
                    bad = data(stream.rid, seq=1 if case == "sequence-gap" else 0)
                self.broker.receive(link, bad)
                self.assertEqual(link.closed_with, "relay_flow_violation")
                self.assert_failure(stream, "flow_violation")
        self.assertIsNone(self.link.closed_with)
        self.assertEqual(self.broker.counts()["active"], 0)

    def test_cross_link_active_rid_does_not_abort_its_legitimate_owner(self):
        first, other = self.open(), FakeLink()
        second = self.open(authorization=self.authorization(link=other, consumer="other"))
        self.broker.receive(other, response(first.rid))
        self.assertEqual(other.closed_with, "relay_flow_violation")
        self.assert_failure(second, "flow_violation")
        self.assertIsNone(self.link.closed_with)
        self.head(first, body=False)
        self.assertEqual(self.broker.counts()["active"], 0)

    def test_provider_error_and_cancel_wake_consumer_and_discard_full_queue(self):
        for kind, code in (("relay.error", "target_tls_error"), ("relay.cancel", "cancelled")):
            with self.subTest(kind=kind):
                stream = self.open(window=1)
                self.head(stream)
                self.broker.receive(self.link, data(stream.rid))
                frame = {"protocol_version": 2, "type": kind, "rid": stream.rid}
                if kind == "relay.error":
                    frame["code"] = code
                self.broker.receive(self.link, frame)
                with self.assertRaises(RelayFailure) as raised:
                    stream.next_chunk()
                self.assertEqual(raised.exception.code, code)
                self.assertEqual(self.broker.counts()["active"], 0)
                self.assertIsNone(self.link.closed_with)

    def test_request_limits_clamped_and_invalid_request_never_sent(self):
        stream = self.open(window=999, timeout_ms=100000)
        message = self.link.of_type("relay.request")[-1]
        self.assertEqual((message["window"], message["timeout_ms"]), (8, 60000))
        stream.close()
        for change in ({"method": "POST"}, {"path": "http://lan/"}, {"window": True},
                       {"headers": (("x", "unsafe\r\nvalue"),)}):
            with self.subTest(change=change), self.assertRaises((ValueError, RelayFailure)):
                self.open(**change)
        self.assertEqual(len(self.link.of_type("relay.request")), 1)

    def test_default_broker_cannot_authorize_a_resource_and_stale_instance_is_refused(self):
        broker = RelayBroker(clock=self.clock)
        self.addCleanup(broker.shutdown)
        with self.assertRaises(RelayFailure) as raised:
            broker.open(self.authorization(), RelayRequest())
        self.assertEqual(raised.exception.code, "revoked")
        with self.assertRaises(RelayFailure):
            self.open(authorization=replace(self.authorization(), link_instance=str(uuid.uuid4())))
        self.assertEqual(self.link.sent, [])

    def test_no_emit_or_authorization_callback_runs_under_broker_lock(self):
        checked = []
        def current(auth):
            self.assertFalse(broker._condition._is_owned())
            checked.append(auth)
            return True
        def emit(link, kind, **fields):
            self.assertFalse(broker._condition._is_owned())
            return link.send(kind, **fields)
        broker = RelayBroker(clock=self.clock, is_current=current, emit=emit)
        self.addCleanup(broker.shutdown)
        stream = broker.open(self.authorization(), RelayRequest())
        broker.receive(self.link, response(stream.rid))
        self.assertTrue(stream.acknowledge(stream.wait_head()))
        stream.close()
        self.assertGreaterEqual(len(checked), 2)
        self.assertEqual([kind for kind, _ in self.link.sent], ["relay.request", "relay.cancel"])

    def test_disconnect_and_shutdown_wake_a_waiting_reader(self):
        for action, code in ((self.broker.disconnect, "disconnected"), (lambda _: self.broker.shutdown(), "shutdown")):
            stream = self.open()
            started, finished, errors = threading.Event(), threading.Event(), []
            def read():
                started.set()
                try:
                    stream.wait_head()
                except RelayFailure as error:
                    errors.append(error.code)
                finally:
                    finished.set()
            reader = threading.Thread(target=read)
            reader.start()
            self.assertTrue(started.wait(1))
            action(self.link)
            self.assertTrue(finished.wait(1))
            reader.join(1)
            self.assertEqual(errors, [code])
        self.assertEqual(self.broker.counts(), {"active": 0, "waiting": 0})


class RelayAdmissionTests(BrokerCase):
    def test_each_scope_limit_queues_without_publishing_and_release_admits(self):
        cases = ((4, lambda i: self.authorization(resource=f"r-{i}")),
                 (6, lambda i: self.authorization(consumer=f"s-{i}")),
                 (8, lambda i: self.authorization(consumer=f"s-{i}", resource=f"r-{i}")))
        for limit, authorization in cases:
            with self.subTest(limit=limit):
                streams = [self.open(authorization=authorization(i)) for i in range(limit + 1)]
                self.assertEqual(self.broker.counts(), {"active": limit, "waiting": 1})
                self.assertEqual(len(self.link.of_type("relay.request")), limit)
                streams[0].close()
                self.assertEqual(self.broker.counts(), {"active": limit, "waiting": 0})
                self.assertEqual(len(self.link.of_type("relay.request")), limit + 1)
                for stream in streams:
                    stream.close()
                self.link.sent.clear()

    def test_global_limit_and_wait_queue_have_fixed_capacity(self):
        streams = []
        links = [FakeLink() for _ in range(8)]
        for i in range(64):
            auth = self.authorization(link=links[i % 8], consumer=f"s-{i}", resource=f"r-{i}")
            streams.append(self.open(authorization=auth))
        self.assertEqual(self.broker.counts(), {"active": 32, "waiting": 32})
        with self.assertRaises(RelayFailure) as raised:
            self.open(authorization=self.authorization(consumer="new-screen"))
        self.assertEqual((raised.exception.code, raised.exception.status, raised.exception.retry_after), ("busy", 503, 1))
        self.clock.now += 10
        self.broker.sweep()
        self.assertEqual(self.broker.counts(), {"active": 32, "waiting": 0})
        for stream in streams[32:]:
            error = self.assert_failure(stream, "busy")
            self.assertEqual((error.status, error.retry_after), (503, 1))
        self.assertEqual(sum(len(link.of_type("relay.request")) for link in links), 32)

    def test_waiter_is_not_admitted_at_ten_seconds_when_a_slot_frees(self):
        streams = [self.open() for _ in range(5)]
        self.clock.now += 10
        streams[0].close()
        self.assert_failure(streams[-1], "busy")
        self.assertEqual(len(self.link.of_type("relay.request")), 4)

    def test_queued_attachment_revalidated_and_different_workspaces_do_not_share_limits(self):
        streams = [self.open() for _ in range(5)]
        self.allowed = False
        streams[0].close()
        self.assert_failure(streams[-1], "revoked")
        self.assertEqual(len(self.link.of_type("relay.request")), 4)
        self.allowed = True
        other = self.open(authorization=self.authorization(workspace="workspace-b"))
        self.assertIsNotNone(other.rid)
        self.assertEqual(self.broker.counts()["active"], 4)

    def test_link_rate_slides_and_screen_rate_has_bounded_burst_and_refill(self):
        for _ in range(100):
            self.open().close()
        with self.assertRaises(RelayFailure) as raised:
            self.open()
        self.assertEqual(raised.exception.status, 429)
        self.clock.now += 1
        # 120 initial tokens + 30 refill - 100 = 50, and a fresh link window.
        for _ in range(50):
            self.open().close()
        with self.assertRaises(RelayFailure) as raised:
            self.open(authorization=self.authorization(link=FakeLink()))
        self.assertEqual(raised.exception.status, 429)
        self.clock.now += 1 / 30 + 0.00001
        self.open().close()
        self.assertEqual(self.broker.counts(), {"active": 0, "waiting": 0})

    def test_invalidate_selects_workspace_resource_consumer_and_link(self):
        streams = [self.open(authorization=self.authorization(workspace=workspace, resource=resource,
                                                              consumer=consumer))
                   for workspace, resource, consumer in (("a", "r", "s"), ("a", "r", "other"),
                                                          ("a", "other", "s"), ("b", "r", "s"))]
        self.broker.invalidate(workspace_id="a", resource_key="r", consumer_id="s", link=self.link)
        self.assert_failure(streams[0], "revoked")
        self.assertEqual(self.broker.counts()["active"], 3)
        self.assertEqual(self.link.of_type("relay.cancel"), [{"rid": streams[0].rid}])


class RelayHistoryAndDeadlineTests(BrokerCase):
    def test_uuid_aliases_match_active_request_and_cross_link_detection(self):
        stream = self.open()
        alias = "{" + uuid.UUID(stream.rid).hex.upper() + "}"
        self.broker.receive(self.link, response(alias))
        self.assertTrue(stream.acknowledge(stream.wait_head()))
        self.broker.receive(self.link, data(alias, last=True))
        self.assertTrue(stream.acknowledge(stream.next_chunk()))
        self.assertIsNone(stream.next_chunk())
        self.assertIsNone(self.link.closed_with)

    def test_two_hundred_cancellations_then_old_frames_never_become_unknown(self):
        rids = []
        for _ in range(200):
            stream = self.open(window=1)
            rids.append(stream.rid)
            stream.close()
            self.clock.now += 0.025
        self.clock.now += 6
        self.broker.sweep()
        self.assertEqual(self.broker.counts(), {"active": 0, "waiting": 0})
        self.assertEqual(self.broker._links[self.link].tombstones, {})
        # Repeated old frames, far beyond the original window, cannot penalize
        # a long-lived physical socket after its finite tombstones are gone.
        for rid in rids:
            for _ in range(2):
                self.broker.receive(self.link, data(rid))
        self.assertIsNone(self.link.closed_with)
        self.assertEqual(len(self.broker._links[self.link].unknown), 0)
        next_stream = self.open()
        self.assertNotIn(next_stream.rid, rids)
        self.broker.disconnect(self.link)
        self.open().close()
        for rid in rids:
            self.broker.receive(self.link, data(rid))
        self.assertIsNone(self.link.closed_with)

    def test_never_known_threshold_is_per_link_and_has_a_sliding_deadline(self):
        other = FakeLink()
        for _ in range(99):
            self.broker.receive(self.link, data(str(uuid.uuid4())))
        self.broker.receive(other, data(str(uuid.uuid4())))
        self.assertIsNone(self.link.closed_with)
        self.clock.now += 10
        for _ in range(99):
            self.broker.receive(self.link, data(str(uuid.uuid4())))
        self.assertIsNone(self.link.closed_with)
        self.broker.receive(self.link, data(str(uuid.uuid4())))
        self.assertEqual(self.link.closed_with, "relay_flow_violation")
        self.assertIsNone(other.closed_with)

    def test_forged_counter_or_mac_does_not_classify_as_previously_issued(self):
        stream = self.open()
        rid = uuid.UUID(stream.rid)
        stream.close()
        # Counter occupies the low32 bits; version/variant bits stay intact.
        forged = str(uuid.UUID(int=rid.int ^ 1))
        for _ in range(100):
            self.broker.receive(self.link, data(forged))
        self.assertEqual(self.link.closed_with, "relay_flow_violation")

    def test_counter_exhaustion_closes_instead_of_reusing_rid(self):
        self.open().close()
        self.broker._links[self.link].issued = (1 << 32) - 1
        with self.assertRaises(RelayFailure):
            self.open()
        self.assertEqual(self.link.closed_with, "relay_rid_exhausted")
        self.assertEqual(self.broker.counts(), {"active": 0, "waiting": 0})

    def test_first_bytes_provider_silence_and_client_progress_are_fifteen_seconds(self):
        for phase in ("head", "provider", "client", "head-write"):
            with self.subTest(phase=phase):
                stream = self.open(window=1)
                if phase in ("provider", "client"):
                    self.head(stream)
                elif phase == "head-write":
                    self.broker.receive(self.link, response(stream.rid, body=False))
                    stream.wait_head()
                if phase == "client":
                    self.broker.receive(self.link, data(stream.rid))
                    stream.next_chunk()
                self.clock.now += 14.999
                self.broker.sweep()
                self.assertEqual(self.broker.counts()["active"], 1)
                self.clock.now += .0011
                self.broker.sweep()
                self.assert_failure(stream, "target_timeout")
                self.assertEqual(self.broker.counts()["active"], 0)
        self.assertIsNone(self.link.closed_with)
        self.assertEqual(len(self.link.of_type("relay.cancel")), 4)

    def test_empty_nonterminal_chunks_do_not_prolong_client_progress(self):
        stream = self.open(window=1)
        self.head(stream)
        for seq in range(14):
            self.clock.now += 1
            self.broker.receive(self.link, data(stream.rid, seq, b""))
            self.assertTrue(stream.acknowledge(stream.next_chunk()))
        self.clock.now += 1
        self.broker.sweep()
        self.assert_failure(stream, "target_timeout")

    def test_total_deadline_is_not_extended_by_progress(self):
        stream = self.open(timeout_ms=60000, window=1)
        self.head(stream)
        for seq in range(5):
            self.clock.now += 10
            self.broker.receive(self.link, data(stream.rid, seq))
            self.assertTrue(stream.acknowledge(stream.next_chunk()))
        self.clock.now += 10
        self.broker.sweep()
        self.assert_failure(stream, "target_timeout")

    def test_requested_total_deadline_and_late_ack_do_not_resurrect_flow(self):
        stream = self.open(timeout_ms=2000)
        self.head(stream)
        self.broker.receive(self.link, data(stream.rid, last=True))
        chunk = stream.next_chunk()
        self.clock.now += 2
        self.assertFalse(stream.acknowledge(chunk))
        self.assert_failure(stream, "target_timeout")
        self.assertEqual(self.broker.counts()["active"], 0)

    def test_sixteen_mib_limit_counts_streamed_bytes_not_just_current_buffer(self):
        stream = self.open(window=1)
        self.head(stream)
        body = b"x" * 8192
        for seq in range(2048):
            self.broker.receive(self.link, data(stream.rid, seq, body))
            self.assertTrue(stream.acknowledge(stream.next_chunk()))
        self.broker.receive(self.link, data(stream.rid, 2048, b"x"))
        self.assertEqual(self.link.closed_with, "relay_flow_violation")
        self.assert_failure(stream, "flow_violation")
        self.assertEqual(self.broker.counts(), {"active": 0, "waiting": 0})


class RelayConcurrencyTests(BrokerCase):
    def test_failed_transport_releases_only_that_link(self):
        other = FakeLink()
        accepted = self.open(authorization=self.authorization(link=other, consumer="other"))
        broker = RelayBroker(clock=self.clock, is_current=lambda _: True, emit=lambda *args, **kwargs: False)
        self.addCleanup(broker.shutdown)
        rejected = broker.open(self.authorization(), RelayRequest())
        self.assert_failure(rejected, "disconnected")
        self.assertEqual(self.link.closed_with, "relay_write_failed")
        self.assertEqual(broker.counts(), {"active": 0, "waiting": 0})
        self.broker.receive(other, response(accepted.rid, body=False))
        self.assertTrue(accepted.acknowledge(accepted.wait_head()))
        self.assertIsNone(other.closed_with)

    def test_cancel_during_dispatch_orders_request_then_cancel_without_holding_lock(self):
        entered, release, completed = threading.Event(), threading.Event(), threading.Event()
        errors, streams = [], []
        def emit(link, kind, **fields):
            if link is self.link and kind == "relay.request":
                entered.set()
                if not release.wait(2):
                    raise AssertionError("test_dispatch_not_released")
            return link.send(kind, **fields)
        broker = RelayBroker(clock=self.clock, is_current=lambda _: True, emit=emit)
        self.addCleanup(broker.shutdown)
        def opening():
            try:
                streams.append(broker.open(self.authorization(), RelayRequest()))
            except Exception as error:
                errors.append(error)
            finally:
                completed.set()
        thread = threading.Thread(target=opening)
        thread.start()
        try:
            self.assertTrue(entered.wait(1))
            # A separate link, invalidation and counters all remain immediately
            # accessible even while this artificial emitter is stalled.
            other = FakeLink()
            second = broker.open(self.authorization(link=other, consumer="other"), RelayRequest())
            broker.invalidate(workspace_id="workspace-a", link=self.link)
            self.assertEqual(broker.counts()["active"], 1)
            second.close()
        finally:
            release.set()
            thread.join(2)
        self.assertTrue(completed.is_set())
        self.assertEqual(errors, [])
        self.assert_failure(streams[0], "revoked")
        self.assertEqual([kind for kind, _ in self.link.sent], ["relay.request", "relay.cancel"])

    def test_disconnect_during_revalidation_never_publishes_reserved_request(self):
        entered, release = threading.Event(), threading.Event()
        calls, streams = [], []
        def current(auth):
            calls.append(auth)
            if len(calls) == 2:
                entered.set()
                release.wait(2)
            return True
        broker = RelayBroker(clock=self.clock, is_current=current)
        self.addCleanup(broker.shutdown)
        thread = threading.Thread(target=lambda: streams.append(broker.open(self.authorization(), RelayRequest())))
        thread.start()
        try:
            self.assertTrue(entered.wait(1))
            broker.disconnect(self.link)
        finally:
            release.set()
            thread.join(2)
        self.assertFalse(thread.is_alive())
        self.assert_failure(streams[0], "disconnected")
        self.assertEqual(self.link.sent, [])

    def test_pending_effects_are_bounded_if_an_emitter_violates_nonblocking_contract(self):
        entered, release = threading.Event(), threading.Event()
        streams, errors = [], []
        def emit(link, kind, **fields):
            if kind == "relay.request" and not entered.is_set():
                entered.set()
                release.wait(3)
            return link.send(kind, **fields)
        broker = RelayBroker(clock=self.clock, is_current=lambda _: True, emit=emit)
        self.addCleanup(broker.shutdown)
        def opening():
            try:
                streams.append(broker.open(self.authorization(), RelayRequest()))
            except Exception as error:
                errors.append(error)
        thread = threading.Thread(target=opening)
        thread.start()
        try:
            self.assertTrue(entered.wait(1))
            for _ in range(100):
                if self.link.closed_with:
                    break
                broker.open(self.authorization(), RelayRequest()).close()
                self.clock.now += .011
            self.assertEqual(self.link.closed_with, "relay_write_failed")
            self.assertEqual(broker.counts(), {"active": 0, "waiting": 0})
            self.assertLessEqual(len(broker._links[self.link].effects), 128)
        finally:
            release.set()
            thread.join(2)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])
        self.assert_failure(streams[0], "disconnected")

    def test_idle_history_does_not_keep_physical_connections_alive(self):
        import gc
        import weakref
        link = FakeLink()
        reference = weakref.ref(link)
        stream = self.open(authorization=self.authorization(link=link))
        stream.close()
        del stream, link
        gc.collect()
        self.assertIsNone(reference())

    def test_untrusted_malformed_frame_closes_without_encoding_internal_error(self):
        stream = self.open()
        self.broker.receive(self.link, {**response(stream.rid), "unexpected": "x" * 3000})
        self.assertEqual(self.link.closed_with, "protocol_error")
        self.assert_failure(stream, "flow_violation")
        self.assertEqual(self.link.of_type("error"), [])
        self.assertEqual(self.link.of_type("relay.error"), [])


class RelayRegressionTests(BrokerCase):
    def test_queued_request_gets_its_full_total_budget_after_admission(self):
        streams = [self.open() for _ in range(5)]
        self.clock.now += 9
        streams[0].close()
        emitted = self.link.of_type("relay.request")[-1]
        self.assertEqual(emitted["rid"], streams[-1].rid)
        self.assertEqual(emitted["timeout_ms"], 60000)

    def test_short_transfer_timeout_does_not_expire_a_queued_request(self):
        streams = [self.open() for _ in range(4)]
        pending = self.open(timeout_ms=1)
        self.clock.now += .1
        self.broker.sweep()
        self.assertEqual(self.broker.counts(), {"active": 4, "waiting": 1})
        streams[0].close()
        self.assertEqual(self.link.of_type("relay.request")[-1]["rid"], pending.rid)
        self.assertEqual(self.link.of_type("relay.request")[-1]["timeout_ms"], 1)
        self.clock.now += .0011
        self.broker.sweep()
        self.assert_failure(pending, "target_timeout")

    def test_expired_ack_flushes_admission_effects_for_other_waiting_streams(self):
        streams = [self.open(timeout_ms=2000) for _ in range(4)]
        pending = self.open()
        self.head(streams[0])
        self.broker.receive(self.link, data(streams[0].rid, last=True))
        chunk = streams[0].next_chunk()
        self.clock.now += 2
        self.assertFalse(streams[0].acknowledge(chunk))
        self.assertEqual(len(self.link.of_type("relay.request")), 5)
        self.assertEqual(self.link.of_type("relay.request")[-1]["rid"], pending.rid)

    def test_revalidation_failure_retires_reservation_without_leaking_raw_exception(self):
        calls = []
        def current(auth):
            calls.append(auth)
            if len(calls) > 1:
                raise OSError("sensitive-database-path")
            return True
        broker = RelayBroker(clock=self.clock, is_current=current)
        self.addCleanup(broker.shutdown)
        stream = broker.open(self.authorization(), RelayRequest())
        error = self.assert_failure(stream, "busy")
        self.assertEqual(error.status, 503)
        self.assertNotIn("sensitive", str(error))
        self.assertEqual(broker.counts(), {"active": 0, "waiting": 0})
        self.assertEqual(self.link.sent, [])


class RelayFacadeObservationTests(BrokerCase):
    def observe(self, stream):
        observe = getattr(stream, "observe", None)
        self.assertTrue(callable(observe), "The HTTP transport needs a public relay observation")
        return observe()

    def reject(self, stream):
        reject = getattr(stream, "reject_provider", None)
        self.assertTrue(callable(reject), "The HTTP facade cannot reject a hostile provider")
        reject()

    def test_waiting_stream_has_no_network_deadline_until_admission(self):
        streams = [self.open(timeout_ms=60000) for _ in range(5)]
        active = self.observe(streams[0])
        waiting = self.observe(streams[-1])
        self.assertEqual((active.deadline, active.failed, active.done), (1060, False, False))
        self.assertEqual((waiting.deadline, waiting.failed, waiting.done), (None, False, False))
        self.clock.now += 5
        streams[0].close()
        admitted = self.observe(streams[-1])
        self.assertEqual((admitted.deadline, admitted.failed, admitted.done), (1065, False, False))
        self.assertIsNone(waiting.deadline)
        with self.assertRaises(FrozenInstanceError):
            admitted.deadline = 999999

    def test_observation_does_not_sweep_or_emit_when_a_deadline_passes(self):
        stream = self.open(timeout_ms=2000)
        self.clock.now += 2
        before_sweep = self.observe(stream)
        self.assertEqual((before_sweep.deadline, before_sweep.failed, before_sweep.done),
                         (1002, False, False))
        self.assertEqual(self.link.of_type("relay.cancel"), [])
        self.broker.sweep()
        after_sweep = self.observe(stream)
        self.assertEqual((after_sweep.deadline, after_sweep.failed, after_sweep.done),
                         (None, True, True))
        self.assertEqual(self.link.of_type("relay.cancel"), [{"rid": stream.rid}])

    def test_successful_completion_is_not_reported_before_last_delivery_ack(self):
        stream = self.open(window=1)
        self.head(stream)
        self.broker.receive(self.link, data(stream.rid, last=True))
        chunk = stream.next_chunk()
        pending = self.observe(stream)
        self.assertEqual((pending.deadline, pending.failed, pending.done), (1060, False, False))
        self.assertTrue(stream.acknowledge(chunk))
        finished = self.observe(stream)
        self.assertEqual((finished.deadline, finished.failed, finished.done), (None, False, True))
        self.assertEqual(self.link.of_type("relay.credit"), [])

    def test_bodyless_completion_is_visible_only_after_headers_are_acknowledged(self):
        stream = self.open(method="HEAD")
        self.broker.receive(self.link, response(stream.rid, body=False))
        head = stream.wait_head()
        self.assertFalse(self.observe(stream).done)
        self.assertTrue(stream.acknowledge(head))
        finished = self.observe(stream)
        self.assertEqual((finished.deadline, finished.failed, finished.done), (None, False, True))

    def test_revocation_remains_visible_after_the_flow_leaves_active_counters(self):
        stream = self.open()
        self.broker.invalidate(workspace_id="workspace-a", consumer_id="screen-a")
        self.assertEqual(self.broker.counts(), {"active": 0, "waiting": 0})
        revoked = self.observe(stream)
        self.assertEqual((revoked.deadline, revoked.failed, revoked.done), (None, True, True))
        stream.close()
        self.assertEqual(self.observe(stream), revoked)
        self.assert_failure(stream, "revoked")

    def test_explicit_provider_rejection_closes_only_its_link_outside_the_broker_lock(self):
        closes = []
        testcase = self

        class CheckingLink(FakeLink):
            def close(self, reason=""):
                testcase.assertFalse(testcase.broker._condition._is_owned())
                closes.append(reason)
                super().close(reason)

        self.link = CheckingLink()
        first = self.open(window=1)
        second = self.open(authorization=self.authorization(consumer="second"))
        other = FakeLink()
        unaffected = self.open(authorization=self.authorization(link=other, consumer="other"))
        self.head(first)
        self.broker.receive(self.link, data(first.rid))
        unwritten = first.next_chunk()
        self.reject(first)
        self.assertEqual(closes, ["relay_flow_violation"])
        self.assertIsNone(other.closed_with)
        self.assert_failure(first, "flow_violation")
        self.assert_failure(second, "flow_violation")
        self.assertFalse(first.acknowledge(unwritten))
        self.assertEqual(self.link.of_type("relay.credit"), [])
        self.assertEqual(self.broker.counts(), {"active": 1, "waiting": 0})
        self.reject(first)
        self.assertEqual(closes, ["relay_flow_violation"])
        self.broker.receive(other, response(unaffected.rid, body=False))
        self.assertTrue(unaffected.acknowledge(unaffected.wait_head()))
        self.assertEqual(self.broker.counts(), {"active": 0, "waiting": 0})

    def test_rejection_of_a_queued_handle_does_not_retire_the_live_provider(self):
        streams = [self.open() for _ in range(5)]
        self.reject(streams[-1])
        self.assertIsNone(self.link.closed_with)
        self.assertEqual(self.broker.counts(), {"active": 4, "waiting": 1})
        self.assertEqual(len(self.link.of_type("relay.request")), 4)

    def test_rejection_releases_scope_capacity_and_publishes_another_provider_waiter(self):
        active = [self.open(authorization=self.authorization(resource=f"r-{i}")) for i in range(4)]
        other = FakeLink()
        waiting = self.open(authorization=self.authorization(link=other, resource="other-resource"))
        self.assertEqual(other.of_type("relay.request"), [])
        self.clock.now += 4
        self.reject(active[0])
        self.assertEqual(self.link.closed_with, "relay_flow_violation")
        self.assertIsNone(other.closed_with)
        self.assertEqual(self.broker.counts(), {"active": 1, "waiting": 0})
        self.assertEqual(other.of_type("relay.request")[0]["rid"], waiting.rid)
        admitted = self.observe(waiting)
        self.assertEqual((admitted.deadline, admitted.failed, admitted.done), (1064, False, False))

    def test_rejection_of_a_successful_old_handle_cannot_abort_new_requests(self):
        old = self.open(method="HEAD")
        self.head(old, body=False)
        current = self.open()
        self.reject(old)
        self.assertIsNone(self.link.closed_with)
        self.assertEqual(self.broker.counts(), {"active": 1, "waiting": 0})
        self.head(current, body=False)
        self.assertEqual(self.broker.counts(), {"active": 0, "waiting": 0})
