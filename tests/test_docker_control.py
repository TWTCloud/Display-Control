"""Docker v2 domain behavior through the same authenticated registry as v1."""

import json
import sqlite3
import tempfile
import uuid
from contextlib import contextmanager
from pathlib import Path
from unittest import TestCase
from unittest.mock import patch

from display_control.common import DisplayError
from display_control.entitlements import WorkspaceLimits
from display_control.reader_protocol import CONTROLLER_MESSAGES, decode, encode, parse_hello
from display_control.remote import Hello, ProtocolError
from display_control.server import Controller, create_server_app
from support import Clock, FakeLink, login


CAPABILITIES = ("content.navigate", "content.reload", "display.power.on", "display.power.off")


def docker_hello(outputs=("DP-1",), *, tokens=None, enrolment="", applied=0,
                 instance=None, capabilities=CAPABILITIES):
    message = {"protocol_version": 2, "type": "hello", "protocol_minor": 0,
               "client_kind": "docker", "application_version": "test-app",
               "build_id": "test-build", "instance": instance or str(uuid.uuid4()),
               "agent_id": str(uuid.uuid4()), "hostname": "synthetic-docker",
               "surfaces": [{"output": output, "capabilities": list(capabilities),
                             "applied_revision": applied,
                             **({"screen_token": tokens[output]} if tokens and output in tokens else {})}
                            for output in outputs]}
    if enrolment:
        message["enrolment_token"] = enrolment
    return parse_hello(message)


