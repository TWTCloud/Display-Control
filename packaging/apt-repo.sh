#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
shopt -s nullglob
umask 022
signing_key=${APT_SIGNING_KEY:-}
signing_passphrase=${APT_SIGNING_PASSPHRASE:-}
unset APT_SIGNING_KEY APT_SIGNING_PASSPHRASE

fail() { printf 'APT: %s\n' "$*" >&2; exit 1; }

verify() {
  local suite=$1 status
  shift
  status="$(gpgv --status-fd 1 --keyring "$keys/$suite/archive-keyring.gpg" "$@")" ||
    fail "Invalid signature for $suite."
  [[ "$(awk '$2 == "VALIDSIG" { print $3, $12 }' <<< "$status")" == \
    "$(cat "$keys/$suite/signing.fingerprint") $(cat "$keys/$suite/primary.fingerprint")" ]] ||
    fail "Unexpected signing key for $suite."
}

index() (
  local suite=$1 primary signing secret directory release
  primary="$(cat "$keys/$suite/primary.fingerprint")"
  signing="$(cat "$keys/$suite/signing.fingerprint")"
  : "${signing_key:?Set the signing subkey for the selected suite}"
  gpg --batch --quiet --import <<< "$signing_key"
  unset signing_key
  secret="$(gpg --batch --with-colons --list-secret-keys |
    awk -F: '$1 == "sec" || $1 == "ssb" { type = $1; available = $15 }
      $1 == "fpr" && (type == "sec" || available != "#") { print type, available, $10 }')"
  [[ "$secret" == "$(printf 'sec # %s\nssb + %s' "$primary" "$signing")" ]] ||
    fail "Expected only the $suite signing subkey, with no primary secret key."

  cd "$repository"
  directory="dists/$suite/main/binary-amd64"
  mkdir -p "$directory"
  apt-ftparchive packages "pool/$suite" > "$directory/Packages"
  gzip --no-name --force --keep "$directory/Packages"
  rm -f "dists/$suite/"{Release,InRelease,Release.gpg}
  release="$work/Release"
  apt-ftparchive \
    -o 'APT::FTPArchive::Release::Origin=TWT Cloud' \
    -o APT::FTPArchive::Release::Label=twt-cast \
    -o "APT::FTPArchive::Release::Suite=$suite" \
    -o "APT::FTPArchive::Release::Codename=$suite" \
    -o APT::FTPArchive::Release::Architectures=amd64 \
    -o APT::FTPArchive::Release::Components=main \
    -o 'APT::FTPArchive::Release::Patterns::=*.json' \
    release "dists/$suite" > "$release"
  local receipt
  for receipt in "dists/$suite/receipts/"*.json; do
    release_sum "$release" "${receipt#dists/"$suite"/}" >/dev/null
  done
  install -m 0644 "$release" "dists/$suite/Release"
  local -a options=(--batch --yes --local-user "$signing!" --digest-algo SHA256
    --pinentry-mode loopback --passphrase-fd 3)
  gpg "${options[@]}" --clearsign --output "dists/$suite/InRelease" "$release" 3<<<"$signing_passphrase"
  gpg "${options[@]}" --armor --detach-sign --output "dists/$suite/Release.gpg" "$release" 3<<<"$signing_passphrase"
  verify "$suite" "dists/$suite/InRelease"
)

version_pattern='[0-9][0-9A-Za-z.+:~\-]{0,127}'
release_sum() {
  local sum
  sum="$(awk -v path="$2" '/^[A-Za-z0-9]+:/ { listed = ($0 == "SHA256:") }
    listed && $3 == path { print $1 }' "$1")"
  [[ "$sum" =~ ^[0-9a-f]{64}$ ]] || fail "Missing or ambiguous checksum for $2."
  printf '%s\n' "$sum"
}

check_sum() {
  [[ "$1" =~ ^[0-9a-f]{64}$ ]] && sha256sum --check --quiet <<< "$1  $2" ||
    fail "Checksum differs for $2."
}

