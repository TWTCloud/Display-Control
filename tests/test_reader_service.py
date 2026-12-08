"""Reader credentials use the real SQLite transaction boundary, never the admin session."""

import hashlib
import sqlite3
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path

from display_control.common import DisplayError
from display_control.entitlements import Decision, WorkspaceLimits
from display_control.reader_schema import migrate_readers
from display_control.reader_service import ReaderService
from display_control.restore import restore_invalidate
from display_control.server import Controller
from support import Clock


ORIGIN = "https://reader.example.test"
ADMIN = "https://admin.example.test"
DAY = 86400


class ReaderServiceTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.clock = Clock(1_700_000_000)
        self.root = Path(self.temporary.name)
        self.controller = Controller(self.root, ADMIN, "unused", clock=self.clock)
        self.workspace = self.controller.origin_workspace()
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces VALUES ('other', ?, 0)", (int(self.clock()),))
        self.service = ReaderService(self.controller, ORIGIN, ADMIN)

    def pairing(self, service=None, **values):
        return (service or self.service).pairing(origin=ORIGIN, ip="192.0.2.1", **values)

    def paired(self, service=None, *, confirmed=True):
        service = service or self.service
        pending = self.pairing(service)
        display = service.claim(self.workspace, pending.payload["code"], "Salle de test")
        exchanged = self.pairing(service, pairing_cookie=pending.pairing_cookie,
                                 csrf_token=pending.payload["csrf_token"])
        if confirmed:
            service.refresh(exchanged.reader_cookie, exchanged.payload["csrf_token"], ORIGIN)
        return display, exchanged

    def post(self, method, result, **values):
        options = {"cookie": result.reader_cookie,
                   "csrf_token": result.payload["csrf_token"], "origin": ORIGIN}
        options.update(values)
        return method(**options)

    def rows(self, table):
        with self.controller._db() as db:
            return [dict(row) for row in db.execute(f"SELECT * FROM {table}")]

    def assert_error(self, code, action, status=None):
        with self.assertRaises(DisplayError) as raised:
            action()
        self.assertEqual(raised.exception.code, code)
        if status is not None:
            self.assertEqual(raised.exception.status, status)

    def test_bootstrap_without_cookie_is_read_only_and_creates_no_reservation(self):
        self.assertEqual(self.service.bootstrap()["screen"], "pairing")
        self.assertEqual(self.rows("reader_pairing_requests"), [])
        self.assertEqual(self.rows("reader_sessions"), [])

    def test_pairing_poll_keeps_one_request_and_only_hashes_are_persisted(self):
        pending = self.pairing(user_agent="Mozilla/5.0 Version/17.0 Safari/605.1")
        again = self.pairing(pairing_cookie=pending.pairing_cookie,
                             csrf_token=pending.payload["csrf_token"])
        self.assertEqual(again.payload["code"], pending.payload["code"])
        self.assertEqual(again.payload["expires_in"], 300)
        [row] = self.rows("reader_pairing_requests")
        self.assertNotIn(pending.pairing_cookie, repr(row))
        self.assertNotIn(pending.payload["code"], repr(row))
        self.assertNotEqual(row["code_hash"], hashlib.sha256(pending.payload["code"].encode()).hexdigest())
        info = self.service.claimable(pending.payload["code"])
        self.assertEqual(info["browser_family"], "Safari")
        self.assertEqual(info["ip"], "192.0.2.1")
        self.assertTrue(pending.payload["qr"].startswith("data:image/svg+xml;base64,"))

    def test_pairing_and_claim_create_web_surface_only_in_admin_workspace(self):
        display, session = self.paired(confirmed=False)
        self.assertEqual(display["transport"], "web")
        self.assertEqual(display["workspace_id"], self.workspace)
        self.assertIsNone(display["token"])
        self.assertEqual(self.service.bootstrap(session.reader_cookie)["screen"], "ready")
        self.assertEqual(self.service.authenticate(session.reader_cookie).surface_id, display["id"])
        self.assertEqual(len(self.rows("reader_pairings")), 1)
        self.post(self.service.refresh, session)
        self.assertEqual(self.rows("reader_pairings"), [])
        self.assertEqual(self.rows("reader_pairing_requests"), [])
        self.assertEqual(self.rows("auth_sessions"), [])
        self.assertNotIn(session.reader_cookie, repr(self.rows("reader_sessions")))
        self.assertNotIn(session.reader_cookie, repr(self.rows("reader_session_secrets")))

    def test_code_cannot_be_exchanged_from_another_browser_or_claimed_twice(self):
        pending = self.pairing()
        self.service.claim(self.workspace, pending.payload["code"], "Salle")
        self.assert_error("invalid_enrolment_code", lambda: self.service.claim(
            "other", pending.payload["code"], "Vol"))
        attacker = self.pairing()
        self.assertEqual(attacker.payload["screen"], "waiting")
        self.assertEqual(len(self.rows("reader_sessions")), 0)
        original = self.pairing(pairing_cookie=pending.pairing_cookie,
                                csrf_token=pending.payload["csrf_token"])
        self.assertEqual(original.payload["screen"], "ready")

    def test_code_expires_and_renewing_it_does_not_accept_the_old_code(self):
        pending = self.pairing()
        self.clock.now += 300
        self.assertIsNone(self.service.claimable(pending.payload["code"]))
        self.assert_error("invalid_enrolment_code", lambda: self.service.claim(
            self.workspace, pending.payload["code"], "Salle"))
        fresh = self.pairing(pairing_cookie=pending.pairing_cookie,
                             csrf_token=pending.payload["csrf_token"])
        self.assertNotEqual(fresh.payload["code"], pending.payload["code"])
        self.assertIsNotNone(self.service.claimable(fresh.payload["code"]))

    def test_quota_refusal_preserves_code_and_later_claim_can_succeed(self):
        def admission(workspace_id, adding, replacing, *, db):
            count = db.execute("SELECT COUNT(*) FROM displays WHERE workspace_id=?",
                               (workspace_id,)).fetchone()[0]
            return Decision(count + adding - replacing <= allowance[0], "screen_limit_reached")
        allowance = [0]
        service = ReaderService(self.controller, ORIGIN, ADMIN, admission=admission)
        pending = self.pairing(service)
        self.assert_error("screen_limit_reached", lambda: service.claim(
            self.workspace, pending.payload["code"], "Salle"), 403)
        self.assertIsNotNone(service.claimable(pending.payload["code"]))
        self.assertEqual(self.controller.rows(self.workspace), [])
        allowance[0] = 1
        service.claim(self.workspace, pending.payload["code"], "Salle")
        self.assertEqual(len(self.controller.rows(self.workspace)), 1)

    def test_concurrent_claims_across_connections_create_exactly_one_surface(self):
        pending = self.pairing()
        second_controller = Controller(self.root, ADMIN, "unused", clock=self.clock)
        other = ReaderService(second_controller, ORIGIN, ADMIN)
        barrier = threading.Barrier(2)
        def claim(service, workspace):
            barrier.wait()
            try:
                return service.claim(workspace, pending.payload["code"], "Salle")["id"]
            except DisplayError as error:
                return error.code
        with ThreadPoolExecutor(2) as pool:
            first = pool.submit(claim, self.service, self.workspace)
            second = pool.submit(claim, other, "other")
            results = [first.result(), second.result()]
        self.assertEqual(results.count("invalid_enrolment_code"), 1)
        self.assertEqual(len(self.rows("displays")), 1)

    def test_pairing_reservation_has_per_ip_limit_without_evicting_existing(self):
        pending = [self.pairing() for _ in range(5)]
        self.assert_error("too_many_pairings", lambda: self.pairing(), 429)
        self.assertIsNotNone(self.service.claimable(pending[0].payload["code"]))
        self.clock.now += 900
        self.pairing()
        self.assertEqual(len(self.rows("reader_pairing_requests")), 1)

    def test_unrecognized_cookie_can_be_replaced_but_valid_cookie_requires_csrf(self):
        pending = self.pairing(pairing_cookie="unknown")
        self.assert_error("invalid_csrf", lambda: self.pairing(
            pairing_cookie=pending.pairing_cookie), 403)
        self.clock.now += 900
        replacement = self.pairing(pairing_cookie=pending.pairing_cookie,
                                   csrf_token=pending.payload["csrf_token"])
        self.assertNotEqual(replacement.pairing_cookie, pending.pairing_cookie)

    def test_invalid_origin_and_content_type_do_not_allocate_pairings(self):
        for origin, content_type, code in [("", "application/json", "origin_refused"),
                (ADMIN, "application/json", "origin_refused"),
                (ORIGIN, "application/x-www-form-urlencoded", "invalid_message")]:
            self.assert_error(code, lambda: self.service.pairing(
                origin=origin, content_type=content_type))
        self.assertEqual(self.rows("reader_pairing_requests"), [])

    def test_get_does_not_slide_expiry_and_valid_post_slides_at_most_once_per_minute(self):
        _, session = self.paired()
        original = self.rows("reader_sessions")[0]["expires_at"]
        self.clock.now += 59
        self.post(self.service.renew, session)
        self.assertEqual(self.rows("reader_sessions")[0]["expires_at"], original)
        self.clock.now += 1
        self.service.bootstrap(session.reader_cookie)
        self.assertEqual(self.rows("reader_sessions")[0]["expires_at"], original)
        renewed = self.post(self.service.renew, session)
        self.assertEqual(self.rows("reader_sessions")[0]["expires_at"],
                         int(self.clock()) + 30 * DAY)
        self.assertEqual(renewed.payload["expires_in"], 30 * DAY)
        self.assertEqual(renewed.reader_cookie, session.reader_cookie)

    def test_expired_cookie_never_resurrects_and_unknown_cookie_is_not_revoked(self):
        _, session = self.paired()
        self.clock.now += 30 * DAY
        self.assertEqual(self.service.bootstrap(session.reader_cookie)["screen"], "expired")
        self.assert_error("session_expired", lambda: self.post(self.service.renew, session), 401)
        self.assert_error("session_expired", lambda: self.service.authenticate("unknown"), 401)
        self.assertEqual(self.rows("reader_sessions")[0]["expires_at"], int(self.clock()))

    def test_renew_denied_by_origin_csrf_and_type_does_not_touch_session(self):
        _, session = self.paired()
        original = self.rows("reader_sessions")
        self.clock.now += DAY
        for options, code in [({"origin": ""}, "origin_refused"),
                              ({"csrf_token": ""}, "invalid_csrf"),
                              ({"content_type": "text/plain"}, "invalid_message")]:
            self.assert_error(code, lambda: self.post(self.service.renew, session, **options))
        self.assertEqual(self.rows("reader_sessions"), original)

    def test_csrf_is_bound_to_credential_kind_and_server_key(self):
        pending = self.pairing()
        _, session = self.paired()
        self.assert_error("invalid_csrf", lambda: self.post(self.service.renew, session,
            csrf_token=pending.payload["csrf_token"]))
        self.controller.session_secret = b"a new test-only random server key"
        replacement_service = ReaderService(self.controller, ORIGIN, ADMIN)
        self.assert_error("invalid_csrf", lambda: self.post(replacement_service.renew, session))
        fresh = replacement_service.bootstrap(session.reader_cookie)
        accepted = replacement_service.renew(session.reader_cookie, fresh["csrf_token"], ORIGIN)
        self.assertEqual(accepted.payload["screen"], "ready")

    def test_non_ascii_csrf_is_refused_without_raising_a_server_error(self):
        _, session = self.paired()
        self.assert_error("invalid_csrf", lambda: self.post(
            self.service.renew, session, csrf_token="jeton-invalide-é"), 403)

    def test_server_key_change_reissues_a_claimable_pairing_code(self):
        pending = self.pairing()
        self.controller.session_secret = b"replacement test-only server secret"
        service = ReaderService(self.controller, ORIGIN, ADMIN)
        csrf = service.bootstrap(pairing_cookie=pending.pairing_cookie)["csrf_token"]
        fresh = self.pairing(service, pairing_cookie=pending.pairing_cookie, csrf_token=csrf)
        self.assertIsNone(service.claimable(pending.payload["code"]))
        self.assertIsNotNone(service.claimable(fresh.payload["code"]))

    def test_daily_rotation_recovers_lost_response_then_detects_reuse(self):
        _, session = self.paired()
        self.clock.now += DAY
        rotated = self.post(self.service.renew, session)
        self.assertNotEqual(rotated.reader_cookie, session.reader_cookie)
        repeated = self.post(self.service.renew, session)
        self.assertEqual(repeated.reader_cookie, rotated.reader_cookie)
        self.assertEqual(self.post(self.service.renew, rotated).payload["screen"], "ready")
        # A delayed request from another tab is refused during the grace, but
        # cannot destroy the new credential which the browser already holds.
        self.assert_error("invalid_csrf", lambda: self.post(self.service.refresh, session), 403)
        self.assertEqual(self.service.authenticate(rotated.reader_cookie).surface_id,
                         self.rows("reader_sessions")[0]["surface_id"])
        self.clock.now += 300
        self.assert_error("revoked", lambda: self.post(self.service.renew, session), 403)
        self.assert_error("revoked", lambda: self.service.authenticate(rotated.reader_cookie), 403)

    def test_delayed_old_cookie_post_after_new_cookie_ticket_keeps_new_session_usable(self):
        _, old = self.paired()
        self.clock.now += DAY
        new = self.post(self.service.renew, old)
        ticket = self.post(self.service.ticket, new).payload["ticket"]
        self.assert_error("invalid_csrf", lambda: self.post(self.service.refresh, old), 403)
        identity = self.service.consume_ticket(new.reader_cookie, ticket)
        self.assertEqual(identity, self.service.authenticate(new.reader_cookie))
        self.assertEqual(len(self.rows("reader_sessions")), 1)

    def test_old_rotation_secret_stops_working_after_five_minute_grace(self):
        _, session = self.paired()
        self.clock.now += DAY
        rotated = self.post(self.service.renew, session)
        self.clock.now += 300
        self.assert_error("revoked", lambda: self.post(self.service.renew, session), 403)
        self.assert_error("revoked", lambda: self.service.authenticate(rotated.reader_cookie), 403)

    def test_ticket_is_bound_to_cookie_surface_and_generation_and_consumed_once(self):
        display, session = self.paired()
        _, other = self.paired()
        ticket = self.post(self.service.ticket, session).payload["ticket"]
        self.assert_error("invalid_ticket", lambda: self.service.consume_ticket(
            other.reader_cookie, ticket, display["generation"]))
        self.assert_error("invalid_ticket", lambda: self.service.consume_ticket(
            session.reader_cookie, ticket, display["generation"] + 1))
        identity = self.service.consume_ticket(session.reader_cookie, ticket, display["generation"])
        self.assertEqual(identity.surface_id, display["id"])
        self.assert_error("invalid_ticket", lambda: self.service.consume_ticket(
            session.reader_cookie, ticket, display["generation"]))

    def test_ticket_expiry_and_consumption_never_slide_session_expiry(self):
        display, session = self.paired()
        ticket = self.post(self.service.ticket, session).payload["ticket"]
        expiry = self.rows("reader_sessions")[0]["expires_at"]
        self.clock.now += 30
        self.assert_error("invalid_ticket", lambda: self.service.consume_ticket(
            session.reader_cookie, ticket, display["generation"]))
        self.assertEqual(self.rows("reader_sessions")[0]["expires_at"], expiry)

    def test_revoke_is_scoped_and_tombstones_current_and_rotating_secrets(self):
        display, session = self.paired()
        self.clock.now += DAY
        rotated = self.post(self.service.renew, session)
        self.post(self.service.ticket, rotated)
        self.assertFalse(self.service.revoke("other", display["id"]))
        self.assertTrue(self.service.revoke(self.workspace, display["id"]))
        for cookie in (session.reader_cookie, rotated.reader_cookie):
            self.assert_error("revoked", lambda: self.service.authenticate(cookie), 403)
            self.assertEqual(self.service.bootstrap(cookie)["screen"], "revoked")
        for table in ("displays", "reader_sessions", "reader_session_secrets",
                      "reader_tickets", "reader_pairings", "commands"):
            self.assertEqual(self.rows(table), [], table)
        self.clock.now += 30 * DAY
        self.assert_error("session_expired", lambda: self.service.authenticate(session.reader_cookie), 401)

    def test_absolute_lifetime_caps_sliding_expiry(self):
        service = ReaderService(self.controller, ORIGIN, ADMIN, max_days=31)
        _, session = self.paired(service)
        self.clock.now += 2 * DAY
        renewed = self.post(service.renew, session)
        self.assertEqual(renewed.payload["expires_in"], 29 * DAY)
        self.clock.now += 29 * DAY
        self.assert_error("session_expired", lambda: service.authenticate(renewed.reader_cookie), 401)

    def test_sync_refresh_and_ticket_post_slide_without_rotating_cookie(self):
        _, session = self.paired()
        self.clock.now += DAY
        refreshed = self.post(self.service.refresh, session)
        self.assertEqual(refreshed.reader_cookie, session.reader_cookie)
        self.assertEqual(refreshed.payload["expires_in"], 30 * DAY)
        self.clock.now += DAY
        issued = self.post(self.service.ticket, refreshed)
        self.assertEqual(issued.reader_cookie, session.reader_cookie)
        self.assertEqual(issued.payload["expires_in"], 30 * DAY)
        self.assertEqual(len(self.rows("reader_session_secrets")), 1)

    def test_concurrent_ticket_consumption_has_only_one_winner(self):
        display, session = self.paired()
        ticket = self.post(self.service.ticket, session).payload["ticket"]
        second = ReaderService(Controller(self.root, ADMIN, "unused", clock=self.clock), ORIGIN, ADMIN)
        barrier = threading.Barrier(2)
        def consume(service):
            barrier.wait()
            try:
                return service.consume_ticket(session.reader_cookie, ticket, display["generation"]).surface_id
            except DisplayError as error:
                return error.code
        with ThreadPoolExecutor(2) as pool:
            first = pool.submit(consume, self.service)
            second_result = pool.submit(consume, second)
            results = [first.result(), second_result.result()]
        self.assertCountEqual(results, [display["id"], "invalid_ticket"])

    def test_concurrent_distinct_claims_cannot_exceed_workspace_quota(self):
        def admission(workspace_id, adding, replacing, *, db):
            used = db.execute("SELECT COUNT(*) FROM displays WHERE workspace_id=? AND transport='web'",
                              (workspace_id,)).fetchone()[0]
            return Decision(used + adding - replacing <= 1, "screen_limit_reached")
        first = ReaderService(self.controller, ORIGIN, ADMIN, admission=admission)
        second = ReaderService(Controller(self.root, ADMIN, "unused", clock=self.clock),
                               ORIGIN, ADMIN, admission=admission)
        codes = [self.pairing(service).payload["code"] for service in (first, second)]
        barrier = threading.Barrier(2)
        def claim(service, code):
            barrier.wait()
            try:
                return service.claim(self.workspace, code, "Salle")["id"]
            except DisplayError as error:
                return error.code
        with ThreadPoolExecutor(2) as pool:
            jobs = [pool.submit(claim, service, code)
                    for service, code in zip((first, second), codes)]
            results = [job.result() for job in jobs]
        self.assertEqual(results.count("screen_limit_reached"), 1)
        self.assertEqual(len(self.controller.rows(self.workspace)), 1)
        self.assertEqual(sum(first.claimable(code) is not None for code in codes), 1)

    def test_global_pairing_limit_does_not_evict_requests_from_other_addresses(self):
        for number in range(50):
            self.service.pairing(origin=ORIGIN, ip=f"192.0.2.{number // 5 + 1}")
        self.assert_error("too_many_pairings", lambda: self.service.pairing(
            origin=ORIGIN, ip="192.0.2.100"), 429)
        self.assertEqual(len(self.rows("reader_pairing_requests")), 50)

    def test_startup_discards_unclaimed_requests_and_unexchanged_claims_but_keeps_reader(self):
        display, session = self.paired()
        pending = self.pairing()
        stale = self.service.claim(self.workspace, pending.payload["code"], "Pas encore échangé")
        self.pairing()
        self.service.startup_cleanup()
        self.assertEqual(self.service.authenticate(session.reader_cookie).surface_id, display["id"])
        self.assertEqual(self.rows("reader_pairing_requests"), [])
        self.assertEqual(self.rows("reader_pairings"), [])
        self.assertEqual([row["id"] for row in self.controller.rows(self.workspace)], [display["id"]])
        self.assertNotEqual(stale["id"], display["id"])

    def test_hub_code_collision_callback_runs_outside_controller_lock(self):
        lock_taken = []
        attempts = []
        def in_use(code):
            attempts.append(code)
            def check_lock():
                taken = self.controller.lock.acquire(timeout=0.5)
                lock_taken.append(taken)
                if taken:
                    self.controller.lock.release()
            thread = threading.Thread(target=check_lock)
            thread.start()
            thread.join()
            return len(attempts) == 1
        service = ReaderService(self.controller, ORIGIN, ADMIN, code_in_use=in_use)
        pending = self.pairing(service)
        self.assertEqual(lock_taken, [True, True])
        self.assertNotEqual(pending.payload["code"], attempts[0])

    def test_revoke_removes_commands_in_same_transaction_as_surface(self):
        display, _ = self.paired()
        with self.controller._write() as db:
            db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,"
                       "generation,status,created_at,expires_at) VALUES (?,?,?,'reload_content',0,1,'pending',?,?)",
                       (display["id"], "test-command", self.workspace, int(self.clock()), int(self.clock()) + 90))
        self.service.revoke(self.workspace, display["id"])
        self.assertEqual(self.rows("commands"), [])

    def restored_surface(self):
        display, credentials = self.paired()
        with self.controller._write() as db:
            db.execute("UPDATE displays SET url='https://restored.example.test/',revision=7 "
                       "WHERE id=? AND workspace_id=?", (display["id"], self.workspace))
        restore_invalidate(self.root, clock=self.clock)
        return self.controller.row(self.workspace, display["id"]), credentials

    def test_restored_repair_keeps_id_configuration_generation_and_marker(self):
        restored, old = self.restored_surface()
        pending = self.pairing()
        repaired = self.service.claim(self.workspace, pending.payload["code"], "",
                                      replace_surface_id=restored["id"])
        self.assertEqual(repaired, restored)
        self.assertEqual(len(self.controller.rows(self.workspace)), 1)
        self.assert_error("session_expired", lambda: self.service.authenticate(old.reader_cookie))
        exchanged = self.pairing(pairing_cookie=pending.pairing_cookie,
                                 csrf_token=pending.payload["csrf_token"])
        self.assertNotEqual(exchanged.reader_cookie, old.reader_cookie)
        self.assertEqual(self.service.authenticate(exchanged.reader_cookie).surface_id, restored["id"])

    def test_restored_repair_can_rename_but_invalid_name_does_not_consume_code(self):
        restored, _ = self.restored_surface()
        pending = self.pairing()
        for name in ("a" * 101, "bad\nname", None):
            self.assert_error("invalid_name", lambda: self.service.claim(
                self.workspace, pending.payload["code"], name, replace_surface_id=restored["id"]), 422)
        repaired = self.service.claim(self.workspace, pending.payload["code"], "  Nom renouvelé  ",
                                      replace_surface_id=restored["id"])
        self.assertEqual(repaired["label"], "Nom renouvelé")
        self.assertEqual(repaired["url"], restored["url"])

    def test_empty_name_still_cannot_create_a_normal_new_surface(self):
        pending = self.pairing()
        self.assert_error("invalid_name", lambda: self.service.claim(
            self.workspace, pending.payload["code"], ""), 422)
        self.assertEqual(self.controller.rows(self.workspace), [])
        self.assertIsNotNone(self.service.claimable(pending.payload["code"]))

    def test_repair_cannot_attach_a_lan_or_remote_surface(self):
        restored, _ = self.restored_surface()
        pending = self.pairing()
        for transport in ("lan", "remote"):
            with self.controller._write() as db:
                db.execute("UPDATE displays SET transport=? WHERE id=? AND workspace_id=?",
                           (transport, restored["id"], self.workspace))
            self.assert_error("invalid_enrolment_code", lambda: self.service.claim(
                self.workspace, pending.payload["code"], "", replace_surface_id=restored["id"]), 403)
            self.assertIsNotNone(self.service.claimable(pending.payload["code"]))

    def test_denied_repair_admission_preserves_code_and_old_configuration(self):
        restored, _ = self.restored_surface()
        pending = self.pairing()
        def admission(workspace_id, adding, replacing, *, db):
            return Decision(False, "entitlements_unavailable")
        service = ReaderService(self.controller, ORIGIN, ADMIN, admission=admission)
        self.assert_error("entitlements_unavailable", lambda: service.claim(
            self.workspace, pending.payload["code"], "Nouveau nom", replace_surface_id=restored["id"]), 503)
        self.assertEqual(self.controller.row(self.workspace, restored["id"]), restored)
        self.assertIsNotNone(service.claimable(pending.payload["code"]))
        self.assertEqual(self.rows("reader_pairings"), [])

    def test_repair_rejects_foreign_missing_normal_and_already_session_bound_surfaces(self):
        restored, _ = self.restored_surface()
        pending = self.pairing()
        for workspace, target in (("other", restored["id"]), (self.workspace, "missing")):
            self.assert_error("invalid_enrolment_code", lambda: self.service.claim(
                workspace, pending.payload["code"], "Salle", replace_surface_id=target), 403)
        with self.controller._write() as db:
            db.execute("UPDATE displays SET restore_pending=0 WHERE id=? AND workspace_id=?",
                       (restored["id"], self.workspace))
        self.assert_error("invalid_enrolment_code", lambda: self.service.claim(
            self.workspace, pending.payload["code"], "Salle", replace_surface_id=restored["id"]), 403)
        with self.controller._write() as db:
            db.execute("UPDATE displays SET restore_pending=1 WHERE id=? AND workspace_id=?",
                       (restored["id"], self.workspace))
        self.service.claim(self.workspace, pending.payload["code"], "Salle", replace_surface_id=restored["id"])
        self.pairing(pairing_cookie=pending.pairing_cookie, csrf_token=pending.payload["csrf_token"])
        another = self.pairing()
        self.assert_error("invalid_enrolment_code", lambda: self.service.claim(
            self.workspace, another.payload["code"], "Salle", replace_surface_id=restored["id"]), 403)
        self.assertIsNotNone(self.service.claimable(another.payload["code"]))

    def test_failed_restored_repair_rolls_back_rename_and_preserves_code_for_retry(self):
        restored, _ = self.restored_surface()
        pending = self.pairing()
        with self.controller._write() as db:
            db.execute("CREATE TRIGGER fail_repair BEFORE INSERT ON reader_pairings "
                       "BEGIN SELECT RAISE(ABORT,'test rollback'); END")
        self.assert_error("entitlements_unavailable", lambda: self.service.claim(
            self.workspace, pending.payload["code"], "Nouveau nom", replace_surface_id=restored["id"]), 503)
        self.assertEqual(self.controller.row(self.workspace, restored["id"]), restored)
        self.assertEqual(self.rows("reader_pairings"), [])
        self.assertIsNotNone(self.service.claimable(pending.payload["code"]))
        with self.controller._write() as db:
            db.execute("DROP TRIGGER fail_repair")
        repaired = self.service.claim(self.workspace, pending.payload["code"], "Nouveau nom",
                                      replace_surface_id=restored["id"])
        self.assertEqual(repaired["id"], restored["id"])

    def test_two_concurrent_restored_repairs_create_only_one_pairing_and_keep_losing_code(self):
        restored, _ = self.restored_surface()
        requests = [self.pairing(), self.pairing()]
        other = ReaderService(Controller(self.root, ADMIN, "unused", clock=self.clock), ORIGIN, ADMIN)
        barrier = threading.Barrier(2)
        def claim(service, request):
            barrier.wait()
            try:
                return service.claim(self.workspace, request.payload["code"], "Salle",
                                     replace_surface_id=restored["id"])["id"]
            except DisplayError as error:
                return error.code
        with ThreadPoolExecutor(2) as pool:
            jobs = [pool.submit(claim, service, request)
                    for service, request in zip((self.service, other), requests)]
            results = [job.result() for job in jobs]
        self.assertCountEqual(results, [restored["id"], "invalid_enrolment_code"])
        self.assertEqual(len(self.rows("reader_pairings")), 1)
        self.assertEqual(len(self.controller.rows(self.workspace)), 1)
        self.assertEqual(sum(self.service.claimable(request.payload["code"]) is not None
                             for request in requests), 1)

    def test_abandoned_restored_claim_is_retained_on_startup_and_can_be_retried(self):
        restored, _ = self.restored_surface()
        pending = self.pairing()
        self.service.claim(self.workspace, pending.payload["code"], "", replace_surface_id=restored["id"])
        self.service.startup_cleanup()
        self.assertEqual(self.controller.row(self.workspace, restored["id"]), restored)
        self.assertEqual(self.rows("reader_pairings"), [])
        retry = self.pairing()
        repaired = self.service.claim(self.workspace, retry.payload["code"], "", replace_surface_id=restored["id"])
        self.assertEqual(repaired, restored)

    def test_expired_restored_claim_is_retained_during_public_pairing_cleanup(self):
        restored, _ = self.restored_surface()
        pending = self.pairing()
        self.service.claim(self.workspace, pending.payload["code"], "", replace_surface_id=restored["id"])
        self.clock.now += 900
        retry = self.pairing()
        self.assertEqual(self.controller.row(self.workspace, restored["id"]), restored)
        self.assertEqual(self.rows("reader_pairings"), [])
        self.service.claim(self.workspace, retry.payload["code"], "", replace_surface_id=restored["id"])

    def unconfirmed_exchange(self):
        pending = self.pairing()
        display = self.service.claim(self.workspace, pending.payload["code"], "Salle")
        exchanged = self.pairing(pairing_cookie=pending.pairing_cookie,
                                 csrf_token=pending.payload["csrf_token"])
        return pending, display, exchanged

    def test_lost_exchange_response_is_recoverable_with_same_cookie_and_one_session(self):
        limits = WorkspaceLimits(self.controller.db_path, 1, clock=self.clock)
        self.service = ReaderService(self.controller, ORIGIN, ADMIN, admission=limits.decide_new_screens)
        pending, display, first = self.unconfirmed_exchange()
        [binding] = self.rows("reader_pairings")
        before = self.rows("reader_sessions")
        self.clock.now += 10
        retry = self.pairing(pairing_cookie=pending.pairing_cookie,
                             csrf_token=pending.payload["csrf_token"])
        self.assertEqual(retry.reader_cookie, first.reader_cookie)
        self.assertTrue(retry.clear_pairing)
        self.assertEqual(self.rows("reader_sessions"), before)
        self.assertEqual(self.rows("reader_pairings"), [binding])
        self.assertEqual([row["id"] for row in self.controller.rows(self.workspace)], [display["id"]])
        self.assertEqual(binding["expires_at"], int(self.clock()) + 290)
        self.assertNotIn(first.reader_cookie, repr(self.rows("reader_sessions")))
        self.assertEqual((limits.snapshot(self.workspace).used, limits.snapshot(self.workspace).limit), (1, 1))

    def test_concurrent_exchange_retries_recover_same_secret_without_new_identity(self):
        pending = self.pairing()
        self.service.claim(self.workspace, pending.payload["code"], "Salle")
        other = ReaderService(Controller(self.root, ADMIN, "unused", clock=self.clock), ORIGIN, ADMIN)
        barrier = threading.Barrier(2)
        def exchange(service):
            barrier.wait()
            return service.pairing(pairing_cookie=pending.pairing_cookie,
                                   csrf_token=pending.payload["csrf_token"], origin=ORIGIN)
        with ThreadPoolExecutor(2) as pool:
            jobs = [pool.submit(exchange, service) for service in (self.service, other)]
            results = [job.result() for job in jobs]
        self.assertEqual(results[0].reader_cookie, results[1].reader_cookie)
        self.assertIsNotNone(results[0].reader_cookie)
        self.assertEqual(len(self.rows("reader_sessions")), 1)
        self.assertEqual(len(self.rows("reader_pairings")), 1)

    def test_first_valid_reader_post_closes_exchange_recovery_for_every_operation(self):
        for method in (self.service.renew, self.service.ticket, self.service.refresh):
            with self.subTest(operation=method.__name__):
                pending, display, first = self.unconfirmed_exchange()
                self.assertEqual(len([row for row in self.rows("reader_pairings")
                                      if row["surface_id"] == display["id"]]), 1)
                self.post(method, first)
                self.assertEqual([row for row in self.rows("reader_pairings")
                                  if row["surface_id"] == display["id"]], [])
                replay = self.pairing(pairing_cookie=pending.pairing_cookie,
                                      csrf_token=pending.payload["csrf_token"])
                self.assertIsNone(replay.reader_cookie)
                self.assertEqual(replay.payload["screen"], "waiting")
                self.assertNotEqual(replay.pairing_cookie, pending.pairing_cookie)
                self.assertEqual(self.service.authenticate(first.reader_cookie).surface_id, display["id"])

    def test_bootstrap_and_refused_posts_do_not_confirm_or_extend_exchange_recovery(self):
        pending, _, first = self.unconfirmed_exchange()
        binding = self.rows("reader_pairings")
        sessions = self.rows("reader_sessions")
        self.clock.now += 60
        self.assertEqual(self.service.bootstrap(first.reader_cookie)["screen"], "ready")
        self.assertEqual(self.service.bootstrap(pairing_cookie=pending.pairing_cookie)["screen"], "waiting")
        for options, error in (({"origin": ADMIN}, "origin_refused"),
                               ({"csrf_token": "invalid"}, "invalid_csrf")):
            self.assert_error(error, lambda: self.post(self.service.refresh, first, **options))
        self.assertEqual(self.rows("reader_pairings"), binding)
        self.assertEqual(self.rows("reader_sessions"), sessions)

    def test_authentication_and_bootstrap_reject_expired_unconfirmed_exchange_without_writes(self):
        _, display, first = self.unconfirmed_exchange()
        tables = ("displays", "reader_pairings", "reader_pairing_requests", "reader_sessions",
                  "reader_session_secrets", "reader_revocations", "reader_tickets")
        before = {table: self.rows(table) for table in tables}
        started_at = self.clock.now
        self.clock.now = started_at + 299
        self.assertEqual(self.service.authenticate(first.reader_cookie).surface_id, display["id"])
        self.assertEqual(self.service.bootstrap(first.reader_cookie)["screen"], "ready")
        self.assertEqual({table: self.rows(table) for table in tables}, before)

        for elapsed in (300, 301):
            with self.subTest(elapsed=elapsed):
                self.clock.now = started_at + elapsed
                self.assert_error("revoked", lambda: self.service.authenticate(first.reader_cookie), 403)
                self.assertEqual(self.service.bootstrap(first.reader_cookie)["screen"], "revoked")
                self.assertEqual({table: self.rows(table) for table in tables}, before)

    def test_startup_keeps_unconfirmed_exchange_recoverable_with_persisted_keys(self):
        pending, display, first = self.unconfirmed_exchange()
        self.clock.now += 60
        restarted = ReaderService(Controller(self.root, ADMIN, "unused", clock=self.clock), ORIGIN, ADMIN)
        restarted.startup_cleanup()
        self.assertEqual(len(self.rows("reader_pairings")), 1)
        before = (self.rows("reader_pairings"), self.rows("reader_sessions"))
        restarted.bootstrap(first.reader_cookie)
        restarted.bootstrap(pairing_cookie=pending.pairing_cookie)
        self.assertEqual((self.rows("reader_pairings"), self.rows("reader_sessions")), before)
        retry = restarted.pairing(pairing_cookie=pending.pairing_cookie,
                                   csrf_token=pending.payload["csrf_token"], origin=ORIGIN)
        self.assertEqual(retry.reader_cookie, first.reader_cookie)
        self.assertEqual(restarted.authenticate(retry.reader_cookie).surface_id, display["id"])

    def test_expired_unconfirmed_exchange_revokes_ghost_and_frees_normal_surface(self):
        limits = WorkspaceLimits(self.controller.db_path, 1, clock=self.clock)
        self.service = ReaderService(self.controller, ORIGIN, ADMIN, admission=limits.decide_new_screens)
        _, display, first = self.unconfirmed_exchange()
        self.clock.now += 300
        retry = self.pairing()
        self.assertEqual(self.rows("reader_sessions"), [])
        self.assertEqual(self.rows("reader_pairings"), [])
        self.assertEqual(self.controller.rows(self.workspace), [])
        self.assert_error("revoked", lambda: self.service.authenticate(first.reader_cookie), 403)
        self.assertNotIn(display["id"], [row["id"] for row in self.rows("displays")])
        replacement = self.service.claim(self.workspace, retry.payload["code"], "Salle")
        self.assertNotEqual(replacement["id"], display["id"])
        self.assertEqual(limits.snapshot(self.workspace).used, 1)

    def test_claim_directly_frees_expired_unconfirmed_surface_before_quota_admission(self):
        limits = WorkspaceLimits(self.controller.db_path, 1, clock=self.clock)
        self.service = ReaderService(self.controller, ORIGIN, ADMIN, admission=limits.decide_new_screens)
        _, display, first = self.unconfirmed_exchange()
        self.clock.now += 120
        retry = self.pairing()
        self.clock.now += 181
        before = (self.rows("reader_pairings"), self.rows("reader_sessions"))
        self.assertIsNotNone(self.service.claimable(retry.payload["code"]))
        self.assertEqual((self.rows("reader_pairings"), self.rows("reader_sessions")), before)

        replacement = self.service.claim(self.workspace, retry.payload["code"], "Nouvelle salle")

        self.assertNotEqual(replacement["id"], display["id"])
        self.assertEqual([row["id"] for row in self.controller.rows(self.workspace)], [replacement["id"]])
        self.assertEqual(limits.snapshot(self.workspace).used, 1)
        self.assertEqual(self.rows("reader_sessions"), [])
        self.assert_error("revoked", lambda: self.service.authenticate(first.reader_cookie), 403)

    def test_late_first_reader_post_cannot_resurrect_unconfirmed_exchange(self):
        _, _, first = self.unconfirmed_exchange()
        self.clock.now += 300
        self.assert_error("revoked", lambda: self.post(self.service.refresh, first), 403)
        self.assertEqual(self.rows("reader_sessions"), [])
        self.assertEqual(self.rows("reader_pairings"), [])
        self.assertEqual(self.controller.rows(self.workspace), [])

    def test_expired_unconfirmed_restored_exchange_releases_session_for_another_repair(self):
        restored, _ = self.restored_surface()
        pending = self.pairing()
        self.service.claim(self.workspace, pending.payload["code"], "", replace_surface_id=restored["id"])
        first = self.pairing(pairing_cookie=pending.pairing_cookie, csrf_token=pending.payload["csrf_token"])
        self.clock.now += 300
        retry = self.pairing()
        self.assert_error("revoked", lambda: self.service.authenticate(first.reader_cookie), 403)
        self.assertEqual(self.rows("reader_sessions"), [])
        self.assertEqual(self.rows("reader_pairings"), [])
        self.assertEqual(self.controller.row(self.workspace, restored["id"]), restored)
        self.service.claim(self.workspace, retry.payload["code"], "", replace_surface_id=restored["id"])

    def test_claim_directly_retries_expired_unconfirmed_restored_exchange_under_quota(self):
        limits = WorkspaceLimits(self.controller.db_path, 1, clock=self.clock)
        self.service = ReaderService(self.controller, ORIGIN, ADMIN, admission=limits.decide_new_screens)
        restored, _ = self.restored_surface()
        pending = self.pairing()
        self.service.claim(self.workspace, pending.payload["code"], "", replace_surface_id=restored["id"])
        first = self.pairing(pairing_cookie=pending.pairing_cookie, csrf_token=pending.payload["csrf_token"])
        self.clock.now += 120
        retry = self.pairing()
        self.clock.now += 181
        before = (self.rows("reader_pairings"), self.rows("reader_sessions"))
        self.assertIsNotNone(self.service.claimable(retry.payload["code"]))
        self.assertEqual((self.rows("reader_pairings"), self.rows("reader_sessions")), before)
        self.assertEqual(self.controller.row(self.workspace, restored["id"]), restored)

        repaired = self.service.claim(self.workspace, retry.payload["code"], "", replace_surface_id=restored["id"])

        self.assertEqual(repaired, restored)
        self.assertEqual(self.controller.rows(self.workspace), [restored])
        self.assertEqual(limits.snapshot(self.workspace).used, 1)
        self.assertEqual(self.rows("reader_sessions"), [])
        self.assert_error("revoked", lambda: self.service.authenticate(first.reader_cookie), 403)
        exchanged = self.pairing(pairing_cookie=retry.pairing_cookie, csrf_token=retry.payload["csrf_token"])
        self.assertEqual(self.service.authenticate(exchanged.reader_cookie).surface_id, restored["id"])


