"""Colours of screens.css that people must be able to read or find (WCAG 2.2, AA)."""

import re
import unittest

from display_control.screens import SCREEN_CSS

TEXT, COMPONENT = 4.5, 3
WHITE_CARD, DARK_PANEL = "#f7faff", "#101924"


def declared(selector: str, name: str) -> str:
    """Last colour given to `name` by a rule naming exactly this selector."""
    found = ""
    for selectors, body in re.findall(r"([^{}]+)\{([^{}]*)\}", SCREEN_CSS):
        if selector in [item.strip() for item in re.sub(r"/\*.*?\*/", "", selectors, flags=re.S).split(",")]:
            for value in re.findall(rf"(?:^|[;\s]){re.escape(name)}:([^;]*)", body):
                found = re.search(r"#[0-9a-f]{3,6}\b", value).group(0)
    if not found:
        raise AssertionError(f"{selector} declares no colour for {name}")
    return found


def luminance(colour: str) -> float:
    digits = colour[1:] if len(colour) == 7 else "".join(char * 2 for char in colour[1:])
    channels = [int(digits[index:index + 2], 16) / 255 for index in (0, 2, 4)]
    linear = [value / 12.92 if value <= 0.04045 else ((value + 0.055) / 1.055) ** 2.4 for value in channels]
    return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]


def contrast(first: str, second: str) -> float:
    high, low = sorted((luminance(first), luminance(second)), reverse=True)
    return (high + 0.05) / (low + 0.05)


class ContrastTests(unittest.TestCase):
    def test_the_backgrounds_measured_here_are_the_real_ones(self):
        self.assertEqual(declared(".panel", "background"), DARK_PANEL)
        self.assertEqual(declared(".pair-card", "background"), WHITE_CARD)

    def test_text_and_components_reach_the_aa_ratios(self):
        white_input, dark_input = ".form-card input:not([type=hidden])", ".panel input:not([type=hidden])"
        for name, colour, background, minimum in (
                ("notice text and links", declared(".notice", "color"), declared(".notice", "background"), TEXT),
                ("warning text and links", declared(".notice-warning", "color"),
                 declared(".notice-warning", "background"), TEXT),
                ("label in a dark panel", declared(":root", "--muted"), DARK_PANEL, TEXT),
                ("label in the white card", declared(".form-card label", "color"), WHITE_CARD, TEXT),
                ("example in the white card", declared(white_input + "::placeholder", "color"),
                 declared(white_input, "background"), TEXT),
                ("example in a dark panel", declared(".panel input::placeholder", "color"),
                 declared(dark_input, "background"), TEXT),
                ("field border in the white card", declared(white_input, "border"), WHITE_CARD, COMPONENT),
                ("field border in a dark panel", declared(dark_input, "border"), DARK_PANEL, COMPONENT),
                ("focus ring in the white card", declared(".form-card", "--focus"), WHITE_CARD, COMPONENT),
                ("focus ring in a dark panel", declared(":root", "--focus"), DARK_PANEL, COMPONENT)):
            with self.subTest(name=name):
                self.assertGreaterEqual(round(contrast(colour, background), 2), minimum)

    def test_links_in_a_notice_and_dark_forms_take_the_colours_measured_above(self):
        self.assertIn(".notice a { color: inherit; }", SCREEN_CSS)
        self.assertRegex(SCREEN_CSS, r"\.display-url-form label \{[^}]*color: var\(--muted\)")


if __name__ == "__main__":
    unittest.main()
