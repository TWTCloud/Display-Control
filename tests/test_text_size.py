"""Pages stay readable and usable on a phone: text sizes, fields and targets of the style sheets."""

import re
import unittest
from pathlib import Path

from display_control import server
from display_control.screens import SCREEN_CSS

READER_CSS = (Path(server.__file__).parent / "reader" / "reader.css").read_text(encoding="utf-8")
# A release badge, hidden on a phone.
DECORATIVE = {".brand-release"}


def rules(css: str) -> list[tuple[str, str]]:
    """(selector list, declarations), the ones inside a media query included."""
    bare = re.sub(r"/\*.*?\*/", "", css, flags=re.S)
    return [(selectors.strip(), body) for selectors, body in re.findall(r"([^{}]+)\{([^{}]*)\}", bare)]


class TextSizeTests(unittest.TestCase):
    def test_no_text_can_go_under_12_px(self):
        for name, css in (("screens.css", SCREEN_CSS), ("reader.css", READER_CSS)):
            for selectors, body in rules(css):
                for size in re.findall(r"font-size:\s*([^;]+)", body):
                    relative = re.fullmatch(r"(\d*\.\d+|\d+)em", size.strip())
                    smallest = re.match(r"(?:(?:clamp|max)\()?(\d+)px", size.strip())
                    with self.subTest(sheet=name, rule=selectors, size=size):
                        if selectors in DECORATIVE:
                            continue
                        if smallest:
                            self.assertGreaterEqual(int(smallest.group(1)), 12)
                        elif relative:
                            # Page text starts at 14 px: a smaller ratio needs an explicit floor.
                            self.assertGreaterEqual(float(relative.group(1)), .85)

    def test_fields_do_not_trigger_the_zoom_of_ios(self):
        sized = [(selectors, body) for selectors, body in rules(SCREEN_CSS)
                 if re.search(r"\b(input|select)\b", selectors) and "font-size" in body]
        self.assertEqual(len(sized), 4)
        for selectors, body in sized:
            with self.subTest(rule=selectors):
                self.assertIn("font-size: max(16px,", body)

    def test_buttons_fields_and_lone_links_are_44_px_high(self):
        for selector in (".button", ".footer-actions .button", ".notice a, .section-head a",
                         ".form-card input:not([type=hidden]), .form-card select",
                         ".panel input:not([type=hidden]), .panel select"):
            with self.subTest(selector=selector):
                body = dict(reversed(rules(SCREEN_CSS)))[selector]
                self.assertRegex(body, r"min-height: (max\()?44px")


if __name__ == "__main__":
    unittest.main()
