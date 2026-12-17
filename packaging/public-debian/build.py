#!/usr/bin/env python3
"""Assemble Debian archives only; never install, start, sign or publish anything."""

import argparse
from datetime import datetime, timezone
from email.utils import format_datetime
import hashlib
import gzip
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
# Last published edition. A development build sorts after it and before the next one.
LAST_RELEASE = ("0.8.3-beta1", "0.8.3~beta1")
PACKAGES = ("display-control", "display-control-server", "display-control-client")


def git(*args):
    return subprocess.check_output(["git", "-C", str(ROOT), *args])


def put(root, path, content, mode=0o644):
    target = root / path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(content)
    target.chmod(mode)


def build(output):
    # Application files come from HEAD, never from uncommitted or untracked files.
    commit = git("rev-parse", "HEAD").decode().strip()
    epoch = int(git("show", "-s", "--format=%ct", "HEAD"))  # Commit time, not build time.
    committed = datetime.fromtimestamp(epoch, timezone.utc)
    snapshot = f"git{committed:%Y%m%d}.g{commit[:7]}"
    app_version = f"{LAST_RELEASE[0]}.{snapshot}"
    debian_version = f"{LAST_RELEASE[1]}+{snapshot}-1"
    output.mkdir(parents=True, exist_ok=False)
    manifest = {"source_repository": "https://github.com/TWTCloud/Display-Control",
                "source_commit": commit,
                "application_tree": git("rev-parse", "HEAD:display_control").decode().strip(),
                "application_version": app_version, "debian_version": debian_version,
                "source_date_epoch": epoch, "packages": [], "source_files": {},
                "builder": subprocess.check_output(["dpkg-deb", "--version"]).decode().splitlines()[0],
                "recipe_files": {str(p.relative_to(ROOT)): hashlib.sha256(p.read_bytes()).hexdigest()
                                 for p in sorted((ROOT / "packaging/public-debian").rglob("*"))
                                 if p.is_file() and "__pycache__" not in p.parts}}
    with tempfile.TemporaryDirectory(prefix="display-control-deb-") as temporary:
        for package in PACKAGES:
            stage = Path(temporary) / package
            files = ROOT / "packaging/public-debian/files" / package
            shutil.copytree(files, stage)
            control = (stage / "DEBIAN/control").read_text().replace("@VERSION@", debian_version)
            put(stage, "DEBIAN/control", control.encode())
            if package == "display-control":
                paths = git("ls-tree", "-r", "--name-only", "HEAD", "--", "display_control").decode().splitlines()
                for path in paths:
                    data = git("show", "HEAD:" + path)
                    put(stage, "usr/share/display-control/" + path, data)
                    manifest["source_files"][path] = hashlib.sha256(data).hexdigest()
                # This is the build-generated version file, as in the published image.
                put(stage, "usr/share/display-control/display_control/build_version.txt",
                    (app_version + "\n").encode())
                for path in ("LICENSE", "THIRD_PARTY_NOTICES.md", "THIRD_PARTY_PACKAGES.tsv"):
                    put(stage, "usr/share/doc/display-control/" + path,
                        git("show", "HEAD:" + path))
                put(stage, "usr/share/doc/display-control/debian-installation.md",
                    (ROOT / "packaging/public-debian/README.md").read_bytes())
            copyright_text = ("Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/\n"
                "Upstream-Name: Display Control\n"
                "Source: https://github.com/TWTCloud/Display-Control\n\n"
                "Files: *\nCopyright: 2026 Display Control contributors\nLicense: AGPL-3\n"
                " The complete license is provided in /usr/share/doc/display-control/LICENSE.\n"
                " See THIRD_PARTY_NOTICES.md in the same directory for third-party notices.\n")
            put(stage, f"usr/share/doc/{package}/copyright", copyright_text.encode())
            changelog = (f"display-control ({debian_version}) unstable; urgency=medium\n\n"
                f"  * Development build of commit {commit}.\n"
                "  * No automatic service activation, signing or repository publication.\n\n"
                " -- TWT Cloud <98914022+williamboglietti@users.noreply.github.com>"
                f"  {format_datetime(committed)}\n")
            put(stage, f"usr/share/doc/{package}/changelog.Debian.gz",
                gzip.compress(changelog.encode(), mtime=epoch))
            if package in ("display-control", "display-control-client"):
                manual = ROOT / "packaging/public-debian/man" / f"{package}.1"
                put(stage, f"usr/share/man/man1/{package}.1.gz",
                    gzip.compress(manual.read_bytes(), mtime=epoch))
            payload = sorted(p for p in stage.rglob("*") if p.is_file()
                             and "DEBIAN" not in p.relative_to(stage).parts)
            control += f"Installed-Size: {sum((p.stat().st_size + 1023) // 1024 for p in payload)}\n"
            put(stage, "DEBIAN/control", control.encode())
            put(stage, "DEBIAN/md5sums", "".join(
                f"{hashlib.md5(p.read_bytes()).hexdigest()}  {p.relative_to(stage)}\n"
                for p in payload).encode())
            # Only executable entrypoints retain +x. Directories need traversal.
            for path in stage.rglob("*"):
                if path.is_symlink():
                    raise ValueError("Symlinks are not part of this package recipe")
                executable = (path.parent == stage / "usr/bin" or
                              path.parent == stage / "DEBIAN" and
                              path.name in ("postinst", "prerm", "postrm"))
                path.chmod(0o755 if path.is_dir() or executable else 0o644)
                os.utime(path, (epoch, epoch))
            os.utime(stage, (epoch, epoch))
            target = output / f"{package}_{debian_version}_all.deb"
            subprocess.run(["dpkg-deb", "--root-owner-group", "--uniform-compression",
                            "-Zxz", "-z6", "--build", str(stage), str(target)],
                           env={**os.environ, "SOURCE_DATE_EPOCH": str(epoch)}, check=True)
            manifest["packages"].append({"file": target.name,
                "sha256": hashlib.sha256(target.read_bytes()).hexdigest(),
                "size": target.stat().st_size, "architecture": "all"})
    (output / "build-manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    (output / "SHA256SUMS").write_text("".join(
        f"{p['sha256']}  {p['file']}\n" for p in manifest["packages"]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="New output directory; must not exist")
    build(parser.parse_args().output.resolve())
