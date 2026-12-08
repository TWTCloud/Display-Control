"""Check every selected public source/test input without importing the app."""

import hashlib
import io
import json
import tarfile
import urllib.request
from pathlib import Path, PurePosixPath

root = Path(__file__).resolve().parents[2]
inventory = json.loads((root / "release/source-inventory.json").read_text())
# Cross-check the historical runtime against its already-public immutable
# archive. Read members in memory; never extract or execute an archive member.
archive_url = "https://github.com/TWTCloud/.github/releases/download/display-control-v0.8.3-beta.1/display-control-v0.8.3-beta.1-source.tar.gz"
with urllib.request.urlopen(archive_url, timeout=30) as response:
    archive = response.read(1_000_001)
if len(archive) > 1_000_000 or hashlib.sha256(archive).hexdigest() != inventory["archive_sha256"]:
    raise SystemExit("Historical public archive identity mismatch")
with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as source:
    for member in source:
        name = member.name.partition("/")[2]
        if not (name.startswith("display_control/") or name in {"Dockerfile", "LICENSE", ".dockerignore"}):
            continue
        if not member.isfile() or member.size > 1_000_000 or ".." in PurePosixPath(name).parts:
            raise SystemExit("Invalid historical source member")
        with source.extractfile(member) as stream:
            expected = stream.read(1_000_001)
        if (root / name).read_bytes() != expected:
            raise SystemExit("Runtime differs from public historical source: " + name)
seen = set()
for entry in inventory["files"]:
    name = entry["path"]
    parts = PurePosixPath(name)
    if parts.is_absolute() or ".." in parts.parts or name in seen:
        raise SystemExit("Invalid inventory path")
    seen.add(name)
    path = root / name
    if not path.is_file() or path.is_symlink():
        raise SystemExit("Missing or symlinked public input: " + name)
    content = path.read_bytes()
    if len(content) != entry["bytes"] or hashlib.sha256(content).hexdigest() != entry["sha256"]:
        raise SystemExit("Public input differs from reviewed snapshot: " + name)
for directory in ("display_control", "tests"):
    actual = {p.relative_to(root).as_posix() for p in (root / directory).rglob("*") if p.is_file() and "__pycache__" not in p.parts}
    expected = {p for p in seen if p.startswith(directory + "/")}
    if actual != expected:
        raise SystemExit("Unreviewed source/test file set: " + directory)
print("Reviewed public inputs verified:", len(seen))
