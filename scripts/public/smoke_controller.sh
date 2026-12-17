#!/usr/bin/env bash
# Without argument: the published image pinned in compose/controller.yaml.
# With an image name: the image just built from this commit, never pulled.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]
[[ "$(uname -m)" == x86_64 ]]
project="display-release-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}"
candidate="${1:-}"
receipt_dir="$(mktemp -d "${RUNNER_TEMP:?}/display-controller.XXXXXX")"
dc=(docker compose --project-name "$project" -f compose/controller.yaml)
if [[ -n "$candidate" ]]; then
  printf 'services:\n  display-control:\n    image: %s\n    pull_policy: never\n' "$candidate" \
    > "$receipt_dir/candidate.yaml"
  dc+=(-f "$receipt_dir/candidate.yaml")
fi
cleanup() {
  "${dc[@]}" down --volumes --remove-orphans >/dev/null 2>&1 || true
  rm -rf -- "$receipt_dir"
}
trap cleanup EXIT
"${dc[@]}" config --quiet
if [[ -z "$candidate" ]]; then "${dc[@]}" pull; fi
"${dc[@]}" up -d
cid="$("${dc[@]}" ps -q display-control)"
test -n "$cid"
image="${candidate:-ghcr.io/twtcloud/display-control@sha256:4dde7cdd37cc76518b577ab37caf56d677bd9575e6ddf8496b60ae1a63b4c917}"
[[ "$(docker image inspect "$image" --format '{{.Os}}/{{.Architecture}}')" == linux/amd64 ]]
[[ "$(docker inspect "$cid" --format '{{.Image}}')" == "$(docker image inspect "$image" --format '{{.Id}}')" ]]
if [[ -z "$candidate" ]]; then
  [[ "$(docker image inspect "$image" --format '{{index .Config.Labels "org.opencontainers.image.revision"}}')" == 3481a9e7540c719580bd4fde0f2e7684e5911e64 ]]
  [[ "$(docker exec "$cid" cat /app/display_control/build_version.txt)" == 0.8.3-beta.1 ]]
fi
[[ "$(docker exec "$cid" id -u)" == 1000 ]]
# Read only the public certificate through the local Docker channel. Never export
# the private key or setup code; no real account is created by this smoke.
for attempt in {1..30}; do
  if docker exec "$cid" cat /var/lib/display-control/server.pem > "$receipt_dir/server.pem" 2>/dev/null; then
    break
  fi
  if [[ "$attempt" == 30 ]]; then
    printf '%s\n' 'Controller certificate was not created in time' >&2
    exit 1
  fi
  sleep 1
done
python3 - "$receipt_dir/server.pem" <<'PY'
import ssl, sys, time, urllib.request
context = ssl.create_default_context(cafile=sys.argv[1])
for attempt in range(30):
    try:
        with urllib.request.urlopen('https://127.0.0.1:8780/setup', context=context, timeout=2) as response:
            assert response.status == 200
            assert 'text/html' in response.headers['Content-Type']
            assert b'<html' in response.read().lower()
        print('Controller: HTTPS /setup 200, certificate and hostname verified')
        break
    except OSError:
        if attempt == 29:
            raise
        time.sleep(1)
PY
docker exec "$cid" python3 -c 'from pathlib import Path; import stat; p=Path("/var/lib/display-control/setup.code"); assert p.is_file() and p.stat().st_size>0 and stat.S_IMODE(p.stat().st_mode)==0o600; print("Private setup file present; no value read")'
printf 'Controller Compose: %s, amd64 and UID 1000 verified\n' "$image"
