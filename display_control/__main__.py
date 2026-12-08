"""Start controller, agent, or both from DISPLAY_ROLE."""

from __future__ import annotations

import os
import argparse
import atexit
import base64
import getpass
import json
import logging
import re
import ssl
import sys
import threading
import time
import uuid
from datetime import datetime, timezone
from pathlib import Path

from werkzeug.serving import make_server

from .access_log import RedactingRequestHandler
from .account_commands import AccountCommandError, delete_account, reset_password
from .agent import AgentState, create_agent_app, create_agent_metrics_app
from .common import data_dir, ensure_certificate, normalize_public_url
from .server import (DATABASE_NAME, SETUP_CODE_NAME, Controller, create_account, create_server_app,
                     create_server_metrics_app, password_problem, reset_totp)
from .entitlements import (DEFAULT_GRACE_DAYS, PERIOD_ERROR, AllowAll, PlanError,
                           WorkspaceLimits, set_plan, show_plan)
from .entitlement_schema import MAX_PERIOD_END
from .mqtt_bridge import MqttBridge
from .reader_routes import canonical_origin, validate_reader_url
from .restore import RestoreError, restore_invalidate
from .usage import UsageError, usage_report
from .mail import MailDispatcher, parse_smtp_config
from .schema import SchemaError
from .security import parse_session_hours, parse_trusted_proxies
from .discovery import AgentAnnouncement, DisplayDiscovery
from zeroconf import Zeroconf


def serve(app, host: str, port: int, cert=None, key=None, *, server_factory=None):
    if server_factory is None:
        context = None
        if cert:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(str(cert), str(key))
        server = make_server(host, port, app, threaded=True, ssl_context=context,
                             request_handler=RedactingRequestHandler)
    else:
        server = server_factory(app, host, port, cert, key)
    thread = threading.Thread(target=server.serve_forever, daemon=True,
                              name=f"http-{port}")
    thread.start()
    return server


def reset_totp_command(arguments: list[str]) -> int:
    if len(arguments) != 1:
        raise SystemExit("usage: python3 -m display_control reset-totp <e-mail>")
    if reset_totp(data_dir(), arguments[0]):
        print("TOTP réinitialisé : la connexion ne demande plus que le mot de passe.")
        return 0
    print("Compte introuvable : aucun TOTP réinitialisé.")
    return 1


def _screen_count(value: str) -> int:
    if not value or not value.isascii() or not value.isdecimal():
        raise ValueError("La limite doit être un entier ASCII supérieur ou égal à zéro.")
    return int(value)


def parse_entitlements_config() -> tuple[str, int | None, int]:
    """Validate before any certificate, database, socket or kiosk is created."""
    mode = os.environ.get("DISPLAY_ENTITLEMENTS", "").strip() or "allow_all"
    default = os.environ.get("DISPLAY_DEFAULT_MAX_SCREENS", "").strip()
    grace = os.environ.get("DISPLAY_GRACE_DAYS", "").strip()
    if mode not in ("allow_all", "limits"):
        raise SystemExit("DISPLAY_ENTITLEMENTS doit être allow_all ou limits.")
    try:
        grace_days = _screen_count(grace) if grace else DEFAULT_GRACE_DAYS
    except ValueError:
        raise SystemExit("DISPLAY_GRACE_DAYS doit être un entier ASCII supérieur ou égal à zéro.") \
            from None
    if mode == "allow_all":
        if default:
            raise SystemExit("DISPLAY_DEFAULT_MAX_SCREENS demande DISPLAY_ENTITLEMENTS=limits.")
        # Compose may define this technical default for every mode; AllowAll does not use it.
        return mode, None, grace_days
    try:
        return mode, _screen_count(default), grace_days
    except ValueError:
        raise SystemExit("DISPLAY_DEFAULT_MAX_SCREENS est requis avec limits et doit être "
                         "un entier ASCII supérieur ou égal à zéro.") from None


