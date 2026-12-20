#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
shopt -s nullglob dotglob
export LC_ALL=C
umask 077

repository='https://github.com/TWTCloud/Display-Control'

fail() {
  printf 'Channel receipt: %s\n' "$*" >&2
  exit 1
}

usage() {
  fail 'Usage: channel-receipt.sh {record|verify} SHA ORDINAL OCI_LAYOUT DEBS_DIR RECEIPT
       channel-receipt.sh dry-run SHA ORDINAL OCI_LAYOUT DEBS_DIR RECEIPT DESTINATION'
}

case "${1-}" in
  record|verify) [[ $# == 6 ]] || usage ;;
  dry-run) [[ $# == 7 ]] || usage ;;
  *) usage ;;
esac
action="$1"
source_commit="$2"
ordinal="$3"
[[ "$source_commit" =~ ^[0-9a-f]{40}$ ]] || fail 'Expected an exact Git source SHA.'
# Use an integer that all JSON consumers can represent without rounding.
[[ "$ordinal" =~ ^[1-9][0-9]{0,14}$ ]] || fail 'Expected a positive candidate ordinal.'

regular_file() {
  [[ -f "$1" && ! -L "$1" ]] || fail "Expected a regular file: $1"
}

directory() {
  [[ -d "$1" && ! -L "$1" ]] || fail "Expected a directory: $1"
}

plain_path() {
  [[ ! "$1" =~ [[:cntrl:]] ]] || fail 'Control characters are not allowed in artifact paths.'
}

layout_path() {
  plain_path "$1"
  directory "$1"
  local path
  path="$(realpath -e -- "$1")"
  # A colon separates the path and tag in the skopeo OCI transport.
  plain_path "$path"
  [[ "$path" != *:* ]] || fail 'Invalid OCI layout path.'
  printf '%s\n' "$path"
}

unused_path() {
  plain_path "$1"
  local parent name destination
  parent="$(realpath -e -- "$(dirname -- "$1")")"
  name="$(basename -- "$1")"
  directory "$parent"
  [[ "$name" != '.' && "$name" != '..' && "$name" != '/' ]] || fail 'Expected a new output path.'
  destination="$parent/$name"
  plain_path "$destination"
  [[ ! -e "$destination" && ! -L "$destination" ]] || fail "Destination exists: $destination"
  printf '%s\n' "$destination"
}

checksum() {
  local digest
  digest="$(sha256sum < "$1")"
  printf '%s\n' "${digest%% *}"
}

check_file() {
  regular_file "$1"
  [[ "$(stat -c '%s' -- "$1")" == "$2" ]] || fail "Unexpected size: $1"
  [[ "$(checksum "$1")" == "$3" ]] || fail "Unexpected SHA-256: $1"
}

check_blob() {
  local digest="$2"
  [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || fail 'Invalid OCI digest.'
  check_file "$1/blobs/sha256/${digest#sha256:}" "$3" "${digest#sha256:}"
}

# Each object is read as a single JSON document. The receipt emitted below is
# canonical for this tool and is compared byte-for-byte during verification.
json_object() {
  regular_file "$1"
  jq -es 'if length == 1 and (.[0] | type) == "object" then .[0] else error("Expected one JSON object") end' "$1"
}

image_info() {
  local layout="$1" tag="$2" descriptor manifest config digest size media digest_config blobs
  local blob_digest blob_size
  directory "$layout/blobs"
  directory "$layout/blobs/sha256"
  json_object "$layout/oci-layout" | jq -e '.imageLayoutVersion == "1.0.0"' >/dev/null ||
    fail 'Expected an OCI image layout.'
  descriptor="$(
    json_object "$layout/index.json" | jq -ec --arg tag "$tag" '
      select(.schemaVersion == 2 and (.manifests | type) == "array") |
      [.manifests[] | select(.annotations["org.opencontainers.image.ref.name"] == $tag)] |
      select(length == 1) | .[0] |
      select(
        (.platform == null or (.platform.os == "linux" and .platform.architecture == "amd64")) and
        (.mediaType == "application/vnd.oci.image.manifest.v1+json" or
         .mediaType == "application/vnd.docker.distribution.manifest.v2+json") and
        ((has("urls") or has("data")) | not) and
        (.size | type == "number" and . > 0 and . <= 9007199254740991 and floor == .)
      )
    '
  )" || fail "Expected exactly one linux/amd64 image manifest for tag $tag."
  digest="$(jq -er .digest <<< "$descriptor")"
  size="$(jq -er .size <<< "$descriptor")"
  media="$(jq -er .mediaType <<< "$descriptor")"
  check_blob "$layout" "$digest" "$size"
  manifest="$(json_object "$layout/blobs/sha256/${digest#sha256:}")"
  jq -e --arg media "$media" '
    def local_blob:
      (type == "object") and
      ((has("urls") or has("data")) | not) and
      (.digest | type == "string" and test("\\Asha256:[0-9a-f]{64}\\z")) and
      (.size | type == "number" and . > 0 and . <= 9007199254740991 and floor == .);
    .schemaVersion == 2 and .mediaType == $media and
    ((has("manifests") or has("subject") or has("artifactType")) | not) and
    (.config | local_blob and (
      .mediaType == "application/vnd.oci.image.config.v1+json" or
      .mediaType == "application/vnd.docker.container.image.v1+json"
    )) and
    (.layers | type == "array" and all(.[];
      local_blob and (
        .mediaType == "application/vnd.oci.image.layer.v1.tar" or
        .mediaType == "application/vnd.oci.image.layer.v1.tar+gzip" or
        .mediaType == "application/vnd.oci.image.layer.v1.tar+zstd" or
        .mediaType == "application/vnd.docker.image.rootfs.diff.tar.gzip" or
        .mediaType == "application/vnd.docker.image.rootfs.diff.tar"
      )
    ))
  ' <<< "$manifest" >/dev/null || fail 'Expected a runnable image with local configuration and layers.'
  digest_config="$(jq -er .config.digest <<< "$manifest")"
  blobs="$(jq -er '.config, .layers[] | [.digest, .size] | @tsv' <<< "$manifest")"
  while IFS=$'\t' read -r blob_digest blob_size; do
    check_blob "$layout" "$blob_digest" "$blob_size"
  done <<< "$blobs"
  config="$(json_object "$layout/blobs/sha256/${digest_config#sha256:}")"
  jq -e --arg commit "$source_commit" --arg repository "$repository" '
    .os == "linux" and .architecture == "amd64" and
    .config.Labels["org.opencontainers.image.revision"] == $commit and
    .config.Labels["org.opencontainers.image.source"] == $repository
  ' <<< "$config" >/dev/null || fail 'Image configuration platform, source repository or revision mismatch.'
  jq -cn --arg manifest "$digest" --arg config "$digest_config" \
    '{platform:"linux/amd64",manifest_digest:$manifest,config_digest:$config}'
}

debian_info() {
  local directory_path="$1" manifest packages version archive_rows file sha size arch package
  local archive_entries=("$directory_path/"*.deb)
  [[ "${#archive_entries[@]}" == 3 ]] || fail 'Expected exactly three Debian archives.'
  manifest="$(json_object "$directory_path/build-manifest.json")"
  jq -e --arg commit "$source_commit" --arg repository "$repository" '
    .source_repository == $repository and .source_commit == $commit and
    (.debian_version | type == "string" and test("\\A[0-9][0-9A-Za-z.+:~\\-]{0,127}\\z"))
  ' <<< "$manifest" >/dev/null || fail 'Debian manifest source repository, revision or version mismatch.'
  version="$(jq -er .debian_version <<< "$manifest")"
  packages="$(
    jq -ce --arg version "$version" '
      .packages | select(type == "array") |
      select(all(.[]; type == "object" and keys == ["architecture","file","sha256","size"] and
        (.sha256 | type == "string" and test("\\A[0-9a-f]{64}\\z")) and
        (.size | type == "number" and . > 0 and . <= 9007199254740991 and floor == .)
      )) |
      sort_by(.file) |
      select(map([.file, .architecture]) == ([
        ["display-control_" + $version + "_amd64.deb", "amd64"],
        ["display-control-client_" + $version + "_amd64.deb", "amd64"],
        ["display-control-server_" + $version + "_all.deb", "all"]
      ] | sort_by(.[0])))
    ' <<< "$manifest"
  )" || fail 'Debian manifest archive names, architectures or checksums are invalid.'
  archive_rows="$(jq -er '.[] | [.file, .sha256, .size, .architecture] | @tsv' <<< "$packages")"
  while IFS=$'\t' read -r file sha size arch; do
    check_file "$directory_path/$file" "$size" "$sha"
    package="${file%%_*}"
    [[ "$(dpkg-deb -f "$directory_path/$file" Package)" == "$package" &&
       "$(dpkg-deb -f "$directory_path/$file" Architecture)" == "$arch" &&
       "$(dpkg-deb -f "$directory_path/$file" Version)" == "$version" ]] ||
      fail "Unexpected package metadata: $file"
  done <<< "$archive_rows"
  jq -cn --arg version "$version" --arg manifest "$(checksum "$directory_path/build-manifest.json")" \
    --argjson packages "$packages" \
    '{version:$version,build_manifest_sha256:$manifest,packages:$packages}'
}

candidate_receipt() {
  local image debian
  image="$(image_info "$1" "$2")"
  debian="$(debian_info "$3")"
  jq -nS --arg repository "$repository" --arg commit "$source_commit" \
    --argjson ordinal "$ordinal" --argjson image "$image" --argjson debian "$debian" \
    '{schema_version:1,source_repository:$repository,source_commit:$commit,
      candidate_ordinal:$ordinal,image:$image,debian:$debian}'
}

source_layout="$(layout_path "$4")"
plain_path "$5"
directory "$5"
source_debs="$(realpath -e -- "$5")"
plain_path "$source_debs"
receipt="$6"
plain_path "$receipt"

if [[ "$action" != record ]]; then
  regular_file "$receipt"
fi

# This proves content identity. The caller must establish that SHA and ordinal
# were independently admitted and that the receipt came from the approved run.
case "$action" in
  record)
    receipt="$(unused_path "$receipt")"
    workspace="$(mktemp -d -- "$(dirname -- "$receipt")/.channel-receipt.XXXXXXXX")"
    ;;
  verify)
    workspace="$(mktemp -d)"
    ;;
  dry-run)
    destination="$(unused_path "$7")"
    # Check before passing either path to skopeo, including the staging parent.
    [[ "$destination" != *:* ]] || fail 'Invalid OCI destination path.'
    workspace="$(mktemp -d -- "$(dirname -- "$destination")/.channel-receipt.XXXXXXXX")"
    ;;
