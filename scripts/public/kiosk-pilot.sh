#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

if [[ $# != 2 ]]; then
  printf '%s\n' 'Usage: DOCKER_CONTEXT=LOCAL_CONTEXT bash scripts/public/kiosk-pilot.sh LOCAL_IMAGE RESULTS_DIR' >&2
  exit 2
fi
[[ "${GITHUB_ACTIONS:-}" != true ]]
context="${DOCKER_CONTEXT:?Specify the dedicated local Docker context}"
docker_cmd=(docker --context "$context")
endpoint="$("${docker_cmd[@]}" context inspect "$context" --format '{{.Endpoints.docker.Host}}')"
if [[ "$context" == default || "$endpoint" != unix:///* || "$endpoint" == unix:///var/run/docker.sock ]]; then
  printf '%s\n' 'The pilot requires a dedicated local Unix socket.' >&2
  exit 2
fi
unset BUILDX_BUILDER
case "$("${docker_cmd[@]}" info --format '{{.Architecture}}')" in
  aarch64|arm64) platform=linux/arm64 ;;
  x86_64|amd64) platform=linux/amd64 ;;
  *) printf '%s\n' 'The pilot requires native Linux arm64 or amd64.' >&2; exit 2 ;;
esac

root="$(git rev-parse --show-toplevel)"
source_sha="$(git -C "$root" rev-parse HEAD)"
base="$1"
base_platform="$("${docker_cmd[@]}" image inspect "$base" --format '{{.Os}}/{{.Architecture}}')"
if [[ "$base_platform" != "$platform" ]]; then
  printf 'The input image must match %s; found %s.\n' "$platform" "$base_platform" >&2
  exit 2
fi
base_id="$("${docker_cmd[@]}" image inspect "$base" --format '{{.Id}}')"
profile="${DISPLAY_LOW_POWER:-0}"
[[ "$profile" == 0 || "$profile" == 1 ]]
candidate="${KIOSK_PILOT_ENGINE:-chromium}"
case "$candidate" in
  chromium|webkitgtk) ;;
  *) printf '%s\n' 'Choose chromium or webkitgtk.' >&2; exit 2 ;;
esac
pairs="${KIOSK_PILOT_PAIRS:-5}"
[[ "$pairs" =~ ^[1-9][0-9]*$ ]]
mkdir -p -- "$2"
results="$(cd -- "$2" && pwd -P)"
shopt -s dotglob nullglob
for existing in "$results"/*; do
  printf '%s\n' 'The results directory must be empty.' >&2
  exit 2
done
shopt -u dotglob nullglob
image="display-control-kiosk-pilot:$$-$RANDOM"
container="${image/:/-}"

cleanup() {
  "${docker_cmd[@]}" rm -fv "$container" >/dev/null 2>&1 || true
  "${docker_cmd[@]}" image rm "$image" >/dev/null 2>&1 || true
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

"${docker_cmd[@]}" build --platform "$platform" --pull=false \
  --build-arg "PYTHON_IMAGE=$base" --build-arg "KIOSK_CANDIDATE=$candidate" \
  --tag "$image" "$root/tests/kiosk"

run_flags=(--platform "$platform" --pull never --name "$container" --init --network none
           --cap-drop ALL --security-opt no-new-privileges)
for resolution in 1280x720 1920x1080; do
  for ((pair=1; pair<=pairs; pair++)); do
    expiry=$(( $(date +%s) + 600 ))
    engines=(qt "$candidate")
    if (( pair % 2 == 0 )); then
      engines=("$candidate" qt)
    fi
    for engine in "${engines[@]}"; do
      trial="$results/$resolution-$pair-$engine"
      mkdir "$trial"
      status=0
      "${docker_cmd[@]}" run "${run_flags[@]}" \
        --env "DISPLAY_LOW_POWER=$profile" --env "SOURCE_SHA=$source_sha" --env "BASE_IMAGE_ID=$base_id" \
        "$image" "$engine" "$resolution" "$pair" "$expiry" || status=$?
      "${docker_cmd[@]}" cp "$container:/results/." "$trial"
      "${docker_cmd[@]}" rm -v "$container" > /dev/null
      if (( status != 0 )); then
        exit "$status"
      fi
    done
  done
done

COPYFILE_DISABLE=1 tar --no-xattrs -C "$results" -cf - . | "${docker_cmd[@]}" run -i "${run_flags[@]}" --entrypoint sh \
  "$image" -c 'mkdir /results/trials && tar -C /results/trials -xf - &&
               python3 /kiosk-pilot/report.py /results/trials /results "$1"' report "$pairs"
"${docker_cmd[@]}" cp "$container:/results/summary.md" "$results/summary.md"
"${docker_cmd[@]}" cp "$container:/results/diffs" "$results/"
"${docker_cmd[@]}" rm -v "$container" > /dev/null
"${docker_cmd[@]}" image rm "$image" > /dev/null
trap - EXIT
