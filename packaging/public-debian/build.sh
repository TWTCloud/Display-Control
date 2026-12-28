#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
umask 022

fail() { printf '%s\n' "$*" >&2; exit 1; }

if (( $# < 1 || $# > 2 )); then
  fail "Usage: bash packaging/public-debian/build.sh OUTPUT [COMPARISON_OUTPUT]"
fi
[[ "$(dpkg --print-architecture)" == amd64 && "$(uname -m)" == x86_64 ]] ||
  fail 'The native Debian package builder requires amd64.'
# shellcheck source=/dev/null
. /etc/os-release
[[ "${ID:-}" == debian && "${VERSION_ID:-}" == 13 ]] ||
  fail 'The native Debian package builder requires Debian 13.'

root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)"
commit="$(git -C "$root" rev-parse --verify HEAD)"
epoch="$(git -C "$root" show -s --format=%ct "$commit")"
application_tree="$(git -C "$root" rev-parse "$commit:rust")"
git -C "$root" show "$commit:packaging/public-debian/build.sh" |
  cmp -s - "$root/packaging/public-debian/build.sh" ||
  fail 'The Debian build recipe must match the source commit.'
outputs=()
for output in "$@"; do
  if [[ -e "$output" || -L "$output" ]]; then
    fail "Output directory already exists: $output"
  fi
  outputs+=("$(realpath -m -- "$output")")
done
if [[ "${outputs[0]}" == "${outputs[1]:-}" ]]; then
  fail 'The comparison output directory must be distinct.'
fi

export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH="$epoch"
snapshot="git$(date -u -d "@$epoch" +%Y%m%d).g${commit:0:7}"
if [[ -n "${TWT_CAST_BUILD_ORDINAL:-}" ]]; then
  [[ "$TWT_CAST_BUILD_ORDINAL" =~ ^[1-9][0-9]{0,14}$ ]] || fail 'Invalid build ordinal.'
  snapshot="r${TWT_CAST_BUILD_ORDINAL}.g${commit:0:7}"
fi
app_version="0.9.0-beta1.$snapshot"
debian_version="0.9.0~beta1+$snapshot-1"
export APP_VERSION="$app_version" APP_BUILD_ID="$commit"

work="$(mktemp -d "${TMPDIR:-/tmp}/twt-cast-deb.XXXXXXXX")"
trap 'rm -rf -- "$work"' EXIT
source="$work/source"
mkdir "$source" "$work/binaries"
git -C "$root" archive "$commit" | tar -xf - -C "$source"
packaging="$source/packaging/public-debian"
target=x86_64-unknown-linux-gnu
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
export CARGO_TARGET_DIR="$work/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_STRIP=symbols
export RUSTFLAGS="--remap-path-prefix=$source=/usr/src/twt-cast --remap-path-prefix=$work=/usr/src/twt-cast-build --remap-path-prefix=$cargo_home=/usr/src/cargo"
export CFLAGS="-ffile-prefix-map=$work=/usr/src/twt-cast-build"
export CXXFLAGS="$CFLAGS"

(
  cd "$source/console"
  export npm_config_cache="$work/npm"
  npm ci --no-audit --no-fund
  npm run build
)
export TWT_CAST_REQUIRE_CONSOLE=1

compile() {
  (
    cd "$source/rust"
    cargo build --release --locked --target "$target" --bin twt-cast "$@"
  )
}
compile --no-default-features
install -m 0755 "$CARGO_TARGET_DIR/$target/release/twt-cast" "$work/binaries/twt-cast"
compile
install -m 0755 "$CARGO_TARGET_DIR/$target/release/twt-cast" "$work/binaries/twt-cast-kiosk"
python3 -B "$source/scripts/public/rust_notices.py" "$source/rust/Cargo.toml" "$work/notices"

hash_list() {
  LC_ALL=C sort -z | xargs -0r sha256sum |
    jq -Rn '[inputs | capture("^(?<value>[0-9a-f]{64})  (?<key>.*)$")] | from_entries'
}
(
  cd "$source"
  find rust twt_cast console \( -path console/node_modules -o -path console/dist \) -prune \
    -o -type f ! -name '*.py' -print0 | hash_list
) > "$work/source-files.json"
(
  cd "$source"
  find packaging/public-debian -type f -print0 | hash_list
) > "$work/recipe-files.json"
(
  cd "$work/binaries"
  printf '%s\0' twt-cast twt-cast-kiosk | hash_list
) > "$work/binaries.json"
builder="$(dpkg-deb --version)"
builder="${builder%%$'\n'*}"
compiler="$(rustc --version)"
changelog_date="$(date -u -d "@$epoch" --rfc-email)"

assemble() {
  local output="$1" assembly="$2" package stage architecture archive installed_size doc checksum
  mkdir "$assembly" "$assembly/artifacts"
  for package in twt-cast twt-cast-server twt-cast-client; do
    stage="$assembly/$package"
    mkdir "$stage"
    cp -a "$packaging/files/$package/." "$stage/"
    if [[ -n "$(find "$stage" -type l -print -quit)" ]]; then
      fail 'Symlinks are not part of the Debian package recipe.'
    fi
    find "$stage" -type d -exec chmod 0755 {} +
    find "$stage" -type f -exec chmod 0644 {} +

    case "$package" in
      twt-cast)
        architecture=amd64
        install -D -m 0755 "$work/binaries/twt-cast" \
          "$stage/usr/lib/twt-cast/twt-cast"
        chmod 0755 "$stage/usr/bin/"{twt-cast,display-control}
        for doc in LICENSE LICENSE_ADDITIONAL_TERMS THIRD_PARTY_NOTICES.md THIRD_PARTY_PACKAGES.tsv; do
          install -D -m 0644 "$source/$doc" "$stage/usr/share/doc/twt-cast/$doc"
        done
        install -m 0644 "$work/notices/"* "$stage/usr/share/doc/twt-cast/"
        install -m 0644 "$packaging/README.md" "$stage/usr/share/doc/twt-cast/debian-installation.md"
        ;;
      twt-cast-client)
        architecture=amd64
        install -D -m 0755 "$work/binaries/twt-cast-kiosk" \
          "$stage/usr/lib/twt-cast/twt-cast-kiosk"
        chmod 0755 "$stage/usr/bin/"{twt-cast-client,display-control-client}
        ;;
      twt-cast-server)
        architecture=all
        chmod 0755 "$stage/DEBIAN/"{postinst,prerm,postrm}
        ;;
    esac

    mkdir -p "$stage/usr/share/doc/$package"
    cat > "$stage/usr/share/doc/$package/copyright" <<'COPYRIGHT'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: TWT Cast
