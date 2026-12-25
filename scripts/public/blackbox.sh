#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]
[[ "$(uname -m)" == x86_64 ]]

options=(--env 'DISPLAY_CONTROL_COMMAND=["display-control"]')
arguments=()
case "${GITHUB_WORKFLOW_REF:-}" in
  "${GITHUB_REPOSITORY:?}/.github/workflows/public-ci.yml@"*)
    [[ $# == 1 ]]
    options+=(--env DISPLAY_CONTROL_EXPECTED_SCHEMA=11)
    ;;
  "$GITHUB_REPOSITORY/.github/workflows/rust-ci.yml@"*)
    if [[ $# == 3 && "$2" == --controller ]]; then
      [[ -x "$3" ]]
      controller_path="/usr/local/bin/display-control"
      options=(--mount "type=bind,source=$3,target=$controller_path,readonly"
        --env "DISPLAY_CONTROL_COMMAND=[\"$controller_path\"]" --entrypoint /usr/bin/node)
      scenarios='HTTPS health, first account, session cookie, CSRF, metrics and logout'
      scenarios+='|Base64 configuration enables the shared password mode'
      scenarios+='|Configured account sessions survive a controller swap'
      scenarios+='|TOTP challenge and one-time recovery codes'
      scenarios+='|CLI account setup, create, reset and deletion'
      scenarios+='|CLI plan reporting and backup invalidation'
      scenarios+='|Agent LAN, appairage, commandes et isolation des espaces'
      scenarios+='|Lecteur web v2, appairage, commandes et repli HTTPS'
      scenarios+='|Lecteur web, ressources HTTP et séparation des origines'
      scenarios+='|Façade TLS du relais et hôte de ressource isolé'
      scenarios+='|Agent distant v1, appairage par code, commandes et révocation'
      scenarios+='|Docker v2, enrôlement par jeton, autorisation unique et reprise en v1'
      scenarios+='|Docker v2 reports the documented errors for invalid hello messages'
      scenarios+='|Relais HTTP v2, approbation, bootstrap, GET/HEAD et révocation'
      scenarios+='|MQTT, découverte Home Assistant, commandes LAN et dissociation'
      scenarios+='|E-mail TLS, activation, récupération et révocation des sessions'
      scenarios+='|Console web embarquée, page et fichiers servis sous /app'
      arguments=(--test --test-concurrency=1 --test-name-pattern "^($scenarios)$"
        /contract-tests/blackbox/console.test.mjs /contract-tests/blackbox/email.test.mjs
        /contract-tests/blackbox/http-cli.test.mjs /contract-tests/blackbox/lan.test.mjs
        /contract-tests/blackbox/mqtt.test.mjs
        /contract-tests/blackbox/reader-agent.test.mjs /contract-tests/blackbox/reader-boundary.test.mjs
        /contract-tests/blackbox/reader-errors.test.mjs /contract-tests/blackbox/relay.test.mjs
        /contract-tests/blackbox/relay-front.test.mjs)
    else
      [[ $# == 3 && -x "$2" && -x "$3" ]]
      storage_path="/usr/local/bin/display-control-storage"
      controller_path="/usr/local/bin/display-control"
      options+=(--mount "type=bind,source=$2,target=$storage_path,readonly"
        --mount "type=bind,source=$3,target=$controller_path,readonly"
        --env "DISPLAY_CONTROL_STORAGE_COMMAND=$storage_path"
        --env "DISPLAY_CONTROL_COMMAND=[\"$controller_path\"]" --entrypoint /usr/bin/node)
      arguments=(--test /contract-tests/blackbox/legacy-fixture.test.mjs)
    fi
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
legacy_agent_fixture_sha=84e94a9228449fd7056a2640908623a804d376f0
mkdir -p "$context/fixtures/legacy"
cp "$root"/tests/blackbox/*.mjs "$root"/tests/blackbox/package*.json "$context/"
cp -R "$root/tests/fixtures/reader" "$context/fixtures/reader"
cp -R "$root/display_control/reader" "$context/fixtures/reader/assets"
git -C "$root" fetch --no-tags --no-recurse-submodules --depth=1 origin "$legacy_sha" "$legacy_agent_fixture_sha"
git -C "$root" archive "$legacy_sha" display_control | tar -xf - -C "$context/fixtures/legacy"
git -C "$root" archive "$legacy_agent_fixture_sha" tests/blackbox/fixtures/lan_agent.py \
  | tar -xOf - tests/blackbox/fixtures/lan_agent.py > "$context/fixtures/lan_agent.py"
printf '%s\n' '0.8.3-beta.1' > "$context/fixtures/legacy/display_control/build_version.txt"
printf 'Historical Python fixture: %s\n' "$legacy_sha"
docker image inspect "$application" >/dev/null
docker build --platform linux/amd64 --pull=false --build-arg "APPLICATION_IMAGE=$application" \
  --file "$root/tests/blackbox/Dockerfile" --tag "$image" "$context"
docker run --pull never --rm --init --name "$name" --network none --read-only \
  --cap-drop ALL --security-opt no-new-privileges --tmpfs /tmp:rw,nosuid,nodev,size=128m \
  "${options[@]}" "$image" "${arguments[@]}"
