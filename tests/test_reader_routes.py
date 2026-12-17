"""Browser HTTP boundaries use real cookies, Flask routes and SQLite admission."""

import json
import tempfile
import unittest
import uuid
from pathlib import Path

from display_control.entitlements import WorkspaceLimits, set_plan
from display_control.reader_protocol import CLIENT_MESSAGES, decode, encode, parse_hello
from display_control.server import Controller, create_server_app
from display_control.restore import restore_invalidate
from support import Clock, FakeLink, csrf_of


ADMIN = "https://admin.example.test:8780"
READER = "https://reader.example.test:8780"


class ReaderRouteTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.clock = Clock(1_700_000_000)
        self.controller = Controller(Path(temporary.name), ADMIN, "00" * 32, clock=self.clock)
        self.app = create_server_app(self.controller, "operator-password", public_url=ADMIN,
                                     reader_url=READER, clock=self.clock,
                                     entitlements=WorkspaceLimits(self.controller.db_path, 1, clock=self.clock))
        self.reader = self.app.test_client()
        self.admin = self.app.test_client()

    def post(self, path, data=None, *, csrf=None, origin=READER, client=None):
        headers = {"Origin": origin, "User-Agent": "Version/17.0 Safari/605.1"}
        if csrf is not None:
            headers["X-CSRF-Token"] = csrf
        return (client or self.reader).post(path, base_url=READER, json=data or {}, headers=headers)

    def pending(self, client=None):
        reply = self.post("/v2/reader/pairing", client=client)
        self.assertEqual(reply.status_code, 200, reply.get_data(as_text=True))
        return reply.json

    def paired(self, client=None):
        pending = self.pending(client)
        display = self.controller.reader_service.claim(self.controller.origin_workspace(),
                                                       pending["code"], "Salle web")
        exchanged = self.post("/v2/reader/pairing", csrf=pending["csrf_token"], client=client)
        self.assertEqual(exchanged.status_code, 200)
        return display, exchanged.json

    def login_admin(self):
        page = self.admin.get("/login", base_url=ADMIN)
        response = self.admin.post("/login", base_url=ADMIN,
                                   data={"csrf": csrf_of(page.text), "password": "operator-password"})
        self.assertEqual(response.status_code, 302)

    def test_reader_configuration_requires_separate_host_and_public_origin(self):
        for reader, admin in ((READER, ""), (ADMIN, ADMIN),
                              ("https://admin.example.test:9999", ADMIN),
                              ("https://xn--bcher-kva.example", "https://bücher.example"),
                              ("https://%72eader.example.test", ADMIN),
                              ("https://reader.example.test", "https://%61dmin.example.test"),
                              ("https://2130706433", ADMIN),
                              ("https://[fe80::1%25en0]", ADMIN),
                              (READER + "/nested", ADMIN), ("http://reader.example.test", ADMIN)):
            with self.subTest(reader=reader, admin=admin), self.assertRaises(ValueError):
                create_server_app(self.controller, "operator-password", public_url=admin,
                                  reader_url=reader)

    def test_dashboard_explains_grace_then_default_limit_without_touching_screens(self):
        self.login_admin()
        set_plan(self.controller.db_path, self.controller.origin_workspace(), 10,
                 period_end=int(self.clock()), clock=self.clock)
        grace = self.admin.get("/", base_url=ADMIN)
        self.assertIn("période de grâce", grace.text)
        self.assertIn("0 sur 10", grace.text)
        self.clock.now += 14 * 86400
        lapsed = self.admin.get("/", base_url=ADMIN)
        self.assertIn("abonnement est terminé", lapsed.text)
        self.assertIn("limite par défaut", lapsed.text)
        self.assertIn("0 sur 1", lapsed.text)
        self.assertEqual(self.controller.rows(self.controller.origin_workspace()), [])

    def test_host_route_matrix_and_unknown_hosts(self):
        for path in ("/login", "/setup", "/signup", "/account", "/remote/claim", "/claim"):
            with self.subTest(path=path):
                self.assertEqual(self.reader.get(path, base_url=READER).status_code, 404)
        for path in ("/reader/main.js", "/v2/reader/session"):
            self.assertEqual(self.admin.get(path, base_url=ADMIN).status_code, 404)
        for path in ("/", "/login", "/v1/health", "/v2/reader/session"):
            self.assertEqual(self.reader.get(path, base_url="https://unknown.example.test").status_code, 404)
        self.assertEqual(self.reader.get("/v1/health", base_url=READER).status_code, 200)
        self.assertEqual(self.admin.get("/v1/health", base_url=ADMIN).status_code, 200)

    def test_browser_origin_serialization_matches_accepted_reader_configuration(self):
        for configured in ("https://READER.example.test", "https://reader.example.test:443"):
            with self.subTest(configured=configured):
                app = create_server_app(self.controller, "operator-password", public_url=ADMIN,
                                         reader_url=configured)
                response = app.test_client().post("/v2/reader/pairing", base_url="https://reader.example.test",
                                                  json={}, headers={"Origin": "https://reader.example.test"})
                self.assertEqual(response.status_code, 200)

    def test_shell_has_external_modules_dedicated_csp_and_no_admin_cookie(self):
        reply = self.reader.get("/", base_url=READER)
        self.assertEqual(reply.status_code, 200)
        self.assertIn('type="module"', reply.text)
        self.assertIn('/reader/main.js', reply.text)
        policy = reply.headers["Content-Security-Policy"]
        self.assertIn("frame-src https:", policy)
        self.assertIn("wss://reader.example.test:8780", policy)
        self.assertNotIn("unsafe-inline", policy)
        self.assertEqual(reply.headers["Cache-Control"], "no-store")
        self.assertEqual(reply.headers["X-Frame-Options"], "DENY")
        self.assertFalse(reply.headers.getlist("Set-Cookie"))

    def test_assets_have_etag_revalidation_and_no_cors(self):
        for name in ("reader.css", "main.js", "connection.js", "player.js"):
            with self.subTest(name=name):
                path = "/reader/" + name
                reply = self.reader.get(path, base_url=READER)
                self.assertEqual(reply.status_code, 200)
                self.assertEqual(reply.headers["X-Content-Type-Options"], "nosniff")
                self.assertEqual(reply.headers["Cache-Control"], "no-cache")
                self.assertNotIn("Access-Control-Allow-Origin", reply.headers)
                cached = self.reader.get(path, base_url=READER,
                                         headers={"If-None-Match": reply.headers["ETag"]})
                self.assertEqual(cached.status_code, 304)
        for path in ("/reader/../server.py", "/reader/index.html", "/reader/unknown.js"):
            self.assertEqual(self.reader.get(path, base_url=READER).status_code, 404)

    def test_machine_success_page_has_anti_embedding_policy_on_both_hosts(self):
        for origin in (ADMIN, READER):
            response = self.reader.get("/pairing/success/unknown", base_url=origin)
            self.assertEqual(response.status_code, 404)
            policy = response.headers["Content-Security-Policy"]
            self.assertIn("frame-ancestors 'none'", policy)
            self.assertIn("script-src 'nonce-", policy)
            self.assertNotIn("script-src 'unsafe-inline'", policy)
            self.assertEqual(response.headers["X-Frame-Options"], "DENY")

    def test_anonymous_bootstrap_has_no_database_or_cookie_effect(self):
        for _ in range(2):
            reply = self.reader.get("/v2/reader/session", base_url=READER)
            self.assertEqual(reply.status_code, 200)
            self.assertEqual(reply.json["screen"], "pairing")
            self.assertTrue(reply.json["application_version"])
            self.assertTrue(reply.json["build_id"])
            self.assertEqual(reply.headers["Cache-Control"], "no-store")
            self.assertFalse(reply.headers.getlist("Set-Cookie"))
        with self.controller._db() as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM reader_pairing_requests").fetchone()[0], 0)

    def test_https_revision_conflicts_keep_the_409_contract_without_changing_surface(self):
        display, ready = self.paired()
        workspace = self.controller.origin_workspace()
        for restored, reported in ((False, 1), (True, 2 ** 53 - 1)):
            with self.subTest(restored=restored):
                if restored:
                    with self.controller._write() as db:
                        db.execute("UPDATE displays SET restore_pending=1 WHERE id=? AND workspace_id=?",
                                   (display["id"], workspace))
                before = self.controller.row(workspace, display["id"])
                response = self.post("/v2/reader/sync", {
                    "instance": str(uuid.uuid4()), "applied_revision": reported, "messages": [],
                }, csrf=ready["csrf_token"])
                self.assertEqual(response.status_code, 409, response.text)
                self.assertEqual(response.json, {"error": "stale_revision"})
                self.assertEqual(self.controller.row(workspace, display["id"]), before)

    def test_pairing_cookie_is_host_only_and_polls_require_csrf(self):
        reply = self.post("/v2/reader/pairing")
        cookie = reply.headers["Set-Cookie"]
        for attribute in ("__Host-reader-pairing=", "Secure", "HttpOnly", "SameSite=Strict", "Path=/"):
            self.assertIn(attribute, cookie)
        self.assertNotIn("Domain=", cookie)
        denied = self.post("/v2/reader/pairing")
        self.assertEqual((denied.status_code, denied.json["error"]), (403, "invalid_csrf"))
        again = self.post("/v2/reader/pairing", csrf=reply.json["csrf_token"])
        self.assertEqual(again.json["code"], reply.json["code"])

    def test_lost_exchange_body_after_cookie_headers_recovers_via_ready_bootstrap(self):
        pending = self.pending()
        self.controller.reader_service.claim(self.controller.origin_workspace(), pending["code"], "Salle")
        # The browser accepted Set-Cookie, but JavaScript lost the response body
        # and still has the pairing-phase CSRF token for its retry.
        self.post("/v2/reader/pairing", csrf=pending["csrf_token"])
        with self.controller._db() as db:
            before = [tuple(row) for row in db.execute("SELECT * FROM reader_sessions")]
        recovered = self.post("/v2/reader/pairing", csrf=pending["csrf_token"])
        self.assertEqual(recovered.status_code, 200)
        self.assertEqual(recovered.json["screen"], "ready")
        self.assertTrue(recovered.json["csrf_token"])
        with self.controller._db() as db:
            self.assertEqual([tuple(row) for row in db.execute("SELECT * FROM reader_sessions")], before)

    def test_origin_and_json_checked_before_pairing_or_session_changes(self):
        for origin in ("", ADMIN, "https://evil.example.test"):
            reply = self.post("/v2/reader/pairing", origin=origin)
            self.assertEqual((reply.status_code, reply.json["error"]), (403, "origin_refused"))
        form = self.reader.post("/v2/reader/pairing", base_url=READER, data="{}",
                                headers={"Origin": READER, "Content-Type": "text/plain"})
        self.assertEqual(form.status_code, 415)
        malformed = self.reader.post("/v2/reader/pairing", base_url=READER, data="{",
                                     headers={"Origin": READER, "Content-Type": "application/json"})
        self.assertEqual(malformed.status_code, 400)
        huge = self.reader.post("/v2/reader/pairing", base_url=READER, data=" " * 17000,
                                headers={"Origin": READER, "Content-Type": "application/json"})
        self.assertEqual(huge.status_code, 413)

    def test_exchange_bootstrap_ticket_and_sync_share_identity(self):
        display, session = self.paired()
        ready = self.reader.get("/v2/reader/session", base_url=READER)
        self.assertEqual(ready.json["surface_id"], display["id"])
        self.assertEqual(ready.json["csrf_token"], session["csrf_token"])
        ticket = self.post("/v2/reader/ticket", csrf=session["csrf_token"])
        self.assertEqual(ticket.status_code, 200)
        self.assertTrue(ticket.json["ticket"])
        sync = self.post("/v2/reader/sync", {"instance": "7e1fdd22-1af4-4b83-b7ee-cc9ab7094df0",
                                          "applied_revision": 0, "messages": []}, csrf=session["csrf_token"])
        self.assertEqual(sync.status_code, 200, sync.text)
        self.assertEqual(sync.json["snapshot"]["surfaces"][0]["output"], "web")
        self.assertEqual(sync.json["messages"][0]["type"], "welcome")
        self.assertEqual(self.controller.reader_hub.observation(self.controller.origin_workspace(),
                                                               display["id"])["presence"], "online")

    def test_dashboard_reports_the_render_states_received_by_the_v2_hub(self):
        display, ready = self.paired()
        workspace = self.controller.origin_workspace()
        service, hub = self.controller.reader_service, self.controller.reader_hub
        ticket = self.post("/v2/reader/ticket", csrf=ready["csrf_token"]).json["ticket"]
        cookie = self.reader.get_cookie("__Host-reader", domain="reader.example.test").value
        identity = service.consume_ticket(cookie, ticket)
        hello = parse_hello(json.loads(encode("hello", protocol_minor=0, client_kind="web",
            application_version="test", build_id="test", instance=str(uuid.uuid4()), ticket=ticket,
            surfaces=[{"output": "web", "capabilities": ["content.navigate", "render.cooperative-report"],
                       "applied_revision": 0}])))
        link = FakeLink()
        hub.accept(link, identity, hello)
        generation = link.of_type("welcome")[0]["surfaces"][0]["generation"]
        hub.command(workspace, display["id"], "url", "https://content.example.test/", expected_revision=0)
        self.login_admin()
        labels = {
            "unknown": "Rendu du contenu non vérifié",
            "loading": "Chargement du contenu en cours",
            "ready_cooperative": "Contenu confirmé par la page",
            "error_observed": "Le lecteur signale une erreur",
        }
        for render, label in labels.items():
            with self.subTest(render=render):
                hub.handle(link, decode(encode("state_ack", output="web", generation=generation,
                    revision=1, status="applied", render=render), CLIENT_MESSAGES))
                self.assertEqual(hub.observation(workspace, display["id"])["render_status"], render)
                page = self.admin.get("/", base_url=ADMIN).text
                self.assertTrue(label in page, f"Libellé du rendu {render} absent")
                if render != "ready_cooperative":
                    self.assertNotIn("Contenu confirmé par la page", page)

        def acknowledge(revision, render):
            hub.handle(link, decode(encode("state_ack", output="web", generation=generation,
                revision=revision, status="applied", render=render), CLIENT_MESSAGES))

        acknowledge(1, "ready_cooperative")
        hub.command(workspace, display["id"], "url", "https://next.example.test/", expected_revision=1)
        self.assertEqual(hub.observation(workspace, display["id"])["render_status"], "unknown")
        acknowledge(1, "ready_cooperative")  # A delayed proof concerns only the previous URL.
        self.assertEqual(hub.observation(workspace, display["id"])["render_status"], "unknown")
        page = self.admin.get("/", base_url=ADMIN).text
        self.assertNotIn("Contenu confirmé par la page", page)
        acknowledge(2, "unknown")  # Applying a URL alone still proves no rendering.
        self.assertNotIn("Contenu confirmé par la page", self.admin.get("/", base_url=ADMIN).text)
        acknowledge(2, "ready_cooperative")
        self.assertTrue("Contenu confirmé par la page" in self.admin.get("/", base_url=ADMIN).text)
        hub.disconnected(link)
        hub.command(workspace, display["id"], "url", "https://queued.example.test/", expected_revision=2)
        observation = hub.observation(workspace, display["id"])
        self.assertEqual((observation["presence"], observation["render_status"]), ("offline", "unknown"))
        self.assertNotIn("Contenu confirmé par la page", self.admin.get("/", base_url=ADMIN).text)

    def test_expired_or_revoked_cookie_can_explicitly_start_new_pairing(self):
        display, session = self.paired()
        self.controller.reader_hub.revoke(self.controller.origin_workspace(), display["id"])
        self.assertEqual(self.reader.get("/v2/reader/session", base_url=READER).json["screen"], "revoked")
        pending = self.pending()
        self.assertEqual(pending["screen"], "waiting")
        self.assertTrue(pending["code"])
        self.assertIsNone(self.reader.get_cookie("__Host-reader", domain="reader.example.test"))

    def test_lost_exchange_body_after_deadline_starts_a_fresh_pairing(self):
        display, ready = self.paired()
        self.clock.now += 301
        self.assertEqual(self.reader.get("/v2/reader/session", base_url=READER).json["screen"], "revoked")
        retry = self.post("/v2/reader/pairing", csrf=ready["csrf_token"])
        self.assertEqual(retry.status_code, 200, retry.text)
        self.assertEqual(retry.json["screen"], "waiting")
        self.assertTrue(retry.json["code"])
        self.assertIsNone(self.reader.get_cookie("__Host-reader", domain="reader.example.test"))
        self.assertEqual(self.controller.rows(self.controller.origin_workspace()), [])
        with self.controller._db() as db:
            self.assertIsNone(db.execute("SELECT 1 FROM reader_sessions WHERE surface_id=?",
                                         (display["id"],)).fetchone())

    def test_admin_cookie_alone_never_authenticates_reader(self):
        self.login_admin()
        sid = self.admin.get_cookie("__Host-session", domain="admin.example.test")
        self.reader.set_cookie("__Host-session", sid.value, domain="reader.example.test")
        denied = self.post("/v2/reader/ticket", csrf="forged")
        self.assertEqual((denied.status_code, denied.json["error"]), (401, "session_expired"))

    def test_reader_claim_and_command_from_admin_keep_workspace_and_quota(self):
        self.login_admin()
        pending = self.pending()
        page = self.admin.get("/claim", base_url=ADMIN)
        token = csrf_of(page.text)
        preview = self.admin.post("/reader/claim", base_url=ADMIN,
                                  data={"csrf": token, "code": pending["code"], "name": "Salle web"})
        self.assertEqual(preview.status_code, 200)
        self.assertIn("Safari", preview.text)
        claimed = self.admin.post("/reader/claim/confirm", base_url=ADMIN,
                                  data={"csrf": token, "code": pending["code"], "name": "Salle web"})
        self.assertEqual(claimed.status_code, 302)
        [display] = self.controller.rows(self.controller.origin_workspace())
        self.assertEqual(display["transport"], "web")
        self.assertEqual(self.post("/v2/reader/pairing", csrf=pending["csrf_token"]).status_code, 200)
        self.post("/v2/reader/sync", {"instance": "7e1fdd22-1af4-4b83-b7ee-cc9ab7094df0",
                                      "applied_revision": 0, "messages": []},
                  csrf=self.reader.get("/v2/reader/session", base_url=READER).json["csrf_token"])
        changed = self.admin.post(f"/displays/{display['id']}/url", base_url=ADMIN,
                                  data={"csrf": token, "value": "https://content.example.test/"})
        self.assertEqual(changed.status_code, 302)
        self.assertEqual(self.controller.row(self.controller.origin_workspace(), display["id"])["url"],
                         "https://content.example.test/")
        dashboard = self.admin.get("/", base_url=ADMIN).text
        self.assertIn("Lecteur web", dashboard)
        self.assertNotIn(f"/displays/{display['id']}/power", dashboard)
        second = self.pending(self.app.test_client())
        limited = self.admin.post("/reader/claim/confirm", base_url=ADMIN,
                                  data={"csrf": token, "code": second["code"], "name": "Autre"})
        self.assertEqual(limited.status_code, 403)
        self.assertIsNotNone(self.controller.reader_service.claimable(second["code"]))
        wrong = self.admin.post("/reader/claim", base_url=ADMIN,
                                data={"csrf": token, "code": "ABCDEFGH", "name": "Salle <web>"})
        self.assertEqual(wrong.status_code, 403)
        for expected in ('role="alert">Code incorrect', 'value="ABCDEFGH"', 'value="Salle &lt;web&gt;"'):
            self.assertIn(expected, wrong.text)

    def test_restored_reader_can_be_reassociated_through_admin_under_the_same_quota(self):
        display, _ = self.paired()
        workspace = self.controller.origin_workspace()
        with self.controller._write() as db:
            db.execute("UPDATE displays SET url=?,revision=7 WHERE id=? AND workspace_id=?",
                       ("https://preserved.example.test/", display["id"], workspace))
        # There are no server threads in this fixture: stop/restore/recreate app.
        restore_invalidate(self.controller.directory, clock=self.clock)
        self.app = create_server_app(self.controller, "operator-password", public_url=ADMIN,
                                     reader_url=READER, clock=self.clock,
                                     entitlements=WorkspaceLimits(self.controller.db_path, 1, clock=self.clock))
        self.reader, self.admin = self.app.test_client(), self.app.test_client()
        self.login_admin()
        pending = self.pending()
        page = self.admin.get("/claim?replace=" + display["id"], base_url=ADMIN)
        self.assertIn(display["id"], page.text)
        token = csrf_of(page.text)
        preview = self.admin.post("/reader/claim", base_url=ADMIN,
                                  data={"csrf": token, "code": pending["code"], "name": "",
                                        "replace_surface_id": display["id"]})
        self.assertEqual(preview.status_code, 200)
        self.assertIn("réassocier", preview.text.lower())
        claimed = self.admin.post("/reader/claim/confirm", base_url=ADMIN,
                                  data={"csrf": token, "code": pending["code"], "name": "",
                                        "replace_surface_id": display["id"]})
        self.assertEqual(claimed.status_code, 302, claimed.text)
        [preserved] = self.controller.rows(workspace)
        self.assertEqual((preserved["id"], preserved["url"], preserved["revision"]),
                         (display["id"], "https://preserved.example.test/", 7))
        exchanged = self.post("/v2/reader/pairing", csrf=pending["csrf_token"])
        self.assertEqual(exchanged.status_code, 200)
        ready = self.reader.get("/v2/reader/session", base_url=READER).json
        self.assertEqual(ready["surface_id"], display["id"])
        synced = self.post("/v2/reader/sync", {"instance": "7e1fdd22-1af4-4b83-b7ee-cc9ab7094df0",
                                             "applied_revision": 11, "messages": []}, csrf=ready["csrf_token"])
        self.assertEqual(synced.status_code, 200, synced.text)
        self.assertEqual(synced.json["snapshot"]["surfaces"][0]["revision"], 12)


if __name__ == "__main__":
    unittest.main()
