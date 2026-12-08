"""T5 catalogue approvals and grants use authenticated surfaces, never agent IDs."""

import stat
import tempfile
import unittest
from dataclasses import FrozenInstanceError, replace
from pathlib import Path

from display_control.common import DisplayError
from display_control.relay_catalogue import ResourceAnnouncement, announce_resource, parse_announcement
from display_control.relay_policy import DEFAULT_CONTROL_PORTS, parse_resource
from display_control.relay_protocol import PROVIDE_CAPABILITY
from display_control.remote import ProtocolError
from display_control.server import Controller, create_server_app
from support import Clock, FakeLink
from test_docker_control import docker_hello


def announcement(resource_id="grafana", **changes):
    checked = parse_resource({"id": resource_id, "url": "http://192.168.1.20:3000/d/kiosk",
                              **changes}, control_ports=DEFAULT_CONTROL_PORTS)
    return announce_resource(checked)


class RelayServiceCase(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        self.clock = Clock()
        self.controller = Controller(self.directory, "https://control.example.test", "aa", clock=self.clock)
        create_server_app(self.controller, "synthetic-admin-password", public_url="https://control.example.test")
        self.hub = self.controller.remote
        self.addCleanup(self.hub.relay.shutdown)
        self.hub.v2.clock = self.clock
        self.workspace = self.controller.origin_workspace()

    @property
    def service(self):
        service = getattr(self.hub, "relay_service", None)
        self.assertIsNotNone(service, "The authenticated hub has no T5 catalogue service")
        return service

    def enrolled(self, outputs=("DP-1",), *, tokens=None, enrolment=None):
        link = FakeLink()
        token = self.hub.create_enrolment_token(self.workspace) if enrolment is None else enrolment
        hello = replace(docker_hello(outputs, tokens=tokens, enrolment=token),
                        connection_capabilities=(PROVIDE_CAPABILITY,))
        self.hub.accept_v2(link, "198.51.100.21", hello)
        created = {screen["output"]: screen["screen_token"]
                   for group in link.of_type("enrolled") for screen in group["screens"]}
        return link, {**(tokens or {}), **created}

    def row(self, resource_id="grafana"):
        return next(row for row in self.service.resources(self.workspace) if row["resource_id"] == resource_id)

    def approved(self):
        provider, _ = self.enrolled()
        consumer, _ = self.enrolled(("HDMI-1",))
        entry = announcement()
        self.service.announce(provider, [entry])
        row = self.row()
        self.service.enable(self.workspace, row["id"], entry["digest"])
        assign = getattr(self.service, "assign", None)
        self.assertTrue(callable(assign), "T5 has no nonce-bound assignments")
        screen = consumer.outputs["HDMI-1"]
        capability = assign(self.workspace, row["id"], screen)
        return provider, consumer, screen, row, capability



class AssignmentProjectionTests(RelayServiceCase):
    def test_empty_workspace_has_no_assignment_projection(self):
        self.assertEqual(self.service.assignments(self.workspace), [])

    def test_projection_is_isolated_between_two_populated_workspaces(self):
        _, _, first_screen, first_resource, _ = self.approved()
        first_workspace = self.workspace
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces VALUES ('workspace-b',1,0)")
        self.workspace = "workspace-b"
        _, _, second_screen, second_resource, _ = self.approved()

        self.assertEqual(self.service.assignments(first_workspace), [
            {"resource_key": first_resource["id"], "screen_id": first_screen}])
        self.assertEqual(self.service.assignments(self.workspace), [
            {"resource_key": second_resource["id"], "screen_id": second_screen}])
        self.assertEqual(self.service.assignments("workspace-without-assignments"), [])

    def test_projection_returns_only_detached_resource_and_screen_ids(self):
        _, _, screen, resource, capability = self.approved()
        projection = self.service.assignments(self.workspace)
        expected = [{"resource_key": resource["id"], "screen_id": screen}]
        self.assertEqual(projection, expected)
        self.assertNotIn(capability, projection[0].values())

        projection[0]["screen_id"] = "changed-outside-the-service"
        projection.append({"resource_key": "external", "screen_id": "external"})
        self.assertEqual(self.service.assignments(self.workspace), expected)

    def test_multiple_resources_and_consumers_have_stable_pair_order(self):
        provider, _ = self.enrolled()
        consumer, _ = self.enrolled(("HDMI-2", "HDMI-1"))
        entries = [announcement("grafana"), announcement("metrics")]
        self.service.announce(provider, entries)
        resources = {row["resource_id"]: row for row in self.service.resources(self.workspace)}
        for entry in entries:
            self.service.enable(self.workspace, resources[entry["id"]]["id"], entry["digest"])
        pairs = [(resources[resource_id]["id"], consumer.outputs[output])
                 for resource_id in ("metrics", "grafana") for output in ("HDMI-2", "HDMI-1")]
        for resource_key, screen_id in sorted(pairs, reverse=True):
            self.service.assign(self.workspace, resource_key, screen_id)
        expected = [{"resource_key": resource_key, "screen_id": screen_id}
                    for resource_key, screen_id in sorted(pairs)]

        self.assertEqual(self.service.assignments(self.workspace), expected)
        self.assertEqual(self.service.assignments(self.workspace), expected)
        resource_key, screen_id = pairs[0]
        self.service.assign(self.workspace, resource_key, screen_id)
        self.assertEqual(self.service.assignments(self.workspace), expected)

    def test_unassignment_and_consumer_revocation_remove_only_their_pairs(self):
        _, _, first_screen, resource, _ = self.approved()
        second_consumer, _ = self.enrolled(("HDMI-2",))
        second_screen = second_consumer.outputs["HDMI-2"]
        self.service.assign(self.workspace, resource["id"], second_screen)

        self.service.unassign(self.workspace, resource["id"], first_screen)
        self.assertEqual(self.service.assignments(self.workspace), [
            {"resource_key": resource["id"], "screen_id": second_screen}])
        self.controller.revoke(self.workspace, second_screen)
        self.assertEqual(self.service.assignments(self.workspace), [])

    def test_provider_revocation_removes_its_assignment_projection(self):
        provider, _, _, _, _ = self.approved()
        self.controller.revoke(self.workspace, provider.outputs["DP-1"])
        self.assertEqual(self.service.assignments(self.workspace), [])

    def test_catalogue_removal_removes_its_assignment_projection(self):
        provider, _, _, _, _ = self.approved()
        self.service.announce(provider, [])
        self.assertEqual(self.service.assignments(self.workspace), [])


class CatalogueTests(RelayServiceCase):
    def test_first_catalogue_is_disabled_and_anchored_to_smallest_authenticated_output(self):
        link, _ = self.enrolled(("DP-2", "DP-1"))
        entry = announcement()
        self.assertTrue(self.service.announce(link, [entry]))
        row = self.row()
        self.assertEqual((row["owner_id"], row["workspace_id"]), (link.outputs["DP-1"], self.workspace))
        self.assertEqual((row["enabled"], row["generation"], row["approved_digest"]), (0, 1, ""))
        self.assertEqual(row["announced_digest"], entry["digest"])
        self.assertEqual(row["definition"], entry)
        self.assertRegex(row["host_label"], r"^[a-z2-7]{16}$")
        self.assertNotEqual(row["id"], entry["id"])
        self.assertEqual(link.of_type("welcome")[-1]["capabilities"], [])

    def test_reconnection_keeps_owner_host_approval_and_resource_generation(self):
        first, tokens = self.enrolled(("DP-2",))
        entry = announcement()
        self.service.announce(first, [entry])
        row = self.row()
        self.service.enable(self.workspace, row["id"], entry["digest"])
        self.hub.disconnect(first)
        recent, _ = self.enrolled(("AAA", "DP-2"), tokens=tokens)
        self.assertTrue(self.service.announce(recent, [entry]))
        resumed = self.row()
        self.assertEqual((resumed["id"], resumed["owner_id"], resumed["host_label"], resumed["generation"]),
                         (row["id"], row["owner_id"], row["host_label"], row["generation"]))
        self.assertEqual(resumed["enabled"], 1)
        self.assertNotEqual(recent.outputs["AAA"], resumed["owner_id"])

    def test_changed_definition_disables_and_stale_approval_is_conflict(self):
        link, _ = self.enrolled()
        original = announcement()
        self.service.announce(link, [original])
        row = self.row()
        self.service.enable(self.workspace, row["id"], original["digest"])
        changed = announcement(paths=["/d"])
        self.service.announce(link, [changed])
        current = self.row()
        self.assertEqual((current["enabled"], current["generation"]), (0, row["generation"] + 1))
        self.assertEqual(current["approved_digest"], original["digest"])
        with self.assertRaises(DisplayError) as raised:
            self.service.enable(self.workspace, row["id"], original["digest"])
        self.assertEqual((raised.exception.code, raised.exception.status), ("relay_definition_changed", 409))
        self.service.enable(self.workspace, row["id"], changed["digest"])
        self.assertEqual(self.row()["enabled"], 1)

    def test_removed_entry_and_reappearance_cannot_recover_approval_or_host(self):
        link, _ = self.enrolled()
        entry = announcement()
        self.service.announce(link, [entry])
        old = self.row()
        self.service.enable(self.workspace, old["id"], entry["digest"])
        self.service.announce(link, [])
        self.assertEqual(self.service.resources(self.workspace), [])
        self.service.announce(link, [entry])
        new = self.row()
        self.assertEqual(new["enabled"], 0)
        self.assertNotEqual((new["id"], new["host_label"]), (old["id"], old["host_label"]))

    def test_same_resource_name_on_two_providers_creates_two_disabled_rows(self):
        first, _ = self.enrolled(("DP-1",))
        second, _ = self.enrolled(("HDMI-1",))
        entry = announcement()
        self.service.announce(first, [entry])
        self.service.announce(second, [entry])
        rows = self.service.resources(self.workspace)
        self.assertEqual(len(rows), 2)
        self.assertEqual({row["owner_id"] for row in rows}, {first.outputs["DP-1"], second.outputs["HDMI-1"]})
        self.assertEqual(len({row["host_label"] for row in rows}), 2)

    def test_ambiguous_reconnection_does_not_merge_catalogues_or_close_control(self):
        first, first_tokens = self.enrolled(("DP-1",))
        second, second_tokens = self.enrolled(("HDMI-1",))
        entry = announcement()
        self.service.announce(first, [entry])
        self.service.announce(second, [entry])
        before = self.service.resources(self.workspace)
        merged, _ = self.enrolled(("DP-1", "HDMI-1"), tokens={**first_tokens, **second_tokens}, enrolment="")
        self.assertFalse(self.service.announce(merged, [entry]))
        self.assertEqual(self.service.resources(self.workspace), before)
        self.assertIsNone(merged.closed_with)
        self.assertEqual(len(merged.outputs), 2)

    def test_catalogue_limit_is_six_per_sliding_minute(self):
        link, _ = self.enrolled()
        for _ in range(6):
            self.assertTrue(self.service.announce(link, [announcement()]))
        with self.assertRaises(ProtocolError):
            self.service.announce(link, [])
        self.assertEqual(len(self.service.resources(self.workspace)), 1)
        self.clock.now += 59
        self.hub.handle_v2(link, {"protocol_version": 2, "type": "heartbeat"})
        self.clock.now += 1
        self.assertTrue(self.service.announce(link, []))

    def test_pending_link_or_unannounced_provider_capability_cannot_write_catalogue(self):
        link = FakeLink()
        self.hub.accept_v2(link, "198.51.100.22", docker_hello())
        with self.assertRaises(ProtocolError):
            self.service.announce(link, [announcement()])
        current, _ = self.enrolled()
        current.docker.hello = replace(current.docker.hello, connection_capabilities=())
        with self.assertRaises(ProtocolError):
            self.service.announce(current, [announcement()])
        self.assertEqual(self.service.resources(self.workspace), [])

    def test_invalid_catalogue_is_revalidated_before_database_or_public_projection(self):
        link, _ = self.enrolled()
        bad = {**announcement(), "host": "169.254.169.254"}
        with self.assertRaises(ProtocolError):
            self.service.announce(link, [bad])
        self.assertEqual(self.service.resources(self.workspace), [])

    def test_relay_secret_is_private_and_stable_for_the_instance(self):
        self.service
        path = self.directory / "relay.secret"
        self.assertEqual(len(path.read_bytes()), 32)
        self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
        before = path.read_bytes()
        Controller(self.directory, "https://control.example.test", "aa", clock=self.clock)
        self.assertEqual(path.read_bytes(), before)
        self.assertNotIn(before.hex(), repr(self.service))


class CapabilityTests(RelayServiceCase):
    def test_capability_uses_server_resource_id_and_returns_current_nonce_bound_authorization(self):
        provider, _, screen, row, capability = self.approved()
        self.assertRegex(capability, rf"^{screen}\.[0-9a-f]{{64}}$")
        access = self.service.verify_capability(row["host_label"], capability)
        self.assertIsNotNone(access)
        authorization = self.service.authorize(access)
        self.assertIs(authorization.link, provider)
        self.assertEqual((authorization.workspace_id, authorization.consumer_id, authorization.resource_key),
                         (self.workspace, screen, row["id"]))
        self.assertEqual(authorization.link_instance, provider.instance)
        self.assertNotEqual(authorization.link_instance, provider.docker.hello.instance)
        self.assertEqual(len(authorization.assignment_nonce), 32)
        self.assertTrue(self.service.is_current(authorization))
        self.assertNotIn(authorization.assignment_nonce.hex(), repr(authorization))
        self.assertNotIn(authorization.assignment_nonce.hex(), repr(access))

    def test_tampered_capability_or_other_host_does_not_authorize(self):
        _, _, _, row, capability = self.approved()
        for label, token in ((row["host_label"], capability[:-1] + ("0" if capability[-1] != "0" else "1")),
                             ("a" * 16, capability), (row["host_label"], "malformed"),
                             (row["host_label"], "x" * 10000), (row["host_label"], None)):
            with self.subTest(label=label, malformed=token is None):
                self.assertIsNone(self.service.verify_capability(label, token))

    def test_reassignment_invalidates_old_capability_access_and_reserved_authorization(self):
        from display_control.relay_broker import RelayFailure, RelayRequest
        _, _, screen, row, first = self.approved()
        access = self.service.verify_capability(row["host_label"], first)
        authorization = self.service.authorize(access)
        stream = self.hub.relay.open(authorization, RelayRequest())
        second = self.service.assign(self.workspace, row["id"], screen)
        self.assertNotEqual(first, second)
        self.assertIsNone(self.service.verify_capability(row["host_label"], first))
        self.assertIsNone(self.service.authorize(access))
        self.assertFalse(self.service.is_current(authorization))
        self.assertIsNotNone(self.service.verify_capability(row["host_label"], second))
        self.assertEqual(self.hub.relay.counts()["active"], 0)
        with self.assertRaises(RelayFailure):
            stream.wait_head()
        with self.assertRaises(RelayFailure):
            self.hub.relay.open(authorization, RelayRequest())

    def test_unassign_then_assign_never_resurrects_old_capacity(self):
        _, _, screen, row, first = self.approved()
        access = self.service.verify_capability(row["host_label"], first)
        self.service.unassign(self.workspace, row["id"], screen)
        self.assertIsNone(self.service.authorize(access))
        self.assertIsNone(self.service.verify_capability(row["host_label"], first))
        second = self.service.assign(self.workspace, row["id"], screen)
        self.assertNotEqual(first, second)
        self.assertIsNone(self.service.verify_capability(row["host_label"], first))

    def test_disable_increments_generation_and_old_capability_stays_dead_after_enable(self):
        _, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        self.service.disable(self.workspace, row["id"])
        self.assertIsNone(self.service.authorize(access))
        disabled = self.row()
        self.assertEqual(disabled["generation"], row["generation"] + 1)
        self.service.disable(self.workspace, row["id"])
        self.assertEqual(self.row()["generation"], disabled["generation"])
        self.service.enable(self.workspace, row["id"], row["announced_digest"])
        self.assertIsNone(self.service.verify_capability(row["host_label"], capability))

    def test_identically_named_resource_on_another_provider_cannot_use_grant(self):
        _, _, _, row, capability = self.approved()
        second, _ = self.enrolled(("VGA-1",))
        entry = announcement()
        self.service.announce(second, [entry])
        other = next(value for value in self.service.resources(self.workspace) if value["id"] != row["id"])
        self.service.enable(self.workspace, other["id"], entry["digest"])
        self.assertIsNone(self.service.verify_capability(other["host_label"], capability))

    def test_provider_retires_before_registry_finally_disconnect(self):
        provider, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        self.hub._retire_link(provider)
        self.assertTrue(any(link is provider for link in self.hub._links.values()))
        self.assertIsNone(self.service.authorize(access))
        self.assertIsNone(self.service.verify_capability(row["host_label"], capability))

    def test_provider_current_generation_and_catalogue_are_required(self):
        provider, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        provider.relay_catalogue.entries.clear()
        self.assertIsNone(self.service.authorize(access))
        self.service.announce(provider, [announcement()])
        self.assertIsNotNone(self.service.authorize(access))
        with self.controller._write() as db:
            db.execute("UPDATE displays SET generation=generation+1 WHERE id=? AND workspace_id=?",
                       (provider.outputs["DP-1"], self.workspace))
        self.assertIsNone(self.service.authorize(access))

    def test_cross_workspace_requests_are_uniformly_refused(self):
        _, _, screen, row, _ = self.approved()
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces VALUES ('workspace-b',1,0)")
        for operation in (lambda: self.service.assign("workspace-b", row["id"], screen),
                          lambda: self.service.enable("workspace-b", row["id"], row["announced_digest"]),
                          lambda: self.service.disable("workspace-b", row["id"]),
                          lambda: self.service.unassign("workspace-b", row["id"], screen)):
            with self.assertRaises(DisplayError) as raised:
                operation()
            self.assertEqual((raised.exception.code, raised.exception.status), ("relay_resource_unknown", 404))

    def test_lan_and_web_consumers_are_refused(self):
        import uuid
        _, _, _, row, _ = self.approved()
        for transport in ("lan", "web"):
            ident = str(uuid.uuid4())
            with self.controller._write() as db:
                db.execute("INSERT INTO displays "
                           "(id,agent_url,agent_fingerprint,display_id,label,ticket,state,transport,workspace_id) "
                           "VALUES (?,'','','fake','fake',?,'paired',?,?)",
                           (ident, str(uuid.uuid4()), transport, self.workspace))
            with self.assertRaises(DisplayError) as raised:
                self.service.assign(self.workspace, row["id"], ident)
            self.assertEqual(raised.exception.code, "relay_remote_required")


class LifecycleTests(RelayServiceCase):
    def active(self):
        from display_control.relay_broker import RelayRequest
        provider, consumer, screen, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        stream = self.hub.relay.open(self.service.authorize(access), RelayRequest())
        return provider, consumer, screen, row, capability, access, stream

    def assert_terminal(self, stream):
        from display_control.relay_broker import RelayFailure
        self.assertEqual(self.hub.relay.counts()["active"], 0)
        with self.assertRaises(RelayFailure):
            stream.wait_head()

    def test_provider_revoke_removes_dependents_and_terminates_consumer_flow(self):
        provider, _, screen, row, capability, _, stream = self.active()
        self.controller.revoke(self.workspace, provider.outputs["DP-1"])
        self.assert_terminal(stream)
        self.assertEqual(self.service.resources(self.workspace), [])
        self.assertIsNone(self.service.verify_capability(row["host_label"], capability))
        self.assertEqual(self.controller.row(self.workspace, screen)["transport"], "remote")
        with self.controller._db() as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM relay_assignments").fetchone()[0], 0)

    def test_consumer_revoke_terminates_flow_supplied_by_another_link(self):
        _, _, screen, row, capability, _, stream = self.active()
        self.controller.revoke(self.workspace, screen)
        self.assert_terminal(stream)
        self.assertEqual(len(self.service.resources(self.workspace)), 1)
        self.assertEqual(self.row()["enabled"], 1)
        self.assertIsNone(self.service.verify_capability(row["host_label"], capability))

    def test_provider_reenrolment_cannot_inherit_resource_approval(self):
        provider, _, _, old, capability, _, stream = self.active()
        token = self.hub.create_enrolment_token(self.workspace)
        recent = FakeLink()
        hello = replace(docker_hello(enrolment=token), agent_id=provider.agent_id,
                        connection_capabilities=(PROVIDE_CAPABILITY,))
        self.hub.accept_v2(recent, "198.51.100.22", hello)
        self.assert_terminal(stream)
        self.assertEqual(self.service.resources(self.workspace), [])
        self.assertIsNone(self.service.verify_capability(old["host_label"], capability))
        self.service.announce(recent, [announcement()])
        self.assertEqual(self.row()["enabled"], 0)
        self.assertNotEqual(self.row()["id"], old["id"])

    def test_restore_disables_resources_and_rotates_assignment_nonce(self):
        from display_control.restore import restore_invalidate
        _, _, screen, row, _, access, _ = self.active()
        old_nonce = access.nonce
        result = restore_invalidate(self.directory, clock=self.clock)
        self.assertEqual(result["schema_version"], 8)
        current = self.row()
        self.assertEqual((current["enabled"], current["generation"]), (0, row["generation"] + 1))
        self.assertEqual((current["id"], current["host_label"], current["definition"]),
                         (row["id"], row["host_label"], row["definition"]))
        with self.controller._db() as db:
            nonce = db.execute("SELECT nonce FROM relay_assignments WHERE workspace_id=? AND screen_id=?",
                               (self.workspace, screen)).fetchone()[0]
        self.assertNotEqual(nonce, old_nonce)
        self.assertEqual(len(nonce), 32)
        self.assertIsNone(self.service.authorize(access))
        # The command is offline; a test deliberately keeping the old process
        # alive cannot infer synchronous network cleanup in another process.
        self.hub.relay.sweep()

    def test_account_deletion_removes_relay_rows_and_cleans_workspace_flows(self):
        from display_control.account_commands import delete_account_rows
        _, _, _, _, _, _, stream = self.active()
        with self.controller._write() as db:
            db.execute("INSERT INTO users (id,email,password_hash,created_at,workspace_id) "
                       "VALUES ('relay-owner','relay-owner@example.test','unused',1,?)", (self.workspace,))
            deleted = delete_account_rows(db, "relay-owner", now=int(self.clock()))
        self.controller.cleanup_deleted_account(deleted)
        self.assert_terminal(stream)
        with self.controller._db() as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM relay_resources").fetchone()[0], 0)
            self.assertEqual(db.execute("SELECT COUNT(*) FROM relay_assignments").fetchone()[0], 0)

    def test_generation_and_output_must_both_match_the_prepared_binding(self):
        provider, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        with self.controller._write() as db:
            db.execute("UPDATE displays SET display_id='OTHER' WHERE id=? AND workspace_id=?",
                       (provider.outputs["DP-1"], self.workspace))
        self.assertIsNone(self.service.authorize(access))


class TransactionTests(RelayServiceCase):
    def reject_commit(self):
        from contextlib import contextmanager
        original = self.controller._write
        @contextmanager
        def rejected():
            with original() as db:
                yield db
                raise OSError("synthetic-commit-refused")
        return rejected

    def test_rejected_announcement_keeps_approved_definition_and_live_flow(self):
        from unittest.mock import patch
        from display_control.relay_broker import RelayRequest
        provider, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        stream = self.hub.relay.open(self.service.authorize(access), RelayRequest())
        with patch.object(self.controller, "_write", self.reject_commit()), self.assertRaises(OSError):
            self.service.announce(provider, [announcement(paths=["/d"])])
        self.assertEqual(self.row()["announced_digest"], row["announced_digest"])
        self.assertEqual(self.row()["enabled"], 1)
        self.assertIsNotNone(self.service.verify_capability(row["host_label"], capability))
        self.assertEqual(self.hub.relay.counts()["active"], 1)
        stream.close()

    def test_rejected_reassignment_does_not_rotate_nonce_or_cancel_flow(self):
        from unittest.mock import patch
        from display_control.relay_broker import RelayRequest
        _, _, screen, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        stream = self.hub.relay.open(self.service.authorize(access), RelayRequest())
        with patch.object(self.controller, "_write", self.reject_commit()), self.assertRaises(OSError):
            self.service.assign(self.workspace, row["id"], screen)
        self.assertIsNotNone(self.service.verify_capability(row["host_label"], capability))
        self.assertTrue(self.service.is_current(self.service.authorize(access)))
        self.assertEqual(self.hub.relay.counts()["active"], 1)
        stream.close()

    def test_rejected_revoke_rolls_back_dependencies_without_memory_invalidation(self):
        from unittest.mock import patch
        provider, _, _, row, capability = self.approved()
        before = self.service.resources(self.workspace)
        with patch.object(self.controller, "_write", self.reject_commit()), self.assertRaises(OSError):
            self.controller.revoke(self.workspace, provider.outputs["DP-1"])
        self.assertEqual(self.service.resources(self.workspace), before)
        self.assertIsNotNone(self.service.verify_capability(row["host_label"], capability))
        self.assertIs(self.hub._links[provider.outputs["DP-1"]], provider)

    def test_restore_failure_after_first_nonce_update_rolls_back_all_relay_state(self):
        from unittest.mock import patch
        from display_control.restore import RestoreError, restore_invalidate
        _, _, screen, row, capability = self.approved()
        second, _ = self.enrolled(("HDMI-2",))
        second_capability = self.service.assign(self.workspace, row["id"], second.outputs["HDMI-2"])
        before = self.service.resources(self.workspace)
        with patch("display_control.restore.secrets.token_bytes", side_effect=[b"x" * 32, OSError("synthetic")]):
            with self.assertRaises(RestoreError):
                restore_invalidate(self.directory, clock=self.clock)
        self.assertEqual(self.service.resources(self.workspace), before)
        self.assertIsNotNone(self.service.verify_capability(row["host_label"], capability))
        self.assertIsNotNone(self.service.verify_capability(row["host_label"], second_capability))
        with self.controller._db() as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM relay_assignments WHERE workspace_id=?",
                                        (self.workspace,)).fetchone()[0], 2)

    def test_resource_generation_ceiling_refuses_disable_and_restore_before_backup(self):
        from display_control.reader_protocol import MAX_SAFE_INTEGER
        from display_control.restore import RestoreError, restore_invalidate
        _, _, _, row, _ = self.approved()
        with self.controller._write() as db:
            db.execute("UPDATE relay_resources SET generation=? WHERE workspace_id=? AND id=?",
                       (MAX_SAFE_INTEGER, self.workspace, row["id"]))
        with self.assertRaises(DisplayError) as raised:
            self.service.disable(self.workspace, row["id"])
        self.assertEqual(raised.exception.code, "relay_generation_exhausted")
        backups = list(self.directory.glob("*.bak"))
        with self.assertRaises(RestoreError):
            restore_invalidate(self.directory, clock=self.clock)
        self.assertEqual(list(self.directory.glob("*.bak")), backups)
        self.assertEqual((self.row()["generation"], self.row()["enabled"]), (MAX_SAFE_INTEGER, 1))

    def test_deleting_one_workspace_preserves_other_workspace_resources_and_grants(self):
        from display_control.account_commands import delete_account_rows
        self.approved()
        first_workspace = self.workspace
        second_workspace = "workspace-b"
        with self.controller._write() as db:
            db.execute("INSERT INTO users (id,email,password_hash,created_at,workspace_id) "
                       "VALUES ('relay-owner','relay-owner@example.test','unused',1,?)", (first_workspace,))
            db.execute("INSERT INTO workspaces VALUES (?,1,0)", (second_workspace,))
        self.workspace = second_workspace
        _, _, _, second_row, capability = self.approved()
        before = self.service.resources(second_workspace)
        with self.controller._write() as db:
            deleted = delete_account_rows(db, "relay-owner", now=int(self.clock()))
        self.controller.cleanup_deleted_account(deleted)
        self.assertEqual(self.service.resources(first_workspace), [])
        self.assertEqual(self.service.resources(second_workspace), before)
        self.assertIsNotNone(self.service.verify_capability(second_row["host_label"], capability))


