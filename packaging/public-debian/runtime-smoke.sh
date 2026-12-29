#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -Eeuo pipefail

role="${1:?server, client or client-launcher}"
version="${2:?application version}"
trap 'printf "Debian smoke %s failed at line %s (status %s)\n" "$role" "$LINENO" "$?" >&2' ERR
[[ "$(uname -m)" == x86_64 ]]
scratch="$(mktemp -d /tmp/twt-cast-qualification.XXXXXXXX)"
pid=''
stop_server() {
  if [[ -n "$pid" ]]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    pid=''
  fi
}
cleanup() {
  stop_server
  rm -rf -- "$scratch"
}
trap cleanup EXIT

version_stdout() {
  "$@" > "$scratch/version"
  printf '%s\n' "$version" > "$scratch/expected-version"
  if ! cmp -s "$scratch/version" "$scratch/expected-version"; then
    printf 'Packaged version output differs from %s\n' "$version" >&2
    return 1
  fi
}
native_elf() {
  local binary="$1" description
  description="$(file -Lb -- "$binary")"
  if [[ "$description" != "ELF 64-bit"*x86-64* ]]; then
    printf 'Unexpected executable %s: %s\n' "$binary" "$description" >&2
    return 1
  fi
  dependencies="$(ldd "$binary")"
  [[ "$dependencies" != *"not found"* ]]
}

verify_packages() {
  local report
  if report="$(dpkg --verify "$@")" && [[ -z "$report" ]]; then
    return 0
  fi
  printf '%s\n' "$report" >&2
  return 1
}

verify_packages twt-cast twt-cast-server
[[ "$(command -v twt-cast)" == /usr/bin/twt-cast ]]
native_elf /usr/lib/twt-cast/twt-cast
[[ "$dependencies" != *libgtk* && "$dependencies" != *libwebkit* ]]
version_stdout env DISPLAY_ROLE=server twt-cast --version
version_stdout env DISPLAY_ROLE=server display-control --version
[[ ! -e /usr/share/twt-cast/twt_cast ]]

if [[ "$role" == client ]]; then
  [[ "$EUID" == 0 ]]
  verify_packages twt-cast-client
  native_elf /usr/lib/twt-cast/twt-cast-kiosk
  [[ "$dependencies" == *libgtk-3.so* && "$dependencies" != *libwebkit* ]]
  [[ -x /usr/bin/chromium && -x /usr/bin/certutil ]]
  [[ -x /usr/lib/chromium/chrome-sandbox ]]
  version_stdout env DISPLAY_ROLE=client twt-cast --version
  for command in twt-cast-client display-control-client; do
    if "$command" > "$scratch/root-refusal" 2>&1; then
      printf '%s\n' 'Client unexpectedly accepted root' >&2
      exit 1
    fi
    grep -Fx 'Launch twt-cast-client as the graphical session user, not root' "$scratch/root-refusal"
  done
  echo 'Native client archive, linked dependencies, Chromium package and root refusal checked.'
  exit 0
fi

if [[ "$role" == client-launcher ]]; then
  [[ "$EUID" != 0 ]]
  umask 022
  trace_launcher() {
    local status=0
    timeout --kill-after=2s 10s env "$@" DISPLAY= WAYLAND_DISPLAY= GDK_BACKEND=x11 \
      DISPLAY_ROLE=server /bin/sh -x /usr/bin/twt-cast-client \
      > "$scratch/launcher-trace" 2>&1 || status="$?"
    [[ "$status" == 1 ]]
    grep -Fqx 'Impossible d’initialiser GTK pour le kiosque.' "$scratch/launcher-trace"
    grep -Fqx '+ umask 077' "$scratch/launcher-trace"
    grep -Fqx '+ export DISPLAY_ROLE=client' "$scratch/launcher-trace"
    grep -Fqx '+ exec /usr/bin/twt-cast' "$scratch/launcher-trace"
  }
  trace_launcher -u DISPLAY_DATA_DIR XDG_STATE_HOME="$scratch/xdg"
  grep -Fqx "+ DISPLAY_DATA_DIR=$scratch/xdg/twt-cast" "$scratch/launcher-trace"

  mkdir -p "$scratch/former/display-control"
  trace_launcher -u DISPLAY_DATA_DIR XDG_STATE_HOME="$scratch/former"
  grep -Fqx "+ DISPLAY_DATA_DIR=$scratch/former/display-control" "$scratch/launcher-trace"

  state_home="${HOME-}"
  if [[ "${HOME+x}" != x ]]; then
    state_home="$(getent passwd "$(id -u)" | cut -d : -f 6)"
  fi
  trace_launcher -u DISPLAY_DATA_DIR -u XDG_STATE_HOME
  grep -Fqx "+ DISPLAY_DATA_DIR=${state_home%/}/.local/state/twt-cast" "$scratch/launcher-trace"

  trace_launcher DISPLAY_DATA_DIR="$scratch/explicit" XDG_STATE_HOME="$scratch/xdg"
  ! grep -Fq '+ DISPLAY_DATA_DIR=' "$scratch/launcher-trace"
  echo 'Non-root launcher role, XDG defaults, state of the former name, explicit data directory and private umask checked.'
  exit 0