Source: https://github.com/TWTCloud/twt-cast

Files: *
Copyright: 2026 TWT Cloud
License: AGPL-3
 The complete license is provided in /usr/share/doc/twt-cast/LICENSE and
 its additional term in LICENSE_ADDITIONAL_TERMS, in the same directory.
 See THIRD_PARTY_NOTICES.md, THIRD_PARTY_RUST.txt and THIRD_PARTY_RUST_STD.html
 in the same directory for third-party notices.
COPYRIGHT
    {
      printf 'twt-cast (%s) unstable; urgency=medium\n\n' "$debian_version"
      printf '  * Development build of commit %s.\n' "$commit"
      printf '  * No automatic service activation, signing or repository publication.\n\n'
      printf ' -- TWT Cloud <98914022+williamboglietti@users.noreply.github.com>  %s\n' "$changelog_date"
    } | gzip -n -9 > "$stage/usr/share/doc/$package/changelog.Debian.gz"
    if [[ -f "$packaging/man/$package.1" ]]; then
      mkdir -p "$stage/usr/share/man/man1"
      gzip -n -9 -c "$packaging/man/$package.1" > "$stage/usr/share/man/man1/$package.1.gz"
    fi

    installed_size="$(
      cd "$stage"
      find . -path ./DEBIAN -prune -o -type f -printf '%s\n' |
        awk '{ sum += int(($1 + 1023) / 1024) } END { print sum + 0 }'
    )"
    {
      sed -e "s/@VERSION@/$debian_version/g" "$packaging/files/$package/DEBIAN/control"
      printf 'Installed-Size: %s\n' "$installed_size"
    } > "$stage/DEBIAN/control"
    (
      cd "$stage"
      find . -path ./DEBIAN -prune -o -type f -printf '%P\0' |
        sort -z |
        xargs -0r md5sum
    ) > "$stage/DEBIAN/md5sums"
    # Normalize generated file modes as well as payload and control timestamps.
    find "$stage" -type f ! -perm /0111 -exec chmod 0644 {} +
    find "$stage" -exec touch -d "@$epoch" -- {} +
    archive="$assembly/artifacts/${package}_${debian_version}_${architecture}.deb"
    dpkg-deb --root-owner-group --uniform-compression --threads-max=1 \
      -Zxz -z6 --build "$stage" "$archive"

    checksum="$(sha256sum -- "$archive")"
    checksum="${checksum%% *}"
    printf '%s  %s\n' "$checksum" "${archive##*/}" >> "$assembly/artifacts/SHA256SUMS"
    jq -cn --arg file "${archive##*/}" --arg sha256 "$checksum" \
      --arg architecture "$architecture" --argjson size "$(stat -c '%s' "$archive")" \
      '{file: $file, sha256: $sha256, size: $size, architecture: $architecture}' \
      >> "$assembly/packages.jsonl"
  done

  jq -n --arg source_repository 'https://github.com/TWTCloud/twt-cast' \
    --arg source_commit "$commit" --arg application_tree "$application_tree" \
    --arg application_version "$app_version" --arg debian_version "$debian_version" \
    --argjson source_date_epoch "$epoch" --arg builder "$builder" --arg compiler "$compiler" \
    --slurpfile packages "$assembly/packages.jsonl" --slurpfile source_files "$work/source-files.json" \
    --slurpfile recipe_files "$work/recipe-files.json" --slurpfile binaries "$work/binaries.json" \
    '{source_repository: $source_repository, source_commit: $source_commit,
      application_tree: $application_tree, application_version: $application_version,
      debian_version: $debian_version, source_date_epoch: $source_date_epoch,
      packages: $packages, source_files: $source_files[0], builder: $builder, compiler: $compiler,
      recipe_files: $recipe_files[0], binaries: $binaries[0]}' > "$assembly/artifacts/build-manifest.json"

  mkdir -p -- "$(dirname "$output")"
  mv -T --no-clobber -- "$assembly/artifacts" "$output"
  [[ ! -e "$assembly/artifacts" ]] || fail "Output directory already exists: $output"
}

for index in "${!outputs[@]}"; do
  assemble "${outputs[index]}" "$work/assembly-$index"
done