class ConfiguredPolicyTests(RelayServiceCase):
    def test_custom_control_port_is_rejected_by_controller_revalidation(self):
        import os
        from unittest.mock import patch
        from display_control.relay_service import RelayService
        provider, _ = self.enrolled()
        entry = announcement(url="http://192.168.1.20:9443/d")
        with patch.dict(os.environ, {"DISPLAY_SERVER_PORT": "9443"}):
            service = RelayService(self.hub)
        with self.assertRaises(ProtocolError):
            service.announce(provider, [entry])
        self.assertEqual(self.service.resources(self.workspace), [])


class AuthorizationRaceTests(RelayServiceCase):
    def test_reassignment_between_snapshot_and_reservation_cannot_publish_old_authorization(self):
        import threading
        from display_control.relay_broker import RelayFailure, RelayRequest
        provider, _, screen, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        authorization = self.service.authorize(access)
        checked, release = threading.Event(), threading.Event()
        original = self.hub.relay.is_current
        calls, streams, errors = [], [], []
        def delayed_snapshot(candidate):
            accepted = original(candidate)
            calls.append(accepted)
            if len(calls) == 1:
                checked.set()
                release.wait(2)
            return accepted
        self.hub.relay.is_current = delayed_snapshot
        def open_flow():
            try:
                streams.append(self.hub.relay.open(authorization, RelayRequest()))
            except Exception as error:
                errors.append(type(error).__name__)
        thread = threading.Thread(target=open_flow)
        thread.start()
        try:
            self.assertTrue(checked.wait(1))
            self.service.assign(self.workspace, row["id"], screen)
        finally:
            release.set()
            thread.join(2)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])
        self.assertEqual(calls, [True, False])
        self.assertEqual(provider.of_type("relay.request"), [])
        self.assertEqual(self.hub.relay.counts(), {"active": 0, "waiting": 0})
        with self.assertRaises(RelayFailure) as raised:
            streams[0].wait_head()
        self.assertEqual(raised.exception.code, "revoked")


