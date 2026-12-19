# SPDX-License-Identifier: AGPL-3.0-only
"""One headful engine per container with an X11-visible readiness marker."""

import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from PIL import Image
from Xlib import X, Xatom, display, error

from display_control.agent import AgentState, NullAdapter


HERE = Path(__file__).parent
RESULTS = Path("/results")
DISPLAY = ":77"
SOFTWARE_FLAGS = ["--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage"]
CANDIDATE_PACKAGES = {
    "chromium": ("chromium",),
    "webkitgtk": ("libwebkit2gtk-4.1-0", "gir1.2-webkit2-4.1", "python3-gi"),
}


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def wait_for(process, probe, description, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"{description}: état du processus {process.returncode}")
        result = probe()
        if result:
            return result
        time.sleep(0.025)
    raise TimeoutError(description)


def connect_x11():
    try:
        return display.Display(DISPLAY)
    except error.DisplayConnectionError:
        return None


def process_ticks():
    active = {}
    for path in Path("/proc").glob("[0-9]*/stat"):
        try:
            # The command name can contain spaces and parentheses.
            fields = path.read_text().rpartition(") ")[2].split()
        except (FileNotFoundError, ProcessLookupError):
            continue
        if fields[0] != "Z":
            pid = int(path.parent.name)
            active[pid, int(fields[19])] = int(fields[11]) + int(fields[12])
    return active


def proportional_memory(processes):
    total = 0
    for pid, _ in processes:
        try:
            rollup = Path(f"/proc/{pid}/smaps_rollup").read_text()
        except (FileNotFoundError, ProcessLookupError):
            continue
        pss = next(line for line in rollup.splitlines() if line.startswith("Pss:"))
        total += int(pss.split()[1])
    return total


def sample(engine, infrastructure):
    ticks_per_second = os.sysconf("SC_CLK_TCK")
    samples = []
    started = time.monotonic()
    previous = process_ticks()
    for _ in range(5):
        time.sleep(3)
        if engine.poll() is not None:
            raise RuntimeError(f"Le moteur a quitté pendant les mesures ({engine.returncode})")
        now = time.monotonic()
        current = process_ticks()
        measured = current.keys() - infrastructure
        cpu_ticks = sum(current[identity] - previous.get(identity, 0) for identity in measured)
        samples.append({
            "seconds": round(now - started, 3),
            "cpu_percent_of_one_core": round(100 * cpu_ticks / (now - started) / ticks_per_second, 3),
            "pss_kib": proportional_memory(measured),
            "processes": len(measured),
        })
        previous, started = current, now
    return samples


def prepare_page(work, expiry):
    os.environ["DISPLAY_TIMEZONE"] = "UTC"
    name, code, url = "Écran de test", "314159", "https://agent.example.invalid:8781"
    agent = AgentState(work / "state", NullAdapter([name]))
    agent.controller_url = "https://controller.example.invalid:8780"
    page = agent.pairing_html(name, url, (code, expiry))
    instrumented = page.replace("</body>", f"<script>{(HERE / 'ready.js').read_text()}</script></body>")
    fixture = work / "pairing.html"
    fixture.write_text(instrumented, encoding="utf-8")
    return fixture, agent.pairing_url(name, code, url)


def capture(root, width, height):
    result = root.get_image(0, 0, width, height, X.ZPixmap, 0xFFFFFF)
    Image.frombytes("RGB", (width, height), result.data, "raw", "BGRX").save(RESULTS / "screen.png")


def diff_masks(x11, root):
    windows = root.get_full_property(x11.intern_atom("_NET_CLIENT_LIST"), Xatom.WINDOW)
    name = x11.intern_atom("_NET_WM_NAME")
    utf8 = x11.intern_atom("UTF8_STRING")
    for ident in windows.value:
        window = x11.create_resource_object("window", ident)
        title = window.get_full_property(name, utf8)
        if title is None:
            continue
        match = re.search(rb"Display Control Pilot \[([-0-9,;]+)\]", title.value)
        if match:
            return [list(map(int, box.split(b","))) for box in match[1].split(b";")]
    raise RuntimeError("Les limites de l’horloge et du compte à rebours sont introuvables")


