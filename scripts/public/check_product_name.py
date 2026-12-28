#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Refuse the former product name outside the technical names kept on purpose.

The reasons for each of them are in docs/plans/2026-12-27-twt-cast.md.
"""

import re
import subprocess
import sys

FORMER_NAME = re.compile(r"display(?:[-_ .+\u00a0]|%20|&nbsp;)?control(?!s\b|le[dr]|ling)", re.IGNORECASE)
OTHER_NAMES = (
    (re.compile(r"\bTWT\b(?!(?:[ \u00a0-]|%20)(?:Cast|CAST|Cloud)\b)"), "« TWT » s’écrit « TWT Cast »"),
    (re.compile(r"google[ \u00a0-]?cast|chromecast", re.IGNORECASE), "nom d’un autre produit"),
)

# Identifiers that existing installations, displays or published files depend on.
KEPT = re.compile(
    "|".join(
        (
            r"display-control/(?:recovery-code|relay-cookie|reader/(?:csrf|codes|rotation|exchange))/v1",
            r"_display-control\._tcp\.local",
            r"display-control\.(?:reader|render)\.[a-z]",
            r"kiosk/display-control/availability",
            r"display-control-mqtt",
            r"switch/display_control_",
            r"\"display_control_(?:\{key\}|screena_switch)",
            r"/(?:var/lib|etc|opt)/display-control\b",
            r"ghcr\.io/twtcloud/display-control(?:-preview)?[@:]",
            r"container/package/display-control\b",
            r"display-control-(?:v0\.8\.3-beta|dev-v26\.48\.1)",
            r"\bDisplayControl\b",  # Rust: the control row of one display.
            r"design/maquette-display-control",
            r"upgrade-from-display-control\.sh",
        )
    )
)

# Files about the former name, or older than the change.
ABOUT_THE_FORMER_NAME = (
    "ansible/README.md",
    "ansible/roles/twt_cast/tasks/takeover.yml",
    "docs/audit-ui-2026-12.md",
    "docs/installation.en.md",
    "docs/installation.fr.md",
    "docs/notes-0.9.0-beta1.md",
    "docs/passage-twt-cast.md",
    "docs/plans/2026-12-27-twt-cast.md",
    "docs/specs/",
    "packaging/public-debian/README.md",
    "packaging/public-debian/build.sh",
    "packaging/public-debian/files/",
    "packaging/public-debian/qualify.sh",
    "packaging/public-debian/runtime-smoke.sh",
    "release/public-promotions.json",
    "scripts/public/blackbox.sh",
    "scripts/public/check_product_name.py",
    "scripts/public/promote.py",
    "scripts/public/test_check_product_name.py",
    "scripts/public/test_promote_admission.py",
    "scripts/public/upgrade-from-display-control.sh",
    "tests/blackbox/support.mjs",
    "tests/upgrade/",
)
README_NOTICE = "TWT Cast s’appelait Display Control."
APT_MIGRATION_SCRIPTS = {"packaging/install.sh", "packaging/public-debian/test-apt.sh"}


def problems(path: str, text: str) -> list[str]:
    found = []
    for number, line in enumerate(text.splitlines(), 1):
        if not path.startswith(ABOUT_THE_FORMER_NAME):
            rest = KEPT.sub("", line)
            if path == "README.md":
                rest = rest.replace(README_NOTICE, "")
            if path in APT_MIGRATION_SCRIPTS:
                rest = re.sub(r"\bdisplay-control(?:-server|-client)?\b", "", rest)
            if FORMER_NAME.search(rest):
                found.append(f"{path}:{number}: ancien nom du produit : {line.strip()[:160]}")
        if not path.endswith("check_product_name.py"):
            for pattern, reason in OTHER_NAMES:
                if pattern.search(line):
                    found.append(f"{path}:{number}: {reason} : {line.strip()[:160]}")
    return found


def main() -> int:
    listed = subprocess.run(["git", "ls-files", "-z"], check=True, capture_output=True, text=True)
    found = []
    for path in filter(None, listed.stdout.split("\0")):
        found += problems(path, path) if not path.startswith(ABOUT_THE_FORMER_NAME) else []
        try:
            with open(path, encoding="utf-8") as file:
                found += problems(path, file.read())
        except (UnicodeDecodeError, FileNotFoundError, IsADirectoryError):
            continue
    print("\n".join(found) or "Nom du produit : TWT Cast partout.")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
