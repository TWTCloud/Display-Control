"""Verify the local pairing kiosk remains legible and self-contained."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from display_control import RELEASE_LABEL
from display_control.agent import AgentState, NullAdapter
from display_control.screens import CLOCK_SCRIPT, SCREEN_CSS, screen_page


class PairingKioskTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.state = AgentState(Path(self.temporary.name), NullAdapter(["VGA-1"]))

    def tearDown(self):
        self.temporary.cleanup()

    def test_pairing_page_uses_a_large_qr_with_its_own_quiet_zone(self):
        qr = Mock()
        qr.png_data_uri.return_value = "data:image/png;base64,test"
        with patch("display_control.agent.segno.make_qr", return_value=qr) as make_qr:
            page = self.state.pairing_html("VGA-1", "https://agent.local:8781")

        self.assertEqual(make_qr.call_args.kwargs, {"error": "M"})
        qr.png_data_uri.assert_called_once_with(scale=10, border=4)
        self.assertIn("SCANNEZ POUR APPAIRER", page)
        self.assertIn(RELEASE_LABEL, page)
        self.assertIn('id="pair-code-first"', page)
        self.assertIn('id="pair-code-last"', page)
        self.assertIn('id="pair-qr"', page)
        self.assertIn("window.updatePairing", page)
        self.assertIn("window.setPairingExpiry(pairing.expiresAt)", page)
        self.assertIn("L’écran n’apparaît pas ?", page)
        self.assertIn("Adresse de l’agent", page)
        self.assertNotIn("Empreinte TLS · SHA-256 à comparer", page)
        self.assertIn('data-expires-at="', page)
        self.assertNotIn("Renouvelé automatiquement", page)
        self.assertNotIn("<link", page)
        self.assertNotIn('src="http', page)
        self.assertIn("width: clamp(280px, 25vw, 360px)", SCREEN_CSS)
        self.assertNotIn("border-radius", SCREEN_CSS.split(".qr {", 1)[1].split("}", 1)[0])

    def test_clock_and_countdown_share_a_second_aligned_timer(self):
        self.assertIn("second:'2-digit'", CLOCK_SCRIPT)
        self.assertIn("weekday:'long', day:'numeric', month:'long', year:'numeric'", CLOCK_SCRIPT)
        self.assertIn("capitalizeDatePart", CLOCK_SCRIPT)
        self.assertIn("setTimeout(updateKioskTime, 1000 - (Date.now() % 1000))", CLOCK_SCRIPT)
        self.assertNotIn("setInterval", CLOCK_SCRIPT)
        self.assertIn("const remaining = document.getElementById('remaining');", CLOCK_SCRIPT)
        self.assertIn("--:--:--", screen_page("Test", "Test", ""))
        self.assertIn(RELEASE_LABEL, screen_page("Test", "Test", ""))
        self.assertIn("header { display: grid; grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr); }",
                      SCREEN_CSS)
        self.assertIn("--header-size: clamp(25px, 2.6vw, 50px);", SCREEN_CSS)
        self.assertIn("--header-date-size: clamp(18px, 1.75vw, 32px);", SCREEN_CSS)
        self.assertIn(".brand { display: flex; align-items: baseline; gap: 12px; font-size: var(--header-date-size);",
                      SCREEN_CSS)
        self.assertIn(".brand-mark { align-self: center; width: .8em;", SCREEN_CSS)
        self.assertIn(".brand-release { padding: .25em .5em;", SCREEN_CSS)
        self.assertIn("transform: translateY(-.5em);", SCREEN_CSS)
        self.assertIn("#clock { justify-self: center; inline-size: 8ch; font-size: var(--header-size);",
                      SCREEN_CSS)
        self.assertIn("#date { justify-self: end; color: var(--muted); font-size: var(--header-date-size); }",
                      SCREEN_CSS)
        self.assertIn("grid-template-columns: minmax(0, 1fr) minmax(360px, .9fr)",
                      SCREEN_CSS)
        self.assertIn("width: min(100%, 1440px); margin-inline: auto;", SCREEN_CSS)
        self.assertIn("@media (max-width: 1400px)", SCREEN_CSS)
        self.assertIn("@media (max-width: 1000px)", SCREEN_CSS)
        self.assertNotIn("max-height: 800px", SCREEN_CSS)
        self.assertNotIn("animation: breathe", SCREEN_CSS)
        self.assertIn("border-radius: 16px; background: #101924;", SCREEN_CSS)

    def test_low_power_mode_is_exposed_to_the_local_page(self):
        with patch.dict("os.environ", {"DISPLAY_LOW_POWER": "1"}):
            page = screen_page("Test", "Test", "")

        self.assertIn('data-low-power="true"', page)
        self.assertIn('body[data-low-power="true"]::before { display: none; }', SCREEN_CSS)
        self.assertIn('body[data-low-power="true"] * { animation: none !important;', SCREEN_CSS)


if __name__ == "__main__":
    unittest.main()
