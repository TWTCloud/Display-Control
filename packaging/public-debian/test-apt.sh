#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
export LC_ALL=C DEBIAN_FRONTEND=noninteractive
[[ $# == 1 && "$EUID" == 0 && "$(uname -m)" == x86_64 && "$(dpkg --print-architecture)" == amd64 ]]
# shellcheck source=/dev/null
. /etc/os-release
[[ "$ID" == debian && "$VERSION_ID" == 13 ]]
root="$(cd -- "$(dirname -- "$0")/../.." && pwd)"
debs="$(cd -- "$1" && pwd)"
repo="$root/packaging/apt-repo.sh"
work="$(mktemp -d)"
server_pid=''
trap 'if [[ -n "$server_pid" ]]; then kill "$server_pid"; fi; rm -rf -- "$work"' EXIT
keys="$work/keys"
site="$work/site"
source_file=/etc/apt/sources.list.d/twt-cast.sources
url=http://127.0.0.1:8799
roles=(twt-cast twt-cast-server twt-cast-client)

fail() { printf 'APT qualification: %s\n' "$*" >&2; exit 1; }
installed() { [[ "$(dpkg-query -W -f='${db:Status-Status}' "$1" 2>/dev/null)" == installed ]]; }
reject() {
  local message=$1
  shift
  if "$@" > "$work/rejection" 2>&1 || ! grep -Eiq "$message" "$work/rejection"; then
    cat "$work/rejection" >&2
    fail "Expected rejection matching $message."
  fi
}
publish() {
  local suite=$1
  shift
  APT_SIGNING_KEY="$(gpg --homedir "$work/$suite" --batch --armor --export-secret-subkeys)" bash "$repo" "$@"
}
receipt() {
  local directory=$1 deb_version=$2 ordinal=$3 archive
  for archive in "$directory/debian/"*.deb; do
    jq -cn --arg file "${archive##*/}" --arg sha "$(sha256sum < "$archive" | cut -d' ' -f1)" \
      --arg arch "$(dpkg-deb -f "$archive" Architecture)" --argjson size "$(stat -c %s "$archive")" \
      '{file:$file,architecture:$arch,sha256:$sha,size:$size}'
  done | jq -s --arg version "$deb_version" --argjson ordinal "$ordinal" \
    '{candidate_ordinal:$ordinal,debian:{version:$version,packages:.}}' > "$directory/receipt.json"
}

apt-get update -q
apt-get install -y --no-install-recommends apt-utils ca-certificates curl gpg gpg-agent gpgv jq python3
apt-get purge -y "${roles[@]}"
version="$(jq -er .debian_version "$debs/build-manifest.json")"
next="${version}+apt1"
mkdir -p "$site" "$work/original/debian" "$work/next/debian"
cp -- "$debs/"*.deb "$work/original/debian/"
receipt "$work/original" "$version" 1

for suite in stable test; do
  install -d -m 0700 "$work/$suite"
  mkdir -p "$keys/$suite"
  gpg --homedir "$work/$suite" --batch --quiet --pinentry-mode loopback --passphrase '' \
    --quick-generate-key "TWT Cast APT fixture ($suite)" ed25519 cert 1d
  primary="$(gpg --homedir "$work/$suite" --with-colons --list-keys | awk -F: '$1 == "fpr" { print $10 }')"
  gpg --homedir "$work/$suite" --batch --quiet --pinentry-mode loopback --passphrase '' \
    --quick-add-key "$primary" ed25519 sign 1d
  printf '%s\n' "$primary" > "$keys/$suite/primary.fingerprint"
  gpg --homedir "$work/$suite" --with-colons --list-keys | awk -F: '$1 == "fpr" && ++n == 2 { print $10 }' \
    > "$keys/$suite/signing.fingerprint"
  gpg --homedir "$work/$suite" --export "$primary" > "$keys/$suite/archive-keyring.gpg"
  install -m 0644 "$keys/$suite/archive-keyring.gpg" "$site/twt-cast-$suite-archive-keyring.gpg"
done

python3 -m http.server 8799 --bind 127.0.0.1 --directory "$site" > "$work/http.log" 2>&1 &
server_pid=$!
for ((i = 0; i < 50; i++)); do
  if curl -qs --fail "$url/twt-cast-test-archive-keyring.gpg" >/dev/null; then break; fi
  sleep 0.1
done
bash "$repo" fetch "$work/empty" "$keys" "$url" test
reject 'Unexpected response for test: HTTP 404' bash "$repo" fetch "$work/no-test" "$keys" "$url" stable
reject 'Expected only the test signing subkey' publish stable add "$work/wrong-key" "$keys" "$work/original"
publish test add "$site" "$keys" "$work/original"
[[ ! -e "$site/dists/stable" ]]
cmp "$work/original/receipt.json" "$site/dists/test/receipts/$version.json"
bash "$repo" fetch "$work/copy" "$keys" "$url" stable
publish stable promote "$work/copy" "$keys" "$work/original"
cp -r "$work/copy/dists/stable" "$site/dists/stable"
cp -r "$work/copy/pool/stable" "$site/pool/stable"
cp -r "$site/dists/stable" "$work/stable-index"

# Only the fixture copy uses loopback and the two temporary public certificates.
sed -e "s|https://packages.twtcast.com/apt|$url|" -e "s|'=https'|'=http'|" \
  -e "s/$(cat "$root/packaging/keys/stable/primary.fingerprint")/$(cat "$keys/stable/primary.fingerprint")/" \
  -e "s/$(cat "$root/packaging/keys/test/primary.fingerprint")/$(cat "$keys/test/primary.fingerprint")/" \
  "$root/packaging/install.sh" > "$work/install.sh"
for size in "$(($(wc -c < "$work/install.sh") / 2))" "$(($(wc -c < "$work/install.sh") - 2))"; do
  head -c "$size" "$work/install.sh" > "$work/truncated.sh"
  reject 'syntax error|unexpected EOF' bash "$work/truncated.sh" --test
done
cp "$keys/stable/archive-keyring.gpg" "$site/twt-cast-test-archive-keyring.gpg"
reject 'fingerprint does not match' bash "$work/install.sh" --test
[[ ! -e "$source_file" && ! -e /usr/share/keyrings/twt-cast-test-archive-keyring.gpg ]]
cp "$keys/test/archive-keyring.gpg" "$site/twt-cast-test-archive-keyring.gpg"
cp "$site/dists/test/InRelease" "$work/Test.InRelease"
cp "$site/dists/stable/InRelease" "$site/dists/test/InRelease"
reject 'Invalid signature for test' bash "$repo" fetch "$work/wrong-index" "$keys" "$url" test
reject 'signature|Missing key|NO_PUBKEY' bash "$work/install.sh" --test
[[ ! -e "$source_file" && ! -e /usr/share/keyrings/twt-cast-test-archive-keyring.gpg ]]
cp "$work/Test.InRelease" "$site/dists/test/InRelease"
cp "$site/dists/test/main/binary-amd64/Packages.gz" "$work/Packages.gz"
printf 'altered index\n' | gzip > "$site/dists/test/main/binary-amd64/Packages.gz"
reject 'Checksum differs' bash "$repo" fetch "$work/altered-index" "$keys" "$url" test
cp "$work/Packages.gz" "$site/dists/test/main/binary-amd64/Packages.gz"

mkdir -p "$work/legacy/DEBIAN"
printf 'Package: display-control\nVersion: 1\nArchitecture: all\nMaintainer: Fixture\nDescription: Migration fixture\n' \
  > "$work/legacy/DEBIAN/control"
dpkg-deb --root-owner-group --build "$work/legacy" "$work/legacy.deb"
dpkg -i "$work/legacy.deb"
reject 'docs/passage-twt-cast.md' bash "$work/install.sh"
dpkg --purge display-control

bash "$work/install.sh" > "$work/setup"
grep -Fxq '  sudo systemctl enable --now twt-cast-server.service' "$work/setup"
grep -Eq '^  https://[^/]+:8780/setup$' "$work/setup"
bash "$work/install.sh"
installed twt-cast-server
! installed twt-cast-client || fail 'The server installed the client.'
[[ "$(systemctl --root=/ is-enabled twt-cast-server.service || true)" == disabled ]]
reject 'To switch channels' bash "$work/install.sh" --test
for suite in stable test; do
  cmp "$keys/$suite/archive-keyring.gpg" "/usr/share/keyrings/twt-cast-$suite-archive-keyring.gpg"
done
apt-get purge -y twt-cast-server twt-cast twt-cast-archive-keyring
rm -- "$source_file"
bash "$work/install.sh" --client --test
bash "$work/install.sh" --test --client
installed twt-cast-client
! installed twt-cast-server || fail 'The client installed the server.'
[[ "$(dpkg-query -W -f='${Version}' twt-cast-client)" == "$version" ]]

for archive in "$work/original/debian/"*.deb; do
  name=${archive##*/}
  dpkg-deb --raw-extract "$archive" "$work/repack"
  mkdir -p "$work/repack/usr/share/twt-cast-qualification"
  printf 'fixture change\n' > "$work/repack/usr/share/twt-cast-qualification/${name%%_*}"
  dpkg-deb --root-owner-group -Znone --build "$work/repack" "$work/next/debian/$name"
  sed -i -e "s/^Version: .*/Version: $next/" -e "s/= $version)/= $next)/g" "$work/repack/DEBIAN/control"
  dpkg-deb --root-owner-group -Znone --build "$work/repack" "$work/next/debian/${name/"$version"/"$next"}"
  rm -rf -- "$work/repack"
done
mkdir -p "$work/collision/debian"
mv -- "$work/next/debian/"*"_${version}_"*.deb "$work/collision/debian/"
receipt "$work/collision" "$version" 2
reject 'already published with different content' publish test add "$site" "$keys" "$work/collision"
receipt "$work/next" "$next" 2
publish test add "$site" "$keys" "$work/next"
diff -r "$work/stable-index" "$site/dists/stable"
local_apt=(apt-get -o "Dir::Etc::sourcelist=$source_file" -o Dir::Etc::sourceparts=- -o APT::Update::Error-Mode=any)
"${local_apt[@]}" update
apt-cache policy twt-cast-client | grep -F "Candidate: $next"
"${local_apt[@]}" upgrade -y
[[ "$(dpkg-query -W -f='${Version}' twt-cast-client)" == "$next" ]]
apt-get purge -y "${roles[@]}" twt-cast-archive-keyring
! installed twt-cast-client || fail 'The client was not removed.'
[[ ! -e /usr/share/keyrings/twt-cast-test-archive-keyring.gpg ]]
echo 'APT qualification passed.'
