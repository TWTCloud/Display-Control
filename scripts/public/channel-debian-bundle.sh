#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
shopt -s nullglob dotglob
umask 077

repository='https://github.com/TWTCloud/Display-Control'
manifest_media='application/vnd.oci.image.manifest.v1+json'
config_media='application/vnd.oci.empty.v1+json'
bundle_media='application/vnd.twtcloud.display-control.debian-bundle.v1'
debian_media='application/vnd.debian.binary-package'
title='org.opencontainers.image.title'
image_annotation='io.twtcloud.display-control.image.digest'
max_metadata=$((4 * 1024 * 1024))
max_archive=$((512 * 1024 * 1024))

fail() {
  printf 'Debian channel bundle: %s\n' "$*" >&2
  exit 1
}

regular_file() {
  [[ -f "$1" && ! -L "$1" ]] || fail "Expected a regular file: $1"
}

directory() {
  [[ -d "$1" && ! -L "$1" ]] || fail "Expected a directory: $1"
}

digest_file() {
  local result
  result="$(sha256sum < "$1")"
  printf 'sha256:%s\n' "${result%% *}"
}

json_object() {
  regular_file "$1"
  [[ "$(stat -c '%s' -- "$1")" -le "$max_metadata" ]] || fail 'JSON exceeds the reader limit.'
  jq -ecs 'select(length == 1) | .[0] | select(type == "object")' "$1"
}

stage_destination() {
  local destination="$1" parent
  [[ ! -e "$destination" && ! -L "$destination" ]] || fail 'Output already exists.'
  parent="$(dirname -- "$destination")"
  directory "$parent"
  workspace="$(mktemp -d -- "$parent/.channel-debian-bundle.XXXXXXXX")"
}

finish_destination() {
  mv -T --no-clobber -- "$workspace/output" "$1"
  [[ ! -e "$workspace/output" ]] || fail 'Output appeared during assembly.'
}

receipt_data() {
  json_object "$1" |
    jq -ec --arg repository "$repository" --argjson max_archive "$max_archive" '
      def sha: type == "string" and test("\\A[0-9a-f]{64}\\z");
      def size: type == "number" and . > 0 and . <= 9007199254740991 and floor == .;
      select(.schema_version == 1 and .source_repository == $repository and
        (.source_commit | type == "string" and test("\\A[0-9a-f]{40}\\z")) and
        (.candidate_ordinal | size and . <= 999999999999999) and
        .image.platform == "linux/amd64" and
        (.image.manifest_digest | type == "string" and test("\\Asha256:[0-9a-f]{64}\\z")) and
        (.debian.version | type == "string" and test("\\A[0-9][0-9A-Za-z.+:~\\-]{0,127}\\z")) and
        (.debian.build_manifest_sha256 | sha)
      ) |
      .debian.version as $version |
      .debian.packages |= sort_by(.file) |
      select(.debian.packages | type == "array" and
        map([.file, .architecture]) == ([
          ["display-control_" + $version + "_amd64.deb", "amd64"],
          ["display-control-client_" + $version + "_amd64.deb", "amd64"],
          ["display-control-server_" + $version + "_all.deb", "all"]
        ] | sort_by(.[0])) and
        all(.[]; (.sha256 | sha) and (.size | size and . <= $max_archive))
      )
    ' || fail 'Invalid Debian candidate receipt.'
}

save_blob() {
  local source="$1" layout="$2" digest="$3"
  regular_file "$source"
  local blob="$layout/blobs/sha256/${digest#sha256:}"
  cp -- "$source" "$blob"
  [[ "$(digest_file "$blob")" == "$digest" ]] || fail "Blob checksum differs: $source"
}