def parse_reader_config(public_url: str) -> tuple[str, int | None]:
    """Controller-only settings; an empty reader origin leaves the experiment disabled."""
    reader_url = os.environ.get("DISPLAY_READER_URL", "").strip()
    if reader_url and not public_url:
        raise SystemExit("DISPLAY_READER_URL demande DISPLAY_PUBLIC_URL.")
    try:
        reader_url = validate_reader_url(reader_url, public_url)
    except ValueError:
        raise SystemExit("DISPLAY_READER_URL doit être une origine HTTPS valide avec un hôte "
                         "distinct de DISPLAY_PUBLIC_URL.") from None
    days = os.environ.get("DISPLAY_READER_MAX_DAYS", "").strip()
    try:
        maximum = _screen_count(days) if days else None
        if maximum == 0:
            raise ValueError()
    except ValueError:
        raise SystemExit("DISPLAY_READER_MAX_DAYS doit être un entier ASCII strictement positif.") \
            from None
    return reader_url, maximum


def _listener_port(value: str, name: str) -> int:
    try:
        result = _screen_count(value)
        if not 1 <= result <= 65535:
            raise ValueError()
    except ValueError:
        raise SystemExit(f"{name} doit être un entier ASCII entre 1 et 65535.") from None
    return result


def parse_relay_config(public_url: str, reader_url: str) -> tuple[str, int]:
    """Validate controller-only relay settings before any instance is initialized."""
    port = _listener_port(os.environ.get("DISPLAY_RELAY_PORT", "").strip() or "8784",
                          "DISPLAY_RELAY_PORT")
    value = os.environ.get("DISPLAY_RELAY_DOMAIN", "")
    if not value.strip():
        return "", port
    from .relay_front import validate_relay_domain

    try:
        domain = validate_relay_domain(value, public_url, reader_url)
    except ValueError:
        raise SystemExit("DISPLAY_RELAY_DOMAIN doit être un domaine DNS ASCII distinct "
                         "des hôtes du contrôleur et du lecteur.") from None
    return domain, port


def _relay_admin_origin(public_url: str) -> str:
    if public_url:
        return public_url
    port = _listener_port(os.environ.get("DISPLAY_SERVER_PORT", "8780").strip(),
                          "DISPLAY_SERVER_PORT")
    host = os.environ.get("DISPLAY_PUBLIC_HOST", "127.0.0.1")
    if not host or any(char.isspace() or char in "/\\@?#" or ord(char) < 32 or ord(char) == 127
                       for char in host):
        raise SystemExit("DISPLAY_PUBLIC_HOST doit être un hôte ou une adresse valide.")
    authority = f"[{host}]" if ":" in host and not host.startswith("[") else host
    try:
        return canonical_origin(normalize_public_url(f"https://{authority}:{port}",
                                                      "DISPLAY_PUBLIC_HOST"))
    except (ValueError, SystemExit):
        raise SystemExit("DISPLAY_PUBLIC_HOST doit être un hôte ou une adresse valide.") from None


def _period_end(value: str) -> int | None:
    """Accept only whole UTC seconds, an explicit ISO Z timestamp, or 'none'."""
    if value == "none":
        return None
    try:
        if value.isascii() and value.isdecimal():
            result = int(value)
        elif re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z", value):
            parsed = datetime.strptime(value, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc)
            result = int((parsed - datetime(1970, 1, 1, tzinfo=timezone.utc)).total_seconds())
        else:
            raise ValueError()
        if not 0 <= result <= MAX_PERIOD_END:
            raise ValueError()
        return result
    except ValueError:
        raise ValueError(PERIOD_ERROR + " Format ISO accepté : YYYY-MM-DDTHH:MM:SSZ.") from None


class _PlanArgumentParser(argparse.ArgumentParser):
    def error(self, message):
        # argparse's default errors echo rejected arguments, which can hold secrets.
        self.print_usage(sys.stderr)
        self.exit(2, "Arguments invalides : utilisez --help pour la syntaxe de la commande.\n")


