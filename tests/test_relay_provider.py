"""T7 provider admission and credit contracts; execution deferred to ci-runner."""

import json
import tempfile
import threading
import time
import unittest
import uuid
from pathlib import Path
from unittest.mock import patch

from display_control.relay_config import load_configuration
from display_control.relay_fetch import FetchCancelled
from display_control.relay_policy import RelayError
from display_control.relay_provider import RelayProvider


def request(rid=None, **changes):
    return {"protocol_version": 2, "type": "relay.request", "rid": rid or str(uuid.uuid4()),
            "resource": "grafana", "method": "GET", "path": "/d/kiosk?tab=a%2Fb",
            "headers": [], "body": False, "window": 1, "timeout_ms": 60000, **changes}


def credit(rid, chunks=1):
    return {"protocol_version": 2, "type": "relay.credit", "rid": rid, "chunks": chunks}


def cancel(rid):
    return {"protocol_version": 2, "type": "relay.cancel", "rid": rid}


class Emitter:
    def __init__(self):
        self.condition = threading.Condition()
        self.frames = []
        self.violation = threading.Event()
        self.accept = True

    def __call__(self, kind, **fields):
        with self.condition:
            self.frames.append({"type": kind, **fields})
            self.condition.notify_all()
            return self.accept

    def wait(self, kind, count=1, timeout=3):
        with self.condition:
            self.condition.wait_for(
                lambda: sum(frame["type"] == kind for frame in self.frames) >= count,
                timeout=timeout)
            return [frame for frame in self.frames if frame["type"] == kind]


class Response:
    def __init__(self, pieces=(b"a", b"b"), status=200):
        self.status = status
        self.headers = [("Content-Type", "text/plain")]
        self.pieces = pieces
        self.reads = 0
        self.closed = threading.Event()

    def chunks(self):
        for piece in self.pieces:
            self.reads += 1
            yield piece
        self.reads += 1  # EOF itself must not be probed without another credit.

    def close(self):
        self.closed.set()


class Fetcher:
    """Only LAN I/O is replaced. Pool, admission, credits and sessions stay real."""

    def __init__(self, response=None, hold=False, error=None):
        self.response = response or Response()
        self.hold = hold
        self.error = error
        self.condition = threading.Condition()
        self.calls = []
        self.release = threading.Event()

    def __call__(self, resource, method, target, headers, *, cancel, deadline_at):
        with self.condition:
            self.calls.append((resource, method, target, headers, cancel, deadline_at))
            self.condition.notify_all()
        if self.hold:
            self.release.wait(3)
        if self.error:
            raise self.error
        if cancel.cancelled.is_set():
            raise FetchCancelled()
        return self.response

    def wait(self, count=1):
        with self.condition:
            self.condition.wait_for(lambda: len(self.calls) >= count, timeout=3)
            return len(self.calls)