fi

[[ "$role" == server ]]
[[ "$EUID" != 0 ]]
[[ ! -e /etc/systemd/system/multi-user.target.wants/twt-cast-server.service ]]
grep -Fqx 'RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK' \
  /usr/lib/systemd/system/twt-cast-server.service
state="$scratch/state"
mkdir -m 0700 "$state"
endpoint=https://127.0.0.1:8780/v1/health

start_server() {
  env DISPLAY_ROLE=server DISPLAY_DATA_DIR="$state" DISPLAY_SERVER_PORT=8780 \
    DISPLAY_PUBLIC_HOST=127.0.0.1 DISPLAY_SIGNUP_ENABLED=false DISPLAY_MQTT_ENABLED=false \
    "$@" twt-cast > "$scratch/controller.log" 2>&1 &
  pid="$!"
  local healthy=false status=0
  for _ in {1..100}; do
    if ! kill -0 "$pid" 2>/dev/null; then
      printf '%s\n' 'Packaged server exited before becoming healthy' >&2
      return 1
    fi
    if [[ -s "$state/server.pem" ]] &&
      curl --noproxy '*' -fsS --max-time 1 --cacert "$state/server.pem" \
        --output "$scratch/health.json" "$endpoint" 2>/dev/null; then
      healthy=true
      break
    fi
    sleep 0.1
  done
  if [[ "$healthy" != true ]]; then
    printf '%s\n' 'Packaged server did not become healthy with verified TLS' >&2
    return 1
  fi
  jq -e '.ok == true and .api_version == 1' "$scratch/health.json" > /dev/null
  curl --noproxy '*' -fsS --max-time 2 "$endpoint" > /dev/null 2>&1 || status="$?"
  if [[ "$status" != 60 ]]; then
    printf 'Expected the default trust store to reject the synthetic certificate, curl returned %s\n' "$status" >&2
    return 1
  fi
  [[ -s "$state/setup.code" && "$(stat -c '%a' "$state/setup.code")" == 600 ]]
  [[ -f "$state/controller.sqlite3" && "$(stat -c '%a' "$state")" == 700 ]]
}

console_reply() {
  curl --noproxy '*' -sS --max-time 2 --cacert "$state/server.pem" --output /dev/null \
    --write-out '%{http_code} %{redirect_url}' https://127.0.0.1:8780/app/
}

start_server
certificate_before="$(sha256sum "$state/server.pem")"
# The console is embedded at build time: only the packaged binary proves that it is there.
[[ "$(console_reply)" == '302 https://127.0.0.1:8780/login' ]]
stop_server
start_server TWT_CAST_CONSOLE_APP=0
[[ "$(sha256sum "$state/server.pem")" == "$certificate_before" ]]
[[ "$(console_reply)" == '404 ' ]]
stop_server
dpkg-query -W -f='${Package} ${Version} ${Architecture} ${Status}\n' twt-cast twt-cast-server
echo 'Packaged server non-root HTTPS health and restart preserve TLS identity and the state directory.'
echo 'Packaged server serves the embedded console, unless TWT_CAST_CONSOLE_APP=0.'