class _SinglePlanValue(argparse.Action):
    def __call__(self, parser, namespace, values, option_string=None):
        seen = vars(namespace).setdefault("_seen_options", set())
        if self.dest in seen:
            parser.error("Option répétée.")
        seen.add(self.dest)
        setattr(namespace, self.dest, values)


def plan_command(command: str, arguments: list[str]) -> int:
    parser = _PlanArgumentParser(prog=f"python3 -m display_control {command}",
                                 allow_abbrev=False,
                                 description="Gérer le plafond d'un espace existant, sans "
                                 "démarrer le contrôleur ni activer le mode limits.")
    parser.add_argument("workspace", metavar="<workspace-uuid>",
                        help="UUID de l'espace de travail, sans adresse e-mail")
    if command == "set-plan":
        parser.add_argument("--max-screens", required=True, action=_SinglePlanValue,
                            metavar="<n|unlimited>",
                            help="entier ASCII supérieur ou égal à zéro, ou unlimited")
        parser.add_argument("--source", default="manual", action=_SinglePlanValue, metavar="<nom>",
                            help="clé ASCII de 64 caractères maximum : lettres, chiffres, _ . -")
        parser.add_argument("--period-end", default="none", action=_SinglePlanValue,
                            metavar="<epoch|YYYY-MM-DDTHH:MM:SSZ|none>",
                            help="secondes UTC entières ; sans cette option ou avec none, "
                            "le plan remplace et enlève toute échéance existante")
    options = parser.parse_args(arguments)
    try:
        workspace = str(uuid.UUID(options.workspace))
    except ValueError:
        print("L'espace de travail doit être un UUID valide, sans adresse e-mail.",
              file=sys.stderr)
        return 2
    mode, default, grace_days = parse_entitlements_config()
    # data_dir() creates directories: an operator command must never initialize an instance.
    path = Path(os.environ.get("DISPLAY_DATA_DIR", "/var/lib/display-control")) / DATABASE_NAME
    try:
        if command == "set-plan":
            maximum = None if options.max_screens == "unlimited" else _screen_count(
                options.max_screens)
            period_end = _period_end(options.period_end)
            snapshot = set_plan(path, workspace, maximum, source=options.source,
                                period_end=period_end, default_max_screens=default,
                                grace_days=grace_days)
        else:
            snapshot = show_plan(path, workspace, default_max_screens=default, grace_days=grace_days)
    except (PlanError, ValueError) as error:
        print(f"Plan inchangé ou indisponible : {error}", file=sys.stderr)
        return 1
    print(json.dumps({
        "workspace_id": workspace, "mode": mode, "max_screens": snapshot.limit,
        "effective_max_screens": snapshot.limit if mode == "limits" else None,
        "used": snapshot.used, "state": snapshot.state,
        "period_end": snapshot.period_end, "code": snapshot.code,
    }, ensure_ascii=False))
    return 0


def create_account_command(arguments: list[str]) -> int:
    """Adds an account from the machine, without sign-up (spec lot 5 §3.12). The password is
    asked twice at a terminal, or read from the first line of standard input."""
    if len(arguments) != 1:
        raise SystemExit("usage: python3 -m display_control create-account <e-mail>")
    shared_password = (os.environ.get("DISPLAY_ADMIN_PASSWORD") or
                       os.environ.get("DISPLAY_ADMIN_PASSWORD_B64"))
    if shared_password and not os.environ.get("DISPLAY_ADMIN_EMAIL", "").strip():
        # That mode signs a single fixed account in: an added one could never log in.
        print("Mode mot de passe partagé : ce contrôleur n’a qu’un compte. Les comptes par "
              "adresse e-mail demandent DISPLAY_ADMIN_EMAIL ou la première installation.")
        return 1
    if sys.stdin.isatty():
        password = getpass.getpass("Mot de passe : ")
        confirmation = getpass.getpass("Confirmez le mot de passe : ")
    else:
        password = confirmation = sys.stdin.readline().rstrip("\n")
    problem = password_problem(password, confirmation)
    if problem:
        print(f"Aucun compte créé : {problem}")
        return 1
    directory = data_dir()
    try:
        created = create_account(directory, arguments[0], password)
    except (ValueError, SchemaError) as error:
        print(f"Aucun compte créé : {error}")
        return 1
    if created is None:
        print("Aucun compte créé : cette adresse a déjà un compte.")
        return 1
    print("Compte créé : il se connecte avec cette adresse et ce mot de passe.")
    if (directory / SETUP_CODE_NAME).exists():
        # The running controller still holds its setup code and sends every visitor to it.
        print("Le contrôleur attendait sa première installation : redémarrez-le pour qu’il "
              "propose la connexion.")
    return 0


