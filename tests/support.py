"""Helpers shared by the test modules (importable because unittest discovery puts tests/ on sys.path)."""

from __future__ import annotations

import html
import http.client
import re
import socket
import ssl
import tempfile
import threading
import time
import uuid
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import urlencode

from werkzeug.serving import make_server

from display_control.common import ensure_certificate
from display_control.remote import Hello
from display_control.remote_hub import Link
from display_control.security import AttemptLimiter
from display_control.server import Controller, create_account, create_server_app


class Clock:
    def __init__(self, now: float = 1000.0):
        self.now = now

    def __call__(self):
        return self.now


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def csrf_of(page: str) -> str:
    return re.search(r'name=csrf value="([^"]+)"', page).group(1)


def login(client, password):
    page = client.get("/login").get_data(as_text=True)
    return client.post("/login", data={"csrf": csrf_of(page), "password": password})


def https_request(port: int, method: str, path: str, form=None, headers=None):
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    connection = http.client.HTTPSConnection("127.0.0.1", port, context=context, timeout=10)
    headers = dict(headers or {})
    body = None
    if form is not None:
        body = urlencode(form)
        headers["Content-Type"] = "application/x-www-form-urlencoded"
    try:
        connection.request(method, path, body=body, headers=headers)
        response = connection.getresponse()
        return response.status, response.headers, response.read().decode()
    finally:
        connection.close()


def wait_until(predicate, timeout: float = 5.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.02)
    return bool(predicate())


def unverified_context() -> ssl.SSLContext:
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    return context


def start_controller(test, **app_options):
    """A real controller on a local TLS socket. Cleanups are registered on `test`."""
    temporary = tempfile.TemporaryDirectory()
    test.addCleanup(temporary.cleanup)
    root = Path(temporary.name)
    cert, key, fingerprint = ensure_certificate(root, "server", "127.0.0.1")
    port = free_port()
    controller = Controller(root, f"https://127.0.0.1:{port}", fingerprint)
    entitlements_factory = app_options.pop("entitlements_factory", None)
    if entitlements_factory is not None:
        app_options["entitlements"] = entitlements_factory(controller)
    app = create_server_app(controller, "test-password", **app_options)
    server = make_server("127.0.0.1", port, app, threaded=True,
                         ssl_context=(str(cert), str(key)))
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    test.addCleanup(thread.join, 2)
    test.addCleanup(server.shutdown)
    return controller, app, port


class FakeLink(Link):
    """Records what the hub sends, instead of writing to a socket."""

    def __init__(self):
        super().__init__()
        self.sent: list[tuple[str, dict]] = []
        self.closed_with: str | None = None

    def send(self, message_type: str, **fields) -> None:
        self.sent.append((message_type, fields))

    def close(self, reason: str = "") -> None:
        self.closed_with = reason

    def of_type(self, message_type: str) -> list[dict]:
        return [fields for kind, fields in self.sent if kind == message_type]


ACCOUNT_PASSWORD = "correct horse battery"
AGENT_IP = "203.0.113.5"


def login_as(client, email: str, password: str = ACCOUNT_PASSWORD):
    page = client.get("/login").get_data(as_text=True)
    return client.post("/login", data={"csrf": csrf_of(page), "email": email,
                                       "password": password})


def two_workspaces(test, **app_options) -> SimpleNamespace:
    """Spec lot 5 §5.7 fixture. Account A owns the origin workspace and its LAN screen; account
    B has a workspace of its own. Each has a remote screen online on a FakeLink (A on VGA-1, B
    on HDMI-1), an enrolment token waiting and a client signed in. B's screen shows a URL that
    only B may see."""
    temporary = tempfile.TemporaryDirectory()
    test.addCleanup(temporary.cleanup)
    clock = Clock(1000.0)
    controller = Controller(Path(temporary.name), "https://10.0.0.1:8780", "00" * 32,
                            clock=clock)
    app_options.setdefault("limiter", AttemptLimiter(clock=clock))
    fixture = SimpleNamespace(controller=controller, clock=clock)
    for name, email, output in (("a", "a@example.test", "VGA-1"),
                                ("b", "b@example.test", "HDMI-1")):
        account = create_account(controller.directory, email, ACCOUNT_PASSWORD)
        setattr(fixture, name, SimpleNamespace(
            email=email, account=account, output=output,
            workspace=controller.account_workspace(account)))
    app = create_server_app(controller, "", clock=clock, **app_options)
    fixture.app, fixture.hub = app, controller.remote
    with controller._db() as db:
        db.execute("INSERT INTO displays (id, agent_url, agent_fingerprint, display_id, label, "
                   "ticket, token, state, workspace_id) VALUES (?, 'https://192.0.2.11:8781', ?, "
                   "'HDMI-2', 'salon-a · HDMI-2', 'ticket-lan-a', ?, 'paired', ?)",
                   ("lan-a", "a" * 64, controller.cipher.encrypt(b"lan-token"),
                    fixture.a.workspace))
    fixture.a.lan_id = "lan-a"
    for side in (fixture.a, fixture.b):
        side.agent_id = str(uuid.uuid4())
        side.hostname = f"ecran-{side.email[0]}"
        side.link = FakeLink()
        fixture.hub.accept(side.link, AGENT_IP, Hello(
            side.agent_id, side.hostname, (side.output,), {},
            fixture.hub.create_enrolment_token(side.workspace)))
        (side.remote_id,) = [row["id"] for row in controller.rows(side.workspace)
                             if row["transport"] == "remote"]
        side.screen_token = side.link.of_type("enrolled")[0]["screens"][0]["screen_token"]
        side.waiting_token = fixture.hub.create_enrolment_token(side.workspace)
        side.client = app.test_client()
        test.assertEqual(login_as(side.client, side.email).status_code, 302)
    fixture.b.url = "https://b-only.example.test/"
    controller.command(fixture.b.workspace, fixture.b.remote_id, "url", fixture.b.url)
    return fixture


def control_names(page: str) -> list[str]:
    """What a screen reader announces for every button, field and list: its label, else its text."""
    names = []
    for attributes, text in re.findall(r"<button\b([^>]*)>(.*?)</button>", page, re.DOTALL):
        label = re.search(r'aria-label="([^"]*)"', attributes)
        shown = html.unescape(re.sub(r"<[^>]+>|→", "", text)).strip()
        names.append(html.unescape(label.group(1)) if label else shown)
        if shown not in names[-1]:
            raise AssertionError(f"the name {names[-1]!r} must contain the visible text {shown!r}")
    for attributes in re.findall(r"<(?:input|select)\b([^>]*)>", page):
        label = re.search(r'aria-label="([^"]*)"', attributes)
        if label:
            names.append(html.unescape(label.group(1)))
    return names
