"""What a person sees when a page does not exist or the controller fails."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from display_control.server import Controller, create_server_app
from support import login

PASSWORD = "correct horse battery"


class ErrorPageTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.controller = Controller(Path(temporary.name), "https://127.0.0.1:8780", "a" * 64)
        self.client = create_server_app(self.controller, PASSWORD).test_client()

    def assert_page(self, response, status, heading):
        page = response.get_data(as_text=True)
        self.assertEqual(response.status_code, status)
        self.assertIn(f"<h1>{heading}</h1>", page)
        self.assertIn('<html lang="fr"', page)
        self.assertIn('name="viewport"', page)
        self.assertIn('href="/">Retour au contrôleur</a>', page)
        self.assertEqual(response.headers["Cache-Control"], "no-store")
        self.assertIn("frame-ancestors 'none'", response.headers["Content-Security-Policy"])
        self.assertEqual(int(response.headers["Content-Length"]), len(response.get_data()))

    def test_an_unknown_address_gets_a_page_with_a_way_back(self):
        self.assert_page(self.client.get("/inconnue"), 404, "Page introuvable")

    def test_an_action_opened_from_the_address_bar_keeps_its_allow_header(self):
        response = self.client.get("/pair")
        self.assert_page(response, 405, "Page introuvable")
        self.assertIn("POST", response.headers["Allow"])

    def test_an_unexpected_failure_shows_no_detail(self):
        login(self.client, PASSWORD)
        with patch.object(self.controller, "rows", side_effect=RuntimeError("détail interne")), \
                self.assertLogs("display-control-server", "ERROR"):
            response = self.client.get("/")
        self.assert_page(response, 500, "Une erreur est survenue")
        self.assertNotIn("détail interne", response.get_data(as_text=True))

    def test_the_api_answers_are_unchanged(self):
        for path in ("/v1/inconnue", "/v2/inconnue"):
            with self.subTest(path=path):
                response = self.client.get(path)
                self.assertEqual(response.status_code, 404)
                self.assertNotIn("Retour au contrôleur", response.get_data(as_text=True))


if __name__ == "__main__":
    unittest.main()
