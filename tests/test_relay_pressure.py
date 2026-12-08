"""T9 pressure over verified TLS/TCP; execution belongs to GitHub ci-runner.

Only fixture TCP buffers are reduced. Observers delegate to the actual socket
writer and source iterator; production timeouts, quotas, TLS and SSRF stay intact.
These scenarios are authored regressions, not evidence of a passing CI run.
"""

import base64
import hashlib
import http.client
import json
import os
import socket
import threading
import time
import uuid
from unittest.mock import patch

from display_control import relay_http
from display_control.reader_protocol import WS_PATH, encode
from display_control.relay_fetch import TargetResponse
from support import wait_until
from test_relay_socket import RelaySocketCase


class RealWrites:
    """Track entry/return/error without delaying or replacing the real I/O."""

    def __init__(self):
        self.condition = threading.Condition()
        self.serial = self.completed = self.failures = self.after_failure = 0
        self.pending = {}

    def observe(self, original, *, output=False):
        def write(*args, **kwargs):
            data = args[1] if output else args[0]
            with self.condition:
                self.after_failure += bool(self.failures)
                self.serial += 1
                serial = self.serial
                self.pending[serial] = (time.monotonic(), len(data))
                self.condition.notify_all()
            try:
                return original(*args, **kwargs)
            except BaseException:
                with self.condition:
                    self.failures += 1
                raise
            finally:
                with self.condition:
                    self.pending.pop(serial)
                    self.completed += 1
                    self.condition.notify_all()
        return write

    def blocked(self, minimum=1):
        with self.condition:
            return next((serial for serial, (started, size) in self.pending.items()
                         if size >= minimum and time.monotonic() - started >= .15), None)

    def still_pending(self, serial):
        with self.condition:
            return serial in self.pending


