"""Bounded, ephemeral relay flows; no HTTP route or capability is enabled here.

The future approval service supplies and revalidates RelayAuthorization. The hub
remains the only link/tenant registry. Network writes are queued by the transport,
outside this module's state lock; neither a facade nor an agent can mint credits.
No request, header, body or resource label is logged or persisted.
"""

from __future__ import annotations

import base64
import hmac
import json
import secrets
import threading
import time
import uuid
import weakref
from collections import deque
from dataclasses import dataclass, field

from . import reader_protocol as protocol
from .relay_policy import RelayError
from .relay_protocol import clamp_request_limits
from .remote import ProtocolError

MAX_ACTIVE = 32
MAX_WAITING = 32
MAX_LINK_ACTIVE = 8
MAX_RESOURCE_ACTIVE = 6
MAX_SCREEN_ACTIVE = 4
MAX_RESPONSE_BYTES = 16 * 1024 * 1024
ADMISSION_SECONDS = 10
SILENCE_SECONDS = 15
TOTAL_SECONDS = 60
TOMBSTONE_SECONDS = 5
MAX_TOMBSTONES = 500
UNKNOWN_SECONDS = 10
MAX_UNKNOWN = 100
MAX_SCREEN_BUCKETS = 4096
MAX_PENDING_EFFECTS = 128
_COUNTER_MAX = (1 << 32) - 1
_MAC_MASK = (1 << 90) - 1
_REPLIES = frozenset({"relay.response", "relay.data", "relay.error", "relay.cancel"})


class RelayFailure(RelayError):
    """Closed, safe failures for the future HTTP facade, including after headers."""

    def __init__(self, code: str, status: int = 502, retry_after: int | None = None):
        super().__init__(code)
        self.status = status
        self.retry_after = retry_after


@dataclass(frozen=True)
class RelayAuthorization:
    link: object = field(repr=False)
    link_instance: str
    workspace_id: str
    consumer_id: str
    resource_key: str
    resource_id: str
    digest: str = field(repr=False)
    generation: int
    assignment_nonce: bytes = field(default=b"", repr=False)


@dataclass(frozen=True)
class RelayRequest:
    method: str = "GET"
    path: str = field(default="/", repr=False)
    headers: tuple[tuple[str, str], ...] = field(default=(), repr=False)
    window: int = 8
    timeout_ms: int = 60000


@dataclass(frozen=True, eq=False)
class ResponseHead:
    status: int
    headers: tuple[tuple[str, str], ...] = field(repr=False)
    body: bool


@dataclass(frozen=True, eq=False)
class BodyChunk:
    seq: int
    data: bytes = field(repr=False)
    last: bool


@dataclass(frozen=True)
class RelayObservation:
    """Network watchdog state without exposing buffers or admission internals."""

    deadline: float | None
    failed: bool
    done: bool


@dataclass
class _LinkState:
    # Values in the weak-key map must not retain their link when idle.
    key: bytes = field(default_factory=lambda: secrets.token_bytes(32), repr=False)
    issued: int = 0
    failed: bool = False
    close_pending: str | None = None
    tombstones: dict = field(default_factory=dict)
    unknown: deque = field(default_factory=deque)
    requests: deque = field(default_factory=deque)
    effects: deque = field(default_factory=deque)
    dispatch: object = field(default_factory=threading.Lock)

    def mint(self) -> str:
        if self.issued == _COUNTER_MAX:
            raise OverflowError("relay_rid_exhausted")
        self.issued += 1
        mac = int.from_bytes(hmac.digest(self.key, self.issued.to_bytes(4, "big"), "sha256"), "big") & _MAC_MASK
        payload = (mac << 32) | self.issued
        value = ((payload >> 74) << 80) | (4 << 76) | (((payload >> 62) & 4095) << 64)
        value |= (2 << 62) | (payload & ((1 << 62) - 1))
        return str(uuid.UUID(int=value))

    def knew(self, rid: str) -> bool:
        value = uuid.UUID(rid)
        if value.version != 4 or value.variant != uuid.RFC_4122:
            return False
        payload = ((value.int >> 80) << 74) | (((value.int >> 64) & 4095) << 62)
        payload |= value.int & ((1 << 62) - 1)
        counter = payload & _COUNTER_MAX
        if not 0 < counter <= self.issued:
            return False
        expected = int.from_bytes(hmac.digest(self.key, counter.to_bytes(4, "big"), "sha256"), "big") & _MAC_MASK
        return hmac.compare_digest((payload >> 32).to_bytes(12, "big"), expected.to_bytes(12, "big"))


