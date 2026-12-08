"""Shared durable commands follow the authenticated output, including Docker."""

import sqlite3
import tempfile
import unittest
import uuid
from dataclasses import FrozenInstanceError, replace
from pathlib import Path

from display_control.common import DisplayError
from display_control.reader_protocol import MAX_SAFE_INTEGER, ProtocolError
from display_control.server import Controller
from display_control.surface_control import (CommandBinding, CommandJournal, adopt_revision,
                                             next_generation)
from support import Clock


CAPABILITIES = ("content.navigate", "content.reload", "player.reload")


class SurfaceControlTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.clock = Clock(1000)
        self.controller = Controller(Path(temporary.name), "https://admin.example.test", "unused",
                                     clock=self.clock)
        self.workspace = self.controller.origin_workspace()
        self.db = sqlite3.connect(self.controller.db_path, isolation_level=None)
        self.db.row_factory = sqlite3.Row
        self.addCleanup(self.db.close)
        self.db.execute("INSERT INTO workspaces VALUES ('other', 0, 0)")
        for workspace, surface, output in ((self.workspace, "surface-a", "HDMI-1"),
                                           ("other", "surface-b", "VGA-1")):
            self.db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,"
                            "state,transport,workspace_id,revision,generation) "
                            "VALUES (?, '', '', ?, 'Synthetic', ?, 'paired', 'remote', ?, 7, 4)",
                            (surface, output, str(uuid.uuid4()), workspace))
        self.binding = CommandBinding(self.workspace, "surface-a", "HDMI-1", 4,
                                      str(uuid.uuid4()), CAPABILITIES)
        self.journal = CommandJournal(self.clock)
        self.resolutions = 0

    def row(self, binding=None):
        binding = binding or self.binding
        return self.db.execute("SELECT * FROM displays WHERE id=? AND workspace_id=?",
                               (binding.surface_id, binding.workspace_id)).fetchone()

    def command(self, command_id):
        return dict(self.db.execute("SELECT * FROM commands WHERE surface_id=? AND workspace_id=? "
                                    "AND command_id=?", (self.binding.surface_id,
                                                       self.binding.workspace_id, command_id)).fetchone())

    def resolve(self):
        self.resolutions += 1
        return self.binding

    def create(self, action="reload_content", **fields):
        return self.journal.create(self.db, self.row(), action, capabilities=CAPABILITIES,
                                   resolve_binding=self.resolve, **fields)

    def message(self, command_id, kind="command_received", **fields):
        return {"type": kind, "output": self.binding.output, "generation": self.binding.generation,
                "command_id": command_id, **fields}

    def receive(self, command_id, kind="command_received", **fields):
        return self.journal.receive(self.db, self.binding, self.message(command_id, kind, **fields))

    def error(self, code, action):
        with self.assertRaises((DisplayError, ProtocolError)) as raised:
            action()
        self.assertEqual(raised.exception.code, code)

    def test_command_message_addresses_the_bound_docker_output(self):
        command, created = self.create()
        self.assertTrue(created)
        self.assertEqual(self.journal.message(command, self.binding.output), {
            "output": "HDMI-1", "generation": 4, "command_id": command["command_id"],
            "action": "reload_content", "target_revision": 7, "expires_at": 1090})

    def test_binding_is_immutable_including_caller_supplied_capabilities(self):
        capabilities = ["content.reload"]
        binding = replace(self.binding, capabilities=capabilities)
        capabilities.clear()
        self.assertEqual(binding.capabilities, ("content.reload",))
        with self.assertRaises(FrozenInstanceError):
            binding.generation = 5

    def test_creation_and_offline_idempotent_lookup_resolve_binding_only_once(self):
        command_id = str(uuid.uuid4())
        original, created = self.create(command_id=command_id.upper(), expected_revision=7)
        self.assertTrue(created)
        self.assertEqual(original["command_id"], command_id)
        self.assertEqual((original["created_at"], original["expires_at"]), (1000, 1090))
        self.assertEqual(original["instance"], self.binding.instance)
        self.clock.now += 90
        result, created = self.journal.create(
            self.db, self.row(), "reload_content", command_id=command_id, capabilities=(),
            resolve_binding=lambda: self.fail("idempotent lookup cannot require a live socket"))
        self.assertFalse(created)
        self.assertEqual(result["status"], "expired")
        self.assertEqual(self.resolutions, 1)

    def test_existing_uuid_can_be_read_with_original_revision_after_assignment(self):
        command, _ = self.create()
        self.db.execute("UPDATE displays SET revision=8 WHERE id=? AND workspace_id=?",
                        (self.binding.surface_id, self.binding.workspace_id))
        repeated, created = self.journal.create(
            self.db, self.row(), "reload_content", command_id=command["command_id"],
            expected_revision=7, capabilities=(),
            resolve_binding=lambda: self.fail("result lookup must precede liveness"))
        self.assertFalse(created)
        self.assertEqual(repeated["target_revision"], 7)
        self.assertEqual(repeated["status"], "expired")
        self.error("command_conflict", lambda: self.create(command_id=command["command_id"]))
        self.error("command_conflict", lambda: self.create("reload_player", command_id=command["command_id"],
                                                          expected_revision=7))

    def test_new_command_requires_current_revision_and_declared_capability(self):
        self.error("stale_revision", lambda: self.create(expected_revision=6))
        self.error("capability_missing", lambda: self.journal.create(
            self.db, self.row(), "reload_content", capabilities=(), resolve_binding=self.resolve))
        self.assertEqual(self.resolutions, 0)
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM commands").fetchone()[0], 0)

    def test_active_binding_must_still_support_the_requested_command(self):
        self.error("capability_missing", lambda: self.journal.create(
            self.db, self.row(), "reload_content", capabilities=CAPABILITIES,
            resolve_binding=lambda: replace(self.binding, capabilities=())))
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM commands").fetchone()[0], 0)

    def test_new_command_cannot_survive_failed_binding_authentication(self):
        def revoked():
            raise DisplayError("revoked", 403)

        self.error("revoked", lambda: self.journal.create(
            self.db, self.row(), "reload_content", capabilities=CAPABILITIES, resolve_binding=revoked))
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM commands").fetchone()[0], 0)

    def test_binding_must_match_row_owner_surface_and_generation(self):
        for fields in ({"workspace_id": "other"}, {"surface_id": "surface-b"}, {"generation": 5}):
            with self.subTest(fields=fields):
                self.error("stale_generation", lambda: self.journal.create(
                    self.db, self.row(), "reload_content", capabilities=CAPABILITIES,
                    resolve_binding=lambda: replace(self.binding, **fields)))
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM commands").fetchone()[0], 0)

    def test_invalid_command_payload_is_refused_before_binding_resolution(self):
        for fields in ({"value": "payload"}, {"command_id": "not-a-uuid"}, {"command_id": 123},
                       {"expected_revision": True}, {"expected_revision": -1},
                       {"expected_revision": MAX_SAFE_INTEGER + 1}):
            with self.subTest(fields=fields):
                self.error("invalid_message", lambda: self.create(**fields))
        self.assertEqual(self.resolutions, 0)

    def test_receipt_persists_before_grant_and_duplicate_never_gets_second_grant(self):
        command, _ = self.create()
        grant = self.receive(command["command_id"])
        self.assertEqual(grant, {"output": "HDMI-1", "generation": 4,
                                 "command_id": command["command_id"]})
        self.assertEqual(self.command(command["command_id"])["status"], "received")
        self.assertEqual(self.command(command["command_id"])["received_at"], 1000)
        self.assertIsNone(self.receive(command["command_id"]))

    def test_result_requires_receipt_and_terminal_result_is_immutable(self):
        command, _ = self.create()
        command_id = command["command_id"]
        self.error("command_conflict", lambda: self.receive(command_id, "command_result", status="applied"))
        self.assertEqual(self.command(command_id)["status"], "pending")
        self.receive(command_id)
        self.receive(command_id, "command_result", status="failed", error="invalid_url")
        saved = self.command(command_id)
        self.clock.now += 1
        self.assertIsNone(self.receive(command_id, "command_result", status="failed", error="invalid_url"))
        self.assertEqual(self.command(command_id), saved)
        self.error("command_conflict", lambda: self.receive(command_id, "command_result", status="applied"))
        self.error("command_conflict", lambda: self.receive(command_id, "command_result", status="failed",
                                                            error="stale_revision"))
        self.assertIsNone(self.receive(command_id))

    def test_unknown_wrong_output_and_stale_generation_or_instance_never_grant(self):
        self.error("command_unknown", lambda: self.receive(str(uuid.uuid4())))
        command, _ = self.create()
        message = self.message(command["command_id"])
        for fields in ({"output": "VGA-1"}, {"generation": 3}):
            with self.subTest(fields=fields):
                self.error("stale_generation", lambda: self.journal.receive(self.db, self.binding,
                                                                            {**message, **fields}))
        self.error("stale_generation", lambda: self.journal.receive(
            self.db, replace(self.binding, instance=str(uuid.uuid4())), message))
        self.error("capability_missing", lambda: self.journal.receive(
            self.db, replace(self.binding, capabilities=()), message))
        self.assertEqual(self.command(command["command_id"])["status"], "pending")

    def test_same_uuid_on_two_tenants_never_shares_receipt_or_sweeping(self):
        command, _ = self.create()
        other = CommandBinding("other", "surface-b", "VGA-1", 4, str(uuid.uuid4()), CAPABILITIES)
        self.journal.create(self.db, self.row(other), "reload_content", command_id=command["command_id"],
                            capabilities=CAPABILITIES, resolve_binding=lambda: other)
        self.receive(command["command_id"])
        self.journal.force(self.db, other.workspace_id, self.binding.surface_id)
        self.journal.force(self.db, self.workspace, other.surface_id)
        statuses = [tuple(row) for row in self.db.execute(
            "SELECT surface_id,status FROM commands ORDER BY surface_id")]
        self.assertEqual(statuses, [("surface-a", "received"), ("surface-b", "pending")])
        self.journal.force(self.db, other.workspace_id, other.surface_id)
        self.assertEqual(self.command(command["command_id"])["status"], "received")

    def test_pending_deadline_and_received_deadline_are_independent(self):
        pending, _ = self.create()
        received, _ = self.create()
        self.receive(received["command_id"])
        self.clock.now += 90
        self.journal.sweep(self.db, self.workspace, self.binding.surface_id, 7)
        self.assertEqual(self.command(pending["command_id"])["status"], "expired")
        self.assertEqual(self.command(received["command_id"])["status"], "received")
        self.error("command_conflict", lambda: self.receive(pending["command_id"]))
        self.clock.now += 30
        self.journal.sweep(self.db, self.workspace, self.binding.surface_id, 7)
        self.assertEqual(self.command(received["command_id"])["status"], "unknown")
        self.error("command_conflict", lambda: self.receive(received["command_id"], "command_result",
                                                            status="applied"))

    def test_new_desired_revision_expires_pending_without_finalizing_received(self):
        pending, _ = self.create()
        received, _ = self.create()
        self.receive(received["command_id"])
        self.journal.sweep(self.db, self.workspace, self.binding.surface_id, 8)
        self.assertEqual(self.command(pending["command_id"])["status"], "expired")
        self.assertEqual(self.command(received["command_id"])["status"], "received")

    def test_resume_same_instance_rebinds_pending_and_never_regrants_received(self):
        pending, _ = self.create()
        received, _ = self.create()
        self.receive(received["command_id"])
        binding = replace(self.binding, generation=5)
        messages = self.journal.resume(self.db, self.row(), binding)
        self.assertEqual([frame["command_id"] for frame in messages], [pending["command_id"]])
        self.assertEqual((messages[0]["output"], messages[0]["generation"]), ("HDMI-1", 5))
        self.assertEqual(self.command(pending["command_id"])["generation"], 5)
        self.assertEqual(self.command(received["command_id"])["status"], "unknown")
        self.error("stale_generation", lambda: self.receive(pending["command_id"]))

    def test_resume_new_instance_never_replays_predecessor_pending_or_received(self):
        pending, _ = self.create()
        received, _ = self.create()
        self.receive(received["command_id"])
        binding = replace(self.binding, generation=5, instance=str(uuid.uuid4()))
        self.assertEqual(self.journal.resume(self.db, self.row(), binding), [])
        self.assertEqual(self.command(pending["command_id"])["status"], "expired")
        self.assertEqual(self.command(received["command_id"])["status"], "unknown")

    def test_resume_capability_withdrawal_expires_pending(self):
        pending, _ = self.create("reload_player")
        self.assertEqual(self.journal.resume(self.db, self.row(), replace(self.binding, capabilities=())), [])
        self.assertEqual(self.command(pending["command_id"])["status"], "expired")

    def test_resume_cannot_apply_another_tenants_row_to_binding(self):
        command, _ = self.create()
        for fields in ({"workspace_id": "other"}, {"surface_id": "surface-b"}):
            with self.subTest(fields=fields):
                self.error("stale_generation", lambda: self.journal.resume(
                    self.db, self.row(), replace(self.binding, generation=5, **fields)))
        self.assertEqual(self.command(command["command_id"])["status"], "pending")
        self.assertEqual(self.command(command["command_id"])["generation"], 4)

    def test_resume_rollback_preserves_predecessor_pending_and_received(self):
        pending, _ = self.create()
        received, _ = self.create()
        self.receive(received["command_id"])
        self.db.execute("BEGIN IMMEDIATE")
        frames = self.journal.resume(self.db, self.row(), replace(self.binding, generation=5))
        self.assertEqual(len(frames), 1)
        self.assertTrue(self.db.in_transaction)
        self.db.execute("ROLLBACK")
        self.assertEqual(self.command(pending["command_id"])["generation"], 4)
        self.assertEqual(self.command(pending["command_id"])["status"], "pending")
        self.assertEqual(self.command(received["command_id"])["status"], "received")

    def test_force_never_synthesizes_success_or_changes_terminal_result(self):
        pending, _ = self.create()
        received, _ = self.create()
        applied, _ = self.create()
        self.receive(received["command_id"])
        self.receive(applied["command_id"])
        self.receive(applied["command_id"], "command_result", status="applied")
        self.journal.force(self.db, self.workspace, self.binding.surface_id)
        self.assertEqual(self.command(pending["command_id"])["status"], "expired")
        self.assertEqual(self.command(received["command_id"])["status"], "unknown")
        self.assertEqual(self.command(applied["command_id"])["status"], "applied")

    def test_caller_rollback_discards_creation_and_does_not_commit(self):
        self.db.execute("BEGIN IMMEDIATE")
        command, _ = self.create()
        self.assertTrue(self.db.in_transaction)
        self.db.execute("ROLLBACK")
        self.assertIsNone(self.db.execute("SELECT 1 FROM commands WHERE command_id=?",
                                        (command["command_id"],)).fetchone())

    def test_caller_rollback_discards_receipt_so_later_receipt_can_get_the_only_committed_grant(self):
        command, _ = self.create()
        self.db.execute("BEGIN IMMEDIATE")
        draft_grant = self.receive(command["command_id"])
        self.assertIsNotNone(draft_grant)
        self.assertTrue(self.db.in_transaction)
        self.db.execute("ROLLBACK")
        self.assertEqual(self.command(command["command_id"])["status"], "pending")
        self.assertIsNotNone(self.receive(command["command_id"]))
        self.assertIsNone(self.receive(command["command_id"]))

    def test_generation_preserves_safe_integer_bound(self):
        self.assertEqual(next_generation(self.row()), 5)
        self.assertEqual(next_generation({"generation": MAX_SAFE_INTEGER - 1}), MAX_SAFE_INTEGER)
        self.error("stale_generation", lambda: next_generation({"generation": MAX_SAFE_INTEGER}))

    def test_normal_report_cannot_raise_desired_revision(self):
        self.error("stale_revision", lambda: adopt_revision(self.db, self.row(), 8))
        self.assertEqual(adopt_revision(self.db, self.row(), 6)["revision"], 7)

    def test_restore_reconciliation_is_single_use_scoped_and_rollback_safe(self):
        self.db.execute("UPDATE displays SET restore_pending=1 WHERE id=? AND workspace_id=?",
                        (self.binding.surface_id, self.workspace))
        self.db.execute("BEGIN IMMEDIATE")
        draft = adopt_revision(self.db, self.row(), 15)
        self.assertEqual((draft["revision"], draft["restore_pending"]), (16, 0))
        self.db.execute("ROLLBACK")
        self.assertEqual((self.row()["revision"], self.row()["restore_pending"]), (7, 1))
        adopt_revision(self.db, self.row(), 15)
        self.assertEqual((self.row()["revision"], self.row()["restore_pending"]), (16, 0))
        self.assertEqual(adopt_revision(self.db, self.row(), 15)["revision"], 16)
        self.error("stale_revision", lambda: adopt_revision(self.db, self.row(), 17))
        other = self.db.execute("SELECT revision,restore_pending FROM displays WHERE workspace_id='other'").fetchone()
        self.assertEqual(tuple(other), (7, 0))

    def test_restore_report_reserves_half_the_safe_integer_range(self):
        self.db.execute("UPDATE displays SET restore_pending=1 WHERE id=? AND workspace_id=?",
                        (self.binding.surface_id, self.workspace))
        self.error("stale_revision", lambda: adopt_revision(self.db, self.row(), MAX_SAFE_INTEGER // 2 + 1))
        self.assertEqual(self.row()["restore_pending"], 1)
        adopted = adopt_revision(self.db, self.row(), MAX_SAFE_INTEGER // 2)
        self.assertEqual(adopted["revision"], MAX_SAFE_INTEGER // 2 + 1)
