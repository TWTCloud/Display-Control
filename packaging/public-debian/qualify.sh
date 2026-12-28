#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]
# The repository ID survives the rename from TWTCloud/Display-Control.
[[ "${GITHUB_REPOSITORY_ID:-}" == 1488884945 ]]
[[ "$(uname -m)" == x86_64 && "$(git rev-parse HEAD)" == "${GITHUB_SHA:?}" ]]
case "$(docker info --format '{{.Architecture}}')" in x86_64|amd64) ;; *) exit 1 ;; esac
[[ $# -le 1 ]]
if [[ $# == 1 ]]; then
  [[ ! -e "$1" && ! -L "$1" ]]
fi

root="$(git rev-parse --show-toplevel)"
work="$(mktemp -d "${RUNNER_TEMP:?}/public-debian-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}.XXXXXXXX")"
builder_image="twt-cast-deb-builder:${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}"
server_image="twt-cast-deb-server:${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}"
client_image="twt-cast-deb-client:${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}"
cleanup() {
  docker image rm "$client_image" "$server_image" "$builder_image" >/dev/null 2>&1 || true
  rm -rf -- "$work"
}
trap cleanup EXIT

cat > "$work/Builder.Dockerfile" <<'DOCKERFILE'
FROM node:26-trixie-slim@sha256:a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e AS node
FROM rust:1.99-slim-trixie@sha256:f6c4a35d21dbb3c89d7a8d056c193e94fc09037f2b58dd858b09c39a47dd02d7
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential ca-certificates cmake git jq libgtk-3-dev pkg-config python3 xz-utils \
    && rm -rf /var/lib/apt/lists/*
DOCKERFILE
docker build --platform linux/amd64 --file "$work/Builder.Dockerfile" --tag "$builder_image" "$work"
docker run --rm --platform linux/amd64 --user "$(id -u):$(id -g)" \
  --cap-drop ALL --security-opt no-new-privileges \
  --env CARGO_HOME=/work/cargo --env GIT_CONFIG_GLOBAL=/dev/null --env TMPDIR=/work \
  --env TWT_CAST_BUILD_ORDINAL \
  --mount "type=bind,source=$root,target=/checkout,readonly" \
  --mount "type=bind,source=$work,target=/work" \
  "$builder_image" /bin/bash /checkout/packaging/public-debian/build.sh /work/a /work/b

cmp "$work/a/SHA256SUMS" "$work/b/SHA256SUMS"
cmp "$work/a/build-manifest.json" "$work/b/build-manifest.json"
(cd "$work/a" && sha256sum --check SHA256SUMS)
app_version="$(jq -er .application_version "$work/a/build-manifest.json")"
debian_version="$(jq -er .debian_version "$work/a/build-manifest.json")"
dpkg --compare-versions "$debian_version" gt 0.9.0~beta1-1
dpkg --compare-versions "$debian_version" lt 0.9.0~beta2-1
if [[ -n "${TWT_CAST_BUILD_ORDINAL:-}" ]]; then
  [[ "$debian_version" == "0.9.0~beta1+r${TWT_CAST_BUILD_ORDINAL}.g${GITHUB_SHA:0:7}-1" ]]
fi

git show "$GITHUB_SHA:packaging/public-debian/runtime-smoke.sh" > "$work/a/runtime-smoke.sh"
cat > "$work/a/Qualification.Dockerfile" <<'DOCKERFILE'
FROM debian:13-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS server
COPY *.deb /debs/
COPY runtime-smoke.sh /qualification/runtime-smoke.sh
# debian:slim excludes documentation while unpacking. Install the full
# TWT Cast payload in this disposable image so dpkg can verify it.
RUN printf '%s\n' \
      'path-include /usr/share/doc/twt-cast*' \
      'path-include /usr/share/man/man1' \
      'path-include /usr/share/man/man1/twt-cast*.1.gz' \
      > /etc/dpkg/dpkg.cfg.d/zz-twt-cast-qualification
RUN apt-get update && apt-get install -y --no-install-recommends \
      /debs/twt-cast_*_amd64.deb \
      /debs/twt-cast-server_*_all.deb \
      curl file jq lintian \
    && ! dpkg-query -W libgtk-3-0t64 \
    && ! dpkg-query -W libwebkit2gtk-4.1-0 \
    && ! dpkg-query -W chromium \
    && ! dpkg-query -W chromium-sandbox \
    && ! dpkg-query -W libnss3-tools \
    && ! dpkg-query -W python3-pyqt6.qtwebengine \
    && lintian --fail-on error /debs/*.deb \
    && systemd-analyze verify /usr/lib/systemd/system/twt-cast-server.service \
    && useradd --system --no-create-home dc-qa \
    && rm -rf /var/lib/apt/lists/*
FROM server AS client
RUN apt-get update && apt-get install -y --no-install-recommends \
      /debs/twt-cast-client_*_amd64.deb \
    && rm -rf /var/lib/apt/lists/*
DOCKERFILE

smoke() {
  local user="$1" image="$2" role="$3"
  docker run --rm --platform linux/amd64 --user "$user" --network none --cap-drop ALL \
    --security-opt no-new-privileges "$image" /bin/bash /qualification/runtime-smoke.sh "$role" "$app_version"
}
docker build --platform linux/amd64 --target server --file "$work/a/Qualification.Dockerfile" \
  --tag "$server_image" "$work/a"
smoke dc-qa "$server_image" server
docker build --platform linux/amd64 --target client --file "$work/a/Qualification.Dockerfile" \
  --tag "$client_image" "$work/a"
smoke root "$client_image" client
smoke dc-qa "$client_image" client-launcher

apt_start=$SECONDS
docker run --rm --platform linux/amd64 \
  --mount "type=bind,source=$root,target=/checkout,readonly" \
  --mount "type=bind,source=$work/a,target=/debs,readonly" \
  "$client_image" /bin/bash /checkout/packaging/public-debian/test-apt.sh /debs
apt_seconds=$((SECONDS - apt_start))
printf 'APT qualification added %s seconds.\n' "$apt_seconds"

if [[ $# == 1 ]]; then
  # Export the exact archives installed by the smoke containers, with their
  # original build manifest and checksums.
  archives=("$work/a/"*.deb)
  [[ "${#archives[@]}" == 3 ]]
  mkdir -- "$1"
  cp -- "${archives[@]}" "$work/a/"{build-manifest.json,SHA256SUMS} "$1/"
  (cd -- "$1" && sha256sum --check SHA256SUMS)
fi

echo 'DEBIAN_PACKAGE_QUALIFICATION_MANIFEST_BEGIN'
cat "$work/a/build-manifest.json"
echo 'DEBIAN_PACKAGE_QUALIFICATION_MANIFEST_END'
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  {
    printf '\n### Debian package qualification\n\n'
    printf 'Native Debian 13 amd64 Rust archives, headless HTTPS, Chromium package and launcher checks passed.\n\n'
    printf 'Signed APT repository and installer checks passed in %s seconds.\n\n' "$apt_seconds"
    printf '```text\n'
    cat "$work/a/SHA256SUMS"
    printf '```\n'
  } >> "$GITHUB_STEP_SUMMARY"
fi
