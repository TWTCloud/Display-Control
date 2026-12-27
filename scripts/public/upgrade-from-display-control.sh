#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Upgrade real installations of the published 0.8.3 beta, named Display Control, to
# this checkout: Docker, Debian packages, then the Ansible role. The steps are those
# of docs/passage-twt-cast.md. Account, certificate, display and page must survive, with
# an account and its second factor in Docker, and with a shared password elsewhere.
set -Eeuo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]
[[ "$(uname -m)" == x86_64 && $# == 2 ]]
trap 'printf "Upgrade test failed at line %s (status %s)\n" "$LINENO" "$?" >&2' ERR

image="$1"
packages="$(realpath -e -- "$2")"
root="$(git rev-parse --show-toplevel)"
work="$(mktemp -d "${RUNNER_TEMP:?}/upgrade.XXXXXXXX")"
machine="twt-cast-upgrade-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}"
beta_sha=f5b649e470021d58e3e82a3fc35201d091ab75fd # tag v0.8.3-beta1
role_sha=45bd9b36244b4b78a01545610ff348c95e5a98f2 # last commit with the former role
former="$work/former"
export UPGRADE_PASSWORD=synthetic-upgrade-password
next_page=https://content.example.invalid/apres-mise-a-jour

former_compose() { docker compose -f "$former/compose/controller.yaml" "$@"; }
new_compose() { DISPLAY_IMAGE="$image" docker compose -f "$root/compose/controller.yaml" "$@"; }
cleanup() {
  local status=$?
  trap - ERR
  if ((status)); then
    former_compose logs --tail 40 || true
    new_compose logs --tail 40 || true
    docker exec "$machine" journalctl --no-pager -n 60 || true
    sudo journalctl --no-pager -n 40 -u display-control.service -u twt-cast.service || true
  fi
  new_compose down --volumes >/dev/null 2>&1 || true
  former_compose down --volumes >/dev/null 2>&1 || true
  docker rm -fv "$machine" >/dev/null 2>&1 || true
  docker image rm "$machine" >/dev/null 2>&1 || true
  sudo systemctl disable --now twt-cast.service >/dev/null 2>&1 || true
  rm -rf -- "$work"
}
trap cleanup EXIT

# ready PORT DIRECTORY COMMAND...: "COMMAND... FILE" prints a file of the data directory.
ready() {
  local port="$1" directory="$2"
  shift 2
  for _ in {1..60}; do
    if "$@" server.pem > "$directory/server.pem" 2>/dev/null &&
      curl --noproxy '*' -fsS --max-time 2 --cacert "$directory/server.pem" \
        --output /dev/null "https://127.0.0.1:$port/v1/health" 2>/dev/null; then
      return 0
    fi
    sleep 1
  done
  printf 'No healthy controller on port %s\n' "$port" >&2
  return 1
}
installation() { node "$work/tests/upgrade/installation.mjs" "$@"; }

mkdir -p "$former" "$work/tests/fixtures" "$work"/{docker,debian,ansible}
cp -R "$root/tests/blackbox" "$root/tests/upgrade" "$work/tests/"
cp -R "$root/tests/fixtures/reader" "$work/tests/fixtures/"
npm ci --prefix "$work/tests/blackbox" --ignore-scripts --no-audit --no-fund
git -C "$root" fetch --no-tags --no-recurse-submodules --depth=1 origin "$beta_sha" "$role_sha"
git -C "$root" archive "$beta_sha" compose | tar -xf - -C "$former"

echo '::group::Docker'
from_former() { former_compose exec -T display-control cat "/var/lib/display-control/$1"; }
from_new() { new_compose exec -T twt-cast cat "/var/lib/twt-cast/$1"; }
former_compose up -d --quiet-pull
ready 8780 "$work/docker" from_former
from_former setup.code > "$work/docker/setup.code"
installation prepare 8780 "$work/docker"
former_compose down
new_compose create
docker run --rm --volume display-control-controller_controller-data:/avant:ro \
  --volume twt-cast-controller_controller-data:/apres "$image" cp -a /avant/. /apres/
new_compose up -d
ready 8780 "$work/docker" from_new
installation verify 8780 "$work/docker" 'TWT Cast' "$next_page"
new_compose down
# The former volume was only read, but the screen has followed one more order since.
former_compose run -T --rm --no-deps display-control python3 -m display_control restore-invalidate
former_compose up -d
ready 8780 "$work/docker" from_former
installation verify 8780 "$work/docker" 'Display Control'
former_compose down
echo '::endgroup::'
echo 'Docker: 0.8.3 upgraded, account, second factor, certificate and display kept, way back checked.'

echo '::group::Debian'
mkdir "$work/debs"
releases="https://github.com/$GITHUB_REPOSITORY/releases/download/v0.8.3-beta1"
(
  cd "$work/debs"
  cat > SHA256SUMS <<'SUMS'
daccf8db6bd8314a362352687ac81fc1b16f4ea57d2799af93b7468eb76bbfc4  display-control_0.8.3.beta1-1_all.deb
cf6c2a8e85cb6584d2e5aa824e61cf51c55abd9552df18045ed81b42db7d9829  display-control-server_0.8.3.beta1-1_all.deb
SUMS
  curl -fsSL --retry 3 --remote-name-all "$releases/display-control"{,-server}_0.8.3.beta1-1_all.deb
  sha256sum --check SHA256SUMS
)
# A Debian machine with its own systemd. The base image forbids package scripts to
# act on services; a real machine does not.
docker build --platform linux/amd64 --tag "$machine" - <<'DOCKERFILE'
FROM debian:13-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
RUN apt-get update && apt-get install -y --no-install-recommends systemd systemd-sysv \
    && rm -f /usr/sbin/policy-rc.d
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
DOCKERFILE
docker run -d --name "$machine" --privileged --cgroupns private --tmpfs /run --tmpfs /run/lock \
  --publish 127.0.0.1:8790:8790 --volume "$work/debs:/former:ro" --volume "$packages:/new:ro" "$machine"
on_machine() { docker exec --env DEBIAN_FRONTEND=noninteractive "$machine" "$@"; }
from_state() { on_machine cat "/var/lib/display-control/$1"; }
for _ in {1..60}; do
  [[ "$(on_machine systemctl is-system-running 2>/dev/null)" =~ ^(running|degraded)$ ]] && break
  sleep 1
done
on_machine bash -euc '
  apt-get install -y --no-install-recommends /former/*.deb
  install -d -m 0755 /etc/display-control
  printf "%s\n" DISPLAY_SERVER_PORT=8790 DISPLAY_PUBLIC_HOST=127.0.0.1 \
    DISPLAY_ADMIN_PASSWORD=synthetic-upgrade-password > /etc/display-control/server.env
  systemctl enable --now display-control-server.service
'
ready 8790 "$work/debian" from_state
installation prepare 8790 "$work/debian"
on_machine bash -euc '
  systemctl stop display-control-server.service
  tar -C /var/lib/private -cpf /root/display-control-0.8.3.tar display-control
  apt-get install -y --no-install-recommends /new/twt-cast_*_amd64.deb /new/twt-cast-server_*_all.deb
  if dpkg --get-selections "display-control*" | grep -w install; then exit 1; fi
  systemctl is-enabled twt-cast-server.service
  if systemctl is-active twt-cast-server.service; then exit 1; fi
  systemctl start twt-cast-server.service
'
# The port comes from the former settings and the certificate from the former path.
ready 8790 "$work/debian" from_state
installation verify 8790 "$work/debian" 'TWT Cast'
on_machine bash -euc '
  test -d /var/lib/private/twt-cast
  test ! -e /var/lib/private/display-control
  systemctl restart twt-cast-server.service
'
ready 8790 "$work/debian" from_state
installation verify 8790 "$work/debian" 'TWT Cast' "$next_page"
on_machine bash -euc '
  systemctl stop twt-cast-server.service
  apt-get install -y --no-install-recommends /former/*.deb
  if dpkg --get-selections "twt-cast*" | grep -w install; then exit 1; fi
  mv /var/lib/private/twt-cast /var/lib/private/twt-cast-retire
  rm -f /var/lib/twt-cast /var/lib/display-control
  tar -C /var/lib/private -xpf /root/display-control-0.8.3.tar
  DISPLAY_DATA_DIR=/var/lib/private/display-control display-control restore-invalidate
  systemctl enable --now display-control-server.service
'
ready 8790 "$work/debian" from_state
installation verify 8790 "$work/debian" 'Display Control'
docker rm -fv "$machine" >/dev/null
echo '::endgroup::'
echo 'Debian: 0.8.3 packages replaced, service activation, settings, account and display kept, way back checked.'

echo '::group::Ansible'
python3 -m venv "$work/venv"
# This distribution carries the community.general collection of ansible/requirements.yml.
"$work/venv/bin/pip" install --quiet ansible==15.1.0
export PATH="$work/venv/bin:$PATH" ANSIBLE_HOME="$work/ansible-home"
git -C "$root" archive "$role_sha" ansible compose | tar -xf - -C "$work/ansible"
address="$(hostname -I | cut -d ' ' -f 1)"
# play CHECKOUT PREFIX: the controller role of that checkout, on this runner.
play() {
  local checkout="$1" prefix="$2" files="$work/ansible/$2"
  printf '[%s_controller]\ncontroller ansible_host=%s ansible_connection=local\n[%s_hosts:children]\n%s_controller\n[%s_hosts:vars]\nansible_python_interpreter=/usr/bin/python3\n' \
    "$prefix" "$address" "$prefix" "$prefix" "$prefix" > "$files.ini"
  jq -n --arg p "$prefix" --arg password "$UPGRADE_PASSWORD" '{
    ($p + "_role"): "server", ($p + "_public_host"): "127.0.0.1", ($p + "_admin_password"): $password
  }' > "$files.json"
  (cd "$checkout/ansible" && ansible-playbook -i "$files.ini" -e "@$files.json" playbook.yml)
}
from_disk() { sudo cat "$data/$1"; }
play "$work/ansible" display_control
data=/var/lib/display-control
ready 8780 "$work/ansible" from_disk
installation prepare 8780 "$work/ansible"
play "$root" twt_cast
data=/var/lib/twt-cast
ready 8780 "$work/ansible" from_disk
# The role installs the published image by default, which still shows the former name.
installation verify 8780 "$work/ansible" 'Display Control'
[[ ! -e /var/lib/display-control && ! -e /opt/display-control/.env ]]
[[ ! -e /etc/systemd/system/display-control.service ]]
systemctl is-enabled twt-cast.service
# With the image of this checkout, the settings written by the role open the console.
sudo sed -i "s|^DISPLAY_IMAGE=.*|DISPLAY_IMAGE=$image|" /opt/twt-cast/.env
sudo systemctl restart twt-cast.service
ready 8780 "$work/ansible" from_disk
installation verify 8780 "$work/ansible" 'TWT Cast'
echo '::endgroup::'
echo 'Ansible: former installation taken over, account and display kept, console opened by the new image.'