def reset_password_command(arguments: list[str]) -> int:
    parser = _PlanArgumentParser(prog="python3 -m display_control reset-password",
                                 allow_abbrev=False,
                                 description="Réinitialiser un mot de passe dans une instance "
                                 "existante, en conservant son second facteur.")
    parser.add_argument("email", metavar="<e-mail>")
    options = parser.parse_args(arguments)
    if sys.stdin.isatty():
        password = getpass.getpass("Nouveau mot de passe : ")
        confirmation = getpass.getpass("Confirmez le mot de passe : ")
    else:
        password = confirmation = sys.stdin.readline().rstrip("\n")
    problem = password_problem(password, confirmation)
    if problem:
        print(f"Mot de passe inchangé : {problem}", file=sys.stderr)
        return 1
    directory = Path(os.environ.get("DISPLAY_DATA_DIR", "/var/lib/display-control"))
    try:
        changed = reset_password(directory, options.email, password)
    except AccountCommandError as error:
        print(f"Mot de passe inchangé : {error}", file=sys.stderr)
        return 1
    if not changed:
        print("Compte introuvable : aucun mot de passe modifié.", file=sys.stderr)
        return 1
    print("Mot de passe réinitialisé. Les sessions sont fermées ; le second facteur est conservé.")
    return 0


def delete_account_command(arguments: list[str]) -> int:
    parser = _PlanArgumentParser(prog="python3 -m display_control delete-account",
                                 allow_abbrev=False,
                                 description="Supprimer un compte local et son espace. Un redémarrage "
                                 "du contrôleur ferme les liens ouverts dans son autre processus.")
    parser.add_argument("email", metavar="<e-mail>")
    options = parser.parse_args(arguments)
    directory = Path(os.environ.get("DISPLAY_DATA_DIR", "/var/lib/display-control"))
    try:
        deleted = delete_account(directory, options.email)
    except AccountCommandError as error:
        print(f"Aucun compte supprimé : {error}", file=sys.stderr)
        return 1
    if not deleted:
        print("Compte introuvable : aucun compte supprimé.", file=sys.stderr)
        return 1
    print("Compte supprimé. Un redémarrage du contrôleur ferme les liens encore ouverts "
          "dans son autre processus.")
    return 0


def restore_invalidate_command(arguments: list[str]) -> int:
    parser = _PlanArgumentParser(prog="python3 -m display_control restore-invalidate",
                                 allow_abbrev=False,
                                 description="Contrôleur arrêté uniquement : après restauration de "
                                 "la base, invalider les sessions avant de redémarrer le service.")
    parser.parse_args(arguments)
    directory = Path(os.environ.get("DISPLAY_DATA_DIR", "/var/lib/display-control"))
    try:
        report = restore_invalidate(directory)
    except RestoreError as error:
        print(f"Restauration non invalidée : {error}", file=sys.stderr)
        return 1
    print(json.dumps(report, ensure_ascii=False))
    return 0


def usage_report_command(arguments: list[str]) -> int:
    parser = _PlanArgumentParser(prog="python3 -m display_control usage-report", allow_abbrev=False,
                                 description="Photographie actuelle de l'usage et des plans par espace, "
                                 "sans données de compte ni historique mensuel.")
    parser.parse_args(arguments)
    mode, default, grace_days = parse_entitlements_config()
    path = Path(os.environ.get("DISPLAY_DATA_DIR", "/var/lib/display-control")) / DATABASE_NAME
    try:
        report = usage_report(path, mode=mode, default_max_screens=default, grace_days=grace_days)
    except UsageError as error:
        print(f"Rapport indisponible : {error}", file=sys.stderr)
        return 1
    print(json.dumps(report, ensure_ascii=False))
    return 0


