# SPDX-License-Identifier: AGPL-3.0-only
import unittest

from check_product_name import problems


class ProductNameTest(unittest.TestCase):
    def test_refuses_the_former_name_and_other_names(self):
        for line in (
            "<title>Display Control</title>",
            "Bienvenue dans display-control",
            "DISPLAY_CONTROL_CONSOLE_APP=1",
            "otpauth://totp/Display%20Control:a@example.test",
            "Ouvrir TWT sur votre écran",
            "Compatible Google Cast",
        ):
            with self.subTest(line):
                self.assertEqual(len(problems("rust/templates/login.html", line)), 1)

    def test_accepts_the_name_and_the_identifiers_kept_on_purpose(self):
        for line in (
            "TWT Cast, par TWT Cloud",
            "github.com/TWTCloud/twt-cast",
            'const SERVICE_TYPE: &str = "_display-control._tcp.local.";',
            'keyed_digest(secret, "display-control/reader/csrf/v1")',
            "display_controller_up 1",
        ):
            with self.subTest(line):
                self.assertEqual(problems("rust/src/example.rs", line), [])

    def test_a_kept_identifier_does_not_hide_the_former_name_on_its_line(self):
        line = "Display Control (_display-control._tcp.local.)"
        self.assertEqual(len(problems("rust/src/example.rs", line)), 1)
