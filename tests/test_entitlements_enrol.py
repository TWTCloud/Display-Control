"""6a : transactions réelles et conservation des écrans, jetons et demandes."""

import os
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

from display_control.common import DisplayError
from display_control.entitlements import WorkspaceLimits, set_plan
from display_control.entitlement_schema import migrate_plan_period
from display_control.remote_hub import RemoteHub
from display_control.remote import ENROLMENT_TOKEN_SECONDS
from display_control import schema
from display_control.server import Controller, create_server_app
from display_control.security import token_hash
from support import FakeLink, csrf_of, login, login_as, two_workspaces, wait_until
from test_remote_hub import HubCase, IP, hello
from test_isolation import PACKAGE, SqlStatements
import ast
import re


class AtomicEnrolmentTests(HubCase):
    def test_default_allows_fifty_screens_per_enrolment_path_without_plan_reads_or_logs(self):
        with self.controller._db() as db:
            db.execute("DROP TABLE workspace_plans")
        with self.assertNoLogs("display_control.entitlements"):
            for _ in range(50):
                self.enrol()
                waiting = FakeLink()
                self.hub.accept(waiting, IP, hello())
                self.hub.claim(self.origin, waiting.of_type("code")[0]["code"])
        self.assertEqual(len(self.controller.rows(self.origin)), 100)
    def fail_second_output(self):
        with self.controller._db() as db:
            db.execute("""CREATE TRIGGER fail_output BEFORE INSERT ON displays
                WHEN NEW.display_id = 'HDMI-2'
                BEGIN SELECT RAISE(ABORT, 'synthetic insert failure'); END""")

    def test_failed_batch_restores_rows_token_and_links_before_any_external_effect(self):
        old, message = self.enrol(["HDMI-1", "HDMI-2"])
        before = self.controller.rows(self.origin)
        token = self.hub.create_enrolment_token(self.origin)
        new = FakeLink()
        self.fail_second_output()
        error = None
        try:
            self.hub.accept(new, IP, hello(["HDMI-1", "HDMI-2"], enrolment=token,
                                           agent_id=message.agent_id))
        except Exception as caught:
            error = caught
        self.assertEqual(self.controller.rows(self.origin), before)
        self.assertIsNone(old.closed_with)
        self.assertEqual(new.outputs, {})
        self.assertEqual(new.of_type("enrolled"), [])
        with self.controller._db() as db:
            self.assertIsNone(db.execute("SELECT used_at FROM enrolment_tokens WHERE id_hash=?",
                                         (token_hash(token),)).fetchone()[0])
            db.execute("DROP TRIGGER fail_output")
        # The token path returns an error frame, rather than counting an auth failure.
        self.assertIsNone(error)
        self.assertEqual(new.of_type("error")[-1]["code"], "entitlements_unavailable")
        self.assertEqual(new.refused, 0)
        retried = FakeLink()
        self.assertEqual(self.hub.accept(retried, IP, hello(
            ["HDMI-1", "HDMI-2"], enrolment=token, agent_id=message.agent_id)), 0)
        self.assertEqual(len(retried.outputs), 2)

    def test_code_survives_an_insert_error_and_can_be_confirmed_again(self):
        link = FakeLink()
        self.hub.accept(link, IP, hello(["HDMI-2"]))
        code = link.of_type("code")[0]["code"]
        self.fail_second_output()
        error = None
        try:
            self.hub.claim(self.origin, code)
        except Exception as caught:
            error = caught
        self.assertIsNotNone(self.hub.find_request(code))
        self.assertEqual(self.controller.rows(self.origin), [])
        self.assertEqual(link.of_type("enrolled"), [])
        self.assertIsInstance(error, DisplayError)
        self.assertEqual((error.code, error.status), ("entitlements_unavailable", 503))
        with self.controller._db() as db:
            db.execute("DROP TRIGGER fail_output")
        self.hub.claim(self.origin, code)
        self.assertIsNone(self.hub.find_request(code))

    def test_links_observe_only_the_committed_batch(self):
        observations = []
        controller, workspace = self.controller, self.origin

        class ObservedLink(FakeLink):
            def send(self, kind, **fields):
                if kind in ("enrolled", "state"):
                    observations.append(len(controller.rows(workspace)))
                super().send(kind, **fields)

        link = ObservedLink()
        token = self.hub.create_enrolment_token(self.origin)
        self.hub.accept(link, IP, hello(["HDMI-1", "HDMI-2"], enrolment=token))
        self.assertEqual(observations, [2, 2, 2])


