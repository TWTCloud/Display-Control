#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]
case "${GITHUB_WORKFLOW_REF:-}" in
  "${GITHUB_REPOSITORY:?}/.github/workflows/rust-ci.yml@"*) ;;
  "$GITHUB_REPOSITORY/.github/workflows/public-ci.yml@"*) [[ "${1:-}" == --image ]] ;;
  *) exit 2 ;;
esac

root="$(git rev-parse --show-toplevel)"
[[ "$(git -C "$root" rev-parse HEAD)" == "${GITHUB_SHA:?}" ]]
application=debian:13-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
mounts=()
if [[ "${1:-}" == --image ]]; then
  [[ $# == 2 ]]
  application="$2"
  docker image inspect "$application" >/dev/null
else
  [[ $# -le 1 ]]
  controller="$(realpath "${1:-$root/rust/target/debug/display-control}")"
  [[ -x "$controller" ]]
  mounts=(--mount "type=bind,source=$controller,target=/usr/local/bin/display-control,readonly")
fi
suffix="${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}"
keycloak="display-control-keycloak-$suffix"
runner="display-control-oidc-$suffix"
runner_image="$runner:tests"
keycloak_image=quay.io/keycloak/keycloak:26.8.3
fixture="$root/tests/blackbox/fixtures/keycloak/display-control-ci-realm.json"
work="$(mktemp -d "${RUNNER_TEMP:?}/$runner.XXXXXXXX")"

cleanup() {
  docker rm -fv "$runner" >/dev/null 2>&1 || true
  docker rm -fv "$keycloak" >/dev/null 2>&1 || true
  docker image rm "$runner_image" >/dev/null 2>&1 || true
  rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

docker pull --platform linux/amd64 "$keycloak_image"
docker build --platform linux/amd64 --build-arg "APPLICATION_IMAGE=$application" --tag "$runner_image" - <<'DOCKERFILE'
ARG APPLICATION_IMAGE
FROM ${APPLICATION_IMAGE}
USER root
RUN apt-get update && apt-get install -y --no-install-recommends nodejs openssl sqlite3 \
    && rm -rf /var/lib/apt/lists/*
DOCKERFILE

umask 077
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -sha256 \
  -subj '/CN=Display Control Keycloak CI CA' \
  -addext 'basicConstraints=critical,CA:TRUE,pathlen:0' \
  -addext 'keyUsage=critical,keyCertSign,cRLSign' \
  -keyout "$work/ca.key" -out "$work/ca.pem" > /dev/null 2>&1
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=127.0.0.2' \
  -keyout "$work/keycloak.key" -out "$work/keycloak.csr" > /dev/null 2>&1
cat > "$work/extensions.cnf" <<'EXTENSIONS'
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=IP:127.0.0.2
EXTENSIONS
openssl x509 -req -in "$work/keycloak.csr" -CA "$work/ca.pem" -CAkey "$work/ca.key" \
  -CAcreateserial -days 1 -sha256 -extfile "$work/extensions.cnf" \
  -out "$work/keycloak.pem" > /dev/null 2>&1
# The run's private parent directory protects the files on the runner. The containers
# receive only the individual files their unprivileged user needs to read.
chmod 0644 "$work/ca.pem" "$work/keycloak.pem" "$work/keycloak.key"

# The two containers share only this namespace's loopback interface.
docker run --pull never --detach --init --name "$keycloak" --network none \
  --cap-drop ALL --security-opt no-new-privileges --memory 1536m \
  --mount "type=bind,source=$fixture,target=/opt/keycloak/data/import/display-control-ci-realm.json,readonly" \
  --mount "type=bind,source=$work/keycloak.pem,target=/tmp/keycloak.pem,readonly" \
  --mount "type=bind,source=$work/keycloak.key,target=/tmp/keycloak.key,readonly" \
  "$keycloak_image" start-dev --import-realm --hostname=https://127.0.0.2:8443 \
    --http-host=127.0.0.2 --http-enabled=false --https-port=8443 \
    --https-certificate-file=/tmp/keycloak.pem --https-certificate-key-file=/tmp/keycloak.key >/dev/null

if ! timeout --kill-after=10s 210s docker run --pull never --rm --init --name "$runner" \
  --network "container:$keycloak" --read-only --user 1000:1000 \
  --cap-drop ALL --security-opt no-new-privileges --tmpfs /tmp:rw,nosuid,nodev,size=128m \
  "${mounts[@]}" \
  --mount "type=bind,source=$root/tests/blackbox,target=/contract-tests/blackbox,readonly" \
  --mount "type=bind,source=$work/ca.pem,target=/keycloak-ca.pem,readonly" \
  --env HOME=/tmp --env DISPLAY_CONTROL_KEYCLOAK_FIXTURE=1 \
  --env DISPLAY_CONTROL_KEYCLOAK_CA=/keycloak-ca.pem --env SSL_CERT_FILE=/keycloak-ca.pem \
  --entrypoint /usr/bin/node "$runner_image" --test /contract-tests/blackbox/oidc.test.mjs; then
  docker inspect --format 'Keycloak container status={{.State.Status}} exit={{.State.ExitCode}}' \
    "$keycloak" >&2 || true
  exit 1
fi
