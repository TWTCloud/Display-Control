#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]
[[ "${GITHUB_WORKFLOW_REF:-}" == "${GITHUB_REPOSITORY:?}/.github/workflows/rust-ci.yml@"* ]]

root="$(git rev-parse --show-toplevel)"
[[ "$(git -C "$root" rev-parse HEAD)" == "${GITHUB_SHA:?}" ]]
image="display-control-rust-storage:${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}"
cleanup() {
  docker image rm "$image" >/dev/null 2>&1 || true
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

(
  cd "$root/rust"
  cargo build --locked --no-default-features --bin display-control-storage --bin display-control
)
docker build --platform linux/amd64 --pull --tag "$image" "$root"
bash "$root/scripts/public/blackbox.sh" "$image" "$root/rust/target/debug/display-control-storage" \
  "$root/rust/target/debug/display-control"
