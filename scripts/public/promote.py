"""Manual, same-package OCI copy. Never builds or changes package visibility."""

import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

# The historical beta stays in the package that carried the former product name.
PACKAGES = {"twtcloud/twt-cast", "twtcloud/display-control"}
ACCEPT = "application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def request(url, headers=None, missing=False, blob=False):
    opener = urllib.request.build_opener(NoRedirect, urllib.request.ProxyHandler({}))
    try:
        with opener.open(urllib.request.Request(url, headers=headers or {}), timeout=30) as response:
            body = response.read(4_000_001)
            require(len(body) <= 4_000_000, "Registry/API response exceeds bound")
            return body
    except urllib.error.HTTPError as error:
        if blob and error.code in {301, 302, 303, 307, 308}:
            target = error.headers.get("Location", "")
            parsed = urllib.parse.urlsplit(target)
            host = parsed.hostname or ""
            require(parsed.scheme == "https" and (host == "pkg-containers.githubusercontent.com" or host.endswith(".blob.core.windows.net")), "Unapproved blob CDN")
            # Signed public blob URL, no registry Authorization forwarded.
            return request(target)
        if missing and error.code == 404:
            return None
        raise RuntimeError(f"HTTP {error.code}; response body withheld") from None


def public_manifest(package, reference, missing=False):
    # Anonymous pull token: never derived from GH_TOKEN or Docker credentials.
    query = urllib.parse.urlencode({"service": "ghcr.io", "scope": f"repository:{package}:pull"})
    token = json.loads(request("https://ghcr.io/token?" + query))["token"]
    headers = {"Authorization": "Bearer " + token, "Accept": ACCEPT}
    body = request(f"https://ghcr.io/v2/{package}/manifests/{reference}", headers, missing)
    if body is None:
        return None
    digest = "sha256:" + hashlib.sha256(body).hexdigest()
    manifest = json.loads(body)
    require(manifest.get("mediaType") in ACCEPT.split(", "), "Expected one image manifest, not an index")
    config_digest = manifest["config"]["digest"]
    require(re.fullmatch(r"sha256:[0-9a-f]{64}", config_digest), "Invalid config digest")
    config_bytes = request(f"https://ghcr.io/v2/{package}/blobs/{config_digest}", headers, blob=True)
    require("sha256:" + hashlib.sha256(config_bytes).hexdigest() == config_digest, "Config digest mismatch")
    return digest, manifest, json.loads(config_bytes)


