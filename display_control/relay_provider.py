"""Bounded LAN execution for one agent, independent of reconnecting v2 sessions.

The control thread only validates, admits, grants credit and signals cancellation.
Eight persistent workers own every response read/close. No target data is logged.
"""

from __future__ import annotations

import base64
import json
import threading
import time
from collections import OrderedDict, deque
from dataclasses import dataclass, field

from . import reader_protocol as protocol
from .relay_config import RelayConfiguration
from .relay_fetch import (CHUNK_BYTES, MAX_RESPONSE_BYTES, SILENCE_SECONDS, TOTAL_SECONDS,
                          FetchCancellation, FetchCancelled, _request_headers, fetch)
from .relay_policy import RelayError, Resource, check_method, check_target
from .relay_protocol import (RELAY_CONTROLLER_MESSAGES, RELAY_ERROR_CODES, RelayRequestError,
                             clamp_request_limits)
from .remote import ProtocolError

MAX_JOBS = 8
MAX_RESOURCE_JOBS = 6
MAX_REQUESTS_PER_SECOND = 100
MAX_TOMBSTONES = 500
TOMBSTONE_SECONDS = 5
MAX_UNKNOWN = 100
UNKNOWN_SECONDS = 10


@dataclass(eq=False)
class _Job:
    session: ProviderSession = field(repr=False)
    rid: str
    resource: Resource = field(repr=False)
    message: dict = field(repr=False)
    deadline: float
    credits: int
    token: FetchCancellation = field(default_factory=FetchCancellation, repr=False)
    outstanding: int = 0
    sequence: int = 0
    size: int = 0
    cancelled: bool = False
    terminal: bool = False


class ProviderSession:
    """An epoch with captured callbacks; cancellation makes it permanently inert."""

    def __init__(self, provider, emit, on_violation, active):
        self._provider = provider
        self._emit = emit
        self._on_violation = on_violation
        self._active = active
        self._announced = False
        self._reported = False
        self._jobs = {}
        self._tombstones = OrderedDict()
        self._requests = deque()
        self._unknown = deque()

    def announce(self) -> None:
        self._provider._announce(self)

    def handle(self, message) -> None:
        self._provider._handle(self, message)

    def refuse(self, rid, code) -> None:
        self._provider._refuse(self, rid, code)

    def cancel_all(self) -> None:
        self._provider._cancel_session(self)


