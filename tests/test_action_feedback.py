"""After an action, the dashboard says once what was done, in the card it was done to."""

import re
import unittest
from unittest.mock import patch

from test_remote_dashboard import DashboardCase


class ActionFeedbackTests(DashboardCase):
    def card(self, page):
        return re.search(r'<article class="panel display-card">.*?</article>', page, re.S).group(0)

    def test_each_action_is_confirmed_once_in_the_card_of_its_display(self):
        _, row = self.enrolled_display()
        for action, value, expected in (
                ("url", "https://www.example.com/", "Page envoyée à « salon · VGA-1 »."),
                ("refresh", "", "Rafraîchissement demandé pour « salon · VGA-1 »."),
                ("power", "off", "Extinction demandée pour « salon · VGA-1 »."),
                ("power", "on", "Allumage demandé pour « salon · VGA-1 ».")):
            with self.subTest(action=action, value=value):
                response = self.post(f"/displays/{row['id']}/{action}", value=value)
                self.assertEqual((response.status_code, response.headers["Location"]), (302, "/"))
                self.assertIn(f'role="status" tabindex="-1" data-feedback>{expected}</p>',
                              self.card(self.page()))
                self.assertNotIn("data-feedback>", self.page(), "said once")

    def test_an_offline_display_is_said_to_receive_the_command_later(self):
        link, row = self.enrolled_display()
        self.hub.disconnect(link)
        self.post(f"/displays/{row['id']}/power", value="off")
        self.assertIn("Cet écran est hors ligne : la commande sera appliquée à son retour.",
                      self.card(self.page()))

    def test_a_dissociated_display_is_named_above_the_screens(self):
        _, row = self.enrolled_display()
        self.post(f"/displays/{row['id']}/revoke")
        page = self.page()
        self.assertLess(page.index("« salon · VGA-1 » est dissocié."), page.index("Écrans appairés"))

    def test_a_paired_display_is_confirmed_in_its_new_card(self):
        _, row = self.enrolled_display()
        with patch.object(self.controller, "pair", return_value=row):
            self.post("/pair", agent_url="192.0.2.11", code="123456")
        self.assertIn("« salon · VGA-1 » est appairé.", self.card(self.page()))

    def test_a_confirmation_does_not_empty_the_forms(self):
        _, row = self.enrolled_display()
        self.post(f"/displays/{row['id']}/url", value="https://www.example.com/")
        self.assertIn('name="value" value="https://www.example.com/"', self.card(self.page()))


if __name__ == "__main__":
    unittest.main()
