"""Restoration reaches a new browser identity under a full real workspace quota."""

import json
import sqlite3
import tempfile
import unittest
import uuid
from contextlib import closing
from pathlib import Path

from display_control.common import DisplayError
from display_control.entitlements import WorkspaceLimits
from display_control.reader_protocol import ProtocolError, encode, parse_hello
from display_control.reader_service import PAIRING_COOKIE, READER_COOKIE
from display_control.restore import restore_invalidate
from display_control.server import Controller, create_server_app
from support import Clock, FakeLink


ADMIN = "https://admin.example.test"
READER = "https://reader.example.test"


class ReaderRestoreFlowTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.clock = Clock(1_700_000_000)
        self.restart()
        self.workspace = self.controller.origin_workspace()
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces VALUES ('other',1,0)")
        self.display, self.old_credentials = self.pair(self.workspace)
        self.other, _ = self.pair("other")
        self.old_ticket = self.service.ticket(self.old_credentials.reader_cookie,
                                              self.old_credentials.payload["csrf_token"], READER).payload["ticket"]
        with self.controller._write() as db:
            db.execute("UPDATE displays SET url=?,revision=2 WHERE id=? AND workspace_id=?",
                       ("https://restored.example.test/dashboard", self.display["id"], self.workspace))
            db.execute("UPDATE displays SET url=?,revision=4 WHERE id=? AND workspace_id=?",
                       ("https://other.example.test/dashboard", self.other["id"], "other"))
        # The old process is offline here. Work on its verified restored copy and
        # reopen a fresh Controller/Flask application, including startup cleanup.
        with self.controller._db() as source:
            with closing(sqlite3.connect(self.directory / "restored-copy.sqlite3")) as destination:
                source.backup(destination)
        with self.controller._write() as db:
            db.execute("UPDATE displays SET url='https://newer.example.test/dashboard',revision=8 "
                       "WHERE id=? AND workspace_id=?", (self.display["id"], self.workspace))
        with closing(sqlite3.connect(self.directory / "restored-copy.sqlite3")) as source:
            with closing(sqlite3.connect(self.controller.db_path)) as destination:
                source.backup(destination)
        restore_invalidate(self.directory, clock=self.clock)
        self.restart()
        self.restored = self.controller.row(self.workspace, self.display["id"])
        self.other_restored = self.controller.row("other", self.other["id"])

    def restart(self):
        self.controller = Controller(self.directory, ADMIN, "unused", clock=self.clock)
        self.limits = WorkspaceLimits(self.controller.db_path, 1, clock=self.clock)
        self.app = create_server_app(self.controller, "operator-password", public_url=ADMIN,
                                     reader_url=READER, entitlements=self.limits, clock=self.clock)
        self.service = self.controller.reader_service

    def pair(self, workspace):
        pending = self.service.pairing(origin=READER, ip="192.0.2.1")
        display = self.service.claim(workspace, pending.payload["code"], "Salle")
        credentials = self.service.pairing(pairing_cookie=pending.pairing_cookie,
                                           csrf_token=pending.payload["csrf_token"], origin=READER)
        return display, credentials

    def post(self, client, path, csrf=None):
        headers = {"Origin": READER}
        if csrf:
            headers["X-CSRF-Token"] = csrf
        response = client.post(path, json={}, base_url=READER, headers=headers)
        self.assertEqual(response.status_code, 200, response.text)
        return response.json

    def test_full_restore_repair_exchange_and_revision_adoption_succeed_with_limit_one(self):
        browser = self.app.test_client()
        browser.set_cookie(READER_COOKIE, self.old_credentials.reader_cookie, domain="reader.example.test")
        bootstrap = browser.get("/v2/reader/session", base_url=READER)
        self.assertEqual(bootstrap.json["screen"], "expired")
        with self.assertRaises(DisplayError):
            self.service.consume_ticket(self.old_credentials.reader_cookie, self.old_ticket)
        pending = self.post(browser, "/v2/reader/pairing")
        self.assertIsNone(browser.get_cookie(READER_COOKIE, domain="reader.example.test"))
        self.assertEqual((self.limits.snapshot(self.workspace).used, self.limits.snapshot(self.workspace).limit), (1, 1))
        repaired = self.service.claim(self.workspace, pending["code"], "",
                                      replace_surface_id=self.display["id"])
        self.assertEqual(repaired, self.restored)
        exchanged = self.post(browser, "/v2/reader/pairing", pending["csrf_token"])
        self.assertEqual(exchanged["screen"], "ready")
        cookie = browser.get_cookie(READER_COOKIE, domain="reader.example.test").value
        self.assertNotEqual(cookie, self.old_credentials.reader_cookie)
        ticket = self.post(browser, "/v2/reader/ticket", exchanged["csrf_token"])["ticket"]
        identity = self.service.consume_ticket(cookie, ticket)
        instance = str(uuid.uuid4())
        hello = parse_hello(json.loads(encode("hello", protocol_minor=0, client_kind="web",
            application_version="test", build_id="test", instance=instance, ticket=ticket,
            surfaces=[{"output": "web", "capabilities": ["content.navigate", "content.reload"], "applied_revision": 8}])))
        link = FakeLink()
        self.controller.reader_hub.accept(link, identity, hello)
        snapshot = link.of_type("snapshot")[0]["surfaces"][0]
        self.assertEqual((snapshot["revision"], snapshot["content"]["url"]),
                         (9, "https://restored.example.test/dashboard"))
        row = self.controller.row(self.workspace, self.display["id"])
        self.assertEqual((row["id"], row["restore_pending"], row["revision"]), (self.display["id"], 0, 9))
        self.assertEqual(len(self.controller.rows(self.workspace)), 1)
        self.assertEqual(self.limits.snapshot(self.workspace).used, 1)
        self.assertEqual(self.controller.row("other", self.other["id"]), self.other_restored)
        result = self.controller.reader_hub.command(self.workspace, row["id"], "url", "https://next.example.test/",
                                                     expected_revision=9)
        self.assertEqual(result["revision"], 10)
        again = parse_hello(json.loads(encode("hello", protocol_minor=0, client_kind="web",
            application_version="test", build_id="test", instance=instance, ticket="not-consumed-here",
            surfaces=[{"output": "web", "capabilities": ["content.navigate"], "applied_revision": 11}])))
        with self.assertRaises(ProtocolError) as raised:
            self.controller.reader_hub.accept(FakeLink(), identity, again)
        self.assertEqual(raised.exception.code, "stale_revision")

    def test_other_workspace_cannot_take_restored_surface_even_with_valid_new_pairing_code(self):
        pending = self.service.pairing(origin=READER)
        with self.assertRaises(DisplayError) as raised:
            self.service.claim("other", pending.payload["code"], "Salle", replace_surface_id=self.display["id"])
        self.assertEqual(raised.exception.code, "invalid_enrolment_code")
        self.assertEqual(self.controller.row(self.workspace, self.display["id"]), self.restored)
        self.assertIsNotNone(self.service.claimable(pending.payload["code"]))
        repaired = self.service.claim(self.workspace, pending.payload["code"], "",
                                      replace_surface_id=self.display["id"])
        self.assertEqual(repaired["id"], self.display["id"])

    def test_lost_set_cookie_is_recovered_after_real_app_restart_without_another_quota_slot(self):
        browser = self.app.test_client()
        pending = self.post(browser, "/v2/reader/pairing")
        pairing_cookie = browser.get_cookie(PAIRING_COOKIE, domain="reader.example.test").value
        self.service.claim(self.workspace, pending["code"], "", replace_surface_id=self.display["id"])
        # Commit the server exchange while deliberately not applying its HTTP
        # Set-Cookie response to the browser, then restart the application.
        lost = self.service.pairing(pairing_cookie=pairing_cookie, csrf_token=pending["csrf_token"], origin=READER)
        self.clock.now += 60
        self.restart()
        recovered_browser = self.app.test_client()
        recovered_browser.set_cookie(PAIRING_COOKIE, pairing_cookie, domain="reader.example.test")
        with self.controller._db() as db:
            before = [tuple(row) for row in db.execute("SELECT * FROM reader_pairings")]
        bootstrap = recovered_browser.get("/v2/reader/session", base_url=READER).json
        self.assertEqual(bootstrap["screen"], "waiting")
        with self.controller._db() as db:
            self.assertEqual([tuple(row) for row in db.execute("SELECT * FROM reader_pairings")], before)
        recovered = self.post(recovered_browser, "/v2/reader/pairing", bootstrap["csrf_token"])
        self.assertEqual(recovered["screen"], "ready")
        cookie = recovered_browser.get_cookie(READER_COOKIE, domain="reader.example.test").value
        self.assertEqual(cookie, lost.reader_cookie)
        self.assertEqual(self.limits.snapshot(self.workspace).used, 1)
        self.assertEqual(self.controller.row(self.workspace, self.display["id"]), self.restored)
        self.post(recovered_browser, "/v2/reader/ticket", recovered["csrf_token"])
        with self.controller._db() as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM reader_pairings").fetchone()[0], 0)
        replay_browser = self.app.test_client()
        replay_browser.set_cookie(PAIRING_COOKIE, pairing_cookie, domain="reader.example.test")
        replay = self.post(replay_browser, "/v2/reader/pairing", pending["csrf_token"])
        self.assertEqual(replay["screen"], "waiting")
        self.assertIsNone(replay_browser.get_cookie(READER_COOKIE, domain="reader.example.test"))

    def test_expired_lost_exchange_allows_restored_repair_after_restart_under_limit_one(self):
        browser = self.app.test_client()
        pending = self.post(browser, "/v2/reader/pairing")
        pairing_cookie = browser.get_cookie(PAIRING_COOKIE, domain="reader.example.test").value
        self.service.claim(self.workspace, pending["code"], "", replace_surface_id=self.display["id"])
        lost = self.service.pairing(pairing_cookie=pairing_cookie, csrf_token=pending["csrf_token"], origin=READER)
        self.clock.now += 300
        self.restart()
        with self.assertRaises(DisplayError) as raised:
            self.service.authenticate(lost.reader_cookie)
        self.assertEqual(raised.exception.code, "revoked")
        self.assertEqual(self.controller.row(self.workspace, self.display["id"]), self.restored)
        self.assertEqual(self.limits.snapshot(self.workspace).used, 1)
        browser = self.app.test_client()
        retry = self.post(browser, "/v2/reader/pairing")
        self.service.claim(self.workspace, retry["code"], "", replace_surface_id=self.display["id"])
        exchanged = self.post(browser, "/v2/reader/pairing", retry["csrf_token"])
        self.assertEqual(exchanged["screen"], "ready")
        cookie = browser.get_cookie(READER_COOKIE, domain="reader.example.test").value
        self.assertNotEqual(cookie, lost.reader_cookie)
        self.assertEqual(self.service.authenticate(cookie).surface_id, self.display["id"])
        self.assertEqual(self.limits.snapshot(self.workspace).used, 1)


if __name__ == "__main__":
    unittest.main()
