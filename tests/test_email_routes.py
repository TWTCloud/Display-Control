"""Real Flask routes activate only an e-mail proof and preserve TOTP on recovery."""

import tempfile
import unittest
from pathlib import Path

from display_control import totp
from display_control.server import Controller, create_server_app
from support import Clock, csrf_of, login_as
from test_email_accounts import EMAIL, PASSWORD, NEW_PASSWORD, PUBLIC_URL, Outbox


class EmailRouteTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.controller = Controller(Path(temporary.name), PUBLIC_URL, "00" * 32, clock=Clock())
        self.outbox = Outbox()
        self.app = create_server_app(self.controller, "", signup_enabled=True,
                                     public_url=PUBLIC_URL, mailer=self.outbox,
                                     clock=self.controller.clock)

    def post(self, client, path, **data):
        page_path = "/recover/confirm" if path == "/recover/confirm" else path
        token = csrf_of(client.get(page_path).get_data(as_text=True))
        if path == "/join":
            data.setdefault("password", PASSWORD)
        return client.post(path, data={"csrf": token, **data})

    def signup_request(self, client=None):
        client = client or self.app.test_client()
        return client, self.post(client, "/signup", email=EMAIL, password=PASSWORD)

    def activate(self, client=None):
        client, request = self.signup_request(client)
        self.assertEqual(request.status_code, 202)
        response = self.post(client, "/join", token=self.outbox.token())
        self.assertEqual(response.status_code, 303)
        return client, self.controller.user_by_email(EMAIL)

    def test_signup_requires_confirmation_before_an_account_or_session_exists(self):
        client, answer = self.signup_request()
        self.assertEqual(answer.status_code, 202)
        self.assertEqual(self.controller.user_count(), 0)
        self.assertIn("e-mail", answer.get_data(as_text=True))
        with client.session_transaction() as state:
            self.assertNotIn("sid", state)
        token = self.outbox.token()
        confirmed = self.post(client, "/join", token=token)
        self.assertEqual(confirmed.location, "/")
        self.assertEqual(client.get("/").status_code, 200)
        self.assertEqual(self.controller.user_count(), 1)

    def test_signup_existing_and_new_addresses_have_the_same_public_response(self):
        self.activate()
        pages = []
        for address in (EMAIL, "unknown@example.test"):
            reply = self.post(self.app.test_client(), "/signup", email=address, password=PASSWORD)
            self.assertEqual(reply.status_code, 202)
            pages.append(reply.get_data(as_text=True))
            self.assertNotIn(address, pages[-1])
        # Nonces are intentionally fresh; the visible message is the same fixed text.
        for page in pages:
            self.assertIn("Si cette adresse peut être utilisée", page)
        self.assertEqual(self.controller.user_count(), 1)

    def test_competing_signup_cannot_activate_an_attackers_password(self):
        victim, _ = self.signup_request()
        victim_token = self.outbox.token()
        attacker = self.app.test_client()
        self.assertEqual(self.post(attacker, "/signup", email=EMAIL,
                                   password="attacker chosen password").status_code, 202)
        attacker_token = self.outbox.token()
        wrong_link = self.post(victim, "/join", token=attacker_token, password=PASSWORD)
        self.assertEqual(wrong_link.status_code, 400)
        self.assertEqual(self.controller.user_count(), 0)
        self.assertEqual(self.post(victim, "/join", token=victim_token, password=PASSWORD).status_code, 303)

    def test_get_or_query_token_never_consumes_a_confirmation(self):
        client, _ = self.signup_request()
        token = self.outbox.token()
        for path in ("/join", "/join?t=" + token, "/join?token=" + token):
            response = client.get(path)
            self.assertEqual(response.status_code, 200)
            self.assertNotIn(token, response.get_data(as_text=True))
            self.assertEqual(self.controller.user_count(), 0)
        self.assertEqual(self.post(client, "/join", token=token).status_code, 303)

    def test_disabling_signup_also_closes_activation_of_outstanding_links(self):
        self.signup_request()
        token = self.outbox.token()
        closed = create_server_app(self.controller, "", public_url=PUBLIC_URL,
                                   mailer=self.outbox, signup_enabled=False)
        client = closed.test_client()
        for method in (client.get, client.post):
            reply = method("/join", data={"token": token})
            self.assertEqual(reply.status_code, 404)
        self.assertEqual(self.controller.user_count(), 0)
        with self.controller._db() as db:
            self.assertIsNone(db.execute("SELECT used_at FROM email_tokens").fetchone()[0])

    def test_csrf_expiry_and_replay_refuse_activation(self):
        client, _ = self.signup_request()
        token = self.outbox.token()
        self.assertEqual(client.post("/join", data={"token": token}).status_code, 403)
        self.assertEqual(self.post(client, "/join", token="bad").status_code, 400)
        self.assertEqual(self.controller.user_count(), 0)
        self.assertEqual(self.post(client, "/join", token=token).status_code, 303)
        self.assertEqual(self.post(self.app.test_client(), "/join", token=token).status_code, 400)

    def test_a_wrong_password_at_activation_keeps_the_link_and_names_both_causes(self):
        client, _ = self.signup_request()
        token = self.outbox.token()
        refused = self.post(client, "/join", token=token, password="not the chosen one")
        page = refused.get_data(as_text=True)
        self.assertEqual(refused.status_code, 400)
        self.assertIn("Le mot de passe ne correspond pas à l’inscription, ou le lien est invalide", page)
        self.assertRegex(page, rf'<div hidden><label for="join-token">[^\n]*value="{token}"')
        replayed = client.post("/join", data={"csrf": csrf_of(page), "token": token, "password": PASSWORD})
        self.assertEqual(replayed.status_code, 303)
        self.assertEqual(self.controller.user_count(), 1)

    def test_a_malformed_token_is_never_echoed(self):
        for path, fields in (("/join", {}), ("/recover/confirm", {"password": "short", "confirmation": ""})):
            with self.subTest(path=path):
                reply = self.post(self.app.test_client(), path, token='"><b>x</b>', **fields)
                self.assertEqual(reply.status_code, 400)
                self.assertNotIn("<b>x</b>", reply.get_data(as_text=True))
                self.assertIn('name="token" value=""', reply.get_data(as_text=True))

    def test_a_mistyped_recovery_address_is_explained_in_its_form(self):
        reply = self.post(self.app.test_client(), "/recover", email="name@domain")
        page = reply.get_data(as_text=True)
        self.assertEqual(reply.status_code, 400)
        self.assertIn("Adresse e-mail invalide.", page)
        self.assertIn('value="name@domain"', page)
        self.assertNotIn("Lien invalide", page)
        self.assertEqual(self.outbox.messages, [])

    def test_signup_requires_configured_mail_and_a_public_origin(self):
        for options in ({"public_url": PUBLIC_URL}, {"mailer": self.outbox}):
            with self.assertRaises(ValueError):
                create_server_app(self.controller, "", signup_enabled=True, **options)

    def test_no_mail_configuration_exposes_no_join_or_recovery_route(self):
        app = create_server_app(self.controller, "")
        for route in ("/join", "/recover", "/recover/confirm"):
            self.assertEqual(app.test_client().get(route).status_code, 404)

    def test_mail_links_never_take_the_request_host(self):
        client = self.app.test_client()
        headers = {"Host": "attacker.example.test", "X-Forwarded-Host": "attacker.example.test"}
        csrf = csrf_of(client.get("/signup", headers=headers).get_data(as_text=True))
        reply = client.post("/signup", headers=headers,
                            data={"csrf": csrf, "email": EMAIL, "password": PASSWORD})
        self.assertEqual(reply.status_code, 202)
        self.assertIn(PUBLIC_URL + "/join#t=", self.outbox.messages[-1][2])
        self.assertNotIn("attacker.example.test", self.outbox.messages[-1][2])

    def test_queue_failure_does_not_expose_a_different_response_or_activate(self):
        self.outbox.accepting = False
        _, response = self.signup_request()
        self.assertEqual(response.status_code, 202)
        self.assertEqual(self.controller.user_count(), 0)

    def test_recovery_is_uniform_and_never_logs_the_user_in(self):
        _, user = self.activate()
        self.controller.enable_totp(user["id"], totp.generate_secret(), 0)
        self.outbox.messages.clear()
        for address in (EMAIL, "missing@example.test"):
            answer = self.post(self.app.test_client(), "/recover", email=address)
            self.assertEqual(answer.status_code, 202)
            self.assertIn("Si cette adresse peut être utilisée", answer.get_data(as_text=True))
        self.assertEqual(len(self.outbox.messages), 1)
        token = self.outbox.token()
        other = self.app.test_client()
        old = login_as(other, EMAIL, PASSWORD)
        self.assertEqual(old.location, "/login/totp")
        recovered = self.post(other, "/recover/confirm", token=token, password=NEW_PASSWORD,
                              confirmation=NEW_PASSWORD)
        self.assertEqual(recovered.location, "/login")
        with other.session_transaction() as state:
            self.assertNotIn("sid", state)
            self.assertNotIn("challenge", state)
        self.assertEqual(login_as(other, EMAIL, PASSWORD).status_code, 401)
        self.assertEqual(login_as(other, EMAIL, NEW_PASSWORD).location, "/login/totp")

    def test_bad_password_or_csrf_keeps_the_recovery_token_usable(self):
        self.activate()
        self.post(self.app.test_client(), "/recover", email=EMAIL)
        token = self.outbox.token()
        client = self.app.test_client()
        self.assertEqual(client.post("/recover/confirm", data={"token": token,
                         "password": NEW_PASSWORD, "confirmation": NEW_PASSWORD}).status_code, 403)
        reply = self.post(client, "/recover/confirm", token=token, password=NEW_PASSWORD,
                          confirmation="different")
        self.assertEqual(reply.status_code, 400)
        self.assertRegex(reply.get_data(as_text=True),
                         rf'<div hidden><label for="recover-token">[^\n]*value="{token}"')
        self.assertEqual(self.post(client, "/recover/confirm", token=token, password=NEW_PASSWORD,
                                  confirmation=NEW_PASSWORD).status_code, 303)

    def test_signup_and_recovery_budget_returns_retry_after(self):
        for i in range(5):
            reply = self.post(self.app.test_client(), "/recover", email=f"missing{i}@example.test")
            self.assertEqual(reply.status_code, 202)
        denied = self.post(self.app.test_client(), "/signup", email=EMAIL, password=PASSWORD)
        self.assertEqual(denied.status_code, 429)
        self.assertGreater(int(denied.headers["Retry-After"]), 0)
        self.assertEqual(self.controller.user_count(), 0)


if __name__ == "__main__":
    unittest.main()
