#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
twt_cast_install() (
  set -euo pipefail
  umask 022

  local usage unsupported root_required legacy change_channel invalid_key unavailable setup launch
  case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in
    fr*)
      usage='Options acceptées : --client, --test.'
      unsupported='Cette installation nécessite Debian 13 sur amd64.'
      root_required='Exécutez ce script avec sudo bash.'
      legacy='Les paquets de la bêta 0.8.3 sont présents. Suivez le guide de migration :'
      change_channel='Pour changer de canal, modifiez Suites et Signed-By dans la source APT.'
      invalid_key='L’empreinte du certificat APT ne correspond pas au canal choisi.'
      unavailable='Impossible de charger le dépôt APT. Vérifiez que le canal demandé est publié.'
      setup='Démarrez le contrôleur, puis ouvrez cette adresse en remplaçant le nom de la machine si nécessaire :'
      launch='Dans votre session X11, lancez :'
      ;;
    *)
      usage='Supported options: --client, --test.'
      unsupported='This installer requires Debian 13 on amd64.'
      root_required='Run this script with sudo bash.'
      legacy='The beta 0.8.3 packages are present. Follow the migration guide:'
      change_channel='To switch channels, edit Suites and Signed-By in the APT source.'
      invalid_key='The APT certificate fingerprint does not match the selected channel.'
      unavailable='Could not load the APT repository. Check that the selected channel has been published.'
      setup='Start the controller, then open this address, replacing the hostname if needed:'
      launch='In your X11 session, run:'
      ;;
  esac

  local suite=stable package=twt-cast-server arg ID= VERSION_ID= old
  for arg in "$@"; do
    case "$arg" in
      --client) package=twt-cast-client ;;
      --test) suite=test ;;
      *) printf '%s\n' "$usage" >&2; exit 2 ;;
    esac
  done
  # shellcheck source=/dev/null
  if [[ -r /etc/os-release ]]; then . /etc/os-release; fi
  if [[ "$ID" != debian || "$VERSION_ID" != 13 || "$(dpkg --print-architecture)" != amd64 ]]; then
    printf '%s\n' "$unsupported" >&2
    exit 1
  fi
  if ((EUID != 0)); then printf '%s\n' "$root_required" >&2; exit 1; fi
  for old in display-control display-control-server display-control-client; do
    case "$(dpkg-query -W -f='${db:Status-Status}' "$old" 2>/dev/null || true)" in
      ''|not-installed|config-files) ;;
      *) printf '%s\n%s\n' "$legacy" 'https://github.com/TWTCloud/twt-cast/blob/main/docs/passage-twt-cast.md' >&2; exit 1 ;;
    esac
  done

  local url=https://packages.twtcast.com/apt source=/etc/apt/sources.list.d/twt-cast.sources
  local keyring="twt-cast-$suite-archive-keyring.gpg" expected work fingerprints
  case "$suite" in
    stable) expected=7CE5C691BEEC84D5A429AF6724CA1A078C759BEC ;;
    test) expected=8672B467826BCFD283334A61DA12E0DF2C579462 ;;
  esac
  work="$(mktemp -d)"
  trap 'rm -rf -- "$work"' EXIT
  cat > "$work/twt-cast.sources" <<SOURCE
Types: deb
URIs: $url
Suites: $suite
Components: main
Architectures: amd64
Signed-By: /usr/share/keyrings/$keyring
SOURCE
  if [[ -e "$source" ]] && ! cmp -s "$source" "$work/twt-cast.sources"; then
    printf '%s\n' "$change_channel" >&2
    exit 1
  fi

  local -a apt=(apt-get -o "Dir::Etc::sourcelist=$work/install.sources" -o Dir::Etc::sourceparts=-
    -o APT::Update::Error-Mode=any -o APT::Get::List-Cleanup=false
    -o Acquire::http::AllowRedirect=false -o Acquire::https::AllowRedirect=false)
  cat > "$work/install.sources" <<'DEBIAN'
Types: deb
URIs: https://deb.debian.org/debian
Suites: trixie trixie-updates
Components: main
Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg

Types: deb
URIs: https://deb.debian.org/debian-security
Suites: trixie-security
Components: main
Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg
DEBIAN
  if ! command -v gpg >/dev/null; then
    "${apt[@]}" update
    "${apt[@]}" install --assume-yes --no-remove --no-install-recommends gpg
  fi
  if ! curl -q --proto '=https' --fail --silent --show-error --max-time 60 \
    --output "$work/$keyring" "$url/$keyring"; then
    printf '%s\n' "$unavailable" >&2
    exit 1
  fi
  install -d -m 0700 "$work/gnupg"
  if ! fingerprints="$(gpg --no-options --homedir "$work/gnupg" --batch --with-colons --show-keys "$work/$keyring" |
    awk -F: '$1 == "pub" || $1 == "sub" { primary = ($1 == "pub") } $1 == "fpr" && primary { print $10 }')" ||
    [[ "$fingerprints" != "$expected" ]]; then
    printf '%s\n' "$invalid_key" >&2
    exit 1
  fi

  # APT verifies as _apt. Use the checked certificate until dpkg installs the keyring.
  chmod 0644 "$work/$keyring"
  chmod 0755 "$work"
  printf '\n' >> "$work/install.sources"
  sed "s|/usr/share/keyrings/|$work/|" "$work/twt-cast.sources" >> "$work/install.sources"
  if ! "${apt[@]}" update; then
    printf '%s\n' "$unavailable" >&2
    exit 1
  fi
  "${apt[@]}" install --assume-yes --no-remove --no-install-recommends "$package/$suite" "twt-cast-archive-keyring/$suite"
  install -m 0644 "$work/twt-cast.sources" "$source"
  if [[ "$package" == twt-cast-server ]]; then
    printf '\n%s\n  sudo systemctl enable --now twt-cast-server.service\n  https://%s:8780/setup\n' "$setup" "$(hostname)"
  else
    printf '\n%s\n  twt-cast-client\n' "$launch"
  fi
)
{ twt_cast_install "$@"; }
