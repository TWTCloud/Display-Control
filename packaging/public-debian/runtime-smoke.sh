#!/usr/bin/env bash
# Run only inside the disposable native Debian qualification image.
set -euo pipefail
[[ "$(uname -m)" == x86_64 ]]
role="${1:?server or client}"
version="${2:?application version}"
dpkg --verify display-control display-control-server
[[ "$(display-control --version)" == "$version" ]]
python3 - "$version" <<'PY'
import sys
sys.path.insert(0, '/usr/share/display-control')
import display_control
assert display_control.__file__.startswith('/usr/share/display-control/')
assert display_control.__version__ == sys.argv[1]
PY
if [[ "$role" == client ]]; then
  [[ "$EUID" == 0 ]]
  dpkg --verify display-control-client
  python3 - <<'PY'
from PyQt6.QtWebEngineCore import QWebEnginePage
from PyQt6.QtWebEngineWidgets import QWebEngineView
from PyQt6.QtWidgets import QApplication
PY
  if display-control-client > /tmp/client-refusal.txt 2>&1; then
    echo 'Client unexpectedly accepted root' >&2
    exit 1
  fi
  grep -F 'not root' /tmp/client-refusal.txt
  echo 'Client archive/dependencies/import/root-refusal checked; graphical runtime not claimed.'
  exit 0
fi
[[ "$role" == server ]]
[[ "$EUID" != 0 ]]
[[ ! -e /etc/systemd/system/multi-user.target.wants/display-control-server.service ]]
state="$(mktemp -d /tmp/display-control-state.XXXXXXXX)"
chmod 0700 "$state"
pid=''
cleanup() {
  if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
}
trap cleanup EXIT
start() {
  env DISPLAY_ROLE=server DISPLAY_DATA_DIR="$state" \
    DISPLAY_PUBLIC_HOST=127.0.0.1 DISPLAY_SIGNUP_ENABLED=false DISPLAY_MQTT_ENABLED=false \
    display-control > /tmp/display-control-synthetic.log 2>&1 &
  pid="$!"
  python3 - "$state" <<'PY'
import json, pathlib, ssl, sys, time, urllib.request
state = pathlib.Path(sys.argv[1])
for _ in range(100):
    try:
        context = ssl.create_default_context(cafile=str(state / 'server.pem'))
        with urllib.request.urlopen('https://127.0.0.1:8780/v1/health', context=context, timeout=1) as r:
            assert r.status == 200
            json.loads(r.read())
        break
    except (OSError, ValueError):
        time.sleep(0.1)
else:
    raise SystemExit('Packaged server did not become healthy with verified TLS')
try:
    urllib.request.urlopen('https://127.0.0.1:8780/v1/health', timeout=2)
except urllib.error.URLError:
    pass
else:
    raise SystemExit('Unexpected trust in the synthetic self-signed certificate')
assert (state / 'setup.code').is_file()
assert ((state / 'setup.code').stat().st_mode & 0o777) == 0o600
assert (state / 'controller.sqlite3').is_file()
assert (state.stat().st_mode & 0o777) == 0o700
PY
}
start
certificate_before="$(sha256sum "$state/server.pem")"
cleanup
pid=''
start
[[ "$(sha256sum "$state/server.pem")" == "$certificate_before" ]]
cleanup
pid=''
dpkg-query -W -f='${Package} ${Version} ${Architecture} ${Status}\n' display-control display-control-server
echo 'Packaged server non-root HTTPS health and restart preserve TLS identity and the state directory.'
