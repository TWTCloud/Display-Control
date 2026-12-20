#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
umask 077

tool=(bash "$(dirname -- "${BASH_SOURCE[0]}")/channel-debian-bundle.sh")
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT

sha256() {
  local result
  result="$(sha256sum < "$1")"
  printf '%s\n' "${result%% *}"
}

reject() {
  if "$@" > "$work/rejected.log" 2>&1; then
    printf 'Accepted invalid bundle command\n' >&2
    exit 1
  fi
}

source_sha="$(printf 'a%.0s' {1..40})"
image_digest="sha256:$(printf 'b%.0s' {1..64})"
config_digest="sha256:$(printf 'c%.0s' {1..64})"
version='0.8.3~beta1+r23.gaaaaaaa-1'
debian="$work/debian"
receipt="$work/receipt.json"
mkdir -- "$debian"
for entry in 'display-control amd64' 'display-control-client amd64' 'display-control-server all'; do
  IFS=' ' read -r name arch <<< "$entry"
  file="${name}_${version}_${arch}.deb"
  printf 'Fictional package for %s / %s\n' "$name" "$arch" > "$debian/$file"
  jq -cn --arg file "$file" --arg architecture "$arch" \
    --arg sha256 "$(sha256 "$debian/$file")" --argjson size "$(stat -c '%s' -- "$debian/$file")" \
    '{file:$file,architecture:$architecture,sha256:$sha256,size:$size}'
done > "$work/packages.jsonl"
jq -n --arg version "$version" --arg sha "$source_sha" --slurpfile packages "$work/packages.jsonl" '
  {source_repository:"https://github.com/TWTCloud/Display-Control",source_commit:$sha,
   debian_version:$version,packages:$packages}
' > "$debian/build-manifest.json"
jq -nS --arg version "$version" --arg sha "$source_sha" \
  --arg image "$image_digest" --arg config "$config_digest" \
  --arg manifest "$(sha256 "$debian/build-manifest.json")" --slurpfile packages "$work/packages.jsonl" '
  {schema_version:1,source_repository:"https://github.com/TWTCloud/Display-Control",source_commit:$sha,
   candidate_ordinal:23,image:{platform:"linux/amd64",manifest_digest:$image,config_digest:$config},
   debian:{version:$version,build_manifest_sha256:$manifest,packages:($packages | sort_by(.file))}}
' > "$receipt"

layout="$work/layout"
bundle_digest="$("${tool[@]}" build "$debian" "$receipt" "$layout")"
again="$("${tool[@]}" build "$debian" "$receipt" "$work/repeated")"
[[ "$bundle_digest" =~ ^sha256:[0-9a-f]{64}$ && "$bundle_digest" == "$again" ]]
"${tool[@]}" extract "$layout" "$image_digest" "$work/restored"
cmp -- "$receipt" "$work/restored/receipt.json"
diff -r -- "$debian" "$work/restored/debian"
reject "${tool[@]}" extract "$layout" "$config_digest" "$work/wrong-image"
[[ ! -e "$work/wrong-image" ]]
reject "${tool[@]}" extract "$layout" "$image_digest" "$work/restored"

printf 'Unexpected archive\n' > "$debian/extra.deb"
reject "${tool[@]}" build "$debian" "$receipt" "$work/extra"
rm -- "$debian/extra.deb"
[[ ! -e "$work/extra" ]]

manifest="$layout/blobs/sha256/${bundle_digest#sha256:}"
package_digest="$(jq -er '.layers[2].digest' "$manifest")"
package_blob="$layout/blobs/sha256/${package_digest#sha256:}"
mv -- "$package_blob" "$work/real-package"
ln -s -- "$work/real-package" "$package_blob"
reject "${tool[@]}" extract "$layout" "$image_digest" "$work/symlink"
rm -- "$package_blob"
mv -- "$work/real-package" "$package_blob"
[[ ! -e "$work/symlink" ]]

cp -a -- "$layout" "$work/altered"
printf 'Tampered package\n' > "$work/altered/blobs/sha256/${package_digest#sha256:}"
reject "${tool[@]}" extract "$work/altered" "$image_digest" "$work/tampered"
[[ ! -e "$work/tampered" ]]

# Replace both the manifest and its descriptor with internally consistent OCI
# bytes. Layer names must still be identical to paths derived from the receipt.
jq '.layers[2].annotations["org.opencontainers.image.title"] = "debian/../escape.deb"' \
  "$manifest" > "$work/malicious-manifest"
changed_digest="$(sha256 "$work/malicious-manifest")"
changed_size="$(stat -c '%s' -- "$work/malicious-manifest")"
cp -- "$work/malicious-manifest" "$layout/blobs/sha256/$changed_digest"
jq --arg digest "sha256:$changed_digest" --argjson size "$changed_size" \
  '.manifests[0].digest = $digest | .manifests[0].size = $size' \
  "$layout/index.json" > "$work/new-index"
mv -- "$work/new-index" "$layout/index.json"
reject "${tool[@]}" extract "$layout" "$image_digest" "$work/traversal"
[[ ! -e "$work/traversal" && ! -e "$work/escape.deb" ]]
printf 'Qualified Debian bundle fixture passed.\n'
