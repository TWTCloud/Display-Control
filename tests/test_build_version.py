"""Version affichée : lue dans le fichier écrit par le build, avec repli sur la valeur de développement."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from display_control import DEFAULT_VERSION, RELEASE_LABEL, __version__, read_build_version


class BuildVersionTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "build_version.txt"

    def read(self, content: str | bytes) -> str:
        if isinstance(content, bytes):
            self.path.write_bytes(content)
        else:
            self.path.write_text(content, encoding="utf-8")
        return read_build_version(self.path)

    def test_valid_version_is_used(self):
        self.assertEqual(self.read("1.4.2\n"), "1.4.2")

    def test_prerelease_suffix_is_accepted(self):
        self.assertEqual(self.read("0.1.0-pr.27\n"), "0.1.0-pr.27")

    def test_missing_file_falls_back_to_default(self):
        self.assertEqual(read_build_version(self.path), DEFAULT_VERSION)

    def test_default_is_a_valid_version_itself(self):
        self.assertEqual(self.read(DEFAULT_VERSION), DEFAULT_VERSION)

    def test_invalid_content_falls_back_to_default(self):
        for content in ("", "\n", "beta", "1.2", "v1.2.3", "01.2.3", "1.2.3\n4.5.6", "<script>1</script>",
                        "1.2.3-", "1.2.3 beta", "١.٢.٣", b"\xff\xfe\x00"):
            with self.subTest(content=content):
                self.assertEqual(self.read(content), DEFAULT_VERSION)

    def test_release_label_carries_the_version(self):
        self.assertEqual(RELEASE_LABEL, f"BETA · v{__version__}")


if __name__ == "__main__":
    unittest.main()
