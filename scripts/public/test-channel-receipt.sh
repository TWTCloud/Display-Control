#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
export LC_ALL=C

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
receipt_tool=(bash "$(dirname "${BASH_SOURCE[0]}")/channel-receipt.sh")
repository='https://github.com/TWTCloud/Display-Control'
commit='1234567890123456789012345678901234567890'
other_commit='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
ordinal=724
version="0.8.3~beta1+ci$ordinal-1"
layout="$work/candidate layout"
debs="$work/debs"
receipt="$work/candidate.json"

hash() {
  local sum
  sum="$(sha256sum < "$1")"
  printf '%s\n' "${sum%% *}"
}

size() {
  stat -c '%s' -- "$1"
}

reject() {
  local description="$1"
  shift
  if "$@" > "$work/rejected-output" 2>&1; then
    printf 'Accepted invalid fixture: %s\n' "$description" >&2
    exit 1
  fi
}

mkdir -p "$layout/blobs/sha256" "$work/rootfs" "$debs" "$work/staging"
printf 'Fictitious Display Control filesystem.\n' > "$work/rootfs/fixture.txt"
tar -C "$work/rootfs" -cf "$work/layer.tar" fixture.txt
gzip -n -c "$work/layer.tar" > "$work/layer.tar.gz"
layer_digest="$(hash "$work/layer.tar.gz")"
cp "$work/layer.tar.gz" "$layout/blobs/sha256/$layer_digest"
jq -n --arg diff_id "sha256:$(hash "$work/layer.tar")" --arg commit "$commit" --arg repository "$repository" '
  {architecture:"amd64",os:"linux",
   rootfs:{type:"layers",diff_ids:[$diff_id]},history:[{created_by:"fictitious qualification"}],
   config:{Labels:{"org.opencontainers.image.revision":$commit,"org.opencontainers.image.source":$repository}}}
' > "$work/config.json"
config_digest="$(hash "$work/config.json")"
cp "$work/config.json" "$layout/blobs/sha256/$config_digest"
manifest_type='application/vnd.oci.image.manifest.v1+json'
jq -n --arg manifest_type "$manifest_type" \
  --arg config "sha256:$config_digest" --argjson config_size "$(size "$work/config.json")" \
  --arg layer "sha256:$layer_digest" --argjson layer_size "$(size "$work/layer.tar.gz")" '
  {schemaVersion:2,mediaType:$manifest_type,
   config:{mediaType:"application/vnd.oci.image.config.v1+json",digest:$config,size:$config_size},
   layers:[{mediaType:"application/vnd.oci.image.layer.v1.tar+gzip",digest:$layer,size:$layer_size}]}
' > "$work/image-manifest.json"
image_digest="$(hash "$work/image-manifest.json")"
cp "$work/image-manifest.json" "$layout/blobs/sha256/$image_digest"
printf '%s\n' '{"imageLayoutVersion":"1.0.0"}' > "$layout/oci-layout"
jq -n --arg manifest_type "$manifest_type" \
  --arg digest "sha256:$image_digest" --argjson size "$(size "$work/image-manifest.json")" '
  {schemaVersion:2,manifests:[{mediaType:$manifest_type,digest:$digest,size:$size,
    annotations:{"org.opencontainers.image.ref.name":"candidate"}}]}
' > "$layout/index.json"

for package in display-control display-control-client display-control-server; do
  architecture=amd64
  if [[ "$package" == display-control-server ]]; then
    architecture=all
  fi
  stage="$work/staging/$package"
  mkdir -p "$stage/DEBIAN"
  cat > "$stage/DEBIAN/control" <<CONTROL
Package: $package
Version: $version
Architecture: $architecture
Maintainer: Display Control Test <display-control@example.invalid>
Description: Fictitious qualification package
CONTROL
  file="${package}_${version}_${architecture}.deb"
  dpkg-deb --root-owner-group -Znone --build "$stage" "$debs/$file" >/dev/null
  jq -cn --arg file "$file" --arg sha256 "$(hash "$debs/$file")" \
    --argjson size "$(size "$debs/$file")" --arg architecture "$architecture" \
    '{file:$file,sha256:$sha256,size:$size,architecture:$architecture}' >> "$work/packages.jsonl"
