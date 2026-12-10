"""One-off public QA transport; not part of the production packaging branch."""

import base64
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

assert os.environ.get("GITHUB_ACTIONS") == "true"
assert os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
assert os.environ.get("GITHUB_REPOSITORY", "").lower() == "twtcloud/display-control"
expected = {
    "display-control_0.8.3~beta1-1_all.deb": (189548, "daccf8db6bd8314a362352687ac81fc1b16f4ea57d2799af93b7468eb76bbfc4"),
    "display-control-server_0.8.3~beta1-1_all.deb": (2404, "cf6c2a8e85cb6584d2e5aa824e61cf51c55abd9552df18045ed81b42db7d9829"),
    "display-control-client_0.8.3~beta1-1_all.deb": (2868, "324a23af61f2fdbd77d24af549b31596ead27d4d2378155c2404a1d348c32fe7"),
}
root = Path(sys.argv[1])
payload = {}
for name, (size, digest) in expected.items():
    data = (root / name).read_bytes()
    assert len(data) == size and hashlib.sha256(data).hexdigest() == digest
    payload[name] = data
assert sum(map(len, payload.values())) < 300_000
print("QUALIFIED_DEBIAN_EXPORT_BEGIN " + json.dumps({
    "application_source": "fee1ef9f35113f1731adf83a0874f0e0f34637cc",
    "packaging_recipe": "6cf442baf9a0bc7ca07fdbd54dbbda443bf3182a",
    "transport_commit": subprocess.check_output(["git", "rev-parse", "HEAD"]).decode().strip(),
    "ci_run": os.environ["GITHUB_RUN_ID"],
}))
for name, data in payload.items():
    size, digest = expected[name]
    print(f"QUALIFIED_DEBIAN_PACKAGE_BEGIN {name} {size} {digest}")
    encoded = base64.b64encode(data).decode("ascii")
    for offset in range(0, len(encoded), 4096):
        print("QUALIFIED_DEBIAN_PACKAGE_DATA " + encoded[offset:offset + 4096])
    print("QUALIFIED_DEBIAN_PACKAGE_END " + name)
print("QUALIFIED_DEBIAN_EXPORT_END")
