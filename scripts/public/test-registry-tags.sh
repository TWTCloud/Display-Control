#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

tool="$(dirname -- "${BASH_SOURCE[0]}")/registry-tags.sh"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
cat > "$work/skopeo" <<'SKOPEO'
#!/usr/bin/env bash
[[ "$*" == "list-tags --authfile auth.json docker://registry.example.test/image" ]] || exit 9
printf '%s\n' "$ANSWER"
printf '%s\n' "$ERROR" >&2
exit "$STATUS"
SKOPEO
chmod +x "$work/skopeo"

tags() {
  ANSWER="$1" ERROR="$2" STATUS="$3" PATH="$work:$PATH" \
    bash "$tool" auth.json registry.example.test/image 2>/dev/null
}

fail() {
  printf '%s\n' "$*" >&2
  exit 1
}

found="$(tags '{"Tags":["test"]}' '' 0 | jq -c .Tags)" || fail 'Refused a list of tags.'
[[ "$found" == '["test"]' ]] || fail "Unexpected tags: $found"
missing='Error listing repository tags: fetching tags list: name unknown'
found="$(tags '' "$missing" 1 | jq -c .Tags)" || fail 'Refused a package without any image.'
[[ "$found" == '[]' ]] || fail "Unexpected tags before the first image: $found"
for refused in 'denied: permission_denied' 'received unexpected HTTP status: 503'; do
  ! tags '' "$refused" 1 || fail "Accepted a registry error: $refused"
done
! tags '{}' '' 0 || fail 'Accepted an answer without tags.'
printf 'Registry tags verified, also before the first image.\n'
