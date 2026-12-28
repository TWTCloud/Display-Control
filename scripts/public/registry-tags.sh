#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# registry-tags.sh AUTHFILE IMAGE
set -euo pipefail

errors="$(mktemp)"
trap 'rm -f -- "$errors"' EXIT

if tags="$(skopeo list-tags --authfile "$1" "docker://$2" 2> "$errors")"; then
  jq -e 'select(.Tags | type == "array")' <<< "$tags"
elif grep -q 'name unknown' "$errors"; then
  # GHCR only creates the package when its first image arrives.
  printf '{"Tags":[]}\n'
else
  cat -- "$errors" >&2
  exit 1
fi