download() {
  local url=$1 protocol='=https'
  shift
  if [[ "$url" == http://127.0.0.1:* ]]; then protocol='=http'; fi
  curl -q --silent --show-error --proto "$protocol" --max-time 300 "$@" "$url"
}

fetch() {
  local url=${1%/} target=$2 suite directory base code test_absent=false name sum file
  for suite in test stable; do
    directory="$repository/dists/$suite"
    base="$url/dists/$suite"
    code="$(download "$base/InRelease" --output "$work/InRelease" --write-out '%{http_code}')"
    if [[ "$code" == 404 && "$target" == test && "$suite" == test ]]; then
      test_absent=true
      continue
    fi
    if [[ "$code" == 404 && "$suite" == stable ]]; then continue; fi
    [[ "$code" == 200 && "$test_absent" == false ]] || fail "Unexpected response for $suite: HTTP $code."
    mkdir -p "$directory/"{main/binary-amd64,receipts}
    install -m 0644 "$work/InRelease" "$directory/InRelease"
    rm -f "$work/clear"
    verify "$suite" --output "$work/clear" "$directory/InRelease"
    for name in Release Release.gpg; do
      download "$base/$name" --fail --output "$directory/$name"
    done
    cmp -s "$work/clear" "$directory/Release" || fail "$suite: Release differs from InRelease."
    verify "$suite" "$directory/Release.gpg" "$directory/Release"
    grep -qx "Suite: $suite" "$directory/Release" || fail "Unexpected suite in $base."
    for name in main/binary-amd64/Packages{,.gz}; do
      sum="$(release_sum "$directory/Release" "$name")"
      download "$base/$name" --fail --output "$directory/$name"
      check_sum "$sum" "$directory/$name"
    done
    gzip -dc "$directory/main/binary-amd64/Packages.gz" | cmp - "$directory/main/binary-amd64/Packages"
    while read -r sum file; do
      [[ "$file" =~ ^pool/$suite/(amd64/twt-cast(-client)?_${version_pattern}_amd64|all/twt-cast-server_${version_pattern}_all|all/twt-cast-archive-keyring_[0-9]{8}_all)\.deb$ ]] ||
        fail "Unexpected package path in $suite: $file"
      mkdir -p "$repository/${file%/*}"
      download "$url/$file" --fail --output "$repository/$file"
      check_sum "$sum" "$repository/$file"
      if [[ "$file" =~ /twt-cast_(${version_pattern})_amd64\.deb$ ]]; then
        name="receipts/${BASH_REMATCH[1]}.json"
        sum="$(release_sum "$directory/Release" "$name")"
        download "$base/$name" --fail --output "$directory/$name"
        check_sum "$sum" "$directory/$name"
      fi
    done < <(awk '
      function emit() { if (file != "") print sum == "" ? "missing" : sum, file; file = sum = "" }
      $1 == "Filename:" { file = $2 } $1 == "SHA256:" { sum = $2 }
      /^$/ { emit() } END { emit() }
    ' "$directory/main/binary-amd64/Packages")
  done
}

copy_once() {
  if [[ -e "$2" ]]; then
    cmp -s "$1" "$2" || fail "${2##*/} is already published with different content."
  else
    install -m 0644 "$1" "$2"
  fi
}

keyring() {
  local suite epoch version=20261228 directory="$work/keyring"
  mkdir -p "$directory/DEBIAN"
  cat > "$directory/DEBIAN/control" <<CONTROL
Package: twt-cast-archive-keyring
Version: $version
Architecture: all
Section: misc
Priority: optional
Maintainer: TWT Cloud
Description: Public archive keyrings for TWT Cast
 Installs the Stable and Test APT certificates.
CONTROL
  for suite in stable test; do
    install -D -m 0644 "$keys/$suite/archive-keyring.gpg" \
      "$directory/usr/share/keyrings/twt-cast-$suite-archive-keyring.gpg"
  done
  epoch="$(date -u -d "${version:0:4}-${version:4:2}-${version:6:2}" +%s)"
  find "$directory" -exec touch -d "@$epoch" {} +
  SOURCE_DATE_EPOCH="$epoch" \
    dpkg-deb --root-owner-group --build "$directory" "$work/twt-cast-archive-keyring_${version}_all.deb" >&2
  printf '%s\n' "$work/twt-cast-archive-keyring_${version}_all.deb"
}

publish() {
  local suite=$1 candidate=$2 receipt version packages path file sum arch size archive keyring_deb
  local receipts="$repository/dists/$suite/receipts" pool="$repository/pool/$suite"
  receipt="$candidate/receipt.json"
  version="$(jq -er .debian.version "$receipt")"
  [[ "$version" =~ ^${version_pattern}$ ]] || fail 'Invalid Debian version.'
  packages="$(jq -er --arg version "$version" '
    .debian.packages | sort_by(.file) |
    select(map([.file, .architecture]) == [
      ["twt-cast-client_" + $version + "_amd64.deb", "amd64"],
      ["twt-cast-server_" + $version + "_all.deb", "all"],
      ["twt-cast_" + $version + "_amd64.deb", "amd64"]]) |
    .[] | [.file, .sha256, .architecture, .size] | @tsv
  ' "$receipt")" || fail 'Invalid package list in the candidate receipt.'
  if [[ "$suite" == stable ]]; then
    receipt="$repository/dists/test/receipts/$version.json"
    cmp -s "$candidate/receipt.json" "$receipt" || fail 'Test does not serve the exact promoted receipt.'
    keyring_deb="$(printf '%s\n' "$repository/pool/test/all/"twt-cast-archive-keyring_*.deb | sort -V | tail -n 1)"
    [[ -f "$keyring_deb" ]] || fail 'Test does not serve the archive keyring.'
  else
    keyring_deb="$(keyring)"
  fi
  mkdir -p "$receipts" "$pool/"{amd64,all}
  while IFS=$'\t' read -r file sum arch size; do
    archive="$candidate/debian/$file"
    if [[ "$suite" == stable ]]; then archive="$repository/pool/test/$arch/$file"; fi
    check_sum "$sum" "$archive"
    [[ "$(stat -c '%s' "$archive")" == "$size" &&
      "$(dpkg-deb -f "$archive" Package)" == "${file%%_*}" &&
      "$(dpkg-deb -f "$archive" Version)" == "$version" &&
      "$(dpkg-deb -f "$archive" Architecture)" == "$arch" ]] || fail "Package metadata differs: $file"
    for path in "$repository/pool/"{test,stable}/"$arch/$file"; do
      if [[ -e "$path" ]]; then cmp -s "$archive" "$path" || fail "$file is already published with different content."; fi
    done
    copy_once "$archive" "$pool/$arch/$file"
  done <<< "$packages"
  copy_once "$receipt" "$receipts/$version.json"
  copy_once "$keyring_deb" "$pool/all/${keyring_deb##*/}"

  # APT selects the highest version. On a Stable rollback, withdraw newer versions from Stable.
  local -a retained=()
  local other oldest oldest_version
  for path in "$receipts/"*.json; do
    other=${path##*/}; other=${other%.json}
    if [[ "$suite" == stable ]] && dpkg --compare-versions "$other" gt "$version"; then
      rm -- "$path" "$pool/amd64/"*"_${other}_amd64.deb" "$pool/all/"twt-cast-server_"${other}_all.deb"
    else
      retained+=("$path")
    fi
  done
  if ((${#retained[@]} > 5)); then
    oldest=$receipts/$version.json
    oldest_version=$version
    for path in "${retained[@]}"; do
      other=${path##*/}; other=${other%.json}
      if dpkg --compare-versions "$other" lt "$oldest_version"; then
        oldest=$path
        oldest_version=$other
      fi
    done
    [[ "$oldest_version" != "$version" ]] || fail 'The candidate is older than the five retained versions.'
    rm -- "$oldest" "$pool/amd64/"*"_${oldest_version}_amd64.deb" "$pool/all/"twt-cast-server_"${oldest_version}_all.deb"
  fi
  index "$suite"
}

[[ $# == 4 || ( $# == 5 && "$1" == fetch ) ]] ||
  fail 'Usage: apt-repo.sh fetch REPOSITORY KEYS URL {test|stable}; apt-repo.sh {add|promote} REPOSITORY KEYS CANDIDATE_DIR'
command=$1
mkdir -p "$2"
repository="$(cd -- "$2" && pwd)"
keys="$(cd -- "$3" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
export GNUPGHOME="$work/gnupg"
install -d -m 0700 "$GNUPGHOME"
case "$command:$#" in
  fetch:5) [[ "$5" == test || "$5" == stable ]]; fetch "$4" "$5" ;;
  add:4) publish test "$4" ;;
  promote:4) publish stable "$4" ;;
  *) fail 'Unknown operation.' ;;
esac