class HostCollisionTests(RelayServiceCase):
    def test_host_collision_retries_without_replacing_approved_resource(self):
        import base64
        from unittest.mock import patch
        provider, _ = self.enrolled()
        entry = announcement()
        self.service.announce(provider, [entry])
        original = self.row()
        self.service.enable(self.workspace, original["id"], entry["digest"])
        collision = base64.b32decode(original["host_label"].upper())
        with patch("display_control.relay_service.secrets.token_bytes", side_effect=[collision, b"x" * 10]):
            self.assertTrue(self.service.announce(provider, [entry, announcement("nas")]))
        old = self.row()
        new = self.row("nas")
        self.assertEqual((old["id"], old["host_label"], old["enabled"]),
                         (original["id"], original["host_label"], 1))
        self.assertNotEqual(new["host_label"], old["host_label"])
        self.assertEqual(new["enabled"], 0)

    def test_five_collisions_roll_back_catalogue_and_keep_previous_approval(self):
        import base64
        from unittest.mock import patch
        provider, _ = self.enrolled()
        entry = announcement()
        self.service.announce(provider, [entry])
        original = self.row()
        self.service.enable(self.workspace, original["id"], entry["digest"])
        before = self.service.resources(self.workspace)
        collision = base64.b32decode(original["host_label"].upper())
        with patch("display_control.relay_service.secrets.token_bytes", return_value=collision):
            with self.assertRaises(DisplayError) as raised:
                self.service.announce(provider, [entry, announcement("nas")])
        self.assertEqual((raised.exception.code, raised.exception.status), ("relay_busy", 503))
        self.assertEqual(self.service.resources(self.workspace), before)
        self.assertEqual(set(provider.relay_catalogue.entries), {"grafana"})