class VerifiedRawWebSocket:
    """No background reader: after authentication the peer really stops recv()."""

    def __init__(self, case, context, port):
        self.case = case
        self.sock = None
        raw = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        case.addCleanup(raw.close)
        raw.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
        raw.settimeout(3)
        try:
            raw.connect(("127.0.0.1", port))
            self.sock = context.wrap_socket(raw, server_hostname="127.0.0.1")
            case.addCleanup(self.close)
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            self.sock.sendall((f"GET {WS_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n"
                               "Upgrade: websocket\r\nConnection: Upgrade\r\n"
                               f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n")
                              .encode("ascii"))
            head = bytearray()
            deadline = time.monotonic() + 3
            while not head.endswith(b"\r\n\r\n"):
                case.assertLess(len(head), 8192, "Unbounded WebSocket upgrade response")
                head.extend(self.read_exact(1, deadline))
            case.assertTrue(head.startswith(b"HTTP/1.1 101 "))
            fields = dict(line.split(b":", 1) for line in bytes(head).split(b"\r\n")[1:]
                          if b":" in line)
            accept = base64.b64encode(hashlib.sha1(
                (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode("ascii")).digest())
            case.assertEqual({name.lower(): value.strip() for name, value in fields.items()}
                             [b"sec-websocket-accept"], accept)
        except BaseException:
            self.close()
            raise

    def close(self):
        if self.sock is not None:
            try:
                self.sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            self.sock.close()

    def send(self, text, *, opcode=1):
        payload = text.encode("utf-8") if isinstance(text, str) else text
        self.case.assertLessEqual(len(payload), 128 * 1024)
        mask = os.urandom(4)
        length = len(payload)
        head = bytes([0x80 | opcode])
        if length < 126:
            head += bytes([0x80 | length])
        elif length < 65536:
            head += b"\xfe" + length.to_bytes(2, "big")
        else:
            head += b"\xff" + length.to_bytes(8, "big")
        self.sock.sendall(head + mask + bytes(value ^ mask[index % 4]
                                             for index, value in enumerate(payload)))

    def read_exact(self, length, deadline):
        data = bytearray()
        while len(data) < length:
            remaining = deadline - time.monotonic()
            self.case.assertGreater(remaining, 0, "WebSocket handshake exceeded its deadline")
            self.sock.settimeout(remaining)
            chunk = self.sock.recv(length - len(data))
            self.case.assertTrue(chunk, "WebSocket closed during authentication")
            data.extend(chunk)
        return bytes(data)

    def receive(self):
        deadline = time.monotonic() + 3
        while True:
            first, second = self.read_exact(2, deadline)
            self.case.assertTrue(first & 0x80, "Unexpected fragmented fixture response")
            self.case.assertFalse(second & 0x80, "Server sent a masked WebSocket frame")
            length = second & 127
            if length in (126, 127):
                length = int.from_bytes(self.read_exact(2 if length == 126 else 8, deadline), "big")
            self.case.assertLessEqual(length, 128 * 1024)
            payload = self.read_exact(length, deadline)
            opcode = first & 15
            if opcode == 9:
                self.send(payload, opcode=10)
                continue
            self.case.assertEqual(opcode, 1, "Expected authenticated application frame")
            return json.loads(payload)


class RelayPressureSocketTests(RelaySocketCase):
    def small_https(self, cookie):
        raw = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.addCleanup(raw.close)
        raw.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
        raw.settimeout(3)
        raw.connect(("127.0.0.1", self.listener.server_port))
        client = self.relay_context.wrap_socket(raw, server_hostname="127.0.0.1")
        self.addCleanup(client.close)
        client.sendall(("GET /d/kiosk HTTP/1.1\r\nHost: "
                        + self.origin.removeprefix("https://") + "\r\nCookie: __Host-relay="
                        + cookie + "\r\nConnection: close\r\n\r\n").encode("ascii"))
        return client

    @staticmethod
    def abandon(client):
        try:
            client.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        client.close()

    def bounded_call(self, action, *, interrupt):
        """A deadlock fails before seven seconds and still gets its cleanup."""
        done = threading.Event()
        result = []

        def run():
            try:
                result.append((True, action()))
            except BaseException as error:
                result.append((False, error))
            finally:
                done.set()

        worker = threading.Thread(target=run, daemon=True, name="pressure-control-command")
        started = time.monotonic()
        worker.start()
        try:
            self.assertTrue(done.wait(6.5), "Control command blocked for >= 6.5 seconds")
            self.assertLess(time.monotonic() - started, 7)
            success, value = result[0]
            if not success:
                raise value
            return value
        finally:
            if not done.is_set():
                interrupt()
            worker.join(2)
            self.assertFalse(worker.is_alive(), "Control command thread leaked")

    def test_nonreading_https_stops_real_writes_credits_and_source_reads_then_releases(self):
        size = 8 * 1024 * 1024
        source_closed = threading.Event()
        source_finished = threading.Event()
        sent = 0

        def large_body(conn, stopping):
            nonlocal sent
            conn.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
            try:
                conn.sendall(f"HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n"
                             "Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
                             .encode("ascii"))
                block = b"p" * 8192
                while sent < size and not stopping.is_set():
                    conn.sendall(block)
                    sent += len(block)
            except OSError:
                source_closed.set()
            finally:
                source_finished.set()

        self.target.respond = large_body
        self.enable_facade()
        original_accept = self.listener.process_request

        def accept(request, address):
            request.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
            return original_accept(request, address)

        writes = RealWrites()
        read_lock = threading.Lock()
        source_reads = 0
        original_chunks = TargetResponse.chunks

        def chunks(response):
            nonlocal source_reads
            iterator = original_chunks(response)
            try:
                for chunk in iterator:
                    with read_lock:
                        source_reads += len(chunk)
                    yield chunk
            finally:
                iterator.close()

        with (patch.object(self.listener, "process_request", accept),
              patch.object(relay_http._Output, "write", writes.observe(relay_http._Output.write, output=True)),
              patch.object(TargetResponse, "chunks", chunks)):
            agent = self.start_agent()
            self.activate(agent)
            cookie = self.bootstrap()
            client = self.small_https(cookie)
            provider = agent.client._provider

            def stalled():
                if writes.blocked() is None:
                    return False
                with provider._condition:
                    return (len(provider._jobs) == 1
                            and all(job.credits == 0 and job.outstanding == job.message["window"]
                                    and not job.cancelled for job in provider._jobs))

            try:
                self.assertTrue(wait_until(stalled, timeout=4), "HTTPS did not apply real TCP pressure")
                blocked = writes.blocked()
                with provider._condition:
                    job, = provider._jobs
                    before = (job.size, job.sequence, job.credits, job.outstanding)
                with read_lock:
                    read_before = source_reads
                with self.wire.condition:
                    heartbeat = self.wire.agent_frames[agent.state.agent_id, "heartbeat"]
                    credit = self.wire.agent_frames[agent.state.agent_id, "received.relay.credit"]
                self.assertTrue(self.wire.heartbeats(2, heartbeat + 3, agent_id=agent.state.agent_id))
                self.assertTrue(writes.still_pending(blocked), "The actual socket write did not stay blocked")
                with provider._condition:
                    self.assertIn(job, provider._jobs)
                    self.assertEqual((job.size, job.sequence, job.credits, job.outstanding), before)
                with read_lock:
                    self.assertEqual(source_reads, read_before, "Source iterator read ahead without credit")
                with self.wire.condition:
                    self.assertEqual(self.wire.agent_frames[agent.state.agent_id, "received.relay.credit"], credit)
                self.assertLess(sent, size, "Target was fully buffered before pressure reached the provider")
                self.assertFalse(source_finished.is_set())
                # Resume real reads just far enough to prove forward progress, then
                # abandon the still incomplete response instead of allocating its body.
                client.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 256 * 1024)
                response = http.client.HTTPResponse(client)
                self.addCleanup(response.close)
                response.begin()
                self.assertEqual(response.status, 200)
                self.assertEqual(response.read(128 * 1024), b"p" * (128 * 1024))
                self.assertTrue(wait_until(lambda: not writes.still_pending(blocked), timeout=3))
                self.assertTrue(wait_until(lambda: job.size > before[0], timeout=3),
                                "Source did not resume after HTTPS consumption")
            finally:
                self.abandon(client)
            self.assertTrue(source_closed.wait(3), "Abandonment did not close the private target")
            self.assertTrue(source_finished.wait(3))
            self.idle(agent)
            self.assertTrue(wait_until(lambda: self.listener.worker_count == 0, timeout=3))
            self.assert_control_alive(agent, 2)

    def test_twelve_real_open_abandon_cycles_leave_no_reservations_or_policy_close(self):
        ended = threading.Condition()
        finished = 0

        def incomplete(conn, stopping):
            nonlocal finished
            try:
                conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 8388608\r\n"
                             b"Connection: close\r\n\r\nx")
                remaining = 8 * 1024 * 1024 - 1
                # Continued real body writes expose a client's FIN promptly;
                # an otherwise silent source would wait for the 15 s watchdog.
                while remaining and not stopping.wait(.02):
                    block = b"x" * min(8192, remaining)
                    conn.sendall(block)
                    remaining -= len(block)
            except OSError:
                pass
            finally:
                with ended:
                    finished += 1
                    ended.notify_all()

        self.target.respond = incomplete
        self.enable_facade()
        agent = self.start_agent()
        self.activate(agent)
        cookie = self.bootstrap()
        link = self.current_link(agent)
        for wave in range(4):
            clients = []
            responses = []
            try:
                # Three concurrent real requests stay within the unchanged
                # per-screen budget of four; each wave is abandoned together.
                for _ in range(3):
                    clients.append(self.small_https(cookie))
                for client in clients:
                    response = http.client.HTTPResponse(client)
                    responses.append(response)
                    response.begin()
                    self.assertEqual(response.status, 200)
                    self.assertEqual(response.read(1), b"x")
            finally:
                for client in clients:
                    self.abandon(client)
                for response in responses:
                    response.close()
            with ended:
                self.assertTrue(ended.wait_for(lambda: finished == (wave + 1) * 3, timeout=3))
            self.idle(agent)
            self.assertTrue(wait_until(lambda: self.listener.worker_count == 0, timeout=3))
            self.assertIs(self.current_link(agent), link)
            self.assertIsNone(link._outbox.close_reason, "Legitimate abandonment closed the provider")
            self.assertTrue(agent.websocket.connected)
        self.assertEqual(self.target.connections, 12)
        self.target.respond = self.target_response
        response = self.request("GET", "/d/kiosk", cookie=cookie)
        self.assertEqual(response.status, 200)
        self.assertEqual(response.read(), self.payload)
        self.idle(agent)
        self.assertEqual(self.target.connections, 13)
        self.assert_control_alive(agent, 2)

    def test_authenticated_nonreading_multioutput_wss_cannot_block_other_control_or_relay_cleanup(self):
        self.enable_facade()
        agent = self.start_agent(outputs=("DP-1", "HDMI-1"), name="pressure")
        self.activate(agent)
        cookie = self.bootstrap()
        healthy = self.start_agent(outputs=("DP-9",), name="healthy")
        # Keep the production-issued tokens and approved resource, then attach
        # a verified raw peer with the same authenticated outputs and a new epoch.
        self.stop_agent(agent)
        peer = VerifiedRawWebSocket(self, self.context, self.admin_port)
        hello = json.loads(agent.client._hello())
        hello["instance"] = str(uuid.uuid4())
        hello.pop("enrolment_token", None)
        self.assertTrue(all(surface.get("screen_token") for surface in hello["surfaces"]))
        peer.send(json.dumps(hello, separators=(",", ":")))
        welcome = peer.receive()
        self.assertEqual(welcome["type"], "welcome")
        self.assertEqual({item["output"] for item in welcome["surfaces"]}, {"DP-1", "HDMI-1"})
        self.assertEqual(peer.receive()["type"], "snapshot")
        peer.send(encode("relay.resources", resources=[entry.to_wire()
                       for entry in agent.state.relay_configuration.announcements]))
        self.assertTrue(wait_until(lambda: self.current_link(agent) is not None
                                  and getattr(self.current_link(agent), "relay_catalogue", None) is not None))
        link = self.current_link(agent)
        link._ws.sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
        writes = RealWrites()
        stopped = threading.Event()
        flood_finished = threading.Event()
        flood_errors = []
        original_send = link._ws.send

        def flood():
            try:
                deadline = time.monotonic() + 6
                for index in range(512):
                    if stopped.is_set() or link._closed.is_set() or time.monotonic() >= deadline:
                        return
                    self.controller.command(self.workspace, agent.screen, "url",
                                            f"https://content.example.test/{index}/" + "p" * 3700)
                    # Do not trigger a queue overflow: pressure must come from
                    # the real nonreading TCP peer and the production send deadline.
                    if not wait_until(lambda: stopped.is_set() or link._closed.is_set()
                                      or link._outbox.queued_count == 0, timeout=6):
                        raise AssertionError("Outbound queue did not drain or close")
            except BaseException as error:
                flood_errors.append(error)
            finally:
                flood_finished.set()

        producer = threading.Thread(target=flood, daemon=True, name="pressure-url-producer")

        def stop_producer():
            stopped.set()
            peer.close()
            if producer.ident is not None:
                producer.join(3)
                self.assertFalse(producer.is_alive(), "Pressure producer leaked")

        self.addCleanup(stop_producer)
        with patch.object(link._ws, "send", writes.observe(original_send)):
            request = self.small_https(cookie)
            try:
                self.assertTrue(wait_until(lambda: self.hub.relay.counts() == {"active": 1, "waiting": 0}, timeout=3),
                                "Real HTTPS request was not admitted for the nonreading provider")
                self.assertEqual(self.target.connections, 0)
                producer.start()
                self.assertTrue(wait_until(lambda: writes.blocked(minimum=3000) is not None, timeout=4),
                                "The verified WSS peer never blocked a real large state write")
                blocked = writes.blocked(minimum=3000)
                stopped.set()
                self.assertTrue(flood_finished.wait(1))
                producer.join(1)
                self.assertFalse(producer.is_alive())
                self.assertEqual(flood_errors, [])
                self.assertTrue(writes.still_pending(blocked))
                self.assertEqual(self.hub.relay.counts(), {"active": 1, "waiting": 0})
                other_url = "https://content.example.test/other-output-during-pressure"
                command = self.bounded_call(
                    lambda: self.controller.command(self.workspace, agent.screens["HDMI-1"], "url", other_url),
                    interrupt=peer.close)
                self.assertEqual(self.controller.row(self.workspace, agent.screens["HDMI-1"])["revision"],
                                 command["revision"])
                self.assertEqual(self.controller.row(self.workspace, agent.screens["HDMI-1"])["url"], other_url)
                self.bounded_call(lambda: self.assert_control_alive(healthy, 2), interrupt=peer.close)
                self.assertTrue(link._closed.wait(6), "First real write failure did not close the WSS link")
                link._outbox.writer.join(2)
                link._outbox.interruptor.join(2)
                self.assertFalse(link._outbox.writer.is_alive() or link._outbox.interruptor.is_alive())
                self.assertEqual(writes.failures, 1, "A failed send must terminate the only writer")
                self.assertEqual(writes.after_failure, 0, "Writer retried send after its first failure")
                # Native shutdown also wakes the route's receive thread. Its
                # finish() may request normal close just before the writer records
                # write_failed; both orders must abort and discard the queue.
                self.assertIn(link._outbox.close_reason, ("write_failed", ""))
                with link._outbox._condition:
                    self.assertTrue(link._outbox._aborting)
                    self.assertEqual(len(link._outbox._queue), 0)
                response = http.client.HTTPResponse(request)
                self.addCleanup(response.close)
                response.begin()
                self.assertEqual(response.status, 502)
                self.assertTrue(response.read())
                self.assertTrue(wait_until(lambda: self.hub.relay.counts() == {"active": 0, "waiting": 0}, timeout=3))
                self.assertTrue(wait_until(lambda: self.listener.worker_count == 0, timeout=3))
                self.assertEqual(self.target.connections, 0, "Nonreading provider unexpectedly opened a target")
                self.assertTrue(wait_until(lambda: self.current_link(agent) is None, timeout=3))
                self.assert_control_alive(healthy, 2)
            finally:
                self.abandon(request)
                stop_producer()