class ReaderSchemaTest(unittest.TestCase):
    def test_migration_from_schema_four_preserves_lan_and_existing_account_data(self):
        from display_control import schema
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        path = Path(temporary.name) / "controller.sqlite3"
        schema.migrate(path, steps=schema.STEPS[:4], clock=lambda: 1)
        tables = ("displays", "users", "auth_sessions", "workspaces", "workspace_plans",
                  "enrolment_tokens", "email_tokens", "recovery_codes")
        with closing(sqlite3.connect(path)) as db, db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 4)
            workspace = db.execute("SELECT id FROM workspaces").fetchone()[0]
            db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,"
                       "token,state,url,power,revision,workspace_id) "
                       "VALUES ('existing','https://agent.example.test','fingerprint','HDMI-1','Salle',"
                       "'ticket',X'010203','paired','https://content.example.test','off',17,?)", (workspace,))
            db.execute("INSERT INTO users (id,email,password_hash,created_at,workspace_id) "
                       "VALUES ('owner','owner@example.test','test-password-hash',1,?)", (workspace,))
            db.execute("INSERT INTO auth_sessions VALUES ('test-session-hash','owner',1,4000000000)")
            db.execute("INSERT INTO workspace_plans VALUES (?,7,'manual',1)", (workspace,))
            db.execute("INSERT INTO enrolment_tokens (id_hash,expires_at,workspace_id) "
                       "VALUES ('test-enrolment-hash',4000000000,?)", (workspace,))
            db.execute("INSERT INTO email_tokens (id_hash,purpose,email,user_id,expires_at) "
                       "VALUES ('test-email-hash','recovery','owner@example.test','owner',4000000000)")
            db.execute("INSERT INTO recovery_codes VALUES ('owner','test-recovery-hmac',NULL)")
            columns = {table: [row[1] for row in db.execute(f"PRAGMA table_info({table})")]
                       for table in tables}
            before = {table: db.execute(f"SELECT * FROM {table}").fetchall() for table in tables}
        backup = schema.migrate(path, clock=lambda: 2)
        self.assertIsNotNone(backup)
        with closing(sqlite3.connect(path)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], schema.LATEST)
            for table in tables:
                after = db.execute(f"SELECT {','.join(columns[table])} FROM {table}").fetchall()
                self.assertEqual(after, before[table], table)
            self.assertEqual(db.execute("SELECT transport,capabilities,render_status FROM displays").fetchone(),
                             ("lan", None, "unknown"))
            self.assertEqual(db.execute("SELECT COUNT(*) FROM reader_sessions").fetchone()[0], 0)
        with closing(sqlite3.connect(backup)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0], 4)
            self.assertEqual(db.execute("SELECT url,revision FROM displays").fetchone(),
                             ("https://content.example.test", 17))

    def test_surface_related_tables_reject_missing_or_changed_workspace(self):
        from display_control import schema
        with closing(sqlite3.connect(":memory:")) as db:
            schema._base(db, 1)
            schema._workspaces(db, 1)
            migrate_readers(db, 2)
            for table in ("reader_pairings", "reader_sessions", "reader_session_secrets",
                          "reader_revocations", "reader_tickets", "commands"):
                columns = db.execute(f"PRAGMA table_info({table})").fetchall()
                values = {column[1]: (1 if column[2] == "INTEGER" else "test") for column in columns}
                if "status" in values:
                    values["status"] = "pending"
                names = ",".join(values)
                placeholders = ",".join("?" for _ in values)
                invalid = dict(values, workspace_id=None)
                with self.assertRaises(sqlite3.IntegrityError, msg=table):
                    db.execute(f"INSERT INTO {table} ({names}) VALUES ({placeholders})", tuple(invalid.values()))
                db.execute(f"INSERT INTO {table} ({names}) VALUES ({placeholders})", tuple(values.values()))
                with self.assertRaises(sqlite3.IntegrityError, msg=table):
                    db.execute(f"UPDATE {table} SET workspace_id='other'")


if __name__ == "__main__":
    unittest.main()
