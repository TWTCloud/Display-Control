"""Backup codes are usable in the real account and two-step login forms."""

import re
import tempfile
import unittest
from pathlib import Path

from display_control import totp
from display_control.server import Controller, create_account, create_server_app
from support import Clock, csrf_of, login_as

EMAIL = "alice@example.test"
PASSWORD = "correct horse battery"


class BackupRouteTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.clock = Clock(1_700_000_000)
        self.controller = Controller(Path(temporary.name), "https://localhost:8780", "", clock=self.clock)
        self.account = create_account(self.controller.directory, EMAIL, PASSWORD)
        self.app = create_server_app(self.controller, "", clock=self.clock)
        self.client = self.app.test_client()
        self.assertEqual(login_as(self.client, EMAIL).status_code, 302)

    def post(self, path, **data):
        csrf = csrf_of(self.client.get("/account").text)
        return self.client.post(path, data={"csrf": csrf, **data})

    @staticmethod
    def codes(page):
        return re.findall(r'<code class="recovery-code">([A-Z2-9]{8})</code>', page)

    def enable(self):
        self.assertEqual(self.post("/account/totp/start").status_code, 302)
        page = self.client.get("/account").text
        secret = re.search(r'<code class="totp-secret">([A-Z2-7]+)</code>', page).group(1)
        code = totp.code_at(secret, int(self.clock() // 30))
        self.assertEqual(self.post("/account/totp/enable", code=code).status_code, 302)
        with self.client.session_transaction() as state:
            stored_cookie_state = repr(dict(state))
        self.before_codes_cookie = self.client.get_cookie("__Host-session").value
        reply = self.client.get("/account")
        codes = self.codes(reply.text)
        self.assertEqual(len(codes), 10)
        self.assertEqual(reply.headers["Cache-Control"], "no-store")
        for code in codes:
            self.assertNotIn(code, stored_cookie_state)
        return codes

    def second_step(self, client, code):
        self.assertEqual(login_as(client, EMAIL).location, "/login/totp")
        page = client.get("/login/totp")
        return client.post("/login/totp", data={"csrf": csrf_of(page.text), "code": code})

    def test_activation_displays_ten_codes_once_and_no_plaintext_in_the_signed_session(self):
        codes = self.enable()
        again = self.client.get("/account").text
        self.assertFalse(self.codes(again))
        for code in codes:
            self.assertNotIn(code, again)

    def test_replaying_the_signed_cookie_cannot_display_the_codes_again(self):
        codes = self.enable()
        self.client.set_cookie("__Host-session", self.before_codes_cookie)
        page = self.client.get("/account").text
        self.assertFalse(self.codes(page))
        for code in codes:
            self.assertNotIn(code, page)

    def test_backup_login_and_replay_follow_the_totp_challenge(self):
        codes = self.enable()
        client = self.app.test_client()
        self.assertEqual(self.second_step(client, codes[0]).location, "/")
        self.assertEqual(client.get("/").status_code, 200)
        self.assertEqual(self.second_step(self.app.test_client(), codes[0]).status_code, 401)
        self.assertIsNotNone(self.controller.user(self.account)["totp_secret"])

    def test_regenerate_requires_csrf_password_and_factor_and_displays_once(self):
        codes = self.enable()
        self.assertEqual(self.client.post("/account/recovery-codes", data={}).status_code, 403)
        self.assertEqual(self.post("/account/recovery-codes", password="wrong", code=codes[0]).status_code, 401)
        self.assertEqual(self.post("/account/recovery-codes", password=PASSWORD, code=codes[0]).status_code, 302)
        fresh = self.codes(self.client.get("/account").text)
        self.assertEqual(len(fresh), 10)
        self.assertFalse(set(fresh) & set(codes))
        self.assertFalse(self.codes(self.client.get("/account").text))
        self.assertEqual(self.second_step(self.app.test_client(), codes[1]).status_code, 401)

    def test_a_refusal_is_shown_in_the_card_whose_form_was_sent(self):
        codes = self.enable()
        for path, title in (("/account/recovery-codes", "recovery-title"),
                            ("/account/totp/disable", "totp-title")):
            with self.subTest(path=path):
                page = self.post(path, password="wrong", code=codes[0]).text
                self.assertEqual(page.count('role="alert"'), 1)
                before_alert = page.split('role="alert"')[0]
                self.assertEqual(re.findall(r'id="([a-z]+-title)"', before_alert)[-1], title)
                self.assertIn(f'action="{path}"', page.split('role="alert"')[1].split("</form>")[0])

    def test_disabling_second_factor_accepts_a_backup_code_after_password(self):
        codes = self.enable()
        self.assertEqual(self.post("/account/totp/disable", password=PASSWORD, code=codes[0]).status_code, 302)
        self.assertIsNone(self.controller.user(self.account)["totp_secret"])
        self.assertEqual(login_as(self.app.test_client(), EMAIL).location, "/")
        with self.controller._db() as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM recovery_codes WHERE user_id=?",
                                        (self.account,)).fetchone()[0], 0)

    def test_two_remaining_codes_warn_on_the_account_page(self):
        codes = self.enable()
        for code in codes[:8]:
            self.assertEqual(self.second_step(self.app.test_client(), code).status_code, 302)
        self.assertIn("2 codes de secours restants", self.client.get("/account").text)


if __name__ == "__main__":
    unittest.main()
