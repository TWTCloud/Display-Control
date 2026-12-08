"""QR pairing URL construction and DISPLAY_PUBLIC_URL validation."""

import html
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

import segno

from display_control.agent import AgentState, NullAdapter
from display_control.common import normalize_public_url

AGENT_URL = "https://192.0.2.11:8781"
FINGERPRINT = "ab" * 32


class PairingUrlTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.state = AgentState(Path(self.temporary.name), NullAdapter(["VGA-1"]))
        self.state.agent_url = AGENT_URL
        self.state.agent_fingerprint = FINGERPRINT
        self.state.controller_url = "https://192.0.2.10:8780"

    def tearDown(self):
        self.temporary.cleanup()

    def test_local_url_points_to_the_agent_page(self):
        url = self.state.pairing_url("VGA-1", "123456", AGENT_URL + "/")
        parts = urlsplit(url)
        self.assertEqual(f"{parts.scheme}://{parts.netloc}{parts.path}", AGENT_URL + "/")
        self.assertEqual(parse_qs(parts.query), {"pair": ["123456"], "display": ["VGA-1"]})

    def test_public_url_carries_the_prefill_parameters(self):
        self.state.public_url = "https://display.example.test"
        url = self.state.pairing_url("VGA-1", "123456", AGENT_URL)
        parts = urlsplit(url)
        self.assertEqual(f"{parts.scheme}://{parts.netloc}{parts.path}",
                         "https://display.example.test/")
        self.assertEqual(parse_qs(parts.query), {
            "pair": ["123456"], "agent_url": [AGENT_URL],
            "agent_fingerprint": [FINGERPRINT], "display_id": ["VGA-1"]})

    def test_parameters_are_percent_encoded(self):
        self.state.public_url = "https://display.example.test"
        url = self.state.pairing_url("HDMI 1&x=y", "123456", AGENT_URL)
        self.assertNotIn("&x=y", url)
        self.assertEqual(parse_qs(urlsplit(url).query)["display_id"], ["HDMI 1&x=y"])

    def test_pairing_page_encodes_the_same_url_as_pairing_url(self):
        self.state.public_url = "https://display.example.test"
        code, _ = self.state.pairing_code("VGA-1")
        with patch("display_control.agent.segno.make_qr", wraps=segno.make_qr) as make_qr:
            self.state.pairing_html("VGA-1", AGENT_URL)
        self.assertEqual(make_qr.call_args.args[0],
                         self.state.pairing_url("VGA-1", code, AGENT_URL))

    def test_public_qr_stays_encodable_at_correction_level_m(self):
        self.state.public_url = "https://display.example.test"
        url = self.state.pairing_url("HDMI-A-1", "123456", AGENT_URL)
        data_uri = segno.make_qr(url, error="M").png_data_uri(scale=10, border=4)
        self.assertTrue(data_uri.startswith("data:image/png;base64,"))

    def test_screen_text_shows_the_public_address_and_keeps_the_agent_address(self):
        self.state.public_url = "https://display.example.test"
        page = self.state.pairing_html("VGA-1", AGENT_URL)
        self.assertIn(">https://display.example.test</span>", page)
        self.assertNotIn(html.escape(self.state.controller_url), page)
        self.assertIn(f"<span>{AGENT_URL}</span>", page)

    def test_screen_text_without_public_url_shows_the_controller_address(self):
        page = self.state.pairing_html("VGA-1", AGENT_URL)
        self.assertIn(">https://192.0.2.10:8780</span>", page)
        self.assertNotIn("display.example.test", page)


class NormalizePublicUrlTests(unittest.TestCase):
    def test_empty_means_local_behaviour(self):
        self.assertEqual(normalize_public_url(""), "")
        self.assertEqual(normalize_public_url("   "), "")

    def test_valid_values_are_normalized_without_trailing_slash(self):
        for value, expected in (
                ("https://display.example.test", "https://display.example.test"),
                ("https://display.example.test/", "https://display.example.test"),
                ("  https://display.example.test:8443/ ", "https://display.example.test:8443"),
                ("HTTPS://display.example.test", "https://display.example.test")):
            with self.subTest(value=value):
                self.assertEqual(normalize_public_url(value), expected)

    def test_invalid_values_refuse_to_start(self):
        for value in ("http://display.example.test",
                      "display.example.test",
                      "https://",
                      "https://display.example.test/app",
                      "https://user@display.example.test",
                      "https://user:secret@display.example.test",
                      "https://display.example.test?a=1",
                      "https://display.example.test/?a=1",
                      "https://display.example.test?",
                      "https://display.example.test#frag",
                      "https://display.example.test/#",
                      "https://display.example.test:notaport"):
            with self.subTest(value=value):
                with self.assertRaises(SystemExit) as raised:
                    normalize_public_url(value)
                self.assertIn("DISPLAY_PUBLIC_URL", str(raised.exception))


if __name__ == "__main__":
    unittest.main()


class PublicUrlWording(unittest.TestCase):
    def test_wording_matches_the_reachable_address(self):
        with tempfile.TemporaryDirectory() as directory:
            state = AgentState(Path(directory), NullAdapter(["VGA-1"]))
            state.agent_url = "https://10.0.0.5:8781"
            state.agent_fingerprint = "a" * 64
            self.assertIn("Sur le même réseau", state.pairing_html("VGA-1", state.agent_url))
            state.public_url = "https://display.example.org"
            page = state.pairing_html("VGA-1", state.agent_url)
            self.assertIn("Depuis votre téléphone", page)
            self.assertNotIn("Sur le même réseau", page)
