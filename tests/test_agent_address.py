"""Address typed by a person to pair a screen of the local network."""

import tempfile
import unittest
from pathlib import Path

from display_control.common import DisplayError, normalize_agent_url
from display_control.server import Controller, create_server_app
from support import csrf_of, login

PASSWORD = "correct horse battery"
INVALID = ("mon écran", "192.0.2.11:port", "192.0.2.11:99999", "écran..example", "[2001:db8::1",
           "a" * 64 + ".example")


class AgentAddressTests(unittest.TestCase):
    def test_accepted_forms_are_normalized(self):
        for typed, expected in (
                ("192.0.2.11", "https://192.0.2.11:8781"),
                (" 192.0.2.11:9000 ", "https://192.0.2.11:9000"),
                ("https://Ecran-1.example/", "https://ecran-1.example:8781"),
                ("écran.example", "https://écran.example:8781"),
                ("salle_2.example", "https://salle_2.example:8781"),
                ("https://[2001:db8::1]:8781", "https://[2001:db8::1]:8781")):
            with self.subTest(typed=typed):
                self.assertEqual(normalize_agent_url(typed), expected)

    def test_an_unusable_host_or_port_is_refused_before_any_connection(self):
        for typed in INVALID:
            with self.subTest(typed=typed):
                with self.assertRaises(DisplayError) as refused:
                    normalize_agent_url(typed)
                self.assertEqual((refused.exception.code, refused.exception.status),
                                 ("invalid_pairing_details", 422))

    def test_the_form_explains_the_mistake_instead_of_failing(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        controller = Controller(Path(temporary.name), "https://127.0.0.1:8780", "a" * 64)
        client = create_server_app(controller, PASSWORD).test_client()
        login(client, PASSWORD)
        csrf = csrf_of(client.get("/").get_data(as_text=True))
        for typed in INVALID:
            with self.subTest(typed=typed):
                response = client.post("/pair", data={"csrf": csrf, "agent_url": typed, "code": "123456"})
                self.assertEqual(response.status_code, 422)
                self.assertIn("L’adresse ou le code saisi n’est pas valide.",
                              response.get_data(as_text=True))
        self.assertEqual(controller.rows(controller.origin_workspace()), [])


if __name__ == "__main__":
    unittest.main()
