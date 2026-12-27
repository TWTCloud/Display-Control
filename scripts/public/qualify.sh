#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]
[[ "$(uname -m)" == x86_64 ]]
[[ "$(git rev-parse HEAD)" == "${GITHUB_SHA:?}" ]]
[[ $# -le 1 ]]

export_docker_oci() {
  local tested_id="$1" source="$2" layout="$3" debian_manifest="$4"
  local manifest digest_list digest manifest_sum manifest_size debian_sum
  # Skopeo's Docker-to-OCI conversion can reserialize the config. Export
  # schema 2 to retain the config bytes that define the tested Docker ID,
  # then translate the descriptor media types without rewriting any blobs.
  mkdir -p -- "$source" "$layout/blobs/sha256"
  skopeo copy --format v2s2 --dest-compress --dest-compress-format gzip \
    "docker-daemon:$tested_id" "dir:$source"
  debian_sum="$(sha256sum < "$debian_manifest")"
  manifest="$source/manifest.oci.json"
  jq -ec --arg id "$tested_id" --arg debian "sha256:${debian_sum%% *}" \
    --arg ordinal "$ordinal" '
    select(.schemaVersion == 2 and
      .mediaType == "application/vnd.docker.distribution.manifest.v2+json" and
      .config.digest == $id and
      .config.mediaType == "application/vnd.docker.container.image.v1+json" and
      (.layers | type == "array" and all(.[];
        .mediaType == "application/vnd.docker.image.rootfs.diff.tar.gzip"
      ))) |
    .mediaType = "application/vnd.oci.image.manifest.v1+json" |
    .config.mediaType = "application/vnd.oci.image.config.v1+json" |
    .layers[].mediaType = "application/vnd.oci.image.layer.v1.tar+gzip" |
    .annotations = {
      "io.twtcloud.twt-cast.debian.build-manifest.digest": $debian,
      "io.twtcloud.twt-cast.candidate.ordinal": $ordinal
    }
  ' "$source/manifest.json" > "$manifest"
  digest_list="$(jq -er '[.config.digest, .layers[].digest] | unique[]' "$manifest")"
  while IFS= read -r digest; do
    [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]]
    mv -T -- "$source/${digest#sha256:}" "$layout/blobs/sha256/${digest#sha256:}"
  done <<< "$digest_list"
  manifest_sum="$(sha256sum < "$manifest")"
  manifest_sum="${manifest_sum%% *}"
  manifest_size="$(stat -c '%s' -- "$manifest")"
  mv -T -- "$manifest" "$layout/blobs/sha256/$manifest_sum"
  printf '%s\n' '{"imageLayoutVersion":"1.0.0"}' > "$layout/oci-layout"
  jq -n --arg digest "sha256:$manifest_sum" --argjson size "$manifest_size" '
    {schemaVersion:2, mediaType:"application/vnd.oci.image.index.v1+json",
     manifests:[{mediaType:"application/vnd.oci.image.manifest.v1+json",
                 digest:$digest, size:$size, platform:{os:"linux",architecture:"amd64"},
                 annotations:{"org.opencontainers.image.ref.name":"candidate"}}]}
  ' > "$layout/index.json"
}

channel_dir=""
channel_work=""
build_args=(--build-arg "APP_BUILD_ID=$GITHUB_SHA")
if [[ $# == 1 ]]; then
  # The source qualification lane is the only caller that keeps candidate bytes.
  [[ "${GITHUB_WORKFLOW_REF:-}" == "$GITHUB_REPOSITORY/.github/workflows/public-ci.yml@"* ]]
  runner_tmp="$(realpath -e -- "${RUNNER_TEMP:?}")"
  channel_dir="$(realpath -m -- "$1")"
  [[ "$channel_dir" == "$runner_tmp/"* && ! -e "$1" && ! -L "$1" ]]
  [[ -d "$(dirname -- "$channel_dir")" ]]
  ordinal="${GITHUB_RUN_NUMBER:?}"
  [[ "$ordinal" =~ ^[1-9][0-9]{0,14}$ ]]
  export TWT_CAST_BUILD_ORDINAL="$ordinal"
  build_args+=(--build-arg "APP_VERSION=0.9.0-beta1.r${ordinal}.g${GITHUB_SHA:0:7}")
fi

# The promotion admission and product name checkers are runner-side tooling.
python3 -B -m unittest discover -s scripts/public -p 'test_*.py' -v
image="twt-cast-qualification:${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}"
cleanup() {
  docker image rm "$image" >/dev/null 2>&1 || true
  if [[ -n "$channel_work" ]]; then
    rm -rf -- "$channel_work"
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
node --test tests/reader_frontend_checks.mjs
docker compose -f compose/compose.yaml config --quiet
docker compose -f compose/compose.yaml -f compose/kiosk-rust.yaml config --quiet
docker compose -f compose/controller.yaml config --quiet
# The image is built from the working tree, so the tests must have left it intact.
changes="$(git status --porcelain)"
if [[ -n "$changes" ]]; then
  printf 'The tests modified the checkout:\n%s\n' "$changes" >&2
  exit 1
fi
docker build --platform linux/amd64 --pull -f Dockerfile -t "$image" \
  "${build_args[@]}" \
  --label org.opencontainers.image.source=https://github.com/TWTCloud/twt-cast \
  --label "org.opencontainers.image.revision=$GITHUB_SHA" .
tested_image_id="$(docker image inspect "$image" --format '{{.Id}}')"
[[ "$tested_image_id" =~ ^sha256:[0-9a-f]{64}$ ]]
bash scripts/public/smoke_controller.sh "$image" "$tested_image_id"
if [[ "${GITHUB_WORKFLOW_REF:-}" == "$GITHUB_REPOSITORY/.github/workflows/public-ci.yml@"* ]]; then
  bash scripts/public/blackbox.sh "$image"
  bash scripts/public/qualify_keycloak.sh --image "$image"
fi
if [[ -z "$channel_dir" ]]; then
  bash packaging/public-debian/qualify.sh
else
  channel_work="$(mktemp -d -- "$(dirname -- "$channel_dir")/.channel-qualification.XXXXXXXX")"
  candidate="$channel_work/artifact"
  mkdir -- "$candidate"
  bash packaging/public-debian/qualify.sh "$candidate/debian"
  bash scripts/public/upgrade-from-display-control.sh "$image" "$candidate/debian"

  export_docker_oci "$tested_image_id" "$channel_work/docker" "$candidate/candidate" \
    "$candidate/debian/build-manifest.json"
  receipt_args=("$GITHUB_SHA" "${GITHUB_RUN_NUMBER:?}" "$candidate/candidate"
    "$candidate/debian" "$candidate/receipt.json")
  bash scripts/public/channel-receipt.sh record "${receipt_args[@]}"
  jq -e --arg id "$tested_image_id" '.image.config_digest == $id' "$candidate/receipt.json" >/dev/null
  bash scripts/public/channel-receipt.sh verify "${receipt_args[@]}"
  bash scripts/public/channel-receipt.sh dry-run "${receipt_args[@]}" "$channel_work/stable"
  digest="$(jq -er .image.manifest_digest "$candidate/receipt.json")"
  bundle=scripts/public/channel-debian-bundle.sh
  bash "$bundle" build "$candidate/debian" "$candidate/receipt.json" "$channel_work/debian-oci"
  bash "$bundle" extract "$channel_work/debian-oci" "$digest" "$channel_work/debian-extracted"
  cmp -- "$candidate/receipt.json" "$channel_work/debian-extracted/receipt.json"
  for file in "$channel_work/debian-extracted/debian/"*; do
    cmp -- "$candidate/debian/${file##*/}" "$file"
  done

  mv -T --no-clobber -- "$candidate" "$channel_dir"
  [[ ! -e "$candidate" ]]
fi