done

jq -n --arg source_repository "$repository" --arg source_commit "$commit" --arg debian_version "$version" \
  --slurpfile packages "$work/packages.jsonl" \
  '{source_repository:$source_repository,source_commit:$source_commit,
    debian_version:$debian_version,packages:$packages}' > "$debs/build-manifest.json"

input=("$commit" "$ordinal" "$layout" "$debs" "$receipt")
"${receipt_tool[@]}" record "${input[@]}"
"${receipt_tool[@]}" verify "${input[@]}"
jq -e --arg image "sha256:$image_digest" --arg config "sha256:$config_digest" \
  --arg sha "$commit" --argjson ordinal "$ordinal" '
  .candidate_ordinal == $ordinal and .source_commit == $sha and .image.platform == "linux/amd64" and
  .image.manifest_digest == $image and .image.config_digest == $config and (.debian.packages | length) == 3
' "$receipt" >/dev/null

stable="$work/stable"
"${receipt_tool[@]}" dry-run "${input[@]}" "$stable"
cmp "$receipt" "$stable/receipt.json"
cmp "$layout/blobs/sha256/$image_digest" "$stable/image/blobs/sha256/$image_digest"
jq -e '.manifests[0].annotations["org.opencontainers.image.ref.name"] == "stable"' "$stable/image/index.json" >/dev/null
for archive in "$debs/"*.deb; do
  cmp "$archive" "$stable/debian/${archive##*/}"
done
cmp "$debs/build-manifest.json" "$stable/debian/build-manifest.json"

reject 'existing receipt' "${receipt_tool[@]}" record "${input[@]}"
reject 'existing destination' "${receipt_tool[@]}" dry-run "${input[@]}" "$stable"
reject 'different expected SHA' "${receipt_tool[@]}" verify "$other_commit" "$ordinal" "$layout" "$debs" "$receipt"
reject 'different expected ordinal' "${receipt_tool[@]}" verify "$commit" "$((ordinal + 1))" "$layout" "$debs" "$receipt"
jq '.unexpected = "changed"' "$receipt" > "$work/edited.json"
reject 'edited receipt' "${receipt_tool[@]}" verify "$commit" "$ordinal" "$layout" "$debs" "$work/edited.json"

archive="$debs/display-control_${version}_amd64.deb"
cp "$archive" "$work/archive-original"
printf 'X' | dd of="$archive" bs=1 count=1 conv=notrunc 2>/dev/null
reject 'changed archive bytes' "${receipt_tool[@]}" dry-run "${input[@]}" "$work/bad-promotion"
[[ ! -e "$work/bad-promotion" ]]
rm -- "$archive"
ln -s "$work/archive-original" "$archive"
reject 'symlink archive' "${receipt_tool[@]}" verify "${input[@]}"
rm -- "$archive"
cp "$work/archive-original" "$archive"

cp "$debs/build-manifest.json" "$work/debs-original.json"
jq '.packages[0].file = "../archive-original"' "$work/debs-original.json" > "$debs/build-manifest.json"
reject 'archive path traversal' "${receipt_tool[@]}" record "$commit" "$ordinal" "$layout" "$debs" "$work/bad-receipt.json"
[[ ! -e "$work/bad-receipt.json" ]]
cp "$work/debs-original.json" "$debs/build-manifest.json"

printf 'X' | dd of="$layout/blobs/sha256/$layer_digest" bs=1 count=1 conv=notrunc 2>/dev/null
reject 'changed OCI layer bytes' "${receipt_tool[@]}" verify "${input[@]}"
cp "$work/layer.tar.gz" "$layout/blobs/sha256/$layer_digest"

"${receipt_tool[@]}" verify "${input[@]}"
printf 'Candidate receipt and digest-preserving local promotion verified.\n'
