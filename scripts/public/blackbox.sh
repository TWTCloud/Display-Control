#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]

options=()
arguments=()
case "${GITHUB_WORKFLOW_REF:-}" in
  "${GITHUB_REPOSITORY:?}/.github/workflows/public-ci.yml@"*)
    [[ $# == 1 ]]
    ;;
  "$GITHUB_REPOSITORY/.github/workflows/rust-ci.yml@"*)
    [[ $# == 2 && -x "$2" ]]
    storage_path="/usr/local/bin/display-control-storage"
    options=(--mount "type=bind,source=$2,target=$storage_path,readonly"
      --env "DISPLAY_CONTROL_STORAGE_COMMAND=$storage_path" --entrypoint /usr/bin/node)
    arguments=(--test /contract-tests/blackbox/legacy-fixture.test.mjs)
    ;;
  *) exit 2 ;;
esac
application="$1"
root="$(git rev-parse --show-toplevel)"
[[ "$(git -C "$root" rev-parse HEAD)" == "${GITHUB_SHA:?}" ]]
name="display-control-contracts-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}"
image="$name:tests"
context="$(mktemp -d "${RUNNER_TEMP:?}/$name.XXXXXXXX")"
cleanup() {
  docker rm -fv "$name" >/dev/null 2>&1 || true
  docker image rm "$image" >/dev/null 2>&1 || true
  rm -rf -- "$context"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

legacy_sha=f5b649e470021d58e3e82a3fc35201d091ab75fd
mkdir -p "$context/fixtures/legacy"
cp "$root"/tests/blackbox/*.mjs "$root"/tests/blackbox/package*.json "$context/"
cp -R "$root/tests/fixtures/reader" "$context/fixtures/reader"
git -C "$root" fetch --no-tags --depth=1 origin "$legacy_sha"
git -C "$root" archive "$legacy_sha" display_control | tar -xf - -C "$context/fixtures/legacy"
docker image inspect "$application" >/dev/null
docker build --platform linux/amd64 --pull=false --build-arg "APPLICATION_IMAGE=$application" \
  --file "$root/tests/blackbox/Dockerfile" --tag "$image" "$context"
docker run --pull never --rm --init --name "$name" --network none --read-only \
  --cap-drop ALL --security-opt no-new-privileges --tmpfs /tmp:rw,nosuid,nodev,size=128m \
  --env DISPLAY_CONTROL_COMMAND "${options[@]}" "$image" "${arguments[@]}"