class DockerControlTests(TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.clock = Clock()
        self.controller = Controller(Path(directory.name), "https://control.example.test", "aa",
                                     clock=self.clock)
        self.app = create_server_app(self.controller, "synthetic-admin-password",
                                     public_url="https://control.example.test")
        self.hub = self.controller.remote
        self.hub.v2.clock = self.clock
        self.workspace = self.controller.origin_workspace()

    def accept(self, link, hello):
        self.assertTrue(callable(getattr(self.hub, "accept_v2", None)),
                        "The shared remote registry has no authenticated Docker v2 entry point")
        return self.hub.accept_v2(link, "198.51.100.21", hello)

    def enrolled(self, outputs=("DP-1",), **options):
        token = self.hub.create_enrolment_token(self.workspace)
        link = FakeLink()
        hello = docker_hello(outputs, enrolment=token, **options)
        self.accept(link, hello)
        tokens = {screen["output"]: screen["screen_token"]
                  for screen in link.of_type("enrolled")[0]["screens"]}
        return link, hello, tokens

    def handle(self, link, kind, **fields):
        self.hub.handle_v2(link, json.loads(encode(kind, **fields)))

    def receipts(self):
        with self.controller._db() as db:
            return [dict(row) for row in db.execute("SELECT * FROM commands ORDER BY rowid")]

    def test_enrolment_authenticates_outputs_before_welcome_and_snapshot(self):
        link, _, _ = self.enrolled(("DP-1", "HDMI-1"))
        rows = self.controller.rows(self.workspace)
        self.assertEqual(len(rows), 2)
        self.assertEqual({row["protocol_major"] for row in rows}, {2})
        self.assertEqual({row["application_version"] for row in rows}, {"test-app"})
        welcome = link.of_type("welcome")[-1]
        self.assertEqual(welcome["admin_origin"], "https://control.example.test")
        self.assertEqual({surface["surface_id"] for surface in welcome["surfaces"]},
                         {row["id"] for row in rows})
        self.assertTrue(all(surface["generation"] >= 2 for surface in welcome["surfaces"]))
        self.assertEqual(len(link.of_type("snapshot")[-1]["surfaces"]), 2)
        self.assertFalse(welcome.get("capabilities"))

    def test_pending_code_exposes_only_pairing_information_until_claim(self):
        link = FakeLink()
        self.accept(link, docker_hello())
        self.assertEqual(self.controller.rows(self.workspace), [])
        self.assertEqual(link.of_type("welcome"), [])
        self.assertEqual(link.of_type("snapshot"), [])
        code = link.of_type("code")[0]
        self.assertEqual(code["admin_origin"], "https://control.example.test")
        self.hub.claim(self.workspace, code["code"])
        self.assertEqual(len(link.of_type("welcome")), 1)
        self.assertEqual(len(link.of_type("snapshot")), 1)

    def test_v1_and_v2_replace_each_other_in_the_same_registry(self):
        first, _, tokens = self.enrolled()
        ident = next(iter(first.outputs.values()))
        first_generation = self.controller.row(self.workspace, ident)["generation"]
        legacy = FakeLink()
        self.hub.accept(legacy, "198.51.100.22",
                        Hello(str(uuid.uuid4()), "legacy", ("DP-1",), tokens, ""))
        self.assertIs(self.hub._links[ident], legacy)
        self.assertEqual(first.closed_with, "replaced")
        legacy_row = self.controller.row(self.workspace, ident)
        self.assertEqual(legacy_row["protocol_major"], 1)
        self.assertGreater(legacy_row["generation"], first_generation)
        recent = FakeLink()
        self.accept(recent, docker_hello(tokens=tokens))
        self.assertIs(self.hub._links[ident], recent)
        self.assertEqual(legacy.closed_with, "replaced")
        self.assertGreater(self.controller.row(self.workspace, ident)["generation"],
                           legacy_row["generation"])

    def test_invalid_applied_revision_does_not_consume_enrolment_or_publish(self):
        token = self.hub.create_enrolment_token(self.workspace)
        link = FakeLink()
        with self.assertRaises(ProtocolError):
            self.accept(link, docker_hello(enrolment=token, applied=10))
        self.assertEqual(self.controller.rows(self.workspace), [])
        self.assertEqual(link.of_type("enrolled"), [])
        self.assertEqual(link.of_type("welcome"), [])
        with self.controller._db() as db:
            self.assertIsNone(db.execute("SELECT used_at FROM enrolment_tokens").fetchone()[0])

    def test_quota_refusal_is_serializable_and_does_not_consume_the_token(self):
        self.hub.entitlements = WorkspaceLimits(self.controller.db_path, 0)
        token = self.hub.create_enrolment_token(self.workspace)
        link = FakeLink()
        self.accept(link, docker_hello(enrolment=token))
        error = link.of_type("error")[0]
        self.assertEqual(error["code"], "screen_limit_reached")
        self.assertEqual(decode(encode("error", **error), CONTROLLER_MESSAGES)["code"],
                         "screen_limit_reached")
        self.assertEqual(link.of_type("welcome"), [])
        with self.controller._db() as db:
            self.assertIsNone(db.execute("SELECT used_at FROM enrolment_tokens").fetchone()[0])

    def test_refresh_requires_one_committed_receipt_before_its_grant_and_result(self):
        link, _, _ = self.enrolled()
        ident = link.outputs["DP-1"]
        self.controller.command(self.workspace, ident, "url", "https://content.example.test/")
        generation = self.controller.row(self.workspace, ident)["generation"]
        self.handle(link, "state_ack", output="DP-1", generation=generation, revision=1, status="applied")
        command = self.controller.command(self.workspace, ident, "refresh")
        self.assertEqual((command["action"], command["status"], command["target_revision"]),
                         ("reload_content", "pending", 1))
        self.assertEqual(link.of_type("command")[-1]["command_id"], command["command_id"])
        receipt = {"output": "DP-1", "generation": generation, "command_id": command["command_id"]}
        observed = []
        original_send = link.send

        def observe(kind, **fields):
            if kind == "execute_grant":
                observed.append(self.receipts()[0]["status"])
            original_send(kind, **fields)

        with patch.object(link, "send", side_effect=observe):
            self.handle(link, "command_received", **receipt)
            self.handle(link, "command_received", **receipt)
        self.assertEqual(observed, ["received"])
        self.assertEqual(len(link.of_type("execute_grant")), 1)
        self.handle(link, "command_result", **receipt, status="applied")
        self.handle(link, "command_result", **receipt, status="applied")
        self.assertEqual(self.hub.last_refresh(self.workspace, ident)["status"], "applied")
        self.assertEqual(self.controller.row(self.workspace, ident)["applied_revision"], 1)
        with self.assertRaises(DisplayError) as caught:
            self.handle(link, "command_result", **receipt, status="failed")
        self.assertEqual(caught.exception.code, "command_conflict")
        self.assertEqual(self.receipts()[0]["status"], "applied")

    def test_failed_takeover_commit_preserves_the_old_receiver_and_generation(self):
        old, _, tokens = self.enrolled()
        ident = old.outputs["DP-1"]
        before = self.controller.row(self.workspace, ident)
        write = self.controller._write

        @contextmanager
        def failed_commit():
            with write() as db:
                yield db
                raise sqlite3.OperationalError("synthetic commit failure")

        new = FakeLink()
        with patch.object(self.controller, "_write", failed_commit), self.assertRaises(sqlite3.OperationalError):
            self.accept(new, docker_hello(tokens=tokens))
        self.assertIs(self.hub._links[ident], old)
        self.assertIsNone(old.closed_with)
        self.assertEqual(self.controller.row(self.workspace, ident), before)
        self.assertEqual(new.outputs, {})
        self.assertEqual(new.of_type("welcome"), [])

    def test_failed_command_commit_does_not_publish_a_grant(self):
        link, _, _ = self.enrolled()
        ident = link.outputs["DP-1"]
        command = self.controller.command(self.workspace, ident, "refresh")
        write = self.controller._write

        @contextmanager
        def failed_commit():
            with write() as db:
                yield db
                raise sqlite3.OperationalError("synthetic commit failure")

        with patch.object(self.controller, "_write", failed_commit), self.assertRaises(sqlite3.OperationalError):
            self.handle(link, "command_received", output="DP-1", generation=command["generation"],
                        command_id=command["command_id"])
        self.assertEqual(link.of_type("execute_grant"), [])
        self.assertEqual(self.receipts()[0]["status"], "pending")

    def test_old_generation_cannot_complete_a_command_after_a_v1_takeover(self):
        old, _, tokens = self.enrolled()
        ident = old.outputs["DP-1"]
        command = self.controller.command(self.workspace, ident, "refresh")
        self.handle(old, "command_received", output="DP-1", generation=command["generation"],
                    command_id=command["command_id"])
        legacy = FakeLink()
        self.hub.accept(legacy, "198.51.100.22",
                        Hello(str(uuid.uuid4()), "legacy", ("DP-1",), tokens, ""))
        with self.assertRaises(ProtocolError):
            self.handle(old, "command_result", output="DP-1", generation=command["generation"],
                        command_id=command["command_id"], status="applied")
        self.assertEqual(self.receipts()[0]["status"], "unknown")

    def test_restore_reconciliation_is_consumed_once_by_an_authenticated_output(self):
        old, _, tokens = self.enrolled()
        ident = old.outputs["DP-1"]
        with self.controller._write() as db:
            db.execute("UPDATE displays SET restore_pending=1 WHERE id=? AND workspace_id=?",
                       (ident, self.workspace))
        restored = FakeLink()
        self.accept(restored, docker_hello(tokens=tokens, applied=10))
        row = self.controller.row(self.workspace, ident)
        self.assertEqual((row["revision"], row["restore_pending"], row["applied_revision"]), (11, 0, 10))
        self.assertEqual(restored.of_type("snapshot")[0]["surfaces"][0]["revision"], 11)
        with self.assertRaises(ProtocolError):
            self.accept(FakeLink(), docker_hello(tokens=tokens, applied=12))
        self.assertIs(self.hub._links[ident], restored)
        self.assertIsNone(restored.closed_with)

    def test_mixed_tokens_never_attach_or_disclose_a_second_workspace(self):
        first, _, tokens_a = self.enrolled()
        other = str(uuid.uuid4())
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces (id,created_at,lan_access) VALUES (?,?,0)",
                       (other, int(self.clock())))
        second = FakeLink()
        token = self.hub.create_enrolment_token(other)
        self.accept(second, docker_hello(("HDMI-1",), enrolment=token))
        tokens_b = {item["output"]: item["screen_token"] for item in second.of_type("enrolled")[0]["screens"]}
        combined = FakeLink()
        self.accept(combined, docker_hello(("DP-1", "HDMI-1"), tokens={**tokens_a, **tokens_b}))
        self.assertEqual(set(combined.outputs), {"DP-1"})
        self.assertEqual(combined.refused, 1)
        self.assertEqual(combined.of_type("revoked"), [{"output": "HDMI-1"}])
        self.assertNotIn(next(iter(second.outputs.values())), repr(combined.sent))
        self.assertIs(self.hub._links[next(iter(second.outputs.values()))], second)
        self.assertEqual(first.closed_with, "replaced")

    def test_late_receipt_expires_without_a_grant_while_heartbeats_remain_valid(self):
        link, _, _ = self.enrolled()
        command = self.controller.command(self.workspace, link.outputs["DP-1"], "refresh")
        self.clock.now += 59
        self.handle(link, "heartbeat")
        self.clock.now += 32
        with self.assertRaises(DisplayError) as caught:
            self.handle(link, "command_received", output="DP-1", generation=command["generation"],
                        command_id=command["command_id"])
        self.assertEqual(caught.exception.code, "command_conflict")
        self.assertEqual(self.receipts()[0]["status"], "expired")
        self.assertEqual(link.of_type("execute_grant"), [])

    def test_new_capabilities_gate_actions_and_are_not_inferred_from_docker(self):
        link, _, _ = self.enrolled(capabilities=("content.navigate", "relay.http.provide", "player.reload"))
        ident = link.outputs["DP-1"]
        welcome = link.of_type("welcome")[0]
        self.assertEqual(welcome["surfaces"][0]["capabilities"], ["content.navigate"])
        self.assertEqual(welcome["capabilities"], [])
        for action, value in (("power", "off"), ("refresh", "")):
            with self.subTest(action=action), self.assertRaises(DisplayError) as caught:
                self.controller.command(self.workspace, ident, action, value)
            self.assertEqual(caught.exception.code, "capability_missing")
        self.assertNotIn("power", link.of_type("snapshot")[0]["surfaces"][0])

    def test_pairing_capacity_refusal_preserves_authenticated_outputs_and_retries_later(self):
        old, _, tokens = self.enrolled()
        ident = old.outputs["DP-1"]
        new = FakeLink()
        with patch("display_control.remote_hub.MAX_PENDING", 0):
            try:
                self.accept(new, docker_hello(("DP-1", "HDMI-1"), tokens=tokens))
            except ProtocolError as error:
                self.fail(f"A pending output must not reject an authenticated connection: {error.code}")
            self.assertIs(self.hub._links[ident], new)
            self.assertEqual(new.of_type("code"), [])
            self.assertEqual(new.of_type("error"), [{"code": "too_many_pending"}])
            self.handle(new, "heartbeat")
            self.assertIs(self.hub._links[ident], new)
        self.handle(new, "heartbeat")
        self.assertEqual(len(new.of_type("code")), 1)
        self.assertEqual(new.of_type("code")[0]["output"], "HDMI-1")
        self.assertEqual(self.controller.rows(self.workspace)[0]["id"], ident)
        self.assertEqual(len(self.controller.rows(self.workspace)), 1)

    def test_replaced_connection_codes_cannot_be_claimed_before_disconnect_callback(self):
        _, _, tokens = self.enrolled()
        waiting = FakeLink()
        self.accept(waiting, docker_hello(("DP-1", "HDMI-1"), tokens=tokens))
        code = waiting.of_type("code")[0]["code"]
        newest = FakeLink()
        self.accept(newest, docker_hello(tokens=tokens))
        self.assertEqual(waiting.closed_with, "replaced")
        self.assertIsNone(self.hub.find_request(code))
        with self.assertRaises(DisplayError) as caught:
            self.hub.claim(self.workspace, code)
        self.assertEqual(caught.exception.code, "invalid_enrolment_code")
        self.assertEqual(len(self.controller.rows(self.workspace)), 1)
        self.assertEqual(waiting.of_type("enrolled"), [])

    def test_dashboard_offers_only_negotiated_v2_actions(self):
        link, _, _ = self.enrolled(capabilities=("content.navigate",))
        ident = link.outputs["DP-1"]
        browser = self.app.test_client()
        self.assertEqual(login(browser, "synthetic-admin-password").status_code, 302)
        page = browser.get("/").text
        self.assertIn(f'action="/displays/{ident}/url"', page)
        self.assertNotIn(f'action="/displays/{ident}/power"', page)
        self.assertNotIn(f'action="/displays/{ident}/refresh"', page)
        self.assertIn("Rendu du contenu non vérifié", page)

    def test_dashboard_shows_pending_refresh_without_claiming_execution(self):
        link, _, _ = self.enrolled()
        self.controller.command(self.workspace, link.outputs["DP-1"], "refresh")
        browser = self.app.test_client()
        self.assertEqual(login(browser, "synthetic-admin-password").status_code, 302)
        page = browser.get("/").text
        self.assertIn("Rafraîchissement en attente.", page)
        self.assertNotIn("Rafraîchissement confirmé par l’agent.", page)

    def test_last_refresh_expires_pending_while_the_output_is_offline(self):
        link, _, _ = self.enrolled()
        ident = link.outputs["DP-1"]
        self.controller.command(self.workspace, ident, "refresh")
        self.hub.disconnect(link)
        self.clock.now += 91
        self.assertEqual(self.hub.last_refresh(self.workspace, ident)["status"], "expired")
        browser = self.app.test_client()
        self.assertEqual(login(browser, "synthetic-admin-password").status_code, 302)
        self.assertIn("Rafraîchissement expiré.", browser.get("/").text)

    def test_last_refresh_marks_missing_result_unknown_while_the_output_is_offline(self):
        link, _, _ = self.enrolled()
        ident = link.outputs["DP-1"]
        command = self.controller.command(self.workspace, ident, "refresh")
        self.handle(link, "command_received", output="DP-1", generation=command["generation"],
                    command_id=command["command_id"])
        self.hub.disconnect(link)
        self.clock.now += 121
        self.assertEqual(self.hub.last_refresh(self.workspace, ident)["status"], "unknown")

    def test_v2_presence_uses_its_monotonic_lease_when_server_wall_time_jumps(self):
        monotonic = Clock(1000)
        self.hub.v2.clock = monotonic
        link, _, _ = self.enrolled()
        ident = link.outputs["DP-1"]
        self.clock.now += 3600
        self.assertTrue(self.hub.online(ident))
        monotonic.now += 60
        self.assertFalse(self.hub.online(ident))