class ProviderTests(unittest.TestCase):
    def test_partial_worker_start_failure_joins_every_started_worker(self):
        configuration = self.configuration()
        started = []
        original_start = threading.Thread.start

        def start(worker):
            if len(started) == 2:
                raise RuntimeError("injected worker exhaustion")
            original_start(worker)
            started.append(worker)

        with patch.object(threading.Thread, "start", start), self.assertRaises(RuntimeError):
            RelayProvider(configuration)
        self.assertEqual(len(started), 2)
        self.assertTrue(all(not worker.is_alive() for worker in started))

    def configuration(self, entries=None):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        directory = Path(temporary.name)
        path = directory / "relay.json"
        path.write_text(json.dumps({"resources": entries if entries is not None else [
            {"id": "grafana", "url": "https://nas.lan/d/kiosk", "paths": ["/d"]},
            {"id": "other", "url": "http://other.lan/"}]}), encoding="utf-8")
        path.chmod(0o600)
        return load_configuration(directory, environ={})

    def setup_provider(self, fetcher=None, clock=None, configuration=None):
        fetcher = fetcher or Fetcher()
        provider = RelayProvider(configuration or self.configuration(), fetcher=fetcher,
                                 clock=clock or time.monotonic)
        self.addCleanup(provider.shutdown)
        self.addCleanup(fetcher.release.set)
        emitter = Emitter()
        session = provider.attach(emitter, emitter.violation.set)
        return provider, session, emitter, fetcher

    def test_announcements_are_explicit_public_snapshots_and_empty_is_sent(self):
        _, session, output, _ = self.setup_provider(configuration=self.configuration([]))
        session.announce()
        self.assertEqual(output.frames, [{"type": "relay.resources", "resources": []}])
        session.cancel_all()
        session.announce()
        self.assertEqual(len(output.frames), 1)

    def test_credit_is_reserved_before_every_read_including_empty_terminal_eof(self):
        _, session, output, fetcher = self.setup_provider()
        message = request()
        session.handle(message)
        self.assertEqual(len(output.wait("relay.data")), 1)
        self.assertEqual(fetcher.response.reads, 1)
        first = output.wait("relay.data")[0]
        self.assertEqual((first["seq"], first["data"], first["last"]), (0, "YQ==", False))
        session.handle(credit(message["rid"]))
        self.assertEqual(len(output.wait("relay.data", 2)), 2)
        self.assertEqual(fetcher.response.reads, 2)
        session.handle(credit(message["rid"]))
        frames = output.wait("relay.data", 3)
        self.assertEqual([(f["seq"], f["data"], f["last"]) for f in frames],
                         [(0, "YQ==", False), (1, "Yg==", False), (2, "", True)])
        self.assertTrue(fetcher.response.closed.wait(3))

    def test_window_and_timeout_are_clamped_without_changing_the_request_target(self):
        now = [1000.0]
        response = Response(pieces=(b"x",) * 10)
        _, session, output, fetcher = self.setup_provider(Fetcher(response), clock=lambda: now[0])
        session.handle(request(window=999, timeout_ms=999999))
        self.assertEqual(len(output.wait("relay.data", 8)), 8)
        self.assertEqual(response.reads, 8)
        resource, method, target, headers, token, deadline = fetcher.calls[0]
        self.assertEqual((resource.id, method, target, headers),
                         ("grafana", "GET", "/d/kiosk?tab=a%2Fb", []))
        self.assertEqual(deadline, 1060.0)
        session.cancel_all()
        self.assertTrue(token.cancelled.is_set())

    def test_bodyless_responses_never_read_data_or_wait_for_credit(self):
        for method, status in (("HEAD", 200), ("GET", 204), ("GET", 304)):
            with self.subTest(method=method, status=status):
                response = Response(status=status)
                _, session, output, _ = self.setup_provider(Fetcher(response))
                session.handle(request(method=method))
                heads = output.wait("relay.response")
                self.assertEqual(len(heads), 1)
                self.assertFalse(heads[0]["body"])
                self.assertTrue(response.closed.wait(3))
                self.assertEqual(response.reads, 0)
                self.assertFalse(any(f["type"] == "relay.data" for f in output.frames))

    def test_semantic_refusals_happen_before_any_fetch(self):
        _, session, output, fetcher = self.setup_provider()
        cases = [({"resource": "missing"}, "unknown_resource"),
                 ({"path": "/private"}, "target_denied"),
                 ({"path": "/d/%2e%2e/private"}, "bad_request"),
                 ({"window": -1}, "bad_request"),
                 ({"headers": [["X-Bad", "a\x00b"]]}, "bad_request"),
                 ({"headers": [["Origin", "https://evil.invalid"]]}, "bad_request")]
        for changes, code in cases:
            with self.subTest(changes=changes):
                message = request(**changes)
                session.handle(message)
                self.assertIn({"type": "relay.error", "rid": message["rid"], "code": code},
                              output.frames)
        self.assertEqual(fetcher.calls, [])
        self.assertFalse(output.violation.is_set())

    def test_disallowed_head_method_is_refused_before_fetch(self):
        configuration = self.configuration([
            {"id": "grafana", "url": "http://nas.lan/d", "methods": ["GET"]}])
        _, session, output, fetcher = self.setup_provider(configuration=configuration)
        message = request(method="HEAD")
        session.handle(message)
        self.assertEqual(output.frames[-1]["code"], "method_not_allowed")
        self.assertEqual(fetcher.calls, [])

    def test_predecoded_malformed_frames_close_only_their_session(self):
        for changes in ({"protocol_version": 1}, {"body": True}, {"host": "evil.lan"},
                        {"headers": [["X", "line\r\nCookie: secret"]]},
                        {"window": 2 ** 53}, {"rid": "not a uuid"}):
            with self.subTest(changes=changes):
                provider, session, output, fetcher = self.setup_provider()
                session.handle(request(**changes))
                self.assertTrue(output.violation.is_set())
                self.assertEqual(fetcher.calls, [])
                other = Emitter()
                provider.attach(other, other.violation.set).announce()
                self.assertEqual(other.frames[0]["type"], "relay.resources")

    def test_six_jobs_per_resource_and_eight_provider_wide_including_other_sessions(self):
        fetcher = Fetcher(hold=True)
        provider, first, output, _ = self.setup_provider(fetcher)
        for _ in range(6):
            first.handle(request())
        self.assertEqual(fetcher.wait(6), 6)
        rejected = request()
        first.handle(rejected)
        self.assertEqual(output.frames[-1],
                         {"type": "relay.error", "rid": rejected["rid"], "code": "busy"})
        other_output = Emitter()
        second = provider.attach(other_output, other_output.violation.set)
        for _ in range(2):
            second.handle(request(resource="other"))
        self.assertEqual(fetcher.wait(8), 8)
        rejected = request(resource="other")
        second.handle(rejected)
        self.assertEqual(other_output.frames[-1]["code"], "busy")

    def test_cancelled_workers_keep_their_slots_until_cleanup_across_reconnection(self):
        fetcher = Fetcher(hold=True)
        provider, first, output, _ = self.setup_provider(fetcher)
        for i in range(8):
            first.handle(request(resource="grafana" if i < 6 else "other"))
        self.assertEqual(fetcher.wait(8), 8)
        first.cancel_all()
        self.assertTrue(all(call[4].cancelled.is_set() for call in fetcher.calls))
        new_output = Emitter()
        second = provider.attach(new_output, new_output.violation.set)
        second.handle(request())
        self.assertEqual(new_output.frames[-1]["code"], "busy")
        self.assertEqual(len(fetcher.calls), 8)
        fetcher.release.set()
        self.assertEqual(output.frames, [])

    def test_active_rid_reuse_cancels_without_starting_another_fetch(self):
        fetcher = Fetcher(hold=True)
        _, session, output, _ = self.setup_provider(fetcher)
        message = request()
        session.handle(message)
        self.assertEqual(fetcher.wait(), 1)
        session.handle(message)
        self.assertTrue(output.violation.is_set())
        self.assertTrue(fetcher.calls[0][4].cancelled.is_set())
        self.assertEqual(len(fetcher.calls), 1)

    def test_credit_cannot_exceed_data_already_emitted(self):
        fetcher = Fetcher(hold=True)
        _, session, output, _ = self.setup_provider(fetcher)
        message = request()
        session.handle(message)
        self.assertEqual(fetcher.wait(), 1)
        session.handle(credit(message["rid"]))
        self.assertTrue(output.violation.is_set())
        self.assertTrue(fetcher.calls[0][4].cancelled.is_set())
        self.assertFalse(any(f["type"] == "relay.data" for f in output.frames))

    def test_credit_accounting_rejects_replenishing_twice(self):
        _, session, output, _ = self.setup_provider()
        message = request()
        session.handle(message)
        self.assertEqual(len(output.wait("relay.data")), 1)
        session.handle(credit(message["rid"], 2))
        self.assertTrue(output.violation.is_set())

    def test_request_rate_does_not_limit_valid_credits(self):
        _, session, output, _ = self.setup_provider(clock=lambda: 1000.0)
        active = request()
        session.handle(active)
        self.assertEqual(len(output.wait("relay.data")), 1)
        for _ in range(100):
            session.handle(request(resource="missing"))
        self.assertEqual(output.frames[-1]["code"], "busy")
        session.handle(credit(active["rid"]))
        self.assertEqual(len(output.wait("relay.data", 2)), 2)
        self.assertFalse(output.violation.is_set())

    def test_decoder_refusals_share_the_request_rate_budget(self):
        _, session, output, fetcher = self.setup_provider(clock=lambda: 1000.0)
        for _ in range(100):
            session.handle(request(window=-1))
        self.assertEqual(output.frames[-1]["code"], "bad_request")
        session.handle(request(window=-1))
        self.assertEqual(output.frames[-1]["code"], "busy")
        self.assertEqual(fetcher.calls, [])

    def test_terminal_rid_replay_and_late_credit_do_not_reopen_lan(self):
        response = Response(status=204)
        _, session, output, fetcher = self.setup_provider(Fetcher(response))
        message = request()
        session.handle(message)
        self.assertTrue(response.closed.wait(3))
        session.handle(message)
        session.handle(credit(message["rid"]))
        session.handle(cancel(message["rid"]))
        self.assertEqual(len(fetcher.calls), 1)
        self.assertFalse(output.violation.is_set())

    def test_unknown_credit_and_cancel_abuse_is_bounded(self):
        _, session, output, fetcher = self.setup_provider()
        for _ in range(100):
            session.handle(cancel(str(uuid.uuid4())))
        self.assertFalse(output.violation.is_set())
        session.handle(credit(str(uuid.uuid4())))
        self.assertTrue(output.violation.is_set())
        self.assertEqual(fetcher.calls, [])

    def test_waiting_for_credit_is_cancelled_without_closing_response_on_control_thread(self):
        class ThreadResponse(Response):
            def close(self):
                self.close_thread = threading.current_thread()
                super().close()

        response = ThreadResponse()
        _, session, output, fetcher = self.setup_provider(Fetcher(response))
        message = request()
        session.handle(message)
        self.assertEqual(len(output.wait("relay.data")), 1)
        before = len(output.frames)
        session.handle(cancel(message["rid"]))
        self.assertTrue(response.closed.wait(3))
        self.assertIsNot(response.close_thread, threading.current_thread())
        self.assertTrue(fetcher.calls[0][4].cancelled.is_set())
        self.assertEqual(len(output.frames), before)

    def test_timeout_while_waiting_for_credit_emits_fixed_error(self):
        now = [1000.0]
        _, session, output, _ = self.setup_provider(clock=lambda: now[0])
        message = request(timeout_ms=1000)
        session.handle(message)
        self.assertEqual(len(output.wait("relay.data")), 1)
        now[0] = 1002.0
        errors = output.wait("relay.error")
        self.assertEqual(errors, [{"type": "relay.error", "rid": message["rid"],
                                   "code": "target_timeout"}])

    def test_fetch_failure_uses_closed_codes_and_does_not_leak_exception_text(self):
        for error, code in ((RelayError("target_tls_error", "fingerprint"), "target_tls_error"),
                            (OSError("secret target address"), "target_unreachable")):
            with self.subTest(code=code):
                _, session, output, _ = self.setup_provider(Fetcher(error=error))
                message = request()
                session.handle(message)
                errors = output.wait("relay.error")
                self.assertEqual(errors, [{"type": "relay.error", "rid": message["rid"],
                                           "code": code}])
                self.assertNotIn("secret", repr(output.frames))

    def test_internal_cancel_does_not_add_a_wire_error(self):
        _, session, output, _ = self.setup_provider(Fetcher(error=FetchCancelled()))
        session.handle(request())
        self.assertEqual(output.wait("relay.error", timeout=0.1), [])

    def test_emit_failure_cancels_session_and_callbacks_are_never_rebound(self):
        provider, first, old, fetcher = self.setup_provider()
        old.accept = False
        first.handle(request())
        self.assertTrue(old.violation.wait(3))
        later = Emitter()
        second = provider.attach(later, later.violation.set)
        first.announce()
        first.refuse(str(uuid.uuid4()), "busy")
        self.assertEqual(later.frames, [])
        second.announce()
        self.assertEqual(later.frames[0]["type"], "relay.resources")
        self.assertTrue(fetcher.response.closed.wait(3))

    def test_response_size_and_chunk_size_are_checked_before_emission(self):
        response = Response(pieces=(b"x" * 8193,))
        _, session, output, _ = self.setup_provider(Fetcher(response))
        session.handle(request())
        self.assertEqual(output.wait("relay.error")[0]["code"], "too_large")
        self.assertFalse(any(f["type"] == "relay.data" for f in output.frames))


if __name__ == "__main__":
    unittest.main()