esac
trap 'rm -rf -- "$workspace"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
candidate_receipt "$source_layout" candidate "$source_debs" > "$workspace/receipt.json"

if [[ "$action" == record ]]; then
  # The sibling temporary file and hard link publish a complete receipt atomically
  # and refuse an output that appeared concurrently.
  ln -T -- "$workspace/receipt.json" "$receipt"
  exit
fi
cmp -s "$receipt" "$workspace/receipt.json" || fail 'Candidate bytes differ from the approved receipt.'

if [[ "$action" == dry-run ]]; then
  output="$workspace/destination"
  mkdir -p -- "$output/image" "$output/debian"
  skopeo copy --preserve-digests "oci:$source_layout:candidate" "oci:$output/image:stable"
  while IFS= read -r file; do
    cp -- "$source_debs/$file" "$output/debian/$file"
  done < <(jq -r '.debian.packages[].file' "$workspace/receipt.json")
  cp -- "$source_debs/build-manifest.json" "$output/debian/build-manifest.json"
  candidate_receipt "$output/image" stable "$output/debian" > "$output/receipt.json"
  cmp -s "$workspace/receipt.json" "$output/receipt.json" || fail 'Dry-run promotion changed the image or packages.'
  mv -T --no-clobber -- "$output" "$destination"
  [[ ! -e "$output" ]] || fail 'Destination appeared during dry-run promotion.'
fi