def measure(engine, resolution, fixture, expected_qr):
    width, height = map(int, resolution.split("x"))
    home = fixture.parent / "home"
    runtime = home / "runtime"
    runtime.mkdir(mode=0o700, parents=True)
    env = {
        "PATH": "/usr/bin:/bin", "PYTHONPATH": "/app", "PYTHONDONTWRITEBYTECODE": "1",
        "LANG": "C.UTF-8", "TZ": "UTC", "HOME": str(home), "DISPLAY": DISPLAY,
        "XDG_RUNTIME_DIR": str(runtime), "QT_QPA_PLATFORM": "xcb", "QT_SCALE_FACTOR": "1",
        "DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
        "QTWEBENGINE_CHROMIUM_FLAGS": " ".join(SOFTWARE_FLAGS),
    }
    command = ["python3", str(HERE / "qt_view.py"), str(fixture)]
    if engine == "chromium":
        command = [
            "chromium", *SOFTWARE_FLAGS, "--ozone-platform=x11", "--kiosk",
            "--no-first-run", "--no-default-browser-check", "--disable-background-networking",
            "--force-device-scale-factor=1", f"--window-size={width},{height}",
            f"--user-data-dir={home / 'browser'}", fixture.as_uri(),
        ]
    elif engine == "webkitgtk":
        command = ["python3", str(HERE / "webkit_view.py"), str(fixture)]
        env.update(GDK_BACKEND="x11", GDK_SCALE="1", GDK_DPI_SCALE="1", LIBGL_ALWAYS_SOFTWARE="1")

    with ExitStack() as stack:
        def launch(argv, log):
            logfile = stack.enter_context((RESULTS / log).open("wb"))
            child = subprocess.Popen(argv, env=env, stdout=logfile, stderr=subprocess.STDOUT)
            stack.callback(stop, child)
            return child

        xvfb = launch(["Xvfb", DISPLAY, "-screen", "0", f"{resolution}x24", "-dpi", "96",
                       "-nolisten", "tcp"], "xvfb.log")
        x11 = wait_for(xvfb, connect_x11, "Xvfb indisponible")
        stack.callback(x11.close)
        root = x11.screen().root
        wm = launch(["openbox", "--sm-disable"], "openbox.log")
        wm_check = x11.intern_atom("_NET_SUPPORTING_WM_CHECK")
        wait_for(wm, lambda: root.get_full_property(wm_check, Xatom.WINDOW),
                 "Openbox indisponible")

        # The only processes started after this point belong to the engine,
        # including helpers detached from its parent PID.
        infrastructure = set(process_ticks())
        started = time.monotonic()
        viewer = launch(command, "engine.log")
        try:
            wait_for(viewer, lambda: root.get_image(2, 2, 1, 1, X.ZPixmap, 0xFFFFFF).data[:3]
                     == b"\xff\x00\xff", "Aucune image utile rendue")
            startup_ms = round(1000 * (time.monotonic() - started), 1)
            time.sleep(3)
            samples = sample(viewer, infrastructure)
            masks = diff_masks(x11, root)
        finally:
            capture(root, width, height)

    qr = subprocess.check_output(
        ["zbarimg", "--quiet", "-Sdisable", "-Sqrcode.enable", str(RESULTS / "screen.png")],
        timeout=10, text=True,
    ).strip()
    if qr != f"QR-Code:{expected_qr}":
        raise RuntimeError("Le QR rendu ne contient pas l’adresse fictive attendue")
    return startup_ms, samples, masks


def main():
    engine, resolution, pair, expiry = sys.argv[1:]
    candidate = os.environ.get("KIOSK_CANDIDATE", "chromium")
    if engine not in {"qt", candidate}:
        raise RuntimeError(f"Ce conteneur compare Qt à {candidate}")
    packages = subprocess.check_output(
        ["dpkg-query", "-W", "-f=${Package}=${Version}\n",
         *CANDIDATE_PACKAGES[candidate], "libqt6webenginecore6", "xvfb", "openbox", "fonts-noto-core"],
        text=True,
    ).splitlines()
    with tempfile.TemporaryDirectory() as temporary:
        fixture, qr = prepare_page(Path(temporary), int(expiry))
        startup_ms, samples, masks = measure(engine, resolution, fixture, qr)
        record = {
            "engine": engine, "resolution": resolution, "pair": int(pair),
            "source_sha": os.environ["SOURCE_SHA"], "low_power": os.environ["DISPLAY_LOW_POWER"],
            "base_image_id": os.environ["BASE_IMAGE_ID"], "architecture": os.uname().machine,
            "fixture_sha256": hashlib.sha256(fixture.read_bytes()).hexdigest(),
            "packages": dict(line.split("=", 1) for line in packages),
            "kernel": os.uname().release, "startup_ms": startup_ms, "samples": samples,
            "diff_masks": masks,
        }
    (RESULTS / "measurement.json").write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    print(f"{engine} {resolution}, essai {pair}, image utile en {startup_ms} ms")


if __name__ == "__main__":
    main()
