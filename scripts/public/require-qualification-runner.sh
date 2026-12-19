#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

case "${GITHUB_REPOSITORY:-}" in
  TWTCloud/Display-Control|TWTCloud/Display-Control-Public) ;;
  *) exit 1 ;;
esac
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_OS:-}" == Linux && "$(uname -m)" == x86_64 ]]

case "${GITHUB_WORKFLOW_REF:-}:${RUNNER_ENVIRONMENT:-}" in
  "$GITHUB_REPOSITORY/.github/workflows/public-ci.yml@"*:self-hosted) ;;
  "$GITHUB_REPOSITORY/.github/workflows/public-promote.yml@refs/heads/main:github-hosted") ;;
  *)
    printf '%s\n' 'Qualification requires the configured CI runner.' >&2
    exit 1
    ;;
esac
