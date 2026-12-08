"""Keep controller and agent output assignments separate."""

import unittest

from display_control.outputs import select_outputs


class OutputSelectionTests(unittest.TestCase):
    def test_board_uses_internal_dashboard_and_vga_agent(self):
        self.assertEqual(select_outputs(["LVDS", "VGA-0"], ["vga"], "internal"),
                         (["VGA-0"], "LVDS"))
        self.assertEqual(select_outputs(["eDP-1", "VGA1"], ["vga"], "internal"),
                         (["VGA1"], "eDP-1"))

    def test_client_without_selector_uses_all_outputs(self):
        self.assertEqual(select_outputs(["HDMI-1", "DP-1"], []),
                         (["HDMI-1", "DP-1"], None))

    def test_board_dashboard_survives_missing_vga_until_restart(self):
        self.assertEqual(select_outputs(["LVDS"], ["vga"], "internal", True),
                         ([], "LVDS"))

    def test_missing_dashboard_and_overlapping_outputs_fail(self):
        with self.assertRaisesRegex(RuntimeError, "internal"):
            select_outputs(["VGA-0"], ["vga"], "internal")
        with self.assertRaisesRegex(RuntimeError, "dashboard"):
            select_outputs(["VGA1"], ["VGA1"], "VGA1")
        with self.assertRaisesRegex(RuntimeError, "Sortie 'vga'"):
            select_outputs(["LVDS"], ["vga"])

    def test_ambiguous_vga_fails_instead_of_selecting_arbitrarily(self):
        with self.assertRaisesRegex(RuntimeError, "2 correspondance"):
            select_outputs(["LVDS", "VGA-0", "VGA-1"], ["vga"], "internal")


if __name__ == "__main__":
    unittest.main()