def configure_logging() -> None:
    logging.basicConfig(format="%(message)s")
    # Authentication events (login_ok is INFO) must reach the container log.
    logging.getLogger("display_control").setLevel(logging.INFO)


def main(argv: list[str] | None = None):
    argv = sys.argv[1:] if argv is None else argv
    # Run on the machine when the phone is lost: no role, certificate, server or Qt needed.
    if argv[:1] == ["reset-password"]:
        return reset_password_command(argv[1:])
    if argv[:1] == ["delete-account"]:
        return delete_account_command(argv[1:])
    if argv[:1] == ["restore-invalidate"]:
        return restore_invalidate_command(argv[1:])
    if argv[:1] == ["usage-report"]:
        return usage_report_command(argv[1:])
    if argv[:1] == ["reset-totp"]:
        return reset_totp_command(argv[1:])
    if argv[:1] == ["create-account"]:
        return create_account_command(argv[1:])
    if argv[:1] in (["set-plan"], ["show-plan"]):
        return plan_command(argv[0], argv[1:])
    entitlements_mode, default_max_screens, grace_days = parse_entitlements_config()
    role = os.environ.get("DISPLAY_ROLE", "client").lower()
    if role not in ("client", "server", "both"):
        raise SystemExit("DISPLAY_ROLE must be client, server, or both")
    signup_value = os.environ.get("DISPLAY_SIGNUP_ENABLED", "").strip().lower() or "false"
    if signup_value not in ("true", "false"):
        raise SystemExit("DISPLAY_SIGNUP_ENABLED must be true or false")
    signup_enabled = signup_value == "true"
    selected = [item.strip() for item in os.environ.get("DISPLAY_OUTPUTS", "").split(",")
                if item.strip()]
    dashboard_output = os.environ.get("DISPLAY_DASHBOARD_OUTPUT", "").strip()
    if role == "both" and (not dashboard_output or not selected):
        raise SystemExit("DISPLAY_ROLE=both requires DISPLAY_DASHBOARD_OUTPUT and DISPLAY_OUTPUTS")
    if role != "both" and dashboard_output:
        raise SystemExit("DISPLAY_DASHBOARD_OUTPUT is only available with DISPLAY_ROLE=both")
    public_url = normalize_public_url(os.environ.get("DISPLAY_PUBLIC_URL", ""))
    reader_url, reader_max_days = (parse_reader_config(public_url)
                                   if role in ("server", "both") else ("", None))
    relay_domain, relay_port, relay_admin_url = "", 8784, public_url
    if role in ("server", "both"):
        if os.environ.get("DISPLAY_RELAY_DOMAIN", "").strip():
            relay_admin_url = _relay_admin_origin(public_url)
        relay_domain, relay_port = parse_relay_config(relay_admin_url, reader_url)
        # The relay policy also reads this port in Controller.__init__. Normalize
        # an empty Compose value before that point; no other setting is rewritten.
        os.environ["DISPLAY_RELAY_PORT"] = str(relay_port)
    try:
        smtp_config = parse_smtp_config(os.environ) if role in ("server", "both") else None
    except ValueError:
        raise SystemExit("Configuration SMTP invalide.") from None
    if signup_enabled and (not public_url or smtp_config is None):
        raise SystemExit("DISPLAY_SIGNUP_ENABLED requires DISPLAY_PUBLIC_URL and SMTP")
    agent_public_url = public_url if role in ("client", "both") else ""
    remote_url = (normalize_public_url(os.environ.get("DISPLAY_REMOTE_URL", ""), "DISPLAY_REMOTE_URL")
                  if role in ("client", "both") else "")
    enrolment_token = os.environ.get("DISPLAY_ENROLMENT_TOKEN", "").strip()
    if enrolment_token and not remote_url:
        raise SystemExit("DISPLAY_ENROLMENT_TOKEN requires DISPLAY_REMOTE_URL")
    trusted_proxies = (parse_trusted_proxies(os.environ.get("DISPLAY_TRUSTED_PROXIES", ""))
                       if role in ("server", "both") else [])
    client_ip_header = (os.environ.get("DISPLAY_CLIENT_IP_HEADER", "").strip() or
                        "CF-Connecting-IP")
    session_hours = (parse_session_hours(os.environ.get("DISPLAY_SESSION_HOURS", ""))
                     if role in ("server", "both") else 12)
    directory = data_dir()
    servers = []
    relay_server = None
    remote_link = None
    mqtt_bridge = None
    discovery_socket = None
    discovery = None
    announcement = None
    discovery_network = os.environ.get("DISPLAY_DISCOVERY_CIDR", "").strip()
    if discovery_network:
        discovery_host = os.environ.get(
            "DISPLAY_AGENT_HOST" if role in ("client", "both") else "DISPLAY_PUBLIC_HOST",
            "127.0.0.1")
        try:
            discovery_socket = Zeroconf(interfaces=[discovery_host])
            if role in ("server", "both"):
                discovery = DisplayDiscovery(
                    discovery_socket, discovery_network,
                    int(os.environ.get("DISPLAY_AGENT_PORT", "8781")))
        except (OSError, ValueError) as error:
            if discovery_socket:
                discovery_socket.close()
            discovery_socket = None
            discovery = None
            print(f"Display discovery unavailable: {error}", flush=True)
    controller_url = ""
    controller_fingerprint = ""
    if role in ("server", "both"):
        host = os.environ.get("DISPLAY_PUBLIC_HOST", "127.0.0.1")
        port = int(os.environ.get("DISPLAY_SERVER_PORT", "8780"))
        cert, key, fingerprint = ensure_certificate(directory, "server", host)
        lan_url = f"https://{host}:{port}"
        controller_url = lan_url
        controller_fingerprint = fingerprint
        try:
            controller = Controller(directory, lan_url, fingerprint)
        except SchemaError as error:
            raise SystemExit(str(error)) from None
        entitlements = (WorkspaceLimits(controller.db_path, default_max_screens,
                                         grace_days=grace_days, clock=controller.clock)
                        if entitlements_mode == "limits" else AllowAll())
        encoded_password = os.environ.get("DISPLAY_ADMIN_PASSWORD_B64", "")
        admin_password = (base64.b64decode(encoded_password).decode()
                          if encoded_password else os.environ.get("DISPLAY_ADMIN_PASSWORD", ""))
        mailer = MailDispatcher(smtp_config) if smtp_config is not None else None
        if mailer is not None:
            atexit.register(mailer.close)
        try:
            server_app = create_server_app(
                controller, admin_password, discovery, trusted_proxies=trusted_proxies,
                client_ip_header=client_ip_header,
                admin_email=os.environ.get("DISPLAY_ADMIN_EMAIL", "").strip(),
                signup_enabled=signup_enabled, mailer=mailer,
                session_hours=session_hours, public_url=public_url,
                reader_url=reader_url, reader_max_days=reader_max_days,
                entitlements=entitlements,
                # The kiosk of a "both" controller reaches it through the host address.
                local_addresses=("127.0.0.1", "::1", host))
        except ValueError as error:
            if mailer is not None:
                mailer.close()
            raise SystemExit(str(error)) from None
        try:
            relay_app = None
            if relay_domain:
                from .relay_front import create_relay_app
                from .relay_http import make_relay_server

                # Build the negotiated broker policy before the control socket
                # can accept its first Docker hello. The listener order stays
                # unchanged and binding failure still closes all started servers.
                relay_app = create_relay_app(
                    controller, relay_domain, public_url=relay_admin_url, reader_url=reader_url,
                    trusted_proxies=trusted_proxies, client_ip_header=client_ip_header)
            servers.append(serve(server_app, "0.0.0.0", port, cert, key))
            servers.append(serve(create_server_metrics_app(controller), "127.0.0.1",
                                 int(os.environ.get("DISPLAY_SERVER_METRICS_PORT", "8782"))))
            if relay_app is not None:
                relay_server = serve(relay_app, "0.0.0.0", relay_port, cert, key,
                                     server_factory=make_relay_server)
                servers.append(relay_server)
        except BaseException:
            if mailer is not None:
                mailer.close()
            for started in servers:
                started.shutdown()
                if started is relay_server:
                    started.server_close()
            raise
        print(f"Controller: {lan_url} | TLS SHA-256: {fingerprint}", flush=True)
        if os.environ.get("DISPLAY_MQTT_ENABLED", "false").lower() == "true":
            mqtt_bridge = MqttBridge.from_environment(controller)
            mqtt_bridge.start()
    if role in ("client", "both"):
        from PyQt6.QtWidgets import QApplication

        from .viewer import QtAdapter

        app = QApplication(["display-control"])
        adapter = QtAdapter(app, selected, dashboard_output,
                            controller_url, controller_fingerprint)
        host = os.environ.get("DISPLAY_AGENT_HOST", "127.0.0.1")
        port = int(os.environ.get("DISPLAY_AGENT_PORT", "8781"))
        cert, key, fingerprint = ensure_certificate(directory, "agent", host)
        state = AgentState(directory, adapter)
        state.agent_url = f"https://{host}:{port}"
        state.agent_fingerprint = fingerprint
        state.public_url = agent_public_url
        state.remote_url = remote_url
        state.controller_url = (controller_url or
                                f"https://{os.environ.get('DISPLAY_PUBLIC_HOST', '127.0.0.1')}:8780")
        adapter.set_state(state)
        if remote_url:
            try:
                from .remote_v2_link import NegotiatingRemoteLink
            except ImportError:
                raise SystemExit("DISPLAY_REMOTE_URL requires the simple_websocket package "
                                 "(python3-simple-websocket)") from None
            remote_link = NegotiatingRemoteLink(state, remote_url, enrolment_token)
            remote_link.start()
        if discovery_socket:
            try:
                announcement = AgentAnnouncement(
                    discovery_socket, state.agent_id, host, port, fingerprint,
                    {name: bool(display.get("paired"))
                     for name, display in state.displays.items()
                     if display.get("connected")},
                    os.environ.get("DISPLAY_AGENT_NAME", ""))
            except (OSError, ValueError) as error:
                print(f"Display announcement unavailable: {error}", flush=True)
        servers.append(serve(create_agent_app(state), "0.0.0.0", port, cert, key))
        servers.append(serve(create_agent_metrics_app(state), "127.0.0.1",
                             int(os.environ.get("DISPLAY_AGENT_METRICS_PORT", "8783"))))
        print(f"Agent: {state.agent_url} | TLS SHA-256: {fingerprint}", flush=True)

        def health_loop():
            while True:
                if announcement:
                    try:
                        announcement.refresh({name: bool(display.get("paired"))
                                              for name, display in state.displays.items()
                                              if display.get("connected")})
                    except OSError as error:
                        print(f"Display announcement refresh failed: {error}", flush=True)
                for name in list(state.displays):
                    try:
                        state.health_check(name)
                    except Exception as error:
                        print(f"Health check failed for {name}: {error}", flush=True)
                time.sleep(10)

        threading.Thread(target=health_loop, daemon=True, name="health").start()
    try:
        if role in ("client", "both"):
            return app.exec()
        while True:
            time.sleep(3600)
    except KeyboardInterrupt:
        pass
    finally:
        if remote_link:
            remote_link.stop()
        if announcement:
            announcement.close()
        if discovery:
            discovery.close()
        if discovery_socket:
            discovery_socket.close()
        if mqtt_bridge:
            mqtt_bridge.stop()
        for server in servers:
            server.shutdown()
            if server is relay_server:
                server.server_close()


if __name__ == "__main__":
    configure_logging()
    raise SystemExit(main())
