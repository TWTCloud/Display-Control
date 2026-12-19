#!/usr/bin/env bash
# CI only. Local test images are disposable; nothing is signed or pushed.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]
[[ "${GITHUB_REPOSITORY,,}" == twtcloud/display-control ]]
[[ "$(uname -m)" == x86_64 && "$(git rev-parse HEAD)" == "${GITHUB_SHA:?}" ]]
case "$(docker info --format '{{.Architecture}}')" in x86_64|amd64) ;; *) exit 1 ;; esac
root="$(git rev-parse --show-toplevel)"
work="$(mktemp -d "${RUNNER_TEMP:?}/public-debian-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}.XXXXXXXX")"
server_image="display-control-deb-server:${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}"
client_image="display-control-deb-client:${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}"
cleanup() {
  docker image rm "$client_image" "$server_image" >/dev/null 2>&1 || true
  rm -rf -- "$work"
}
trap cleanup EXIT
python3 "$root/packaging/public-debian/build.py" "$work/a"
python3 "$root/packaging/public-debian/build.py" "$work/b"
cmp "$work/a/SHA256SUMS" "$work/b/SHA256SUMS"
(cd "$work/a" && sha256sum --check SHA256SUMS)
manifest_value() { python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$work/a/build-manifest.json" "$1"; }
app_version="$(manifest_value application_version)"
debian_version="$(manifest_value debian_version)"
# An installed beta must upgrade to a development build, then to the next edition.
dpkg --compare-versions "$debian_version" gt 0.8.3~beta1-1
dpkg --compare-versions "$debian_version" lt 0.8.3~beta2-1
cp "$root/packaging/public-debian/runtime-smoke.sh" "$work/a/runtime-smoke.sh"
cat > "$work/a/Qualification.Dockerfile" <<'DOCKERFILE'
FROM debian:13-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS server
COPY *.deb /debs/
COPY runtime-smoke.sh /qualification/runtime-smoke.sh
RUN apt-get update && apt-get install -y --no-install-recommends \
      /debs/display-control_*_all.deb \
      /debs/display-control-server_*_all.deb \
      lintian \
    && ! dpkg-query -W python3-pyqt6.qtwebengine \
    && lintian --fail-on error /debs/*.deb \
    && systemd-analyze verify /usr/lib/systemd/system/display-control-server.service \
    && useradd --system --no-create-home dc-qa \
    && rm -rf /var/lib/apt/lists/*
FROM server AS client
RUN apt-get update && apt-get install -y --no-install-recommends \
      /debs/display-control-client_*_all.deb \
    && rm -rf /var/lib/apt/lists/*
DOCKERFILE
docker build --platform linux/amd64 --target server --file "$work/a/Qualification.Dockerfile" --tag "$server_image" "$work/a"
docker run --rm --platform linux/amd64 --user dc-qa --network none --cap-drop ALL \
  --security-opt no-new-privileges "$server_image" /bin/bash /qualification/runtime-smoke.sh server "$app_version"
docker build --platform linux/amd64 --target client --file "$work/a/Qualification.Dockerfile" --tag "$client_image" "$work/a"
docker run --rm --platform linux/amd64 --network none --cap-drop ALL \
  --security-opt no-new-privileges "$client_image" /bin/bash /qualification/runtime-smoke.sh client "$app_version"
echo 'DEBIAN_PACKAGE_QUALIFICATION_MANIFEST_BEGIN'
cat "$work/a/build-manifest.json"
echo 'DEBIAN_PACKAGE_QUALIFICATION_MANIFEST_END'
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  {
    printf '\n### Debian package qualification\n\n'
    printf 'Native Debian 13 amd64 package install, server HTTPS and client dependency checks passed.\n\n'
    printf 'Graphical kiosk and booted systemd activation remain separate checks.\n\n```text\n'
    cat "$work/a/SHA256SUMS"
    printf '```\n'
  } >> "$GITHUB_STEP_SUMMARY"
fi
