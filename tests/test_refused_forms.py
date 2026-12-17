"""A refused form comes back with its error and what was typed, not as a page that loses both."""

import re
import unittest
from unittest.mock import patch

from display_control.common import DisplayError
from support import FakeLink
from test_remote_dashboard import DashboardCase, hello

FINGERPRINT = "a" * 64


class RefusedFormTests(DashboardCase):
    def refused(self, path, status, **form):
        response = self.post(path, **form)
        page = response.get_data(as_text=True)
        self.assertEqual(response.status_code, status)
        self.assertEqual(page.count("data-feedback>"), 1)
        self.assertIn('<h1 class="page-title">Vos écrans</h1>', page)
        return page

    def section(self, page, start, end="</section>"):
        return page[page.index(start):].partition(end)[0]

    def test_a_wrong_pairing_code_keeps_the_address(self):
        with patch.object(self.controller, "pair", side_effect=DisplayError("invalid_pairing_code", 403)):
            page = self.refused("/pair", 403, agent_url="192.0.2.11", code="000001",
                                display_id="HDMI-1", agent_fingerprint=FINGERPRINT)
        form = self.section(page, '<section id="pair"')
        self.assertIn("Code incorrect. Le code d’appairage saisi est incorrect.", form)
        for value in ("192.0.2.11", "000001", "HDMI-1", FINGERPRINT):
            self.assertIn(f"value='{value}'", form)
        self.assertNotIn("000001", self.page(), "the next visit starts from an empty form")

    def test_a_wrong_address_keeps_the_code(self):
        form = self.section(self.refused("/pair", 422, agent_url="pas une adresse", code="123456"),
                            '<section id="pair"')
        self.assertIn("Informations invalides", form)
        self.assertIn("value='pas une adresse'", form)
        self.assertIn("value='123456'", form)

    def test_typed_values_are_escaped(self):
        page = self.refused("/pair", 422, agent_url="'><script>x", code="123456")
        self.assertNotIn("'><script>x", page)
        self.assertIn("&#x27;&gt;&lt;script&gt;x", page)

    def test_a_wrong_remote_code_is_shown_in_its_form(self):
        form = self.section(self.refused("/remote/claim", 403, code="ABCDEFGH"), '<section id="remote"')
        self.assertIn("Code incorrect", form)
        self.assertIn("value='ABCDEFGH'", form)

    def test_too_many_attempts_still_says_when_to_retry(self):
        for _ in range(10):
            self.post("/remote/claim", code="ABCDEFGH")
        response = self.post("/remote/claim", code="ABCDEFGH")
        self.assertEqual(response.status_code, 429)
        self.assertIn(f"Veuillez réessayer dans {response.headers['Retry-After']} s.",
                      response.get_data(as_text=True))

    def test_a_refused_address_stays_in_the_card_of_its_display(self):
        self.enrolled_display()
        self.hub.accept(FakeLink(), "203.0.113.6",
                        hello(("HDMI-2",), self.hub.create_enrolment_token(self.origin), "vitrine"))
        target = next(row for row in self.controller.rows(self.origin) if "vitrine" in row["label"])
        page = self.refused(f"/displays/{target['id']}/url", 422, value="https://user:mdp@example.com/")
        cards = re.findall(r'<article class="panel display-card">.*?</article>', page, re.S)
        for card in cards:
            concerned = "vitrine" in card
            self.assertEqual("ni identifiant ni mot de passe" in card, concerned)
            self.assertEqual('value="https://user:mdp@example.com/"' in card, concerned)

    def test_a_display_gone_meanwhile_is_reported_above_the_screens(self):
        page = self.refused("/displays/inconnu/refresh", 404)
        self.assertLess(page.index("Écran introuvable"), page.index("Écrans appairés"))

    def test_an_expired_session_keeps_its_own_page(self):
        self.page()
        response = self.client.post("/pair", data={"csrf": "x", "agent_url": "192.0.2.11"})
        page = response.get_data(as_text=True)
        self.assertEqual(response.status_code, 403)
        self.assertIn("<h1>Session expirée</h1>", page)
        self.assertNotIn("192.0.2.11", page)


if __name__ == "__main__":
    unittest.main()