class QuotaEnrolmentTests(HubCase):
    def setUp(self):
        super().setUp()
        self.policy = WorkspaceLimits(self.controller.db_path, 2)
        self.hub = RemoteHub(self.controller, self.controller.public_url, entitlements=self.policy)
        self.controller.remote = self.hub

    def test_token_refusal_does_not_consume_it_or_open_a_code(self):
        self.enrol(["HDMI-1", "HDMI-2"])
        token = self.hub.create_enrolment_token(self.origin)
        link = FakeLink()
        message = hello(enrolment=token)
        self.assertEqual(self.hub.accept(link, IP, message), 0)
        self.assertEqual(link.refused, 0)
        self.assertEqual(link.of_type("error"), [{"code": "screen_limit_reached"}])
        self.assertEqual(link.of_type("code"), [])
        with self.controller._db() as db:
            self.assertIsNone(db.execute("SELECT used_at FROM enrolment_tokens WHERE id_hash=?",
                                         (token_hash(token),)).fetchone()[0])
        set_plan(self.controller.db_path, self.origin, 3)
        self.hub.accept(link, IP, message)
        self.assertEqual(len(self.controller.rows(self.origin)), 3)

    def test_three_output_batch_cannot_partially_fill_two_slots(self):
        token = self.hub.create_enrolment_token(self.origin)
        link = FakeLink()
        self.hub.accept(link, IP, hello(["HDMI-1", "HDMI-2", "DP-1"], enrolment=token))
        self.assertEqual(self.controller.rows(self.origin), [])
        self.assertEqual(link.outputs, {})
        self.assertEqual(link.of_type("enrolled"), [])
        with self.controller._db() as db:
            self.assertIsNone(db.execute("SELECT used_at FROM enrolment_tokens WHERE id_hash=?",
                                         (token_hash(token),)).fetchone()[0])

    def mixed_refusal(self):
        existing, message = self.enrol()
        set_plan(self.controller.db_path, self.origin, 1)
        token = self.hub.create_enrolment_token(self.origin)
        mixed = FakeLink()
        self.hub.accept(mixed, IP, hello(
            ["VGA-1", "HDMI-1"], agent_id=message.agent_id,
            tokens={"VGA-1": self.screens(existing)[0]["screen_token"]}, enrolment=token))
        self.assertEqual(len(mixed.outputs), 1)
        self.assertEqual(mixed.of_type("code"), [])
        return mixed

    def test_mixed_link_retries_a_refused_new_output_without_disconnecting_its_existing_one(self):
        mixed = self.mixed_refusal()
        set_plan(self.controller.db_path, self.origin, 2)
        for _ in range(3):
            self.hub.heartbeat(mixed)
        self.assertEqual(len(self.controller.rows(self.origin)), 2)
        self.assertEqual(set(mixed.outputs), {"VGA-1", "HDMI-1"})
        self.assertIsNone(mixed.closed_with)
        self.assertEqual(mixed.of_type("revoked"), [])

    def test_mixed_retry_never_extends_the_expired_credential_or_disconnects_a_served_screen(self):
        mixed = self.mixed_refusal()
        self.clock.now += ENROLMENT_TOKEN_SECONDS + 1
        set_plan(self.controller.db_path, self.origin, 2)
        self.hub.heartbeat(mixed)
        self.assertEqual(len(self.controller.rows(self.origin)), 1)
        self.assertIsNone(mixed.closed_with)
        self.assertEqual(mixed.of_type("error")[-1]["code"], "enrolment_token_invalid")
        errors = len(mixed.of_type("error"))
        self.hub.heartbeat(mixed)
        self.assertEqual(len(mixed.of_type("error")), errors)

    def test_mixed_link_retries_when_the_plan_source_returns_and_discards_credentials_on_disconnect(self):
        existing, message = self.enrol()
        token = self.hub.create_enrolment_token(self.origin)
        with self.controller._db() as db:
            db.execute("DROP TABLE workspace_plans")
        mixed = FakeLink()
        self.hub.accept(mixed, IP, hello(
            ["VGA-1", "HDMI-1"], agent_id=message.agent_id,
            tokens={"VGA-1": self.screens(existing)[0]["screen_token"]}, enrolment=token))
        self.assertEqual(mixed.of_type("error")[-1]["code"], "entitlements_unavailable")
        with self.controller._db() as db:
            schema.STEPS[2](db, int(self.clock()))
            migrate_plan_period(db, int(self.clock()))
        self.hub.heartbeat(mixed)
        self.assertEqual(len(mixed.outputs), 2)
        self.assertIsNone(mixed.closed_with)
        self.hub.disconnect(mixed)
        self.assertIsNone(mixed._enrolment_retry)

    def test_lowering_limit_does_not_affect_existing_reconnection_or_commands(self):
        existing, message = self.enrol(["HDMI-1", "HDMI-2"])
        screens = self.screens(existing)
        set_plan(self.controller.db_path, self.origin, 0)
        self.assertIsNone(existing.closed_with)
        reconnect = FakeLink()
        self.hub.accept(reconnect, IP, hello(
            ["HDMI-1", "HDMI-2"], agent_id=message.agent_id,
            tokens={screen["output"]: screen["screen_token"] for screen in screens}))
        self.assertEqual(len(reconnect.outputs), 2)
        self.assertEqual(reconnect.of_type("revoked"), [])
        ident = self.ident("HDMI-1")
        self.controller.command(self.origin, ident, "url", "https://content.example.test/")
        self.controller.command(self.origin, ident, "refresh")
        self.controller.command(self.origin, ident, "power", "off")
        self.assertEqual(self.controller.row(self.origin, ident)["power"], "off")
        self.hub.heartbeat(reconnect)
        self.controller.revoke(self.origin, ident)
        self.assertEqual(self.policy.snapshot(self.origin).used, 1)

    def test_code_refusal_keeps_the_pending_request_for_a_later_limit(self):
        self.enrol(["HDMI-1", "HDMI-2"])
        link = FakeLink()
        self.hub.accept(link, IP, hello())
        code = link.of_type("code")[0]["code"]
        with self.assertRaises(DisplayError) as caught:
            self.hub.claim(self.origin, code)
        self.assertEqual((caught.exception.code, caught.exception.status),
                         ("screen_limit_reached", 403))
        self.assertIsNotNone(self.hub.find_request(code))
        set_plan(self.controller.db_path, self.origin, 3)
        self.hub.claim(self.origin, code)
        self.assertEqual(len(self.controller.rows(self.origin)), 3)

    def test_replacement_is_allowed_at_and_above_the_limit_without_counting_lan(self):
        old, message = self.enrol(["HDMI-1", "HDMI-2"])
        for maximum in (2, 1):
            set_plan(self.controller.db_path, self.origin, maximum)
            replacement, _ = self.enrol(["HDMI-1", "HDMI-2"], agent_id=message.agent_id)
            self.assertEqual(len(replacement.outputs), 2)
            self.assertEqual(self.policy.snapshot(self.origin).used, 2)
        self.assertEqual(old.closed_with, "replaced")
        with self.controller._db() as db:
            db.execute("INSERT INTO displays (id, agent_url, agent_fingerprint, display_id, "
                       "label, ticket, state, workspace_id) VALUES "
                       "('lan','https://192.0.2.11','fingerprint','VGA-2','local','lan','paired',?)",
                       (self.origin,))
        self.assertEqual(self.policy.snapshot(self.origin).used, 2)

    def test_an_unreadable_plan_never_revokes_an_existing_screen(self):
        existing, message = self.enrol()
        screens = self.screens(existing)
        with self.controller._db() as db:
            db.execute("DROP TABLE workspace_plans")
        token = self.hub.create_enrolment_token(self.origin)
        denied = FakeLink()
        self.hub.accept(denied, IP, hello(enrolment=token))
        self.assertEqual(denied.of_type("error")[-1]["code"], "entitlements_unavailable")
        self.assertIsNone(existing.closed_with)
        reconnect = FakeLink()
        self.hub.accept(reconnect, IP, hello(
            agent_id=message.agent_id, tokens={"VGA-1": screens[0]["screen_token"]}))
        self.assertEqual(len(reconnect.outputs), 1)
        ident = self.ident()
        self.controller.command(self.origin, ident, "url", "https://content.example.test/")
        self.controller.command(self.origin, ident, "power", "off")
        self.controller.revoke(self.origin, ident)
        self.assertEqual(self.controller.rows(self.origin), [])

    def test_two_hubs_share_the_sqlite_capacity_instead_of_a_python_lock(self):
        self.enrol()
        other = Controller(self.controller.directory, self.controller.public_url, "00" * 32,
                           clock=self.clock)
        hub = RemoteHub(other, other.public_url,
                        entitlements=WorkspaceLimits(other.db_path, 2))
        other.remote = hub
        start = threading.Barrier(3)
        links = [FakeLink(), FakeLink()]
        errors = []

        def enrol(hub, link):
            try:
                token = hub.create_enrolment_token(self.origin)
                start.wait(3)
                hub.accept(link, IP, hello(enrolment=token))
            except Exception as error:
                errors.append(error)

        threads = [threading.Thread(target=enrol, args=(worker, link), daemon=True)
                   for worker, link in zip((self.hub, hub), links)]
        for thread in threads:
            thread.start()
        start.wait(3)
        for thread in threads:
            thread.join(3)
        self.assertTrue(all(not thread.is_alive() for thread in threads))
        self.assertEqual(errors, [])
        self.assertEqual(len(self.controller.rows(self.origin)), 2)
        self.assertEqual(sum(bool(link.outputs) for link in links), 1)
        self.assertEqual([link.of_type("error")[0]["code"] for link in links
                          if link.of_type("error")], ["screen_limit_reached"])

    def test_operator_process_waits_for_the_committed_enrolment_then_new_additions_see_its_plan(self):
        existing, _ = self.enrol()
        token = self.hub.create_enrolment_token(self.origin)
        entered, release = threading.Event(), threading.Event()
        original = self.policy.decide_new_screens
        marker = self.controller.directory / "operator-begin"
        added = FakeLink()
        errors = []

        def pause(workspace, adding, replacing, *, db):
            result = original(workspace, adding, replacing, db=db)
            entered.set()
            if not release.wait(5):
                raise AssertionError("transaction non libérée par le test")
            return result

        def enrol():
            try:
                self.hub.accept(added, IP, hello(enrolment=token))
            except Exception as error:
                errors.append(error)

        script = '''import sqlite3, sys
from pathlib import Path
from display_control.entitlements import set_plan
real_connect = sqlite3.connect
def traced(*args, **kwargs):
    db = real_connect(*args, **kwargs)
    def trace(sql):
        if sql.strip().upper() == 'BEGIN IMMEDIATE':
            Path(sys.argv[3]).write_text('begin')
    db.set_trace_callback(trace)
    return db
sqlite3.connect = traced
set_plan(Path(sys.argv[1]), sys.argv[2], 0)
'''
        thread = threading.Thread(target=enrol, daemon=True)
        child = None
        with mock.patch.object(self.policy, "decide_new_screens", side_effect=pause):
            try:
                thread.start()
                self.assertTrue(entered.wait(3))
                child = subprocess.Popen(
                    [sys.executable, "-c", script, str(self.controller.db_path), self.origin,
                     str(marker)], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                    text=True, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"})
                self.assertTrue(wait_until(marker.exists, timeout=3))
                with self.assertRaises(subprocess.TimeoutExpired):
                    child.wait(timeout=0.2)
                release.set()
                thread.join(3)
                self.assertFalse(thread.is_alive())
                out, err = child.communicate(timeout=3)
                self.assertEqual((child.returncode, out, err), (0, "", ""))
            finally:
                release.set()
                thread.join(3)
                if child is not None:
                    if child.poll() is None:
                        child.kill()
                    child.communicate(timeout=3)
        self.assertEqual(errors, [])
        self.assertEqual(len(self.controller.rows(self.origin)), 2)
        self.assertIsNone(existing.closed_with)
        self.assertIsNone(added.closed_with)
        self.assertEqual(self.policy.snapshot(self.origin).limit, 0)
        rejected = FakeLink()
        self.hub.accept(rejected, IP, hello(
            enrolment=self.hub.create_enrolment_token(self.origin)))
        self.assertEqual(rejected.of_type("error")[-1]["code"], "screen_limit_reached")
        self.assertEqual(len(self.controller.rows(self.origin)), 2)


class EnrolmentCreationGuardTests(unittest.TestCase):
    def test_new_display_creation_sites_cannot_bypass_the_quota_pipeline(self):
        sites, callers = set(), set()
        for path in PACKAGE.glob("*.py"):
            tree = ast.parse(path.read_text())
            statements = SqlStatements(path.stem)
            statements.visit(tree)
            for access in statements.found:
                if re.match(r"\s*INSERT\s+INTO\s+displays\b", access.sql, re.I):
                    sites.add(access.where)
            for function in ast.walk(tree):
                if isinstance(function, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    for call in ast.walk(function):
                        if (isinstance(call, ast.Call) and isinstance(call.func, ast.Attribute)
                                and call.func.attr == "_create_display"):
                            callers.add((path.stem, function.name))
        self.assertEqual(sites, {("server", "Controller.pair"),
                                 ("remote_hub", "RemoteHub._create_display"),
                                 ("reader_service", "ReaderService.claim")})
        self.assertEqual(callers, {("remote_hub", "_enrol_outputs")})


class DashboardQuotaTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.controller = Controller(Path(temporary.name), "https://display.example.test", "0" * 64)
        self.workspace = self.controller.origin_workspace()
        self.policy = WorkspaceLimits(self.controller.db_path, 0)
        try:
            self.app = create_server_app(self.controller, "test-password", entitlements=self.policy)
        except TypeError as error:
            self.fail(f"l'application doit accepter la politique d'entitlements : {error}")
        self.client = self.app.test_client()
        self.assertEqual(login(self.client, "test-password").status_code, 302)

    def test_dashboard_explains_the_limit_and_allows_a_token_for_replacement(self):
        response = self.client.get("/")
        page = response.get_data(as_text=True)
        self.assertEqual(response.status_code, 200)
        self.assertIn("0 sur 0 écrans", page)
        self.assertIn("remplacer un écran existant", page)
        response = self.client.post("/remote/tokens", data={"csrf": csrf_of(page)})
        self.assertEqual(response.status_code, 200)

    def test_repeated_quota_refusals_are_never_counted_as_wrong_pairing_codes(self):
        hub = self.controller.remote
        link = FakeLink()
        hub.accept(link, IP, hello())
        code = link.of_type("code")[0]["code"]
        page = self.client.get("/").get_data(as_text=True)
        for _ in range(15):
            response = self.client.post("/remote/claim/confirm", data={
                "csrf": csrf_of(page), "code": code})
            self.assertEqual(response.status_code, 403)
            self.assertIn("Limite d’écrans atteinte", response.get_data(as_text=True))
        self.assertIsNotNone(hub.find_request(code))
        set_plan(self.controller.db_path, self.workspace, 1)
        response = self.client.post("/remote/claim/confirm", data={
            "csrf": csrf_of(page), "code": code})
        self.assertEqual(response.status_code, 302)


class WorkspaceQuotaIsolationTests(unittest.TestCase):
    def setUp(self):
        self.f = two_workspaces(self)
        self.policy = WorkspaceLimits(self.f.controller.db_path, 1)
        self.app = create_server_app(self.f.controller, "", entitlements=self.policy)
        self.hub = self.f.controller.remote
        for side in (self.f.a, self.f.b):
            side.client = self.app.test_client()
            self.assertEqual(login_as(side.client, side.email).status_code, 302)

    def test_forged_workspace_cannot_use_another_plan_in_the_dashboard_or_confirmation(self):
        set_plan(self.f.controller.db_path, self.f.b.workspace, 2)
        waiting = FakeLink()
        self.hub.accept(waiting, IP, hello())
        code = waiting.of_type("code")[0]["code"]
        page = self.f.a.client.get("/?workspace_id=" + self.f.b.workspace).get_data(as_text=True)
        self.assertIn("1 sur 1 écran", page)
        self.assertNotIn("1 sur 2 écrans", page)
        response = self.f.a.client.post("/remote/claim/confirm?workspace_id=" + self.f.b.workspace,
                                        headers={"X-Workspace-ID": self.f.b.workspace}, data={
                                            "csrf": csrf_of(page), "code": code,
                                            "workspace_id": self.f.b.workspace})
        self.assertEqual(response.status_code, 403)
        self.assertEqual(len(self.f.controller.rows(self.f.a.workspace)), 2)  # LAN + remote
        b_page = self.f.b.client.get("/").get_data(as_text=True)
        response = self.f.b.client.post("/remote/claim/confirm", data={
            "csrf": csrf_of(b_page), "code": code})
        self.assertEqual(response.status_code, 302)
        self.assertEqual(self.policy.snapshot(self.f.b.workspace).used, 2)

    def test_the_total_of_paired_cards_includes_lan_while_the_quota_excludes_it(self):
        page = self.f.a.client.get("/").get_data(as_text=True)
        self.assertIn('class="muted">2 écrans</p>', page)
        self.assertIn("Écrans distants : 1 sur 1 écran", page)

    def test_forged_agent_identity_is_not_a_quota_replacement_in_another_workspace(self):
        token = self.hub.create_enrolment_token(self.f.b.workspace)
        link = FakeLink()
        self.hub.accept(link, IP, hello([self.f.a.output], agent_id=self.f.a.agent_id,
                                        enrolment=token))
        self.assertEqual(link.of_type("error")[-1]["code"], "screen_limit_reached")
        self.assertEqual(self.policy.snapshot(self.f.a.workspace).used, 1)
        self.assertEqual(self.policy.snapshot(self.f.b.workspace).used, 1)
        self.assertEqual(self.f.controller.row(self.f.a.workspace, self.f.a.remote_id)["id"],
                         self.f.a.remote_id)
