# SPDX-License-Identifier: AGPL-3.0-only
import pathlib
import tempfile
import unittest

import rust_notices


class RustNotices(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = pathlib.Path(directory.name)

    def package(self, name, licence="MIT", **files):
        base = self.root / name
        base.mkdir()
        for file, text in files.items():
            (base / file).write_text(text, encoding="utf-8")
        return {
            "id": name, "name": name, "version": "1.0.0", "license": licence, "license_file": None,
            "authors": [f"Auteur de {name} <auteur@example.org>"], "repository": f"https://example.org/{name}",
            "manifest_path": str(base / "Cargo.toml"), "source": "registry",
        }

    def test_only_linked_crates_are_listed(self):
        def node(name, *dependencies):
            return {"id": name, "deps": [{"pkg": pkg, "dep_kinds": [{"kind": kind}]} for pkg, kind in dependencies]}

        metadata = {
            "packages": [self.package(name) for name in ("app", "direct", "indirect", "essai", "construction")],
            "resolve": {"root": "app", "nodes": [
                node("app", ("direct", None), ("essai", "dev"), ("construction", "build")),
                node("direct", ("indirect", None)), node("indirect"), node("essai"), node("construction"),
            ]},
        }
        self.assertEqual([package["name"] for package in rust_notices.linked(metadata)], ["direct", "indirect"])

    def test_a_shared_text_is_written_once_and_a_missing_one_is_said(self):
        packages = [self.package("a", LICENSE="Texte commun"), self.package("b", COPYING="Texte commun\n"), self.package("c")]
        text = rust_notices.notices(packages, {("a", "1.0.0"): "0" * 64})
        self.assertEqual(text.count("Texte commun"), 1)
        self.assertIn("a 1.0.0 (LICENSE)\nb 1.0.0 (COPYING)\n", text)
        self.assertIn("crates/a/a-1.0.0.crate\n  sha256 " + "0" * 64, text)
        self.assertIn("c 1.0.0\n  MIT\n  Auteur de c\n  https://example.org/c\n", text)
        self.assertNotIn("auteur@example.org", text)

    def test_a_crate_without_any_licence_is_refused(self):
        with self.assertRaisesRegex(SystemExit, "a 1.0.0: no licence found"):
            rust_notices.notices([self.package("a", licence=None)], {})


if __name__ == "__main__":
    unittest.main()
