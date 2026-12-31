#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Exercise the local image built from this checkout.
set -euo pipefail
[[ $# == 1 || $# == 2 ]]
case "$(uname -m):$(docker info --format '{{.Architecture}}')" in
  x86_64:x86_64) platform=linux/amd64 ;;
  arm64:aarch64|aarch64:aarch64) platform=linux/arm64 ;;
  *) printf 'Expected a native Linux Docker engine for this host.\n' >&2; exit 1 ;;
esac
candidate="$1"
tested_image_id="${2:-$(docker image inspect "$candidate" --format '{{.Id}}')}"
[[ "$tested_image_id" =~ ^sha256:[0-9a-f]{64}$ ]]
[[ "$(docker image inspect "$candidate" --format '{{.Os}}/{{.Architecture}}')" == "$platform" ]]
receipt_dir="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/twt-cast-controller.XXXXXX")"
project="$(basename -- "$receipt_dir" | tr '[:upper:].' '[:lower:]-')"
export DISPLAY_IMAGE="$candidate" DISPLAY_PLATFORM="$platform"
dc=(docker compose --env-file /dev/null --project-name "$project"
    -f compose/controller.yaml -f "$receipt_dir/qualification.yaml")
cleanup() {
  "${dc[@]}" down --volumes --remove-orphans >/dev/null 2>&1 || true
  rm -rf -- "$receipt_dir"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
{
  printf 'services:\n  twt-cast:\n    ports: !override\n      - "127.0.0.1::8780"\n'
  printf '    pull_policy: never\n'
} > "$receipt_dir/qualification.yaml"
"${dc[@]}" config --quiet
"${dc[@]}" up -d --pull never
cid="$("${dc[@]}" ps -q twt-cast)"
test -n "$cid"
endpoint="$("${dc[@]}" port twt-cast 8780)"
[[ "$endpoint" =~ ^127\.0\.0\.1:[0-9]+$ ]]
[[ "$(docker inspect "$cid" --format '{{.Image}}')" == "$tested_image_id" ]]
[[ "$(docker exec "$cid" id -u)" == 1000 ]]
docker exec "$cid" /bin/sh -eu -c '
  executable=$(command -v twt-cast)
  test -x "$executable"
  test "$(od -An -N4 -tx1 "$executable" | tr -d "[:space:]")" = 7f454c46
  # Verify installed browser dependencies for the graphical role during
  # headless HTTPS qualification of the shared image.
  test -x /usr/bin/chromium
  test -x /usr/bin/certutil
  test -x /usr/lib/chromium/chrome-sandbox
  if command -v python >/dev/null || command -v python3 >/dev/null; then
    printf "%s\n" "Python was found in the candidate image" >&2
    exit 1
  fi
  if test -d /app; then
    test -z "$(find /app -type f \( -name "*.py" -o -name "*.pyc" \) -print -quit)"
  fi
'
docker exec "$cid" dpkg-query -W -f='Image: ${Package} ${Version}\n' chromium chromium-sandbox
packages="$(docker exec "$cid" dpkg-query -W -f='${db:Status-Status} ${binary:Package}\n')"
if grep -Eq '^installed (python|libpython)[0-9.]*([:-]|$)' <<< "$packages"; then
  printf '%s\n' 'A Python package was found in the candidate image' >&2
  exit 1
fi
# Read only the public certificate through the local Docker channel. Never export
# the private key or setup code; no real account is created by this smoke.
for attempt in {1..30}; do
  if docker exec "$cid" cat /var/lib/twt-cast/server.pem > "$receipt_dir/server.pem" 2>/dev/null; then
    break
  fi
  if [[ "$attempt" == 30 ]]; then
    printf '%s\n' 'Controller certificate was not created in time' >&2
    exit 1
  fi
  sleep 1
done
for attempt in {1..30}; do
  if response="$(curl --noproxy '*' --silent --show-error --fail --max-time 2 \
      --cacert "$receipt_dir/server.pem" --output "$receipt_dir/setup.html" \
      --write-out '%{http_code} %{content_type}' "https://$endpoint/setup")" \
      && [[ "$response" == '200 text/html'* ]] && grep -iq '<html' "$receipt_dir/setup.html"; then
    printf '%s\n' 'Controller: HTTPS /setup 200, certificate and hostname verified'
    break
  fi
  if [[ "$attempt" == 30 ]]; then
    printf '%s\n' 'Controller setup page did not become ready over verified TLS' >&2
    exit 1
  fi
  sleep 1
done
docker exec "$cid" /bin/sh -eu -c '
  setup=/var/lib/twt-cast/setup.code
  test -f "$setup"
  test -s "$setup"
  test "$(stat -c "%a" "$setup")" = 600
  printf "%s\n" "Private setup file present"
'
printf 'Controller Compose: %s, %s and UID 1000 verified\n' "$candidate" "$platform"