file_layer() {
  local layout="$1" source="$2" name="$3" media="$4" digest="$5" expected_size="$6"
  save_blob "$source" "$layout" "$digest"
  local size
  size="$(stat -c '%s' -- "$layout/blobs/sha256/${digest#sha256:}")"
  [[ -z "$expected_size" || "$size" == "$expected_size" ]] || fail "Blob size differs: $name"
  if [[ "$media" == application/json && "$size" -gt "$max_metadata" ]]; then
    fail "JSON exceeds the reader limit: $name"
  fi
  jq -cn --arg title "$title" --arg name "$name" --arg media "$media" \
    --arg digest "$digest" --argjson size "$size" \
    '{mediaType:$media,digest:$digest,size:$size,annotations:{($title):$name}}'
}

build() {
  local debs="$1" receipt="$2" destination="$3" parsed layout commit image manifest_sha
  local file digest size manifest_digest manifest_size config_digest
  directory "$debs"
  local archives=("$debs/"*.deb)
  [[ "${#archives[@]}" == 3 ]] || fail 'Expected exactly three Debian packages.'
  parsed="$(receipt_data "$receipt")"
  commit="$(jq -er .source_commit <<< "$parsed")"
  image="$(jq -er .image.manifest_digest <<< "$parsed")"
  manifest_sha="$(jq -er .debian.build_manifest_sha256 <<< "$parsed")"

  stage_destination "$destination"
  layout="$workspace/output"
  mkdir -p -- "$layout/blobs/sha256"
  printf '{}' > "$workspace/config.json"
  config_digest="$(digest_file "$workspace/config.json")"
  save_blob "$workspace/config.json" "$layout" "$config_digest"
  {
    file_layer "$layout" "$receipt" receipt.json application/json "$(digest_file "$receipt")" ''
    file_layer "$layout" "$debs/build-manifest.json" debian/build-manifest.json application/json "sha256:$manifest_sha" ''
    while IFS=$'\t' read -r file digest size; do
      file_layer "$layout" "$debs/$file" "debian/$file" "$debian_media" "sha256:$digest" "$size"
    done < <(jq -r '.debian.packages[] | [.file, .sha256, .size] | @tsv' <<< "$parsed")
  } > "$workspace/layers.jsonl"

  jq -cnS --arg media "$manifest_media" --arg type "$bundle_media" \
    --arg config "$config_media" --arg config_digest "$config_digest" \
    --arg image_key "$image_annotation" --arg image "$image" \
    --arg repository "$repository" --arg commit "$commit" --slurpfile layers "$workspace/layers.jsonl" '
      {schemaVersion:2,mediaType:$media,artifactType:$type,
       config:{mediaType:$config,digest:$config_digest,size:2},layers:$layers,
       annotations:{"org.opencontainers.image.source":$repository,
                    "org.opencontainers.image.revision":$commit,($image_key):$image}}
    ' > "$workspace/manifest.json"
  manifest_digest="$(digest_file "$workspace/manifest.json")"
  manifest_size="$(stat -c '%s' -- "$workspace/manifest.json")"
  save_blob "$workspace/manifest.json" "$layout" "$manifest_digest"
  printf '{"imageLayoutVersion":"1.0.0"}\n' > "$layout/oci-layout"
  jq -cn --arg media "$manifest_media" --arg digest "$manifest_digest" --argjson size "$manifest_size" '
    {schemaVersion:2,manifests:[{mediaType:$media,digest:$digest,size:$size,
      annotations:{"org.opencontainers.image.ref.name":"bundle"}}]}
  ' > "$layout/index.json"
  finish_destination "$destination"
  printf '%s\n' "$manifest_digest"
}

blob_path() {
  local layout="$1" digest="$2" size="$3" blob
  [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || fail 'Invalid OCI blob digest.'
  blob="$layout/blobs/sha256/${digest#sha256:}"
  regular_file "$blob"
  [[ "$(stat -c '%s' -- "$blob")" == "$size" && "$(digest_file "$blob")" == "$digest" ]] ||
    fail 'OCI blob size or checksum differs.'
  printf '%s\n' "$blob"
}

extract() {
  local layout="$1" image="$2" destination="$3" descriptor manifest config parsed output
  local digest size file blob
  [[ "$image" =~ ^sha256:[0-9a-f]{64}$ ]] || fail 'Invalid image digest.'
  directory "$layout"
  directory "$layout/blobs"
  directory "$layout/blobs/sha256"
  json_object "$layout/oci-layout" | jq -e '.imageLayoutVersion == "1.0.0"' >/dev/null ||
    fail 'Expected an OCI image layout.'
  descriptor="$(json_object "$layout/index.json" | jq -ec --arg media "$manifest_media" '
    select(.schemaVersion == 2 and (.manifests | type == "array")) |
    [.manifests[] | select(.annotations["org.opencontainers.image.ref.name"] == "bundle")] |
    select(length == 1) | .[0] | select(.mediaType == $media and
      (.size | type == "number" and . > 0 and . <= 9007199254740991 and floor == .) and
      ((has("data") or has("urls")) | not))
  ')" || fail 'Expected one OCI bundle descriptor.'
  digest="$(jq -er .digest <<< "$descriptor")"
  size="$(jq -er .size <<< "$descriptor")"
  blob="$(blob_path "$layout" "$digest" "$size")"
  manifest="$(json_object "$blob")"
  jq -e --arg media "$manifest_media" --arg type "$bundle_media" --arg config "$config_media" \
    --arg image_key "$image_annotation" --arg image "$image" --arg repository "$repository" '
    def blob: type == "object" and ((has("data") or has("urls")) | not) and
      (.digest | type == "string" and test("\\Asha256:[0-9a-f]{64}\\z")) and
      (.size | type == "number" and . > 0 and . <= 9007199254740991 and floor == .);
    .schemaVersion == 2 and .mediaType == $media and .artifactType == $type and
    (has("subject") | not) and .annotations[$image_key] == $image and
    .annotations["org.opencontainers.image.source"] == $repository and
    (.config | blob and .size == 2 and .mediaType == $config) and
    (.layers | type == "array" and length == 5 and all(.[]; blob))
  ' <<< "$manifest" >/dev/null || fail 'Invalid Debian bundle manifest.'
  digest="$(jq -er .config.digest <<< "$manifest")"
  config="$(blob_path "$layout" "$digest" 2)"
  [[ "$(cat -- "$config")" == '{}' ]] || fail 'Expected the empty OCI configuration.'
  digest="$(jq -er '.layers[0].digest' <<< "$manifest")"
  size="$(jq -er '.layers[0].size' <<< "$manifest")"
  blob="$(blob_path "$layout" "$digest" "$size")"
  stage_destination "$destination"
  output="$workspace/output"
  mkdir -p -- "$output/debian"
  cp -- "$blob" "$output/receipt.json"
  [[ "$(digest_file "$output/receipt.json")" == "$digest" ]] || fail 'Receipt checksum differs.'
  parsed="$(receipt_data "$output/receipt.json")"
  jq -e --argjson receipt "$parsed" --arg title "$title" --arg debian_media "$debian_media" \
    --arg image "$image" --argjson max_metadata "$max_metadata" '
    $receipt.image.manifest_digest == $image and
    .annotations["org.opencontainers.image.revision"] == $receipt.source_commit and
    (.layers[0] | .annotations[$title] == "receipt.json" and .mediaType == "application/json") and
    (.layers[1] | .annotations[$title] == "debian/build-manifest.json" and
      .mediaType == "application/json" and .size <= $max_metadata and
      .digest == ("sha256:" + $receipt.debian.build_manifest_sha256)) and
    ([.layers[2:][] | [.annotations[$title], .mediaType, .digest, .size]] ==
      [$receipt.debian.packages[] | ["debian/" + .file, $debian_media, "sha256:" + .sha256, .size]])
  ' <<< "$manifest" >/dev/null || fail 'Bundle layers differ from the qualified receipt.'

  while IFS=$'\t' read -r file digest size; do
    blob="$(blob_path "$layout" "$digest" "$size")"
    cp -- "$blob" "$output/$file"
    [[ "$(digest_file "$output/$file")" == "$digest" ]] || fail "Extracted checksum differs: $file"
  done < <(jq -r --arg title "$title" '.layers[1:][] | [.annotations[$title], .digest, .size] | @tsv' <<< "$manifest")
  finish_destination "$destination"
}

workspace=''
trap 'if [[ -n "$workspace" ]]; then rm -rf -- "$workspace"; fi' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
[[ $# == 4 ]] || fail 'Usage: channel-debian-bundle.sh build DEBS_DIR RECEIPT OCI_LAYOUT
       channel-debian-bundle.sh extract OCI_LAYOUT IMAGE_MANIFEST_DIGEST DESTINATION'
case "$1" in
  build) shift; build "$@" ;;
  extract) shift; extract "$@" ;;
  *) fail 'Unknown bundle operation.' ;;
esac
