#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Write the licence notices of the crates linked into the TWT Cast executables.

usage: rust_notices.py rust/Cargo.toml OUTPUT_DIRECTORY
"""

import json
import pathlib
import shutil
import subprocess
import sys
import tomllib
from collections import defaultdict

NOTICES = "THIRD_PARTY_RUST.txt"
STANDARD_LIBRARY = "THIRD_PARTY_RUST_STD.html"
PREFIXES = ("LICENSE", "LICENCE", "NOTICE", "COPYING", "COPYRIGHT", "UNLICENSE")
SUFFIXES = ("", ".md", ".txt", ".mit", ".apache", ".html", ".bsd", ".zlib")
LINE = "=" * 80
INTRODUCTION = f"""TWT Cast : bibliothèques Rust / Rust libraries
{LINE}

Avis de licence des bibliothèques Rust liées aux exécutables de TWT Cast.
License notices of the Rust libraries linked into the TWT Cast executables.

Bibliothèque standard de Rust / Rust standard library: {STANDARD_LIBRARY}
Autres composants / Other components: THIRD_PARTY_NOTICES.md

Pour chaque bibliothèque : licence déclarée, sources exactes et leur SHA-256.
For each library: declared license, exact sources and their SHA-256.
"""


def linked(metadata: dict) -> list[dict]:
    """The dependencies of the root package, without those of its tests and build scripts."""
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    root = metadata["resolve"]["root"]
    seen, waiting = {root}, [root]
    while waiting:
        for dependency in nodes[waiting.pop()]["deps"]:
            normal = any(kind["kind"] is None for kind in dependency["dep_kinds"])
            if normal and dependency["pkg"] not in seen:
                seen.add(dependency["pkg"])
                waiting.append(dependency["pkg"])
    packages = [package for package in metadata["packages"] if package["id"] in seen - {root}]
    return sorted(packages, key=lambda package: (package["name"], package["version"]))


def licence_files(package: dict) -> list[pathlib.Path]:
    base = pathlib.Path(package["manifest_path"]).parent
    files = {
        file
        for file in base.rglob("*")
        if file.name.upper().startswith(PREFIXES)
        and (file.suffix.lower() in SUFFIXES or file.name.startswith("LICENSE-"))
        and file.is_file()
    }
    if package["license_file"]:
        files.add(base / package["license_file"])
    return sorted(files)


def notices(packages: list[dict], checksums: dict) -> str:
    rows, missing, texts = [], [], defaultdict(list)
    for package in packages:
        name, version = package["name"], package["version"]
        files = licence_files(package)
        if not files and not package["license"]:
            raise SystemExit(f"{name} {version}: no licence found")
        checksum = checksums.get((name, version))
        source = (
            f"https://static.crates.io/crates/{name}/{name}-{version}.crate\n  sha256 {checksum}"
            if checksum
            else package["source"]
        )
        rows.append(f"{name} {version}\n  {package['license'] or 'voir le texte / see the text'}\n  {source}\n")
        if not files:
            authors = ", ".join(author.split(" <")[0] for author in package["authors"])
            missing.append(f"{name} {version}\n  {package['license']}\n  {authors}\n  {package['repository']}\n")
        base = pathlib.Path(package["manifest_path"]).parent
        for file in files:
            text = file.read_text(encoding="utf-8", errors="replace").strip()
            shown = file.relative_to(base) if file.is_relative_to(base) else file.name
            texts[text].append(f"{name} {version} ({shown})")
    parts = [INTRODUCTION, *rows]
    if missing:
        title = "Sans texte dans leur archive : licence déclarée et auteurs / No text in the archive"
        parts.append(f"{LINE}\n{title}\n{LINE}\n")
        parts += missing
    for text, users in sorted(texts.items(), key=lambda entry: entry[1]):
        parts.append(f"{LINE}\n" + "\n".join(users) + f"\n{LINE}\n\n{text}\n")
    return "\n".join(parts)


def main(manifest: pathlib.Path, output: pathlib.Path) -> None:
    def run(*command: str) -> str:
        return subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout

    host = run("rustc", "--print", "host-tuple").strip()
    metadata = json.loads(
        run("cargo", "metadata", "--locked", "--format-version", "1",
            "--filter-platform", host, "--manifest-path", str(manifest))
    )
    lock = tomllib.loads(manifest.with_name("Cargo.lock").read_text(encoding="utf-8"))
    checksums = {(entry["name"], entry["version"]): entry.get("checksum") for entry in lock["package"]}
    packages = linked(metadata)
    output.mkdir(parents=True, exist_ok=True)
    (output / NOTICES).write_text(notices(packages, checksums), encoding="utf-8")
    documentation = pathlib.Path(run("rustc", "--print", "sysroot").strip(), "share/doc/rust")
    shutil.copyfile(documentation / "COPYRIGHT-library.html", output / STANDARD_LIBRARY)
    print(f"{NOTICES}: {len(packages)} crates")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    main(pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]))
