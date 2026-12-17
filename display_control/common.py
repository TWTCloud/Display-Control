"""Small shared helpers. No network service is started by this module."""

from __future__ import annotations

import hashlib
import http.client
import ipaddress
import json
import os
import re
import secrets
import ssl
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import urlsplit


DEFAULT_AGENT_PORT = 8781


class DisplayError(Exception):
    def __init__(self, code: str, status: int = 400):
        super().__init__(code)
        self.code = code
        self.status = status


def data_dir() -> Path:
    path = Path(os.environ.get("DISPLAY_DATA_DIR", "/var/lib/display-control"))
    path.mkdir(parents=True, exist_ok=True)
    return path


def atomic_json(path: Path, value: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix=".display-", dir=path.parent)
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            json.dump(value, stream, ensure_ascii=False, indent=2)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def read_json(path: Path, default: dict) -> dict:
    if not path.exists():
        return default
    with path.open(encoding="utf-8") as stream:
        return json.load(stream)


def ensure_secret(path: Path, size: int = 32) -> bytes:
    if not path.exists():
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "wb") as stream:
            stream.write(secrets.token_bytes(size))
    return path.read_bytes()


def ensure_certificate(directory: Path, name: str, hostname: str) -> tuple[Path, Path, str]:
    """Create a private self-signed certificate with the host in its SAN."""
    directory.mkdir(parents=True, exist_ok=True)
    key = directory / f"{name}.key"
    cert = directory / f"{name}.pem"
    if not (key.exists() and cert.exists()):
        try:
            ipaddress.ip_address(hostname)
            san = f"IP:{hostname}"
        except ValueError:
            san = f"DNS:{hostname}"
        subprocess.run(
            ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
             "-days", "3650", "-keyout", str(key), "-out", str(cert),
             "-subj", f"/CN={hostname}", "-addext", f"subjectAltName={san}"],
            check=True, capture_output=True,
        )
        key.chmod(0o600)
        cert.chmod(0o644)
    der = ssl.PEM_cert_to_DER_cert(cert.read_text(encoding="ascii"))
    return cert, key, hashlib.sha256(der).hexdigest()


def pinned_request(url: str, fingerprint: str, method: str = "GET",
                   payload: dict | None = None, token: str | None = None,
                   timeout: float = 5) -> tuple[int, dict]:
    """Make one HTTPS request after pinning the peer certificate on that socket."""
    parts = urlsplit(url)
    if parts.scheme != "https" or not parts.hostname or parts.username or parts.password:
        raise DisplayError("https_url_required", 422)
    if not fingerprint or len(fingerprint) != 64:
        raise DisplayError("invalid_certificate_fingerprint", 422)
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    connection = http.client.HTTPSConnection(parts.hostname, parts.port or 443,
                                             context=context, timeout=timeout)
    try:
        connection.connect()
        actual = hashlib.sha256(connection.sock.getpeercert(binary_form=True)).hexdigest()
        if not secrets.compare_digest(actual, fingerprint.lower()):
            raise DisplayError("certificate_fingerprint_mismatch", 502)
        headers = {"Accept": "application/json"}
        body = None
        if payload is not None:
            body = json.dumps(payload).encode("utf-8")
            headers["Content-Type"] = "application/json"
        if token:
            headers["Authorization"] = f"Bearer {token}"
        path = parts.path or "/"
        if parts.query:
            path += "?" + parts.query
        connection.request(method, path, body=body, headers=headers)
        response = connection.getresponse()
        raw = response.read(1024 * 1024)
        try:
            data = json.loads(raw) if raw else {}
        except json.JSONDecodeError:
            data = {"error": "invalid_json_response"}
        return response.status, data
    finally:
        connection.close()


def normalize_agent_url(value: str) -> str:
    """Accept `192.0.2.11`, `192.0.2.11:8781` or a full https URL."""
    value = value.strip()
    if "://" not in value:
        value = "https://" + value
    try:
        parts = urlsplit(value)
        host, port = parts.hostname or "", parts.port
        # urlsplit only checks bracketed IPv6; http.client would fail later on these names.
        valid_host = ":" in host or re.fullmatch(r"[a-z0-9._-]*", host.encode("idna").decode())
    except ValueError:
        valid_host = False
    if not valid_host:
        raise DisplayError("invalid_pairing_details", 422)
    if parts.scheme != "https" or not host:
        raise DisplayError("https_url_required", 422)
    if parts.username or parts.password:
        raise DisplayError("url_credentials_forbidden", 422)
    if ":" in host:
        host = f"[{host}]"
    return f"https://{host}:{port or DEFAULT_AGENT_PORT}"


def normalize_public_url(value: str, name: str = "DISPLAY_PUBLIC_URL") -> str:
    """Validate an https origin given by the environment; empty means the setting is off."""
    value = value.strip()
    if not value:
        return ""
    parts = urlsplit(value)
    try:
        parts.port
    except ValueError:
        parts = None
    if (parts is None or parts.scheme != "https" or not parts.hostname or
            parts.path not in ("", "/") or "@" in parts.netloc or
            "?" in value or "#" in value):
        raise SystemExit(f"{name} must be an https origin without path, "
                         "credentials, query or fragment (e.g. https://display.example.org)")
    return f"https://{parts.netloc}"


def fetch_fingerprint(url: str, timeout: float = 5) -> str:
    """Trust on first use: read the SHA-256 of the certificate an agent presents.

    The pairing code, shown only on the screen, proves physical presence; the
    fingerprint read here is pinned for every later request.
    """
    parts = urlsplit(url)
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    connection = http.client.HTTPSConnection(parts.hostname, parts.port or 443,
                                             context=context, timeout=timeout)
    try:
        connection.connect()
        return hashlib.sha256(connection.sock.getpeercert(binary_form=True)).hexdigest()
    except OSError as error:
        raise DisplayError("agent_unreachable", 503) from error
    finally:
        connection.close()


def normalize_http_url(value: str) -> str:
    value = value.strip()
    parts = urlsplit(value)
    if parts.scheme not in ("http", "https") or not parts.hostname:
        raise DisplayError("invalid_url", 422)
    if parts.username or parts.password:
        raise DisplayError("url_credentials_forbidden", 422)
    return value
