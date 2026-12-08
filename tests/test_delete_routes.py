"""Account deletion revokes one workspace after commit and preserves every other account."""

import json
import unittest
import uuid
from unittest.mock import patch

from display_control import totp
from display_control.common import DisplayError
from display_control.reader_protocol import encode, parse_hello
from display_control.account_security import AccountSecurity
from support import ACCOUNT_PASSWORD, FakeLink, csrf_of, two_workspaces

ADMIN = "https://admin.example.test"
READER = "https://reader.example.test"


class DeleteRouteTests(unittest.TestCase):
    def setUp(self):
        self.f = two_workspaces(self, public_url=ADMIN, reader_url=READER,
                                local_addresses=("localhost", "127.0.0.1", "::1"))

    def post(self, **data):
        token = csrf_of(self.f.a.client.get("/account").text)
        return self.f.a.client.post("/account/delete", data={"csrf": token, **data})

    def paired_reader(self):
        service = self.f.controller.reader_service
        pending = service.pairing(origin=READER, ip="192.0.2.1")
        display = service.claim(self.f.a.workspace, pending.payload["code"], "Salle A")
        session = service.pairing(pending.pairing_cookie, pending.payload["csrf_token"], READER)
        hello = parse_hello(json.loads(encode("hello", protocol_minor=0, client_kind="web",
                        application_version="test", build_id="test", instance=str(uuid.uuid4()),
                        ticket="consumed", surfaces=[{"output": "web", "capabilities": ["content.navigate"],
                                                        "applied_revision": 0}])))
        link = FakeLink()
        self.f.controller.reader_hub.accept(link, service.authenticate(session.reader_cookie), hello)
        return display, session, link

    def test_delete_requires_csrf_and_password(self):
        self.assertEqual(self.f.a.client.post("/account/delete").status_code, 403)
        self.assertEqual(self.post(password="wrong").status_code, 401)
        self.assertIsNotNone(self.f.controller.user(self.f.a.account))
        self.assertEqual(self.f.a.client.get("/").status_code, 200)

    def test_delete_revokes_a_even_if_lan_unreachable_and_keeps_b_exactly(self):
        _, reader, web_link = self.paired_reader()
        before_b = self.f.controller.rows(self.f.b.workspace)
        with patch("display_control.server.pinned_request", side_effect=OSError("offline")):
            reply = self.post(password=ACCOUNT_PASSWORD, user_id=self.f.b.account,
                              workspace_id=self.f.b.workspace)
        self.assertEqual((reply.status_code, reply.location), (303, "/login"))
        self.assertIsNone(self.f.controller.user(self.f.a.account))
        self.assertEqual(self.f.controller.rows(self.f.a.workspace), [])
        self.assertEqual(self.f.controller.rows(self.f.b.workspace), before_b)
        self.assertIsNotNone(self.f.controller.user(self.f.b.account))
        self.assertTrue(self.f.a.link.of_type("revoked"))
        self.assertIsNotNone(self.f.a.link.closed_with)
        self.assertTrue(web_link.of_type("revoked"))
        self.assertIsNotNone(web_link.closed_with)
        self.assertIsNone(self.f.b.link.closed_with)
        self.assertNotEqual(self.f.controller.origin_workspace(), self.f.a.workspace)
        self.assertEqual(self.f.a.client.get("/").location, "/login")
        with self.assertRaises(DisplayError) as error:
            self.f.controller.reader_service.authenticate(reader.reader_cookie)
        self.assertEqual(getattr(error.exception, "code", None), "revoked")

    def test_active_totp_requires_factor_and_can_use_a_backup_code(self):
        secret = totp.generate_secret()
        with self.f.a.client.session_transaction() as state:
            sid = state["sid"]
        codes = AccountSecurity(self.f.controller).enable_totp(
            self.f.a.account, secret, totp.code_at(secret, int(self.f.clock() // 30)), keep_sid=sid)
        self.assertEqual(self.post(password=ACCOUNT_PASSWORD, code="wrong").status_code, 401)
        with patch("display_control.server.pinned_request", side_effect=OSError("offline")):
            self.assertEqual(self.post(password=ACCOUNT_PASSWORD, code=codes[0]).status_code, 303)
        self.assertIsNone(self.f.controller.user(self.f.a.account))

    def test_failed_transaction_keeps_account_and_sends_no_revocation(self):
        with self.f.controller._db() as db:
            db.execute("CREATE TRIGGER refuse_delete BEFORE DELETE ON users "
                       "BEGIN SELECT RAISE(ABORT, 'private-schema'); END")
        before = self.f.controller.rows(self.f.a.workspace)
        with patch("display_control.server.pinned_request") as network:
            result = self.post(password=ACCOUNT_PASSWORD)
        self.assertEqual(result.status_code, 503)
        self.assertNotIn("private-schema", result.text)
        self.assertIsNotNone(self.f.controller.user(self.f.a.account))
        self.assertEqual(self.f.controller.rows(self.f.a.workspace), before)
        self.assertFalse(self.f.a.link.of_type("revoked"))
        network.assert_not_called()

    def test_configuration_managed_account_has_no_self_delete_form(self):
        with self.f.controller._db() as db:
            db.execute("UPDATE users SET config_managed=1 WHERE id=?", (self.f.a.account,))
        self.assertNotIn('action="/account/delete"', self.f.a.client.get("/account").text)
        self.assertEqual(self.post(password=ACCOUNT_PASSWORD).status_code, 404)


if __name__ == "__main__":
    unittest.main()