@dataclass(eq=False)
class _Flow:
    authorization: RelayAuthorization
    request: RelayRequest
    rid: str
    created: float
    deadline: float
    window: int
    timeout_ms: int
    active: bool = False
    admitted: float = 0
    published: bool = False
    head: ResponseHead | None = None
    head_claimed: bool = False
    head_acked: bool = False
    chunks: deque = field(default_factory=deque)
    in_flight: dict = field(default_factory=dict)
    sequence: int = 0
    credits: int = 0
    size: int = 0
    last: bool = False
    provider_progress: float = 0
    client_progress: float = 0
    done: bool = False
    error: RelayFailure | None = None


class RelayStream:
    """One facade's handle. A receipt is acknowledged only after its HTTP write.

    Both head and chunks have identity-based receipts. In particular a bodyless
    response still occupies admission until the facade acknowledges its headers.
    ``close`` must be called in the facade's finally block on client disconnect.
    """

    def __init__(self, broker, flow):
        self._broker, self._flow = broker, flow

    @property
    def rid(self) -> str:
        return self._flow.rid

    def wait_head(self) -> ResponseHead:
        return self._broker._read(self._flow, head=True)

    def next_chunk(self) -> BodyChunk | None:
        return self._broker._read(self._flow, head=False)

    def acknowledge(self, receipt: ResponseHead | BodyChunk) -> bool:
        return self._broker._acknowledge(self._flow, receipt)

    def observe(self) -> RelayObservation:
        return self._broker._observe(self._flow)

    def reject_provider(self) -> None:
        """Reject a response violating the facade's HTTP policy, before its last ACK."""
        self._broker._reject_provider(self._flow)

    def close(self) -> None:
        self._broker._cancel(self._flow)