class HostResolutionTests(RelayServiceCase):
    def resolve(self, access, host_label):
        resolve = getattr(self.service, "resolve", None)
        self.assertTrue(callable(resolve), "The HTTP facade needs host-bound current resolution")
        return resolve(access, host_label)

    def test_current_access_resolves_the_same_immutable_announcement_and_authorization(self):
        provider, _, screen, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        resolved = self.resolve(access, row["host_label"])
        self.assertIsNotNone(resolved)
        authorization, resource = resolved.authorization, resolved.announcement
        self.assertIs(authorization.link, provider)
        self.assertEqual((authorization.workspace_id, authorization.consumer_id,
                          authorization.resource_key, authorization.resource_id, authorization.generation),
                         (self.workspace, screen, row["id"], "grafana", 1))
        self.assertEqual(authorization.assignment_nonce, access.nonce)
        self.assertEqual(authorization.digest, row["announced_digest"])
        self.assertIsInstance(resource, ResourceAnnouncement)
        self.assertEqual((resource.scheme, resource.host, resource.port, resource.start,
                          resource.paths, resource.methods),
                         ("http", "192.168.1.20", 3000, "/d/kiosk", ("/",), ("GET", "HEAD")))
        self.assertEqual(resource.digest, authorization.digest)
        self.assertNotIn("192.168.1.20", repr(resolved))
        self.assertNotIn(access.nonce.hex(), repr(resolved))
        with self.assertRaises(FrozenInstanceError):
            resolved.announcement = None

    def test_cookie_access_for_one_approved_host_is_refused_on_another_approved_host(self):
        provider, _, screen, first, capability = self.approved()
        access = self.service.verify_capability(first["host_label"], capability)
        other_entry = announcement("nas", url="http://192.168.1.30:3000/board")
        self.service.announce(provider, [announcement(), other_entry])
        other = self.row("nas")
        self.service.enable(self.workspace, other["id"], other_entry["digest"])
        other_capability = self.service.assign(self.workspace, other["id"], screen)
        other_access = self.service.verify_capability(other["host_label"], other_capability)
        self.assertIsNotNone(self.resolve(access, first["host_label"]))
        self.assertIsNotNone(self.resolve(other_access, other["host_label"]))
        self.assertIsNone(self.resolve(access, other["host_label"]))
        self.assertIsNone(self.resolve(other_access, first["host_label"]))

    def test_malformed_access_or_host_is_refused_without_an_exception(self):
        _, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        for host in (None, 0, [], "", row["host_label"] + ".example.test",
                     row["host_label"] + ":443", "A" + row["host_label"][1:]):
            with self.subTest(host_type=type(host).__name__):
                self.assertIsNone(self.resolve(access, host))
        for malformed in (None, object(), replace(access, generation=True),
                          replace(access, nonce=b"x" * 31), replace(access, nonce=bytearray(32))):
            with self.subTest(access_type=type(malformed).__name__):
                self.assertIsNone(self.resolve(malformed, row["host_label"]))

    def test_reassignment_revalidates_the_nonce_for_every_host_resolution(self):
        _, _, screen, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        self.assertIsNotNone(self.resolve(access, row["host_label"]))
        fresh_capability = self.service.assign(self.workspace, row["id"], screen)
        self.assertIsNone(self.resolve(access, row["host_label"]))
        fresh = self.service.verify_capability(row["host_label"], fresh_capability)
        self.assertIsNotNone(self.resolve(fresh, row["host_label"]))

    def test_disable_then_reapproval_cannot_resurrect_a_previous_cookie_generation(self):
        _, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        self.assertIsNotNone(self.resolve(access, row["host_label"]))
        self.service.disable(self.workspace, row["id"])
        self.assertIsNone(self.resolve(access, row["host_label"]))
        self.service.enable(self.workspace, row["id"], row["announced_digest"])
        self.assertIsNone(self.resolve(access, row["host_label"]))

    def test_catalogue_digest_is_rechecked_without_reusing_an_old_authorization(self):
        provider, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        resolved = self.resolve(access, row["host_label"])
        self.assertIsNotNone(resolved)
        changed = parse_announcement(announcement(paths=["/d"]))
        provider.relay_catalogue.entries["grafana"] = changed
        self.assertEqual(self.row()["enabled"], 1)
        self.assertIsNone(self.resolve(access, row["host_label"]))
        self.assertEqual(resolved.announcement.paths, ("/",))
        self.assertEqual(resolved.announcement.digest, row["announced_digest"])

    def test_retired_provider_cannot_resolve_during_registry_cleanup_grace(self):
        provider, _, _, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        self.assertIsNotNone(self.resolve(access, row["host_label"]))
        self.hub._retire_link(provider)
        self.assertTrue(any(link is provider for link in self.hub._links.values()))
        self.assertIsNone(self.resolve(access, row["host_label"]))

    def test_consumer_revocation_refuses_resolution_while_provider_stays_attached(self):
        provider, _, screen, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        self.assertIsNotNone(self.resolve(access, row["host_label"]))
        self.controller.revoke(self.workspace, screen)
        self.assertIs(self.hub._links[provider.outputs["DP-1"]], provider)
        self.assertIsNone(self.resolve(access, row["host_label"]))

    def test_resolution_reserved_before_reassignment_cannot_publish_a_stale_flow(self):
        from display_control.relay_broker import RelayFailure, RelayRequest
        provider, _, screen, row, capability = self.approved()
        access = self.service.verify_capability(row["host_label"], capability)
        resolved = self.resolve(access, row["host_label"])
        self.service.assign(self.workspace, row["id"], screen)
        with self.assertRaises(RelayFailure) as raised:
            self.hub.relay.open(resolved.authorization, RelayRequest())
        self.assertEqual(raised.exception.code, "revoked")
        self.assertEqual(provider.of_type("relay.request"), [])
