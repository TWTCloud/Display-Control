"""Mail confirmation and recovery never activate or authenticate an unproven account."""

import re
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from functools import partial
from pathlib import Path

from werkzeug.security import check_password_hash

from display_control import totp
from display_control.email_accounts import (EmailAccounts, EmailInputError, EmailRateLimited,
                                           EmailTokenError, EmailUnavailable, valid_signup_email)
from display_control.server import Controller, insert_account
from support import Clock

EMAIL = "alice@example.test"
PASSWORD = "correct horse battery"
NEW_PASSWORD = "another safe password"
PUBLIC_URL = "https://controller.example.test"


class Outbox:
    def __init__(self):
        self.messages = []
        self.accepting = True

    def enqueue(self, recipient, subject, body):
        if not self.accepting:
            return False
        self.messages.append((recipient, subject, body))
        return True

    def token(self, index=-1):
        return re.search(r'#t=([A-Za-z0-9_-]+)', self.messages[index][2]).group(1)


class EmailAccountsTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.clock = Clock()
        self.controller = Controller(self.directory, PUBLIC_URL, "00" * 32, clock=self.clock)
        self.outbox = Outbox()
        self.service = self.service_for(self.outbox)

    def service_for(self, outbox):
        return EmailAccounts(self.controller.db_path, PUBLIC_URL, outbox,
                             secret=self.controller.session_secret,
                             create_user=partial(insert_account, adopt_ownerless=False),
                             clock=self.clock)

    def request_signup(self, email=EMAIL, password=PASSWORD, ip="203.0.113.1"):
        return self.service.request_signup(email, password, ip=ip)

    def count(self, table):
        with self.controller._db() as db:
            return db.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]

    def account(self):
        self.request_signup()
        ident = self.service.confirm_signup(self.outbox.token(), PASSWORD)
        return ident

    def test_address_validation_refuses_ambiguous_or_injectable_destinations(self):
        for good in (EMAIL, "name+tag@example.test", "prenom.nom@sub.example.test"):
            self.assertTrue(valid_signup_email(good), good)
        for bad in ("@", "a@", "@example.test", "a@b@c.test", "a@localhost", "a b@example.test",
                    "a\x00@example.test", "a\r\nBcc:x@example.test", "x" * 65 + "@example.test",
                    "x@-example.test", "x@example-.test", "x@a..test", "x" * 254 + "@a.test"):
            with self.subTest(address=bad):
                self.assertFalse(valid_signup_email(bad))

    def test_signup_stores_only_a_pending_hash_before_mail_confirmation(self):
        self.assertIsNone(self.request_signup(email="ALICE@Example.Test"))
        self.assertEqual(self.controller.user_count(), 0)
        self.assertEqual(self.count("workspaces"), 1)
        token = self.outbox.token()
        recipient, subject, body = self.outbox.messages[0]
        self.assertEqual(recipient, EMAIL)
        self.assertIn(PUBLIC_URL + "/join#t=", body)
        with self.controller._db() as db:
            row = dict(db.execute("SELECT * FROM email_tokens").fetchone())
        self.assertEqual(row["purpose"], "signup")
        self.assertEqual(row["email"], EMAIL)
        self.assertTrue(check_password_hash(row["password_hash"], PASSWORD))
        self.assertNotIn(PASSWORD, repr(row))
        self.assertNotIn(token, repr(row))
        self.assertNotIn(PASSWORD, body + subject)

    def test_non_ascii_domain_is_refused_before_creating_undeliverable_mail(self):
        for method in (self.service.request_signup, self.service.request_recovery):
            with self.subTest(method=method.__name__), self.assertRaises(EmailInputError):
                if method == self.service.request_signup:
                    method("alice@bücher.example", PASSWORD, ip="203.0.113.8")
                else:
                    method("alice@bücher.example", ip="203.0.113.8")
        self.assertEqual(self.count("email_tokens"), 0)
        self.assertEqual(self.outbox.messages, [])
        self.assertTrue(valid_signup_email("alice@xn--bcher-kva.example"))

    def test_confirmation_activates_a_new_space_without_lan_and_is_single_use(self):
        ident = self.account()
        user = self.controller.user(ident)
        self.assertEqual(user["email"], EMAIL)
        self.assertFalse(self.controller.lan_access(user["workspace_id"]))
        self.assertNotEqual(user["workspace_id"], self.controller.origin_workspace())
        self.assertEqual(self.count("auth_sessions"), 0)
        with self.assertRaises(EmailTokenError):
            self.service.confirm_signup(self.outbox.token(), PASSWORD)
        self.assertEqual(self.controller.user_count(), 1)

    def test_an_existing_account_receives_no_new_signup_token_and_is_not_replaced(self):
        ident = self.account()
        before = dict(self.controller.user(ident))
        pending_count = self.count("email_tokens")
        self.assertIsNone(self.request_signup(password=NEW_PASSWORD, ip="203.0.113.2"))
        self.assertEqual(dict(self.controller.user(ident)), before)
        self.assertEqual(self.count("email_tokens"), pending_count)
        body = self.outbox.messages[-1][2]
        self.assertIn(PUBLIC_URL + "/login", body)
        self.assertNotIn("#t=", body)

    def test_signup_token_expires_after_24_hours_and_forgery_changes_nothing(self):
        self.request_signup()
        token = self.outbox.token()
        with self.assertRaises(EmailTokenError):
            self.service.confirm_signup("forged-" + token, PASSWORD)
        self.clock.now += 24 * 3600
        with self.assertRaises(EmailTokenError):
            self.service.confirm_signup(token, PASSWORD)
        self.assertEqual(self.controller.user_count(), 0)
        self.assertEqual(self.count("workspaces"), 1)

    def test_two_tokens_for_one_address_create_only_one_account_under_concurrency(self):
        self.request_signup()
        self.request_signup(ip="203.0.113.2")
        tokens = [self.outbox.token(0), self.outbox.token(1)]
        services = [self.service, self.service_for(Outbox())]
        barrier = threading.Barrier(2)

        def confirm(pair):
            service, token = pair
            barrier.wait()
            try:
                service.confirm_signup(token, PASSWORD)
            except EmailTokenError:
                return False
            return True

        with ThreadPoolExecutor(max_workers=2) as pool:
            self.assertEqual(sorted(pool.map(confirm, zip(services, tokens))), [False, True])
        self.assertEqual(self.controller.user_count(), 1)
        self.assertEqual(self.count("workspaces"), 2)

    def test_failed_activation_rolls_back_space_and_keeps_the_token_usable(self):
        self.request_signup()
        token = self.outbox.token()
        with self.controller._db() as db:
            db.execute("CREATE TRIGGER break_signup BEFORE INSERT ON users "
                       "BEGIN SELECT RAISE(ABORT, 'private-schema'); END")
        with self.assertRaises(EmailUnavailable) as raised:
            self.service.confirm_signup(token, PASSWORD)
        self.assertNotIn("private-schema", str(raised.exception))
        self.assertEqual(self.controller.user_count(), 0)
        self.assertEqual(self.count("workspaces"), 1)
        with self.controller._db() as db:
            self.assertIsNone(db.execute("SELECT used_at FROM email_tokens").fetchone()[0])
            db.execute("DROP TRIGGER break_signup")
        self.assertIsNotNone(self.service.confirm_signup(token, PASSWORD))

    def test_invalid_input_or_full_mail_queue_never_creates_an_account(self):
        for email, password in (("@", PASSWORD), (EMAIL, "short")):
            with self.assertRaises(EmailInputError):
                self.request_signup(email, password)
        self.assertEqual(self.count("email_tokens"), 0)
        self.outbox.accepting = False
        self.assertIsNone(self.request_signup())
        self.assertEqual(self.controller.user_count(), 0)

    def test_only_existing_unmanaged_accounts_receive_recovery_mail(self):
        ident = self.account()
        self.controller.sync_admin("operator@example.test", PASSWORD)
        self.outbox.messages.clear()
        for address in (EMAIL, "missing@example.test", "operator@example.test"):
            self.assertIsNone(self.service.request_recovery(address, ip="203.0.113.3"))
        self.assertEqual(len(self.outbox.messages), 1)
        self.assertEqual(self.outbox.messages[0][0], EMAIL)
        with self.controller._db() as db:
            row = db.execute("SELECT user_id FROM email_tokens WHERE purpose='recovery'").fetchone()
        self.assertEqual(row[0], ident)

    def test_recovery_revokes_sessions_and_challenges_without_disabling_totp(self):
        ident = self.account()
        self.controller.enable_totp(ident, totp.generate_secret(), 10)
        before = dict(self.controller.user(ident))
        self.controller.create_session(ident, 3600)
        self.controller.create_session(ident, 3600)
        self.controller.create_challenge(ident, 300)
        self.service.request_recovery(EMAIL, ip="203.0.113.2")
        token = self.outbox.token()
        self.assertIsNone(self.service.confirm_recovery(token, NEW_PASSWORD))
        after = self.controller.user(ident)
        self.assertTrue(check_password_hash(after["password_hash"], NEW_PASSWORD))
        self.assertFalse(check_password_hash(after["password_hash"], PASSWORD))
        self.assertEqual(after["totp_secret"], before["totp_secret"])
        self.assertEqual(after["totp_last_step"], before["totp_last_step"])
        self.assertEqual(self.count("auth_sessions"), 0)
        self.assertEqual(self.count("auth_challenges"), 0)
        with self.assertRaises(EmailTokenError):
            self.service.confirm_recovery(token, PASSWORD)

    def test_a_bad_password_does_not_consume_a_recovery_token(self):
        self.account()
        self.service.request_recovery(EMAIL, ip="203.0.113.2")
        token = self.outbox.token()
        with self.assertRaises(EmailInputError):
            self.service.confirm_recovery(token, "short")
        self.service.confirm_recovery(token, NEW_PASSWORD)

    def test_recovery_expiry_and_token_purposes_are_enforced(self):
        self.request_signup()
        signup_token = self.outbox.token()
        with self.assertRaises(EmailTokenError):
            self.service.confirm_recovery(signup_token, NEW_PASSWORD)
        self.service.confirm_signup(signup_token, PASSWORD)
        self.service.request_recovery(EMAIL, ip="203.0.113.2")
        recovery_token = self.outbox.token()
        with self.assertRaises(EmailTokenError):
            self.service.confirm_signup(recovery_token, PASSWORD)
        self.clock.now += 3600
        with self.assertRaises(EmailTokenError):
            self.service.confirm_recovery(recovery_token, NEW_PASSWORD)

    def test_old_recovery_token_cannot_change_a_recreated_account_with_same_email(self):
        ident = self.account()
        self.service.request_recovery(EMAIL, ip="203.0.113.2")
        token = self.outbox.token()
        with self.controller._db() as db:
            db.execute("DELETE FROM users WHERE id=?", (ident,))
        other = self.controller.create_first_user(EMAIL, PASSWORD)
        with self.assertRaises(EmailTokenError):
            self.service.confirm_recovery(token, NEW_PASSWORD)
        self.assertTrue(check_password_hash(self.controller.user(other)["password_hash"], PASSWORD))

    def test_recipient_budget_is_shared_across_ips_and_resets_after_an_hour(self):
        for i in range(3):
            self.service.request_recovery(EMAIL, ip=f"203.0.113.{i}")
        with self.assertRaises(EmailRateLimited) as limited:
            self.service.request_recovery(EMAIL, ip="203.0.113.99")
        self.assertEqual(limited.exception.retry_after, 3600)
        self.clock.now += 3601
        self.service.request_recovery(EMAIL, ip="203.0.113.99")

    def test_ip_and_instance_budgets_do_not_depend_on_account_existence(self):
        for i in range(5):
            self.service.request_recovery(f"missing{i}@example.test", ip="203.0.113.1")
        with self.assertRaises(EmailRateLimited):
            self.service.request_recovery("new@example.test", ip="203.0.113.1")
        for i in range(195):
            self.service.request_recovery(f"recipient{i}@example.test", ip=f"198.51.100.{i}")
        with self.assertRaises(EmailRateLimited):
            self.service.request_recovery("last@example.test", ip="192.0.2.1")
        self.assertEqual(len(self.outbox.messages), 0)

    def test_no_address_password_or_token_is_logged(self):
        with self.assertLogs("display_control.auth", "INFO") as capture:
            self.request_signup()
            token = self.outbox.token()
            ident = self.service.confirm_signup(token, PASSWORD)
            self.service.request_recovery(EMAIL, ip="203.0.113.2")
        text = "\n".join(capture.output)
        for private in (EMAIL, PASSWORD, token, ident):
            self.assertNotIn(private, text)


if __name__ == "__main__":
    unittest.main()