def admission(release):
    config = json.loads(Path("release/public-promotions.json").read_text())
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    repo = event["repository"]
    default_ref = "refs/heads/" + repo["default_branch"]
    require(config["repository_id"] != "0", "Public repository identity has not been received")
    require(str(repo["id"]) == str(config["repository_id"]), "Wrong repository ID")
    admitted_names = {config["repository"], *config.get("repository_aliases", [])}
    require(admitted_names == {"TWTCloud/twt-cast", "TWTCloud/Display-Control", "TWTCloud/Display-Control-Public"}, "Unexpected repository names")
    require(repo["full_name"] in admitted_names and repo["full_name"] == os.environ.get("GITHUB_REPOSITORY"), "Wrong repository")
    require(repo["private"] is False, "Only a public repository is admitted")
    require(os.environ.get("GITHUB_EVENT_NAME") == "workflow_dispatch", "Manual dispatch only")
    require(os.environ.get("GITHUB_REF") == default_ref, "Default branch only")
    expected_workflow = repo["full_name"] + "/.github/workflows/public-promote.yml@" + default_ref
    require(os.environ.get("GITHUB_WORKFLOW_REF") == expected_workflow, "Wrong workflow reference")
    sha = os.environ["GITHUB_SHA"]
    require(os.environ.get("GITHUB_WORKFLOW_SHA") == sha, "Workflow/source SHA mismatch")
    require(os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted", "Standard GitHub runner required")
    require(os.environ.get("RUNNER_OS") == "Linux" and os.environ.get("RUNNER_ARCH") == "X64", "Linux X64 required")
    require(subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip() == sha, "Checkout SHA mismatch")
    require(re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(?:-beta[1-9][0-9]*)?", release), "Exact release tag required")
    require(release in config["releases"], "Release is not in the reviewed allowlist")
    entry = config["releases"][release]
    require(set(entry) == {"package", "source_tag", "digest", "revision", "platform"}, "Unexpected release entry fields")
    require(entry["package"] in PACKAGES, "Unexpected package")
    require(re.fullmatch(r"sha256:[0-9a-f]{64}", entry["digest"]), "Invalid image digest")
    require(re.fullmatch(r"[0-9a-f]{40}", entry["revision"]), "Invalid source revision")
    require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-beta\.[1-9][0-9]*)?|test-[1-9][0-9]*-" + entry["revision"], entry["source_tag"]), "Invalid source tag")
    require(entry["platform"] == "linux/amd64", "Only the qualified platform is admitted")
    return config, entry, repo, sha


def verify_image(reference, entry, missing=False):
    result = public_manifest(entry["package"], reference, missing)
    if result is None:
        return None
    digest, manifest, image = result
    require(digest == entry["digest"], "Manifest digest mismatch; stop without rewriting the tag")
    require(image.get("os") == "linux" and image.get("architecture") == "amd64", "Unexpected image platform")
    require(image.get("config", {}).get("Labels", {}).get("org.opencontainers.image.revision") == entry["revision"], "OCI revision mismatch")
    return result


def publish(release):
    config, entry, repo, sha = admission(release)
    registry = "ghcr.io/" + entry["package"]
    token = os.environ["GH_TOKEN"]
    # Recheck the live public repo identity and branch head before writing.
    headers = {"Authorization": "Bearer " + token, "Accept": "application/vnd.github+json"}
    live = json.loads(request("https://api.github.com/repos/" + repo["full_name"], headers))
    require(live["id"] == repo["id"] and live["private"] is False, "Live repository identity/visibility changed")
    require(live["default_branch"] == repo["default_branch"], "Default branch changed")
    branch = urllib.parse.quote(live["default_branch"], safe="")
    head = json.loads(request("https://api.github.com/repos/" + repo["full_name"] + "/branches/" + branch, headers))
    require(head["commit"]["sha"] == sha, "Default branch advanced; qualify a new manual run")
    before = verify_image(entry["source_tag"], entry)
    verify_image(entry["digest"], entry)
    existing = verify_image(release, entry, missing=True)
    if existing is None:
        # A second check immediately precedes the write. Registry tags offer no
        # compare-and-swap; workflow concurrency does not lock external writers.
        verify_image(entry["source_tag"], entry)
        require(public_manifest(entry["package"], release, missing=True) is None, "Destination appeared; stop and inspect")
        with tempfile.TemporaryDirectory(prefix="public-ghcr-") as temporary:
            authfile = str(Path(temporary) / "auth.json")
            environment = {k: v for k, v in os.environ.items() if k not in {"GH_TOKEN", "GITHUB_TOKEN"}}
            subprocess.run(["skopeo", "login", "--authfile", authfile, "--username", os.environ["GITHUB_ACTOR"], "--password-stdin", "ghcr.io"], input=token + "\n", text=True, env=environment, check=True, stdout=subprocess.DEVNULL)
            subprocess.run(["skopeo", "copy", "--preserve-digests", "--authfile", authfile, "docker://" + registry + "@" + entry["digest"], "docker://" + registry + ":" + release], env=environment, check=True)
        action = "copied"
    else:
        action = "already-identical-no-write"
    after = verify_image(entry["source_tag"], entry)
    destination = verify_image(release, entry)
    require(before[0] == after[0] == destination[0], "Final manifest identity mismatch")
    print(json.dumps({"action": action, "image": registry + ":" + release, "digest": entry["digest"], "revision": entry["revision"], "platform": entry["platform"], "public_anonymous_pull_verified": True, "workflow_sha": sha}))


if __name__ == "__main__":
    try:
        require(len(sys.argv) == 3 and sys.argv[1] in {"admission", "publish"}, "Expected admission|publish and exact release")
        if sys.argv[1] == "admission":
            admission(sys.argv[2])
            print("Manual run admission accepted")
        else:
            publish(sys.argv[2])
    except (RuntimeError, KeyError, ValueError, subprocess.CalledProcessError) as error:
        # Never serialize request bodies, tokens, authfiles or API responses.
        print("Promotion refused: " + str(error), file=sys.stderr)
        sys.exit(1)
    except (OSError, urllib.error.URLError):
        print("Promotion refused: transport or filesystem error; details withheld", file=sys.stderr)
        sys.exit(1)