class RelayBroker:
    def __init__(self, *, clock=time.monotonic, is_current=None, emit=None):
        self.clock = clock
        self.is_current = is_current or (lambda authorization: False)
        # This callback only queues a bounded transport write. False is refusal;
        # legacy test links returning None remain usable without changing v1.
        self.emit = emit or (lambda link, kind, **fields: link.send(kind, **fields))
        self._condition = threading.Condition(threading.RLock())
        self._links = weakref.WeakKeyDictionary()
        self._flows: dict[str, _Flow] = {}
        self._waiting: deque[_Flow] = deque()
        self._screens: dict[tuple, tuple[float, float]] = {}
        self._stopped = False

    def _state(self, link) -> _LinkState:
        state = self._links.get(link)
        if state is None:
            state = self._links[link] = _LinkState()
        return state

    def _authorized(self, authorization) -> bool:
        # Never call an auth/registry callback with the broker lock held: the
        # hub retires links in the opposite direction while holding hub.lock.
        try:
            return (authorization.link_instance == authorization.link.instance
                    and self.is_current(authorization) is True)
        except Exception:
            raise RelayFailure("busy", 503, 1) from None

    def open(self, authorization: RelayAuthorization, request: RelayRequest) -> RelayStream:
        try:
            return self._open(authorization, request)
        finally:
            self._flush()

    def _open(self, authorization, request):
        if not self._authorized(authorization):
            raise RelayFailure("revoked", 403)
        try:
            window, timeout = clamp_request_limits(request.window, request.timeout_ms)
            fields = {"resource": authorization.resource_id, "method": request.method, "path": request.path,
                      "headers": [list(pair) for pair in request.headers], "body": False,
                      "window": window, "timeout_ms": timeout}
            # Internal callers must obey the same structural bounds as the wire.
            protocol.encode("relay.request", rid=str(uuid.uuid4()), **fields)
        except (ProtocolError, RelayError, TypeError, ValueError):
            raise RelayFailure("bad_request", 400) from None
        request = RelayRequest(request.method, request.path, tuple(tuple(pair) for pair in request.headers),
                               window, timeout)
        exhausted = False
        with self._condition:
            now = self.clock()
            self._sweep_locked(now)
            state = self._state(authorization.link)
            if self._stopped:
                raise RelayFailure("shutdown", 503)
            if state.failed:
                raise RelayFailure("disconnected")
            if not self._rate(authorization, state, now):
                raise RelayFailure("busy", 429, 1)
            fits = self._fits(authorization)
            if not fits and len(self._waiting) >= MAX_WAITING:
                raise RelayFailure("busy", 503, 1)
            try:
                rid = state.mint()
            except OverflowError:
                self._fail_link_locked(authorization.link, "disconnected")
                self._admit_waiters(now)
                exhausted = True
            if not exhausted:
                flow = _Flow(authorization, request, rid, now, now + ADMISSION_SECONDS, window, timeout)
                self._flows[rid] = flow
                if fits:
                    self._admit(flow, now)
                else:
                    self._waiting.append(flow)
        if exhausted:
            authorization.link.close("relay_rid_exhausted")
            raise RelayFailure("disconnected")
        return RelayStream(self, flow)

    def _rate(self, authorization, state, now):
        while state.requests and state.requests[0] <= now - 1:
            state.requests.popleft()
        # A fully refilled bucket carries no history; do not evict live ones.
        self._screens = {key: value for key, value in self._screens.items() if now - value[1] < 4}
        key = authorization.workspace_id, authorization.consumer_id
        if key not in self._screens and len(self._screens) >= MAX_SCREEN_BUCKETS:
            return False
        tokens, seen = self._screens.get(key, (120, now))
        tokens = min(120, tokens + max(0, now - seen) * 30)
        self._screens[key] = tokens, now
        if len(state.requests) >= 100 or tokens < 1:
            return False
        self._screens[key] = tokens - 1, now
        state.requests.append(now)
        return True

    def _fits(self, authorization):
        active = [flow.authorization for flow in self._flows.values() if flow.active]
        return (len(active) < MAX_ACTIVE
                and sum(item.link is authorization.link for item in active) < MAX_LINK_ACTIVE
                and sum((item.workspace_id, item.resource_key) == (
                    authorization.workspace_id, authorization.resource_key)
                    for item in active) < MAX_RESOURCE_ACTIVE
                and sum((item.workspace_id, item.consumer_id) == (
                    authorization.workspace_id, authorization.consumer_id) for item in active) < MAX_SCREEN_ACTIVE)

    def _admit(self, flow, now):
        flow.active, flow.admitted = True, now
        flow.deadline = now + flow.timeout_ms / 1000
        flow.credits = flow.window
        flow.provider_progress = now
        auth, request = flow.authorization, flow.request
        self._effect(flow, "relay.request", resource=auth.resource_id, method=request.method, path=request.path,
                     headers=[list(pair) for pair in request.headers], body=False,
                     window=flow.window, timeout_ms=flow.timeout_ms)

    def _effect(self, flow, kind, **fields):
        state = self._state(flow.authorization.link)
        if state.failed:
            return
        if len(state.effects) >= MAX_PENDING_EFFECTS:
            self._fail_link_locked(flow.authorization.link, "disconnected")
            state.close_pending = "relay_write_failed"
            return
        state.effects.append((flow, kind, {"rid": flow.rid, **fields}))

    def _flush(self):
        with self._condition:
            links = list(self._links.items())
        for link, state in links:
            with self._condition:
                close_pending, state.close_pending = state.close_pending, None
                acquired = state.dispatch.acquire(blocking=False)
            if close_pending:
                link.close(close_pending)
            if not acquired:
                continue
            try:
                while True:
                    with self._condition:
                        if not state.effects or state.failed:
                            # Release atomically with the emptiness check, so an
                            # appender can never lose the only dispatch wakeup.
                            state.dispatch.release()
                            acquired = False
                            break
                        flow, kind, fields = state.effects.popleft()
                        if ((kind != "relay.cancel" and flow.done)
                                or (kind == "relay.cancel" and not flow.published)):
                            continue
                    if kind == "relay.request":
                        try:
                            authorized = self._authorized(flow.authorization)
                            failure = RelayFailure("revoked", 403)
                        except RelayFailure as error:
                            authorized, failure = False, error
                        if not authorized:
                            with self._condition:
                                self._finish(flow, failure, cancel=False)
                                self._admit_waiters(self.clock())
                            continue
                    with self._condition:
                        if kind != "relay.cancel" and flow.done:
                            continue
                        if kind == "relay.request":
                            flow.published = True
                        elif kind == "relay.credit":
                            if flow.credits == 0:
                                flow.provider_progress = self.clock()
                            flow.credits += fields["chunks"]
                    try:
                        sent = self.emit(link, kind, **fields)
                    except Exception:
                        sent = False
                    if sent is False:
                        with self._condition:
                            self._fail_link_locked(link, "disconnected")
                            self._admit_waiters(self.clock())
                        link.close("relay_write_failed")
                        break
            finally:
                if acquired:
                    with self._condition:
                        state.dispatch.release()

    def receive(self, link, frame: dict) -> None:
        try:
            self._receive_frame(link, frame)
        finally:
            self._flush()

    def _receive_frame(self, link, frame):
        try:
            message = protocol.decode(json.dumps(frame, ensure_ascii=False, separators=(",", ":")), _REPLIES)
        except (ProtocolError, TypeError, ValueError, RecursionError, UnicodeError):
            with self._condition:
                self._fail_link_locked(link, "flow_violation")
                self._admit_waiters(self.clock())
            link.close("protocol_error")
            return
        rid = str(uuid.UUID(message["rid"]))
        violation = False
        with self._condition:
            now = self.clock()
            self._sweep_locked(now)
            state = self._state(link)
            if state.failed:
                return
            flow = self._flows.get(rid)
            if flow is None:
                tombstone = state.tombstones.get(rid)
                if tombstone is not None and tombstone[1]:
                    state.tombstones[rid] = tombstone[0], tombstone[1] - 1
                elif not state.knew(rid):
                    while state.unknown and state.unknown[0] <= now - UNKNOWN_SECONDS:
                        state.unknown.popleft()
                    state.unknown.append(now)
                    violation = len(state.unknown) >= MAX_UNKNOWN
            elif flow.authorization.link is not link or not flow.active or not flow.published:
                violation = True
            else:
                violation = not self._receive(flow, message, now)
            if violation:
                self._fail_link_locked(link, "flow_violation")
            self._admit_waiters(now)
        if violation:
            link.close("relay_flow_violation")

    def _receive(self, flow, message, now):
        kind = message["type"]
        if kind in ("relay.error", "relay.cancel"):
            self._finish(flow, RelayFailure(message.get("code", "cancelled")), cancel=False)
        elif kind == "relay.response":
            if flow.head is not None or (flow.request.method == "HEAD" and message["body"]):
                return False
            flow.head = ResponseHead(message["status"], tuple(tuple(pair) for pair in message["headers"]),
                                     message["body"])
            flow.last = not flow.head.body
            flow.provider_progress = flow.client_progress = now
            self._condition.notify_all()
        else:
            if flow.head is None or flow.last or message["seq"] != flow.sequence or flow.credits <= 0:
                return False
            body = base64.b64decode(message["data"], validate=True)
            if flow.size + len(body) > MAX_RESPONSE_BYTES:
                return False
            flow.size += len(body)
            flow.sequence += 1
            flow.credits -= 1
            flow.last = message["last"]
            flow.chunks.append(BodyChunk(message["seq"], body, flow.last))
            if body:
                flow.provider_progress = now
            self._condition.notify_all()
        return True

    def _read(self, flow, *, head):
        while True:
            self.sweep()
            with self._condition:
                if flow.error is not None:
                    raise flow.error
                if head and flow.head is not None:
                    flow.head_claimed = True
                    return flow.head
                if not head:
                    if not flow.head_acked:
                        raise ValueError("relay_head_not_acknowledged")
                    if flow.chunks:
                        chunk = flow.chunks.popleft()
                        flow.in_flight[chunk.seq] = chunk
                        return chunk
                    if flow.done:
                        return None
                self._condition.wait(timeout=0.25)

    def _acknowledge(self, flow, receipt):
        try:
            return self._acknowledge_receipt(flow, receipt)
        finally:
            self._flush()

    def _acknowledge_receipt(self, flow, receipt):
        with self._condition:
            self._sweep_locked(self.clock())
            if flow.done:
                return False
            if receipt is flow.head and flow.head_claimed and not flow.head_acked:
                flow.head_acked = True
                flow.client_progress = self.clock()
            elif isinstance(receipt, BodyChunk) and flow.in_flight.get(receipt.seq) is receipt:
                del flow.in_flight[receipt.seq]
                if receipt.data:
                    flow.client_progress = self.clock()
                if not flow.last:
                    self._effect(flow, "relay.credit", chunks=1)
            else:
                return False
            if flow.head_acked and flow.last and not flow.chunks and not flow.in_flight:
                self._finish(flow)
                self._admit_waiters(self.clock())
        return True

    def _finish(self, flow, error=None, *, cancel=False):
        if flow.done:
            return
        flow.done, flow.error = True, error
        self._flows.pop(flow.rid, None)
        if not flow.active:
            self._waiting.remove(flow)
        flow.chunks.clear()
        flow.in_flight.clear()
        if cancel:
            self._effect(flow, "relay.cancel")
        state = self._state(flow.authorization.link)
        state.tombstones[flow.rid] = self.clock() + TOMBSTONE_SECONDS, flow.window
        while len(state.tombstones) > MAX_TOMBSTONES:
            del state.tombstones[next(iter(state.tombstones))]
        self._condition.notify_all()

    def _cancel(self, flow):
        with self._condition:
            self._finish(flow, RelayFailure("cancelled", 499), cancel=True)
            self._admit_waiters(self.clock())
        self._flush()

    def _observe(self, flow):
        # The network deadline starts at admission, not while waiting for a
        # slot. Observation itself must not run callbacks or dispatch writes.
        with self._condition:
            deadline = flow.deadline if flow.active and not flow.done else None
            return RelayObservation(deadline, flow.error is not None, flow.done)

    def _reject_provider(self, flow):
        with self._condition:
            if flow.done or not flow.active:
                return
            link = flow.authorization.link
            self._fail_link_locked(link, "flow_violation")
            self._admit_waiters(self.clock())
        try:
            link.close("relay_flow_violation")
        finally:
            self._flush()

    def _admit_waiters(self, now):
        for flow in tuple(self._waiting):
            if flow.done:
                continue
            if now - flow.created >= ADMISSION_SECONDS:
                self._finish(flow, RelayFailure("busy", 503, 1))
            elif self._fits(flow.authorization):
                self._waiting.remove(flow)
                self._admit(flow, now)

    def _sweep_locked(self, now):
        for flow in tuple(self._flows.values()):
            if not flow.active and now - flow.created >= ADMISSION_SECONDS:
                self._finish(flow, RelayFailure("busy", 503, 1))
            elif now >= flow.deadline:
                self._finish(flow, RelayFailure("target_timeout", 504), cancel=True)
            elif flow.active:
                provider = not flow.last and flow.credits > 0
                client = flow.head is not None
                if ((provider and now - flow.provider_progress >= SILENCE_SECONDS)
                        or (client and now - flow.client_progress >= SILENCE_SECONDS)):
                    self._finish(flow, RelayFailure("target_timeout", 504), cancel=True)
        for state in self._links.values():
            state.tombstones = {rid: item for rid, item in state.tombstones.items() if now < item[0]}
        self._screens = {key: value for key, value in self._screens.items() if now - value[1] < 4}
        self._admit_waiters(now)

    def sweep(self) -> None:
        with self._condition:
            self._sweep_locked(self.clock())
        self._flush()

    def _fail_link_locked(self, link, code):
        state = self._state(link)
        state.failed = True
        state.effects.clear()
        for flow in tuple(self._flows.values()):
            if flow.authorization.link is link:
                self._finish(flow, RelayFailure(code))

    def disconnect(self, link) -> None:
        """Retire all requests, preserving the physical connection's RID history."""
        with self._condition:
            for flow in tuple(self._flows.values()):
                if flow.authorization.link is link:
                    self._finish(flow, RelayFailure("disconnected"))
            self._state(link).effects.clear()
            self._admit_waiters(self.clock())
        self._flush()

    def invalidate(self, *, workspace_id: str, resource_key: str | None = None,
                   consumer_id: str | None = None, link=None) -> None:
        with self._condition:
            for flow in tuple(self._flows.values()):
                auth = flow.authorization
                if (auth.workspace_id == workspace_id and (resource_key is None or auth.resource_key == resource_key)
                        and (consumer_id is None or auth.consumer_id == consumer_id)
                        and (link is None or auth.link is link)):
                    self._finish(flow, RelayFailure("revoked", 403), cancel=True)
            self._admit_waiters(self.clock())
        self._flush()

    def shutdown(self) -> None:
        with self._condition:
            self._stopped = True
            for flow in tuple(self._flows.values()):
                self._finish(flow, RelayFailure("shutdown", 503), cancel=True)
        self._flush()

    def counts(self) -> dict[str, int]:
        """Bounded aggregate diagnostics without resource, path or tenant labels."""
        with self._condition:
            return {"active": sum(flow.active for flow in self._flows.values()), "waiting": len(self._waiting)}
