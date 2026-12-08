"""Web leases and commands share real persisted reader identities and revisions."""

import json
import sqlite3
import tempfile
import threading
import unittest
import uuid
from contextlib import contextmanager
from pathlib import Path

from display_control.common import DisplayError
from display_control.reader_hub import ReaderHub
from display_control.reader_protocol import CLIENT_MESSAGES, MAX_SAFE_INTEGER, ProtocolError, decode, encode, parse_hello
from display_control.reader_service import ReaderService
from display_control.server import Controller
from support import Clock, FakeLink


ORIGIN = "https://reader.example.test"
ADMIN = "https://admin.example.test"
CAPABILITIES = ["content.navigate", "content.reload", "player.reload"]


class ReaderHubTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.wall = Clock(1_700_000_000)
        self.monotonic = Clock(1000)
        self.controller = Controller(Path(temporary.name), ADMIN, "unused", clock=self.wall)
        self.workspace = self.controller.origin_workspace()
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces VALUES ('other', ?, 0)", (int(self.wall()),))
        self.service = ReaderService(self.controller, ORIGIN, ADMIN)
        self.hub = ReaderHub(self.service, clock=self.monotonic)
        self.surface, self.credentials = self.pair()
        self.ident = self.surface["id"]
        self.instance = str(uuid.uuid4())

    def pair(self, workspace=None):
        pending = self.service.pairing(origin=ORIGIN, ip="192.0.2.1")
        surface = self.service.claim(workspace or self.workspace, pending.payload["code"], "Salle")
        credentials = self.service.pairing(origin=ORIGIN, pairing_cookie=pending.pairing_cookie,
                                           csrf_token=pending.payload["csrf_token"])
        # A real hub connection follows a ticket/sync POST, which confirms the
        # exchange. This fixture tests established sessions, including >300 s.
        credentials = self.service.refresh(credentials.reader_cookie, credentials.payload["csrf_token"], ORIGIN)
        return surface, credentials

    def hello(self, instance=None, capabilities=None, applied_revision=0):
        return parse_hello(json.loads(encode(
            "hello", protocol_minor=0, client_kind="web", application_version="test",
            build_id="test-build", instance=instance or self.instance, ticket="already-consumed",
            surfaces=[{"output": "web", "capabilities": CAPABILITIES if capabilities is None else capabilities,
                       "applied_revision": applied_revision}])))

    def mark_restore(self):
        with self.controller._write() as db:
            db.execute("UPDATE displays SET restore_pending=1 WHERE id=? AND workspace_id=?",
                       (self.ident, self.workspace))

    def connect(self, instance=None, credentials=None, capabilities=None):
        credentials = credentials or self.credentials
        link = FakeLink()
        self.hub.accept(link, self.service.authenticate(credentials.reader_cookie),
                        self.hello(instance, capabilities))
        return link

    def client_message(self, kind, **fields):
        return decode(encode(kind, **fields), CLIENT_MESSAGES)

    def generation(self, link):
        return link.of_type("welcome")[-1]["surfaces"][0]["generation"]

    def error(self, code, action):
        with self.assertRaises((DisplayError, ProtocolError)) as raised:
            action()
        self.assertEqual(raised.exception.code, code)

    def test_connection_sends_welcome_before_latest_snapshot_and_filters_capabilities(self):
        link = self.connect(capabilities=CAPABILITIES + ["future.unsupported"])
        self.assertEqual([kind for kind, _ in link.sent], ["welcome", "snapshot"])
        welcome = link.of_type("welcome")[0]
        self.assertEqual((welcome["heartbeat_seconds"], welcome["silence_seconds"]), (20, 60))
        self.assertEqual(welcome["admin_origin"], ADMIN)
        self.assertEqual(welcome["surfaces"][0]["capabilities"], CAPABILITIES)
        self.assertEqual(link.of_type("snapshot")[0]["surfaces"], [{
            "output": "web", "generation": 2, "revision": 0, "content": None}])

    def test_same_tab_reconnects_immediately_and_old_generation_cannot_acknowledge(self):
        old = self.connect()
        fresh = self.connect()
        self.assertEqual(old.closed_with, "replaced")
        self.assertGreater(self.generation(fresh), self.generation(old))
        self.error("stale_generation", lambda: self.hub.handle(old, self.client_message(
            "state_ack", output="web", generation=self.generation(old), revision=0, status="applied")))

    def test_second_tab_waits_sixty_seconds_of_monotonic_silence(self):
        old = self.connect()
        self.wall.now += 500
        self.monotonic.now += 59
        self.error("already_open", lambda: self.connect(str(uuid.uuid4())))
        self.monotonic.now += 1
        fresh = self.connect(str(uuid.uuid4()))
        self.assertEqual(old.closed_with, "silence_timeout")
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "online")
        self.assertGreater(self.generation(fresh), self.generation(old))

    def test_observed_disconnect_and_release_free_the_lease_immediately(self):
        first = self.connect()
        self.hub.disconnected(first)
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "offline")
        second = self.connect(str(uuid.uuid4()))
        self.hub.handle(second, self.client_message("release"))
        self.assertIsNotNone(second.closed_with)
        self.connect(str(uuid.uuid4()))

    def test_valid_heartbeat_renews_presence_without_sliding_session_expiry(self):
        link = self.connect()
        expiry = self.service.authenticate(self.credentials.reader_cookie).expires_at
        self.monotonic.now += 50
        self.wall.now += 50
        self.hub.handle(link, self.client_message("heartbeat"))
        self.monotonic.now += 50
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "online")
        self.assertEqual(self.service.authenticate(self.credentials.reader_cookie).expires_at, expiry)
        self.assertEqual(link.of_type("heartbeat_ack"), [{"server_time": int(self.wall())}])

    def test_snapshot_after_disconnect_contains_only_latest_durable_revision(self):
        link = self.connect()
        self.hub.disconnected(link)
        self.hub.command(self.workspace, self.ident, "url", "https://one.example/", expected_revision=0)
        self.hub.command(self.workspace, self.ident, "url", "https://two.example/", expected_revision=1)
        fresh = self.connect()
        self.assertEqual(fresh.of_type("snapshot")[0]["surfaces"][0]["revision"], 2)
        self.assertEqual(fresh.of_type("snapshot")[0]["surfaces"][0]["content"],
                         {"kind": "web_url", "url": "https://two.example/"})
        self.assertEqual(fresh.of_type("state"), [])

    def test_stale_revision_and_unsupported_power_never_change_desired_state(self):
        self.connect()
        self.hub.command(self.workspace, self.ident, "url", "https://one.example/", expected_revision=0)
        self.error("stale_revision", lambda: self.hub.command(
            self.workspace, self.ident, "url", "https://two.example/", expected_revision=0))
        self.error("capability_missing", lambda: self.hub.command(self.workspace, self.ident, "power", "off"))
        self.assertEqual(self.controller.row(self.workspace, self.ident)["revision"], 1)

    def test_ack_cannot_claim_an_unsent_revision_or_ready_without_capability(self):
        link = self.connect()
        generation = self.generation(link)
        self.error("stale_revision", lambda: self.hub.handle(link, self.client_message(
            "state_ack", output="web", generation=generation, revision=1, status="applied")))
        self.error("capability_missing", lambda: self.hub.handle(link, self.client_message(
            "state_ack", output="web", generation=generation, revision=0, status="applied", render="ready_cooperative")))
        self.hub.handle(link, self.client_message("state_ack", output="web", generation=generation,
                                                 revision=0, status="applied", render="unknown"))
        self.assertEqual(self.controller.row(self.workspace, self.ident)["applied_revision"], 0)

    def test_expiry_or_revocation_closes_existing_link_on_next_valid_frame(self):
        for event, expected in (("expiry", "session_expired"), ("revoke", "revoked")):
            with self.subTest(event=event):
                surface, credentials = self.pair()
                link = self.connect(credentials=credentials)
                if event == "expiry":
                    with self.controller._write() as db:
                        db.execute("UPDATE reader_sessions SET expires_at=? WHERE surface_id=? AND workspace_id=?",
                                   (int(self.wall()), surface["id"], self.workspace))
                else:
                    self.service.revoke(self.workspace, surface["id"])
                self.error(expected, lambda: self.hub.handle(link, self.client_message("heartbeat")))
                self.assertEqual(link.closed_with, expected)

    def test_other_workspace_cannot_read_or_mutate_reader(self):
        self.connect()
        for action in (lambda: self.hub.observation("other", self.ident),
                       lambda: self.hub.commands("other", self.ident),
                       lambda: self.hub.command("other", self.ident, "url", "https://bad.example/")):
            self.error("unknown_display", action)

    def test_hub_and_database_locks_are_free_during_network_send(self):
        original = self.connect()
        checks = []
        base_send = original.send
        def send(kind, **fields):
            def acquire():
                with self.hub.lock, self.controller._write():
                    checks.append(True)
            thread = threading.Thread(target=acquire)
            thread.start()
            thread.join(2)
            self.assertFalse(thread.is_alive(), "network I/O held a hub or database lock")
            base_send(kind, **fields)
        original.send = send
        self.hub.command(self.workspace, self.ident, "url", "https://content.example/", expected_revision=0)
        self.assertEqual(checks, [True])

    def reload(self, action="reload_content", **options):
        return self.hub.command(self.workspace, self.ident, action, **options)

    def received(self, link, command_id):
        self.hub.handle(link, self.client_message("command_received", output="web",
                        generation=self.generation(link), command_id=command_id))

    def result(self, link, command_id, status="applied", **fields):
        self.hub.handle(link, self.client_message("command_result", output="web",
                        generation=self.generation(link), command_id=command_id, status=status, **fields))

    def command_row(self, command_id):
        return next(row for row in self.hub.commands(self.workspace, self.ident)
                    if row["command_id"] == command_id)

    def test_command_is_persisted_before_send_and_same_uuid_deduplicates_creation(self):
        link = self.connect()
        ident = str(uuid.uuid4())
        checks = []
        base_send = link.send
        def send(kind, **fields):
            if kind == "command":
                checks.append(self.command_row(ident)["status"])
            base_send(kind, **fields)
        link.send = send
        answer = self.reload(command_id=ident, expected_revision=0)
        repeat = self.reload(command_id=ident, expected_revision=0)
        self.assertEqual(answer, repeat)
        self.assertEqual(answer["status"], "pending")
        self.assertEqual(checks, ["pending"])
        self.assertEqual(len(link.of_type("command")), 1)
        self.assertEqual(self.command_row(ident)["instance"], self.instance)
        self.assertEqual(self.command_row(ident)["expires_at"] - self.command_row(ident)["created_at"], 90)
        self.assertEqual(self.controller.row(self.workspace, self.ident)["revision"], 0)

    def test_uuid_with_different_action_or_revision_is_a_conflict(self):
        self.connect()
        ident = self.reload()["command_id"]
        self.error("command_conflict", lambda: self.reload("reload_player", command_id=ident))
        self.hub.command(self.workspace, self.ident, "url", "https://new.example/", expected_revision=0)
        self.error("command_conflict", lambda: self.reload(command_id=ident))
        self.assertEqual(len(self.hub.commands(self.workspace, self.ident)), 1)

    def test_new_command_requires_live_lease_and_declared_capability(self):
        self.error("capability_missing", lambda: self.reload())
        link = self.connect(capabilities=["content.navigate"])
        self.error("capability_missing", lambda: self.reload())
        self.assertEqual(self.hub.commands(self.workspace, self.ident), [])
        self.hub.disconnected(link)
        link = self.connect()
        self.hub.disconnected(link)
        self.error("display_offline", lambda: self.reload())
        self.assertEqual(self.hub.commands(self.workspace, self.ident), [])

    def test_receipt_is_atomic_before_exactly_one_grant(self):
        link = self.connect()
        ident = self.reload()["command_id"]
        checks = []
        base_send = link.send
        def send(kind, **fields):
            if kind == "execute_grant":
                checks.append(self.command_row(ident)["status"])
            base_send(kind, **fields)
        link.send = send
        self.received(link, ident)
        self.received(link, ident)
        self.assertEqual(checks, ["received"])
        self.assertEqual(len(link.of_type("execute_grant")), 1)

    def test_result_before_receipt_and_contradictory_terminal_results_are_refused(self):
        link = self.connect()
        ident = self.reload()["command_id"]
        self.error("command_conflict", lambda: self.result(link, ident))
        self.assertEqual(self.command_row(ident)["status"], "pending")
        self.received(link, ident)
        self.result(link, ident, "failed", error="invalid_url")
        before = self.command_row(ident)
        self.result(link, ident, "failed", error="invalid_url")
        self.assertEqual(self.command_row(ident), before)
        self.error("command_conflict", lambda: self.result(link, ident, "applied"))
        self.error("command_conflict", lambda: self.result(link, ident, "failed", error="stale_revision"))

    def test_pending_expires_at_ninety_seconds_and_never_receives_grant(self):
        link = self.connect()
        ident = self.reload()["command_id"]
        self.wall.now += 90
        self.error("command_conflict", lambda: self.received(link, ident))
        self.assertEqual(self.command_row(ident)["status"], "expired")
        self.assertEqual(link.of_type("execute_grant"), [])

    def test_received_without_result_becomes_unknown_after_120_seconds(self):
        link = self.connect()
        ident = self.reload("reload_player")["command_id"]
        self.received(link, ident)
        self.hub.disconnected(link)
        self.wall.now += 119
        self.assertEqual(self.command_row(ident)["status"], "received")
        self.wall.now += 1
        self.assertEqual(self.command_row(ident)["status"], "unknown")
        self.assertEqual(self.controller.row(self.workspace, self.ident)["revision"], 0)

    def test_revision_change_expires_only_pending_commands(self):
        link = self.connect()
        pending = self.reload()["command_id"]
        received = self.reload()["command_id"]
        self.received(link, received)
        self.hub.command(self.workspace, self.ident, "url", "https://new.example/", expected_revision=0)
        self.assertEqual(self.command_row(pending)["status"], "expired")
        self.assertEqual(self.command_row(received)["status"], "received")

    def test_same_instance_replays_only_pending_after_disconnect_with_new_generation(self):
        old = self.connect()
        ident = self.reload()["command_id"]
        self.hub.disconnected(old)
        fresh = self.connect()
        self.assertEqual(len(fresh.of_type("command")), 1)
        self.assertEqual(fresh.of_type("command")[0]["command_id"], ident)
        self.assertEqual(fresh.of_type("command")[0]["generation"], self.generation(fresh))
        self.received(fresh, ident)
        self.assertEqual(len(fresh.of_type("execute_grant")), 1)
        self.error("stale_generation", lambda: self.received(old, ident))

    def test_same_instance_after_controller_restart_replays_persisted_pending_only(self):
        old = self.connect()
        pending = self.reload()["command_id"]
        received = self.reload()["command_id"]
        self.received(old, received)
        self.hub = ReaderHub(self.service, clock=self.monotonic)
        fresh = self.connect()
        self.assertEqual([frame["command_id"] for frame in fresh.of_type("command")], [pending])
        self.assertEqual(self.command_row(received)["status"], "unknown")
        self.received(fresh, pending)
        self.assertEqual(self.command_row(pending)["status"], "received")

    def test_different_instance_after_disconnect_never_replays_predecessor_commands(self):
        old = self.connect()
        pending = self.reload()["command_id"]
        received = self.reload()["command_id"]
        self.received(old, received)
        self.hub.disconnected(old)
        fresh = self.connect(str(uuid.uuid4()))
        self.assertEqual(fresh.of_type("command"), [])
        self.assertEqual(self.command_row(pending)["status"], "expired")
        self.assertEqual(self.command_row(received)["status"], "unknown")

    def test_same_uuid_on_different_surfaces_never_shares_receipt(self):
        first = self.connect()
        other_surface, credentials = self.pair("other")
        second = self.connect(credentials=credentials)
        ident = str(uuid.uuid4())
        self.reload(command_id=ident)
        self.hub.command("other", other_surface["id"], "reload_content", command_id=ident)
        self.received(first, ident)
        self.assertEqual(self.command_row(ident)["status"], "received")
        self.assertEqual(self.hub.commands("other", other_surface["id"])[0]["status"], "pending")
        self.received(second, ident)
        self.assertEqual(self.hub.commands("other", other_surface["id"])[0]["status"], "received")

    def test_unknown_command_or_wrong_generation_cannot_receive_a_grant(self):
        link = self.connect()
        self.error("command_unknown", lambda: self.received(link, str(uuid.uuid4())))
        ident = self.reload()["command_id"]
        self.error("stale_generation", lambda: self.hub.handle(link, self.client_message(
            "command_received", output="web", generation=self.generation(link) + 1, command_id=ident)))
        self.assertEqual(self.command_row(ident)["status"], "pending")

    def test_forced_expiry_finalizes_pending_and_received_without_default_success(self):
        link = self.connect()
        pending = self.reload()["command_id"]
        received = self.reload()["command_id"]
        self.received(link, received)
        with self.controller._write() as db:
            db.execute("UPDATE reader_sessions SET expires_at=? WHERE surface_id=? AND workspace_id=?",
                       (int(self.wall()), self.ident, self.workspace))
        self.error("session_expired", lambda: self.hub.handle(link, self.client_message("heartbeat")))
        self.assertEqual(self.command_row(pending)["status"], "expired")
        self.assertEqual(self.command_row(received)["status"], "unknown")

    def sync(self, instance=None, generation=None, messages=None, applied_revision=0):
        return self.hub.sync(self.service.authenticate(self.credentials.reader_cookie),
                             instance or self.instance, applied_revision, generation=generation,
                             messages=messages or [])

    @staticmethod
    def sync_generation(response):
        return response["snapshot"]["surfaces"][0]["generation"]

    def test_initial_https_sync_establishes_lease_and_reuses_generation_on_polls(self):
        first = self.sync()
        generation = self.sync_generation(first)
        self.assertEqual(first["snapshot"]["type"], "snapshot")
        self.assertEqual(first["messages"][0]["type"], "welcome")
        self.assertEqual(first["messages"][0]["surfaces"][0]["generation"], generation)
        second = self.sync(generation=generation)
        self.assertEqual(self.sync_generation(second), generation)
        self.assertEqual([message["type"] for message in second["messages"]], ["heartbeat_ack"])

    def test_https_and_wss_share_one_receiver_and_one_generation(self):
        socket = self.connect()
        self.error("already_open", lambda: self.sync(str(uuid.uuid4())))
        response = self.sync(generation=self.generation(socket))
        generation = self.sync_generation(response)
        self.assertGreater(generation, self.generation(socket))
        self.assertEqual(socket.closed_with, "replaced")
        ident = self.reload()["command_id"]
        self.assertEqual(socket.of_type("command"), [])
        first_poll = self.sync(generation=generation)
        self.assertEqual([frame["command_id"] for frame in first_poll["messages"] if frame["type"] == "command"], [ident])
        fresh = self.connect()
        self.assertGreater(self.generation(fresh), generation)
        self.error("stale_generation", lambda: self.sync(generation=generation))

    def test_https_receipt_and_result_use_same_durable_command_machine(self):
        generation = self.sync_generation(self.sync())
        ident = self.reload()["command_id"]
        receipt = self.client_message("command_received", output="web", generation=generation, command_id=ident)
        response = self.sync(generation=generation, messages=[receipt])
        self.assertEqual([frame["type"] for frame in response["messages"]], ["execute_grant", "heartbeat_ack"])
        self.assertEqual(self.command_row(ident)["status"], "received")
        repeated = self.sync(generation=generation, messages=[receipt])
        self.assertNotIn("execute_grant", [frame["type"] for frame in repeated["messages"]])
        result = self.client_message("command_result", output="web", generation=generation,
                                     command_id=ident, status="applied")
        self.sync(generation=generation, messages=[result])
        self.assertEqual(self.command_row(ident)["status"], "applied")

    def test_semantically_invalid_https_batch_rolls_back_receipt_and_lease_refresh(self):
        generation = self.sync_generation(self.sync())
        ident = self.reload()["command_id"]
        before = self.controller.row(self.workspace, self.ident)
        self.wall.now += 5
        self.monotonic.now += 59
        receipt = self.client_message("command_received", output="web", generation=generation, command_id=ident)
        unknown_result = self.client_message("command_result", output="web", generation=generation,
                                             command_id=str(uuid.uuid4()), status="applied")
        self.error("command_unknown", lambda: self.sync(generation=generation, messages=[receipt, unknown_result]))
        self.assertEqual(self.command_row(ident)["status"], "pending")
        self.assertEqual(self.controller.row(self.workspace, self.ident)["last_seen"], before["last_seen"])
        self.monotonic.now += 1
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "stale")
        # Retrying after the unchanged lease expires still offers the pending UUID.
        fresh = self.sync(generation=generation)
        new_generation = self.sync_generation(fresh)
        self.assertEqual([frame["command_id"] for frame in fresh["messages"] if frame["type"] == "command"], [ident])
        retry = self.sync(generation=new_generation, messages=[self.client_message(
            "command_received", output="web", generation=new_generation, command_id=ident)])
        self.assertEqual([frame["type"] for frame in retry["messages"]].count("execute_grant"), 1)

    def test_semantically_invalid_https_takeover_preserves_socket_and_applied_revision(self):
        socket = self.connect()
        generation = self.generation(socket)
        self.hub.command(self.workspace, self.ident, "url", "https://content.example/", expected_revision=0)
        self.hub.handle(socket, self.client_message("state_ack", output="web", generation=generation,
                        revision=1, status="applied", render="unknown"))
        sent_before = list(socket.sent)
        unknown_result = self.client_message("command_result", output="web", generation=generation + 1,
                                             command_id=str(uuid.uuid4()), status="applied")
        self.error("command_unknown", lambda: self.sync(generation=generation,
                   messages=[self.client_message("heartbeat"), unknown_result], applied_revision=0))
        self.assertIsNone(socket.closed_with)
        self.assertEqual(socket.sent, sent_before)
        row = self.controller.row(self.workspace, self.ident)
        self.assertEqual((row["generation"], row["applied_revision"]), (generation, 1))
        self.hub.handle(socket, self.client_message("heartbeat"))
        self.assertEqual(len(socket.of_type("heartbeat_ack")), 1)

    def test_https_presence_can_be_stale_but_stale_lease_cannot_create_commands(self):
        self.sync()
        self.monotonic.now += 60
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "stale")
        self.error("display_offline", lambda: self.reload())
        self.monotonic.now += 60
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "offline")

    def test_https_release_allows_other_tab_immediately_and_bad_batch_never_grants(self):
        generation = self.sync_generation(self.sync())
        ident = self.reload()["command_id"]
        receipt = self.client_message("command_received", output="web", generation=generation, command_id=ident)
        self.error("invalid_message", lambda: self.sync(generation=generation, messages=[receipt, {"bad": True}]))
        self.assertEqual(self.command_row(ident)["status"], "pending")
        self.sync(generation=generation, messages=[self.client_message("release")])
        self.connect(str(uuid.uuid4()))

    def test_https_wrong_instance_or_generation_never_consumes_pending(self):
        generation = self.sync_generation(self.sync())
        ident = self.reload()["command_id"]
        self.error("already_open", lambda: self.sync(str(uuid.uuid4()), generation=generation))
        self.error("stale_generation", lambda: self.sync(generation=generation + 1))
        self.assertEqual(self.command_row(ident)["status"], "pending")

    def test_periodic_liveness_check_closes_silent_or_expired_socket_without_heartbeat(self):
        link = self.connect()
        self.monotonic.now += 60
        self.assertFalse(self.hub.check(link))
        self.assertEqual(link.closed_with, "silence_timeout")
        fresh = self.connect()
        with self.controller._write() as db:
            db.execute("UPDATE reader_sessions SET expires_at=? WHERE surface_id=? AND workspace_id=?",
                       (int(self.wall()), self.ident, self.workspace))
        self.error("session_expired", lambda: self.hub.check(fresh))
        self.assertEqual(fresh.closed_with, "session_expired")

    def test_revoke_closes_socket_and_revokes_identity_immediately(self):
        link = self.connect()
        self.assertTrue(self.hub.revoke(self.workspace, self.ident))
        self.assertEqual(link.closed_with, "revoked")
        self.error("revoked", lambda: self.service.authenticate(self.credentials.reader_cookie))
        self.assertFalse(self.hub.revoke("other", self.ident))

    def test_web_url_rejects_privileged_origins_and_browser_parser_ambiguities(self):
        self.connect()
        cases = [("https://ADMIN.example.test.:443/a", "url_forbidden_origin"),
                 ("https://reader.example.test/a", "url_forbidden_origin"),
                 ("http://example.test/", "https_url_required"),
                 ("https://user:pass@example.test/", "url_credentials_forbidden"),
                 ("https://2130706433/", "invalid_url"),
                 ("https://0177.0.0.1/", "invalid_url"),
                 ("https://0x7f000001/", "invalid_url"),
                 ("https://example.test:0/", "invalid_url"),
                 ("https://%65xample.test/", "invalid_url"),
                 ("https://example.test\\@admin.example.test/", "invalid_url"),
                 (" https://example.test/", "invalid_url"),
                 ("https://example.test/\n", "invalid_url")]
        for value, code in cases:
            with self.subTest(value=value):
                self.error(code, lambda: self.hub.command(self.workspace, self.ident, "url", value))
        self.assertEqual(self.controller.row(self.workspace, self.ident)["revision"], 0)

    def test_read_snapshot_is_scoped_and_contains_no_credential(self):
        self.connect()
        snapshot = self.hub.snapshot(self.workspace, self.ident)
        self.assertEqual(snapshot["type"], "snapshot")
        self.assertEqual(snapshot["surfaces"][0]["generation"], 2)
        self.assertNotIn(self.credentials.reader_cookie, repr(snapshot))
        self.error("unknown_display", lambda: self.hub.snapshot("other", self.ident))

    @contextmanager
    def failed_commit(self):
        real_write = self.controller._write
        @contextmanager
        def failing_write():
            with real_write() as db:
                yield db
                raise sqlite3.OperationalError("simulated failed commit")
        self.controller._write = failing_write
        try:
            yield
        finally:
            self.controller._write = real_write

    def test_failed_commit_never_sends_command_or_execution_grant(self):
        link = self.connect()
        with self.failed_commit(), self.assertRaises(sqlite3.OperationalError):
            self.reload()
        self.assertEqual(link.of_type("command"), [])
        self.assertEqual(self.hub.commands(self.workspace, self.ident), [])
        ident = self.reload()["command_id"]
        with self.failed_commit(), self.assertRaises(sqlite3.OperationalError):
            self.received(link, ident)
        self.assertEqual(link.of_type("execute_grant"), [])
        self.assertEqual(self.command_row(ident)["status"], "pending")

    def test_failed_commit_never_announces_a_new_generation_or_snapshot(self):
        link = FakeLink()
        with self.failed_commit(), self.assertRaises(sqlite3.OperationalError):
            self.hub.accept(link, self.service.authenticate(self.credentials.reader_cookie), self.hello())
        self.assertEqual(link.sent, [])
        self.assertEqual(self.controller.row(self.workspace, self.ident)["generation"], 1)
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "offline")

    def test_failed_https_admission_does_not_publish_an_in_memory_lease(self):
        identity = self.service.authenticate(self.credentials.reader_cookie)
        with self.failed_commit(), self.assertRaises(sqlite3.OperationalError):
            self.hub.sync(identity, self.instance, 0)
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "offline")

    def test_failed_assignment_cannot_enable_acknowledgement_of_uncommitted_revision(self):
        link = self.connect()
        with self.failed_commit(), self.assertRaises(sqlite3.OperationalError):
            self.hub.command(self.workspace, self.ident, "url", "https://content.example/", expected_revision=0)
        self.assertEqual(link.of_type("state"), [])
        self.error("stale_revision", lambda: self.hub.handle(link, self.client_message(
            "state_ack", output="web", generation=self.generation(link), revision=1, status="applied")))
        self.assertEqual(self.controller.row(self.workspace, self.ident)["applied_revision"], 0)

    def test_offline_assignment_checks_serialized_state_budget_before_writing(self):
        link = self.connect()
        self.hub.disconnected(link)
        url = "https://content.example/" + '"' * 3900
        self.error("message_too_large", lambda: self.hub.command(self.workspace, self.ident, "url", url))
        self.assertEqual(self.controller.row(self.workspace, self.ident)["revision"], 0)

    def test_idna_forms_of_privileged_origins_cannot_bypass_origin_check(self):
        self.connect()
        for host in ("ａｄｍｉｎ.example.test", "admin。example.test", "reader．example.test"):
            self.error("url_forbidden_origin", lambda: self.hub.command(self.workspace, self.ident,
                                                                         "url", f"https://{host}/"))

    def test_boolean_revision_is_rejected_even_when_equal_to_current_integer(self):
        self.connect()
        self.hub.command(self.workspace, self.ident, "url", "https://content.example/", expected_revision=0)
        self.error("invalid_message", lambda: self.hub.command(self.workspace, self.ident, "url",
                                  "https://new.example/", expected_revision=True))

    def test_duplicate_creation_after_ttl_returns_expired_without_retransmission(self):
        link = self.connect()
        ident = self.reload()["command_id"]
        self.wall.now += 90
        self.assertEqual(self.reload(command_id=ident)["status"], "expired")
        self.assertEqual(len(link.of_type("command")), 1)

    def test_expired_https_session_is_offline_and_finalizes_commands_on_observation(self):
        generation = self.sync_generation(self.sync())
        pending = self.reload()["command_id"]
        received = self.reload()["command_id"]
        self.sync(generation=generation, messages=[self.client_message("command_received", output="web",
                   generation=generation, command_id=received)])
        with self.controller._write() as db:
            db.execute("UPDATE reader_sessions SET expires_at=? WHERE surface_id=? AND workspace_id=?",
                       (int(self.wall()), self.ident, self.workspace))
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "offline")
        self.assertEqual(self.command_row(pending)["status"], "expired")
        self.assertEqual(self.command_row(received)["status"], "unknown")

    def test_obsolete_success_or_failure_ack_never_changes_current_render_report(self):
        link = self.connect(capabilities=CAPABILITIES + ["render.cooperative-report"])
        generation = self.generation(link)
        for revision in (0, 1):
            self.hub.command(self.workspace, self.ident, "url", f"https://content.example/{revision}",
                             expected_revision=revision)
        self.hub.handle(link, self.client_message("state_ack", output="web", generation=generation,
                        revision=2, status="applied", render="unknown"))
        for status, render, error in (("applied", "ready_cooperative", ""),
                                       ("failed", "error_observed", "invalid_url")):
            self.hub.handle(link, self.client_message("state_ack", output="web", generation=generation,
                            revision=1, status=status, render=render, error=error))
            row = self.controller.row(self.workspace, self.ident)
            self.assertEqual((row["applied_revision"], row["render_status"], row["last_error"]), (2, "unknown", ""))
        self.hub.handle(link, self.client_message("state_ack", output="web", generation=generation,
                        revision=2, status="applied", render="ready_cooperative"))
        self.assertEqual(self.controller.row(self.workspace, self.ident)["render_status"], "ready_cooperative")

    def test_reloaded_shell_reports_its_actual_applied_revision_in_hello(self):
        old = self.connect()
        self.hub.command(self.workspace, self.ident, "url", "https://content.example/", expected_revision=0)
        self.hub.handle(old, self.client_message("state_ack", output="web", generation=self.generation(old),
                                                 revision=1, status="applied", render="unknown"))
        self.hub.disconnected(old)
        fresh = self.connect()
        self.assertEqual(self.controller.row(self.workspace, self.ident)["applied_revision"], 0)
        self.assertEqual(fresh.of_type("snapshot")[0]["surfaces"][0]["revision"], 1)

    def test_authenticated_hello_ahead_of_restored_base_adopts_next_revision_before_io(self):
        self.mark_restore()
        observed = []
        link = FakeLink()
        original_send = link.send
        def send(kind, **fields):
            observed.append(self.controller.row(self.workspace, self.ident)["revision"])
            original_send(kind, **fields)
        link.send = send
        self.hub.accept(link, self.service.authenticate(self.credentials.reader_cookie),
                        self.hello(applied_revision=8))
        self.assertEqual(observed, [9, 9])
        self.assertEqual(link.of_type("snapshot")[0]["surfaces"][0]["revision"], 9)
        row = self.controller.row(self.workspace, self.ident)
        self.assertEqual((row["revision"], row["applied_revision"]), (9, 8))
        self.assertEqual(row["restore_pending"], 0)

    def test_authenticated_https_sync_ahead_of_restored_base_adopts_next_revision(self):
        self.mark_restore()
        response = self.sync(applied_revision=8)
        self.assertEqual(response["snapshot"]["surfaces"][0]["revision"], 9)
        self.assertEqual(self.controller.row(self.workspace, self.ident)["revision"], 9)
        repeated = self.sync(generation=self.sync_generation(response), applied_revision=8)
        self.assertEqual(repeated["snapshot"]["surfaces"][0]["revision"], 9)
        self.assertEqual(self.controller.row(self.workspace, self.ident)["restore_pending"], 0)

    def test_revision_adoption_is_scoped_and_failed_commit_does_not_publish_any_state(self):
        self.mark_restore()
        other, _ = self.pair("other")
        link = FakeLink()
        identity = self.service.authenticate(self.credentials.reader_cookie)
        with self.failed_commit(), self.assertRaises(sqlite3.OperationalError):
            self.hub.accept(link, identity, self.hello(applied_revision=8))
        self.assertEqual(link.sent, [])
        self.assertEqual(self.controller.row(self.workspace, self.ident)["revision"], 0)
        self.assertEqual(self.controller.row(self.workspace, self.ident)["restore_pending"], 1)
        self.assertEqual(self.controller.row("other", other["id"])["revision"], 0)

    def test_revision_adoption_rejects_exhausted_safe_integer_without_partial_generation(self):
        self.mark_restore()
        link = FakeLink()
        self.error("stale_revision", lambda: self.hub.accept(
            link, self.service.authenticate(self.credentials.reader_cookie),
            self.hello(applied_revision=MAX_SAFE_INTEGER)))
        self.assertEqual(link.sent, [])
        row = self.controller.row(self.workspace, self.ident)
        self.assertEqual((row["revision"], row["generation"]), (0, 1))
        self.error("stale_revision", lambda: self.sync(applied_revision=MAX_SAFE_INTEGER))
        self.assertEqual(self.controller.row(self.workspace, self.ident)["generation"], 1)

    def test_revision_adoption_reserves_safe_integer_headroom_and_checks_generation_overflow(self):
        self.mark_restore()
        identity = self.service.authenticate(self.credentials.reader_cookie)
        self.error("stale_revision", lambda: self.hub.accept(
            FakeLink(), identity, self.hello(applied_revision=MAX_SAFE_INTEGER // 2 + 1)))
        self.error("stale_revision", lambda: self.sync(applied_revision=MAX_SAFE_INTEGER // 2 + 1))
        self.assertEqual(self.controller.row(self.workspace, self.ident)["restore_pending"], 1)
        link = FakeLink()
        self.hub.accept(link, identity, self.hello(applied_revision=MAX_SAFE_INTEGER // 2))
        self.assertEqual(link.of_type("snapshot")[0]["surfaces"][0]["revision"], MAX_SAFE_INTEGER // 2 + 1)
        self.hub.command(self.workspace, self.ident, "url", "https://content.example/",
                         expected_revision=MAX_SAFE_INTEGER // 2 + 1)
        with self.controller._write() as db:
            db.execute("UPDATE displays SET generation=? WHERE id=? AND workspace_id=?",
                       (MAX_SAFE_INTEGER, self.ident, self.workspace))
        blocked = FakeLink()
        self.error("stale_generation", lambda: self.hub.accept(
            blocked, self.service.authenticate(self.credentials.reader_cookie), self.hello()))
        self.assertEqual(blocked.sent, [])
        self.error("stale_generation", lambda: self.sync())

    def test_revision_adoption_expires_old_commands_and_refuses_old_generation_messages(self):
        old = self.connect()
        old_generation = self.generation(old)
        pending = self.reload()["command_id"]
        received = self.reload()["command_id"]
        self.received(old, received)
        self.mark_restore()
        fresh = FakeLink()
        self.hub.accept(fresh, self.service.authenticate(self.credentials.reader_cookie),
                        self.hello(applied_revision=8))
        self.assertEqual(self.command_row(pending)["status"], "expired")
        self.assertEqual(self.command_row(received)["status"], "unknown")
        self.error("stale_generation", lambda: self.hub.handle(fresh, self.client_message(
            "state_ack", output="web", generation=old_generation, revision=0, status="applied")))
        row = self.controller.row(self.workspace, self.ident)
        self.assertEqual((row["revision"], row["applied_revision"]), (9, 8))

    def test_stale_https_generation_cannot_adopt_a_higher_revision(self):
        response = self.sync()
        old_generation = self.sync_generation(response)
        fresh = self.connect()
        self.error("stale_generation", lambda: self.sync(generation=old_generation, applied_revision=8))
        row = self.controller.row(self.workspace, self.ident)
        self.assertEqual((row["revision"], row["generation"]), (0, self.generation(fresh)))

    def test_failed_https_revision_adoption_rolls_back_before_any_live_lease(self):
        self.mark_restore()
        identity = self.service.authenticate(self.credentials.reader_cookie)
        with self.failed_commit(), self.assertRaises(sqlite3.OperationalError):
            self.hub.sync(identity, self.instance, 8)
        row = self.controller.row(self.workspace, self.ident)
        self.assertEqual((row["revision"], row["generation"]), (0, 1))
        self.assertEqual(row["restore_pending"], 1)
        self.assertEqual(self.hub.observation(self.workspace, self.ident)["presence"], "offline")

    def test_normal_hello_and_https_cannot_adopt_hostile_revision_or_disable_admin_assignment(self):
        link = self.connect()
        identity = self.service.authenticate(self.credentials.reader_cookie)
        before = self.controller.row(self.workspace, self.ident)
        for revision in (8, MAX_SAFE_INTEGER - 1):
            self.error("stale_revision", lambda: self.hub.accept(
                FakeLink(), identity, self.hello(applied_revision=revision)))
            self.error("stale_revision", lambda: self.sync(applied_revision=revision))
            self.assertEqual(self.controller.row(self.workspace, self.ident), before)
        self.assertIsNone(link.closed_with)
        result = self.hub.command(self.workspace, self.ident, "url", "https://content.example/", expected_revision=0)
        self.assertEqual(result["revision"], 1)

    def test_restore_hello_adoption_is_consumed_once_and_further_ahead_report_is_refused(self):
        self.mark_restore()
        identity = self.service.authenticate(self.credentials.reader_cookie)
        first = FakeLink()
        self.hub.accept(first, identity, self.hello(applied_revision=8))
        before = self.controller.row(self.workspace, self.ident)
        self.error("stale_revision", lambda: self.hub.accept(
            FakeLink(), identity, self.hello(applied_revision=10)))
        self.assertEqual(self.controller.row(self.workspace, self.ident), before)
        self.assertEqual(before["restore_pending"], 0)

    def test_restore_https_adoption_is_consumed_once_and_further_ahead_report_is_refused(self):
        self.mark_restore()
        first = self.sync(applied_revision=8)
        before = self.controller.row(self.workspace, self.ident)
        self.error("stale_revision", lambda: self.sync(
            generation=self.sync_generation(first), applied_revision=10))
        self.assertEqual(self.controller.row(self.workspace, self.ident), before)
        self.assertEqual(before["restore_pending"], 0)

    def test_restore_consumes_flag_and_reissues_state_even_if_applied_revision_is_behind(self):
        with self.controller._write() as db:
            db.execute("UPDATE displays SET revision=17 WHERE id=? AND workspace_id=?",
                       (self.ident, self.workspace))
        self.mark_restore()
        first = self.sync(applied_revision=8)
        self.assertEqual(first["snapshot"]["surfaces"][0]["revision"], 18)
        repeated = self.sync(generation=self.sync_generation(first), applied_revision=8)
        self.assertEqual(repeated["snapshot"]["surfaces"][0]["revision"], 18)


if __name__ == "__main__":
    unittest.main()