class RelayProvider:
    """One fixed pool and one admission budget across every attached session.

    ``emit(kind, **fields)`` is a trusted, strictly nonblocking encode/enqueue
    callback: no network write, wait, cleanup or join is permitted there. It runs
    under the condition so cancellation and publication have one atomic order.
    SocketOutbox performs the actual send independently. All cancellation tokens,
    response closes and violation callbacks run outside this condition.
    """

    def __init__(self, configuration: RelayConfiguration, *, fetcher=None, clock=time.monotonic):
        self.configuration = configuration
        self._fetch = fetch if fetcher is None else fetcher
        self._clock = clock
        self._condition = threading.Condition()
        self._resources = {resource.id: resource for resource in configuration.resources}
        self._sessions = set()
        self._jobs = set()
        self._resource_counts = {}
        self._queue = deque()
        self._stopped = False
        self._workers = []
        try:
            for index in range(MAX_JOBS if configuration.configured else 0):
                worker = threading.Thread(target=self._worker, name=f"relay-provider-{index}", daemon=True)
                worker.start()
                self._workers.append(worker)
        except BaseException:
            # A partially created optional pool must not leave ownerless threads.
            self.shutdown()
            raise

    def attach(self, emit, on_violation) -> ProviderSession:
        with self._condition:
            session = ProviderSession(self, emit, on_violation,
                                      self.configuration.configured and not self._stopped)
            if session._active:
                self._sessions.add(session)
            return session

    def shutdown(self, timeout=6) -> None:
        """Final owner cleanup only; never called from frame reception."""
        with self._condition:
            self._stopped = True
            sessions = tuple(self._sessions)
            for session in sessions:
                session._active = False
            self._condition.notify_all()
        for session in sessions:
            self._cancel_session(session)
        until = time.monotonic() + max(0, min(6, timeout))
        for worker in self._workers:
            if worker is not threading.current_thread():
                worker.join(max(0, until - time.monotonic()))

    def _cancel_session(self, session, *, violation=False) -> None:
        with self._condition:
            session._active = False
            self._sessions.discard(session)
            jobs = tuple(session._jobs.values())
            for job in jobs:
                job.cancelled = True
            report = violation and not session._reported
            session._reported = session._reported or violation
            self._condition.notify_all()
        for job in jobs:
            job.token.cancel()
        if report:
            try:
                session._on_violation()
            except Exception:
                pass  # No received value or callback exception enters a log.

    def _emit(self, session, kind, *, job=None, terminal=False, **fields) -> bool:
        failed = False
        with self._condition:
            if not session._active or (job is not None and (
                    job.cancelled or session._jobs.get(job.rid) is not job)):
                return False
            try:
                failed = session._emit(kind, **fields) is not True
            except Exception:
                failed = True
            if not failed and job is not None and terminal:
                job.terminal = True
        if failed:
            self._cancel_session(session, violation=True)
        return not failed

    def _announce(self, session):
        with self._condition:
            if not session._active or session._announced:
                return
            session._announced = True
        self._emit(session, "relay.resources",
                   resources=[entry.to_wire() for entry in self.configuration.announcements])

    def _prune(self, session, now):
        while session._tombstones and next(iter(session._tombstones.values())) <= now - TOMBSTONE_SECONDS:
            session._tombstones.popitem(last=False)
        while session._unknown and session._unknown[0] <= now - UNKNOWN_SECONDS:
            session._unknown.popleft()
        while session._requests and session._requests[0] <= now - 1:
            session._requests.popleft()

    def _remember(self, session, rid):
        session._tombstones[rid] = self._clock()
        session._tombstones.move_to_end(rid)
        while len(session._tombstones) > MAX_TOMBSTONES:
            session._tombstones.popitem(last=False)

    def _handle(self, session, message):
        with self._condition:
            if not session._active:
                return
        try:
            # Reapply the full frame/envelope/schema budgets even to decoded input.
            raw = json.dumps(message, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
            received = protocol.decode(raw, RELAY_CONTROLLER_MESSAGES)
        except RelayRequestError as error:
            self._refuse(session, error.rid, error.code)
            return
        except (ProtocolError, TypeError, ValueError, OverflowError, RecursionError):
            self._cancel_session(session, violation=True)
            return
        if received["type"] == "relay.request":
            self._request(session, received)
        else:
            self._control(session, received)

    def _refuse(self, session, rid, code, *, count_request=True):
        # Used by the link for a correlatable decoder refusal, not arbitrary errors.
        with self._condition:
            if not session._active:
                return
        try:
            protocol.encode("relay.error", rid=rid, code=code)
        except (ProtocolError, TypeError, ValueError):
            self._cancel_session(session, violation=True)
            return
        if count_request:
            result = self._begin_request(session, rid)
            if result in ("inert", "terminal"):
                return
            if result == "reused":
                self._cancel_session(session, violation=True)
                return
            if result == "busy":
                code = "busy"
        with self._condition:
            if not session._active:
                return
            self._prune(session, self._clock())
            active = rid in session._jobs
            if not active:
                if rid in session._tombstones:
                    return
                self._remember(session, rid)
        if active:
            self._cancel_session(session, violation=True)
        else:
            self._emit(session, "relay.error", rid=rid, code=code)

    def _begin_request(self, session, rid):
        with self._condition:
            if not session._active:
                return "inert"
            now = self._clock()
            self._prune(session, now)
            job = session._jobs.get(rid)
            if (job is not None and job.terminal) or rid in session._tombstones:
                return "terminal"
            if job is not None:
                return "reused"
            if len(session._requests) >= MAX_REQUESTS_PER_SECOND:
                return "busy"
            session._requests.append(now)
            return "ok"

    def _request(self, session, message):
        rid = message["rid"]
        result = self._begin_request(session, rid)
        if result in ("inert", "terminal"):
            return
        if result == "reused":
            self._cancel_session(session, violation=True)
            return
        if result == "busy":
            self._refuse(session, rid, "busy", count_request=False)
            return
        resource = self._resources.get(message["resource"])
        if resource is None:
            self._refuse(session, rid, "unknown_resource", count_request=False)
            return
        try:
            check_method(resource, message["method"])
            check_target(resource, message["path"])
            _request_headers(resource, message["headers"])
            window, timeout_ms = clamp_request_limits(message["window"], message["timeout_ms"])
        except RelayError as error:
            self._refuse(session, rid, error.code, count_request=False)
            return
        with self._condition:
            if not session._active:
                return
            # Keep cancelled jobs admitted until worker finally has closed everything.
            reused = rid in session._jobs or rid in session._tombstones
            busy = (len(self._jobs) >= MAX_JOBS or
                    self._resource_counts.get(resource.id, 0) >= MAX_RESOURCE_JOBS)
            if not reused and not busy:
                deadline = self._clock() + min(TOTAL_SECONDS, timeout_ms / 1000)
                job = _Job(session, rid, resource, message, deadline, window)
                session._jobs[rid] = job
                self._jobs.add(job)
                self._resource_counts[resource.id] = self._resource_counts.get(resource.id, 0) + 1
                self._queue.append(job)
                self._condition.notify()
        if reused:
            self._cancel_session(session, violation=True)
        elif busy:
            self._refuse(session, rid, "busy", count_request=False)

    def _control(self, session, message):
        token = None
        violation = False
        with self._condition:
            if not session._active:
                return
            self._prune(session, self._clock())
            job = session._jobs.get(message["rid"])
            if job is None:
                if message["rid"] in session._tombstones:
                    return
                violation = len(session._unknown) >= MAX_UNKNOWN
                if not violation:
                    session._unknown.append(self._clock())
            elif job.cancelled or job.terminal:
                return
            elif message["type"] == "relay.cancel":
                job.cancelled = True
                token = job.token
                self._condition.notify_all()
            elif message["chunks"] > job.outstanding:
                violation = True
            else:
                chunks = message["chunks"]
                job.outstanding -= chunks
                job.credits += chunks
                self._condition.notify_all()
        if token is not None:
            token.cancel()
        if violation:
            self._cancel_session(session, violation=True)

    def _check(self, job):
        if not job.session._active or job.cancelled:
            raise FetchCancelled()
        if self._clock() >= job.deadline:
            raise RelayError("target_timeout")

    def _reserve_credit(self, job):
        with self._condition:
            silence_until = self._clock() + SILENCE_SECONDS
            while True:
                self._check(job)
                if job.credits:
                    job.credits -= 1
                    return
                remaining = min(job.deadline, silence_until) - self._clock()
                if remaining <= 0:
                    raise RelayError("target_timeout")
                self._condition.wait(min(remaining, 0.25))

    def _publish_data(self, job, data, last):
        # Credit becomes outstanding in the same critical section that enqueues
        # the data. A credit arriving during LAN read can never acknowledge bytes
        # that have merely been reserved or have not yet been published.
        encoded = base64.b64encode(data).decode("ascii")
        with self._condition:
            self._check(job)
            if job.size + len(data) > MAX_RESPONSE_BYTES:
                raise RelayError("too_large")
            job.size += len(data)
            sequence = job.sequence
            job.sequence += 1
            job.outstanding += 1
            try:
                accepted = job.session._emit("relay.data", rid=job.rid, seq=sequence,
                                             data=encoded, last=last) is True
            except Exception:
                accepted = False
            if accepted and last:
                job.terminal = True
        if not accepted:
            self._cancel_session(job.session, violation=True)
            raise FetchCancelled()

    def _worker(self):
        while True:
            with self._condition:
                self._condition.wait_for(lambda: self._queue or self._stopped)
                if not self._queue:
                    return
                job = self._queue.popleft()
            self._run_job(job)

    def _run_job(self, job):
        response = None
        try:
            with self._condition:
                self._check(job)
            message = job.message
            response = self._fetch(job.resource, message["method"], message["path"],
                                   message["headers"], cancel=job.token, deadline_at=job.deadline)
            with self._condition:
                self._check(job)
            body = message["method"] != "HEAD" and response.status not in (204, 304)
            headers = [list(pair) for pair in response.headers]
            protocol.encode("relay.response", rid=job.rid, status=response.status,
                            headers=headers, body=body)
            if not self._emit(job.session, "relay.response", job=job, rid=job.rid,
                              terminal=not body, status=response.status, headers=headers, body=body):
                raise FetchCancelled()
            if not body:
                return
            chunks = iter(response.chunks())
            while True:
                # No lookahead: reading EOF consumes its own credit and emits an
                # empty terminal data frame. Never advance chunks without credit.
                self._reserve_credit(job)
                try:
                    data, last = next(chunks), False
                except StopIteration:
                    data, last = b"", True
                if not isinstance(data, bytes) or len(data) > CHUNK_BYTES:
                    raise RelayError("too_large")
                self._publish_data(job, data, last)
                if last:
                    return
        except FetchCancelled:
            pass
        except RelayError as error:
            code = error.code if error.code in RELAY_ERROR_CODES else "target_unreachable"
            self._emit(job.session, "relay.error", job=job, terminal=True, rid=job.rid, code=code)
        except Exception:
            self._emit(job.session, "relay.error", job=job, terminal=True,
                       rid=job.rid, code="target_unreachable")
        finally:
            try:
                if response is not None:
                    response.close()
            except Exception:
                pass
            finally:
                try:
                    job.token.close()
                except Exception:
                    pass
                finally:
                    self._finish(job)

    def _finish(self, job):
        with self._condition:
            job.session._jobs.pop(job.rid, None)
            self._jobs.discard(job)
            count = self._resource_counts[job.resource.id] - 1
            if count:
                self._resource_counts[job.resource.id] = count
            else:
                del self._resource_counts[job.resource.id]
            self._remember(job.session, job.rid)
            self._condition.notify_all()
