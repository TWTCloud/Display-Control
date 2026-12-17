"""The dashboard side of remote screens: tokens, codes, and how a remote card reads."""

import re
import tempfile
import unittest
import uuid
from pathlib import Path

from display_control.remote import Hello
from display_control.screens import BRAND_MARK
from display_control.security import AttemptLimiter
from display_control.server import Controller, create_server_app
from support import Clock, FakeLink, csrf_of, login
from test_design import INFORMAL, visible

PUBLIC_URL = "https://display.example.test"
IP = "203.0.113.5"


def hello(outputs=("VGA-1",), enrolment="", hostname="salon"):
    return Hello(str(uuid.uuid4()), hostname, tuple(outputs), {}, enrolment)


class DashboardCase(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.clock = Clock(1000.0)
        self.controller = Controller(Path(self.temporary.name), "https://10.0.0.1:8780",
                                     "00" * 32, clock=self.clock)
        self.limiter = AttemptLimiter()
        self.app = create_server_app(self.controller, "test-password", public_url=PUBLIC_URL,
                                     limiter=self.limiter, clock=self.clock)
        self.hub = self.controller.remote
        self.origin = self.controller.origin_workspace()
        self.client = self.app.test_client()
        self.assertEqual(login(self.client, "test-password").status_code, 302)

    def page(self, path="/"):
        return self.client.get(path).get_data(as_text=True)

    def post(self, path, **form):
        return self.client.post(path, data={"csrf": csrf_of(self.page()), **form})

    def enrolled_display(self):
        link = FakeLink()
        self.hub.accept(link, IP, hello(enrolment=self.hub.create_enrolment_token(self.origin)))
        return link, self.controller.rows(self.origin)[0]


class EnrolmentTokenTests(DashboardCase):
    def test_the_token_is_shown_once_with_the_two_lines_to_copy(self):
        response = self.post("/remote/tokens")
        page = response.get_data(as_text=True)
        self.assertEqual(response.status_code, 200)
        self.assertIn(f"DISPLAY_REMOTE_URL={PUBLIC_URL}", page)
        token = re.search(r"DISPLAY_ENROLMENT_TOKEN=([\w-]+)", page).group(1)
        link = FakeLink()
        self.assertEqual(self.hub.accept(link, IP, hello(enrolment=token)), 0)
        self.assertEqual(len(link.of_type("enrolled")), 1)
        self.assertNotIn(token, self.page())
        self.assertEqual(response.headers["Cache-Control"], "no-store")

    def test_without_a_public_url_the_page_warns_that_the_address_is_the_lan_one(self):
        self.assertNotIn("DISPLAY_PUBLIC_URL", self.post("/remote/tokens").get_data(as_text=True))
        with tempfile.TemporaryDirectory() as directory:
            controller = Controller(Path(directory), "https://10.0.0.1:8780", "00" * 32,
                                    clock=self.clock)
            client = create_server_app(controller, "test-password",
                                       limiter=AttemptLimiter(), clock=self.clock).test_client()
            login(client, "test-password")
            page = client.post("/remote/tokens", data={
                "csrf": csrf_of(client.get("/").get_data(as_text=True))}).get_data(as_text=True)
        self.assertIn("DISPLAY_REMOTE_URL=https://10.0.0.1:8780", page)
        self.assertIn("DISPLAY_PUBLIC_URL", page)
        self.assertNotRegex(visible(page), INFORMAL)

    def test_a_token_needs_a_session_and_a_csrf_token(self):
        self.assertEqual(self.app.test_client().post("/remote/tokens").status_code, 303)
        self.assertEqual(self.client.post("/remote/tokens", data={}).status_code, 403)


class ClaimTests(DashboardCase):
    def waiting_agent(self, hostname="salon"):
        link = FakeLink()
        self.hub.accept(link, IP, hello(hostname=hostname))
        return link, link.of_type("code")[0]["code"]

    def test_typing_the_code_shows_what_the_agent_declared_then_confirming_adds_it(self):
        link, code = self.waiting_agent()
        page = self.post("/remote/claim", code=code.lower()).get_data(as_text=True)
        self.assertIn("salon", page)
        self.assertIn(IP, page)
        self.assertIn("VGA-1", page)
        self.assertEqual(self.controller.rows(self.origin), [])
        confirmation = self.client.post("/remote/claim/confirm",
                                        data={"csrf": csrf_of(page), "code": code})
        self.assertEqual(confirmation.status_code, 302)
        (row,) = self.controller.rows(self.origin)
        self.assertEqual(row["label"], "salon · VGA-1")
        self.assertEqual(len(link.of_type("enrolled")), 1)

    def test_a_wrong_code_is_refused_and_counted(self):
        response = self.post("/remote/claim", code="ABCDEFGH")
        self.assertEqual(response.status_code, 403)
        self.assertIn("Code incorrect", response.get_data(as_text=True))
        self.assertEqual(self.limiter.retry_after("127.0.0.1"), 0)
        for _ in range(9):
            self.post("/remote/claim", code="ABCDEFGH")
        self.assertEqual(self.post("/remote/claim", code="ABCDEFGH").status_code, 429)

    def test_a_qr_scan_prefills_the_code_after_the_redirect(self):
        response = self.client.get("/?claim=abcd-efgh")
        self.assertEqual(response.status_code, 303)
        self.assertNotIn("ABCD", response.headers["Location"])
        self.assertIn("value='ABCDEFGH'", self.page())
        self.assertNotIn("value='ABCDEFGH'", self.page())

    def test_a_malformed_claim_parameter_is_ignored(self):
        self.assertEqual(self.client.get("/?claim=<script>").status_code, 303)
        self.assertNotIn("value='SCRIPT'", self.page())

    def test_the_prefill_survives_the_login(self):
        anonymous = self.app.test_client()
        self.assertEqual(anonymous.get("/?claim=ABCDEFGH").status_code, 303)
        self.assertEqual(login(anonymous, "test-password").status_code, 302)
        self.assertIn("value='ABCDEFGH'", anonymous.get("/").get_data(as_text=True))


class RemoteCardTests(DashboardCase):
    def test_refresh_result_distinguishes_unknown_from_agent_confirmation(self):
        link, row = self.enrolled_display()
        self.assertEqual(self.post(f"/displays/{row['id']}/refresh").status_code, 302)
        self.assertTrue("Résultat du rafraîchissement inconnu" in self.page(), "Le résultat sans ack doit être inconnu")
        command = link.of_type("command")[-1]
        self.hub.handle(link, {"type": "ack", "output": row["display_id"], "revision": 0,
                               "command_id": command["command_id"], "status": "applied"})
        page = self.page()
        self.assertTrue("Rafraîchissement confirmé par l’agent" in page, "Le résultat confirmé doit être affiché")
        self.assertTrue("Le contenu de la page reste non vérifié" in page, "Un ack ne prouve pas le rendu")

    def test_failed_refresh_shows_no_untrusted_agent_markup(self):
        link, row = self.enrolled_display()
        self.assertEqual(self.post(f"/displays/{row['id']}/refresh").status_code, 302)
        command = link.of_type("command")[-1]
        injected = '<img src=x onerror="alert(1)">'
        self.hub.handle(link, {"type": "ack", "output": row["display_id"], "revision": 0,
                               "command_id": command["command_id"], "status": "failed", "error": injected})
        page = self.page()
        self.assertTrue("Rafraîchissement échoué" in page, "L'échec doit être affiché")
        self.assertNotIn(injected, page)
        self.assertNotIn("onerror=", page)

    def test_unknown_refresh_remains_visible_offline_and_after_controller_restart(self):
        link, row = self.enrolled_display()
        self.assertEqual(self.post(f"/displays/{row['id']}/refresh").status_code, 302)
        sent = len(link.of_type("command"))
        self.hub.disconnect(link)
        self.assertTrue("Résultat du rafraîchissement inconnu" in self.page(), "Le résultat hors ligne reste inconnu")
        self.controller = Controller(self.controller.directory, "https://10.0.0.1:8780", "00" * 32,
                                     clock=self.clock)
        self.app = create_server_app(self.controller, "test-password", public_url=PUBLIC_URL,
                                     limiter=AttemptLimiter(), clock=self.clock)
        self.client = self.app.test_client()
        self.assertEqual(login(self.client, "test-password").status_code, 302)
        page = self.page()
        self.assertIn("Hors ligne", page)
        self.assertTrue("Résultat du rafraîchissement inconnu" in page, "Le redémarrage conserve le résultat inconnu")
        self.assertEqual(len(link.of_type("command")), sent)

    def test_an_online_remote_display_reads_as_such(self):
        self.enrolled_display()
        page = self.page()
        self.assertIn("Écran distant", page)
        self.assertIn("En ligne", page)
        self.assertNotIn("disabled", re.search(r"/refresh.*?</form>", page, re.S).group(0))

    def test_a_display_waits_for_the_agent_to_apply_a_change(self):
        link, row = self.enrolled_display()
        self.controller.command(self.origin, row["id"], "url", "https://example.org/")
        self.assertIn("En attente d’application", self.page())
        self.hub.handle(link, {"type": "ack", "output": "VGA-1", "revision": 1,
                               "command_id": None, "status": "applied"})
        self.assertNotIn("En attente d’application", self.page())

    def test_an_offline_display_says_since_when_and_cannot_be_refreshed(self):
        self.enrolled_display()
        self.clock.now += 180
        page = self.page()
        self.assertIn("Hors ligne depuis 3 min", page)
        self.assertIn('<span class="pill pill-off"><i class="dot"></i> Hors ligne</span>', page)
        self.assertNotIn("</i> Allumé</span>", page)
        self.assertIn("disabled", re.search(r"/refresh.*?</form>", page, re.S).group(0))

    def test_the_dashboard_section_and_the_new_pages_are_in_formal_french(self):
        self.enrolled_display()
        pages = [self.page(), self.post("/remote/tokens").get_data(as_text=True)]
        waiting = FakeLink()
        self.hub.accept(waiting, IP, hello(hostname="cuisine"))
        pages.append(self.post("/remote/claim", code=waiting.of_type("code")[0]["code"])
                     .get_data(as_text=True))
        for page in pages:
            self.assertIsNone(INFORMAL.search(visible(page)))
            self.assertEqual(page.count(BRAND_MARK), 1)


if __name__ == "__main__":
    unittest.main()
