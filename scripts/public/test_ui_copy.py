# SPDX-License-Identifier: AGPL-3.0-only
import subprocess
import unittest
from pathlib import Path


class UiCopyTest(unittest.TestCase):
    def test_product_copy_has_no_em_dash(self):
        result = subprocess.run(
            [
                "git", "grep", "--untracked", "-nIE",
                "-e", "\u2014|&mdash;|&#0*8212;|&#[xX]0*2014;|" r"\\u(2014|\{0*2014\})",
                "--and", "--not", "-e", r"^[[:space:]]*(//|/\*|\* |# |<!--|\{#)",
                "--", "rust/templates", "rust/src", "rust/Cargo.toml",
                "console/index.html", "console/src", "console/package.json",
                "twt_cast/reader", "twt_cast/screens.css", "Dockerfile",
                "packaging/apt-repo.sh", "packaging/install.sh",
                "packaging/public-debian/files", "packaging/public-debian/man",
                ":(exclude,glob)console/src/**/*.test.*",
                ":(exclude,glob)rust/src/**/tests.rs",
            ],
            cwd=Path(__file__).resolve().parents[2],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
