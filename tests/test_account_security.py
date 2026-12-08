"""Second-factor proofs and their effects share the real SQLite transaction."""

import sqlite3
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from display_control import totp
from display_control.account_security import AccountSecurity
from display_control.recovery_codes import remaining_codes
from display_control.server import Controller, create_account
from support import Clock

PASSWORD = "correct horse battery"


class AccountSecurityTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.clock = Clock(1_700_000_000)
        self.controller = Controller(Path(temporary.name), "https://admin.example.test", "", clock=self.clock)
        self.account = create_account(self.controller.directory, "alice@example.test", PASSWORD)
        self.other = create_account(self.controller.directory, "bob@example.test", PASSWORD)
        self.security = AccountSecurity(self.controller)
        self.secret = totp.generate_secret()
        self.sid = self.controller.create_session(self.account, 3600)

    def code(self):
        return totp.code_at(self.secret, int(self.clock() // 30))

    def enable(self):
        return self.security.enable_totp(self.account, self.secret, self.code(), keep_sid=self.sid)

    def remaining(self, account=None):
        with self.controller._db() as db:
            return remaining_codes(db, account or self.account)

    def challenge(self, account=None):
        return self.controller.create_challenge(account or self.account, 300)

    def test_activation_generates_ten_codes_atomically_and_cannot_replace_an_active_secret(self):
        other_session = self.controller.create_session(self.account, 3600)
        codes = self.enable()
        self.assertEqual(len(set(codes)), 10)
        self.assertEqual(self.remaining(), 10)
        self.assertEqual(self.remaining(self.other), 0)
        self.assertIsNone(self.controller.session_account(other_session, 3600))
        self.assertEqual(self.controller.session_account(self.sid, 3600), self.account)
        self.assertIsNone(self.security.enable_totp(self.account, totp.generate_secret(), "000000", keep_sid=self.sid))
        self.assertEqual(self.remaining(), 10)
        with self.controller._db() as db:
            self.assertNotIn(codes[0], repr(db.execute("SELECT * FROM recovery_codes").fetchall()))

    def test_backup_login_is_one_time_and_retains_totp(self):
        codes = self.enable()
        proof = self.challenge()
        result = self.security.finish_challenge(proof, codes[0], 3600)
        self.assertEqual(result[0], self.account)
        self.assertEqual(self.controller.session_account(result[1], 3600), self.account)
        self.assertEqual(self.remaining(), 9)
        self.assertIsNotNone(self.controller.user(self.account)["totp_secret"])
        self.assertIsNone(self.security.finish_challenge(self.challenge(), codes[0], 3600))

    def test_login_failure_uses_the_same_five_attempts_as_totp(self):
        codes = self.enable()
        proof = self.challenge()
        for _ in range(5):
            self.assertIsNone(self.security.finish_challenge(proof, "BAD-CODE", 3600))
        self.assertIsNone(self.controller.challenge_account(proof))
        self.assertIsNone(self.security.finish_challenge(proof, codes[0], 3600))
        self.assertEqual(self.remaining(), 10)

    def test_last_backup_code_cannot_open_two_sessions_concurrently(self):
        codes = self.enable()
        proofs = (self.challenge(), self.challenge())
        barrier = threading.Barrier(2)
        def submit(proof):
            barrier.wait()
            return self.security.finish_challenge(proof, codes[0], 3600)
        with ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(submit, proofs))
        self.assertEqual(sum(result is not None for result in results), 1)
        self.assertEqual(self.remaining(), 9)

    def test_failed_session_insert_rolls_back_code_consumption_and_challenge(self):
        codes = self.enable()
        proof = self.challenge()
        with self.controller._db() as db:
            db.execute("CREATE TRIGGER break_login BEFORE INSERT ON auth_sessions "
                       "BEGIN SELECT RAISE(ABORT, 'injected'); END")
        with self.assertRaises(sqlite3.Error):
            self.security.finish_challenge(proof, codes[0], 3600)
        self.assertEqual(self.remaining(), 10)
        self.assertEqual(self.controller.challenge_account(proof), self.account)

    def test_regeneration_requires_password_and_a_factor_and_invalidates_old_codes(self):
        codes = self.enable()
        self.assertIsNone(self.security.regenerate(self.account, "wrong", codes[0], keep_sid=self.sid))
        self.assertEqual(self.remaining(), 10)
        fresh = self.security.regenerate(self.account, PASSWORD, codes[0], keep_sid=self.sid)
        self.assertEqual(len(fresh), 10)
        self.assertFalse(set(codes) & set(fresh))
        self.assertIsNone(self.security.finish_challenge(self.challenge(), codes[1], 3600))
        self.assertIsNotNone(self.security.finish_challenge(self.challenge(), fresh[0], 3600))

    def test_disabling_accepts_a_backup_code_but_password_failure_never_consumes_it(self):
        codes = self.enable()
        self.assertFalse(self.security.disable(self.account, "wrong", codes[0], keep_sid=self.sid))
        self.assertEqual(self.remaining(), 10)
        self.assertTrue(self.security.disable(self.account, PASSWORD, codes[0], keep_sid=self.sid))
        self.assertIsNone(self.controller.user(self.account)["totp_secret"])
        self.assertEqual(self.remaining(), 0)
        self.assertEqual(self.controller.session_account(self.sid, 3600), self.account)

    def test_expired_challenge_and_another_accounts_code_do_not_authenticate(self):
        codes = self.enable()
        self.assertIsNone(self.security.finish_challenge(self.challenge(self.other), codes[0], 3600))
        proof = self.challenge()
        self.clock.now += 300
        self.assertIsNone(self.security.finish_challenge(proof, codes[0], 3600))
        self.assertEqual(self.remaining(), 10)

    def test_deletion_reauthenticates_and_consumes_the_factor_with_the_deletion(self):
        codes = self.enable()
        self.assertIsNone(self.security.delete(self.account, "wrong", codes[0]))
        self.assertEqual(self.remaining(), 10)
        result = self.security.delete(self.account, PASSWORD, codes[0])
        self.assertTrue(result.deleted)
        self.assertIsNone(self.controller.user(self.account))
        self.assertIsNotNone(self.controller.user(self.other))

    def test_failed_deletion_rolls_back_the_backup_proof_and_all_rows(self):
        codes = self.enable()
        with self.controller._db() as db:
            db.execute("CREATE TRIGGER refuse_delete BEFORE DELETE ON users "
                       "BEGIN SELECT RAISE(ABORT, 'injected'); END")
        with self.assertRaises((ValueError, sqlite3.Error)):
            self.security.delete(self.account, PASSWORD, codes[0])
        self.assertEqual(self.remaining(), 10)
        self.assertIsNotNone(self.controller.user(self.account))

    def test_disclosure_is_bound_to_account_and_session_and_expires(self):
        codes = self.enable()
        reference = self.security.disclose(self.account, self.sid, codes)
        self.assertFalse(self.security.take_disclosure(reference, self.other, self.sid))
        self.assertFalse(self.security.take_disclosure(reference, self.account, "other-session"))
        self.assertEqual(self.security.take_disclosure(reference, self.account, self.sid), codes)
        self.assertFalse(self.security.take_disclosure(reference, self.account, self.sid))
        reference = self.security.disclose(self.account, self.sid, codes)
        self.clock.now += 300
        self.assertFalse(self.security.take_disclosure(reference, self.account, self.sid))

    def test_two_disclosure_requests_cannot_both_get_the_codes(self):
        codes = self.enable()
        reference = self.security.disclose(self.account, self.sid, codes)
        barrier = threading.Barrier(2)
        def take(_):
            barrier.wait()
            return self.security.take_disclosure(reference, self.account, self.sid)
        with ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(take, range(2)))
        self.assertEqual(sum(bool(result) for result in results), 1)


if __name__ == "__main__":
    unittest.main()
