"""Workspace-scoped relay administration, with no capability in rendered markup.

The HTTP facade is constructed after the admin application. Readiness therefore
belongs to each request, not to this component's construction. The service owns
all persistence; the dashboard only uses its public projections and commands.
"""

from __future__ import annotations

import html
import ipaddress
import json
import re
import unicodedata
from dataclasses import dataclass, field
from urllib.parse import quote, unquote, urlsplit

from flask import g, request

from .common import DisplayError
from .relay_front import validate_relay_domain
from .relay_policy import DEFAULT_NETWORKS
from .relay_protocol import BROKER_CAPABILITY, PROVIDE_CAPABILITY

_BIDI = frozenset("؜‎‏‪‫‬‭‮⁦⁧⁨⁩")
_HOST_LABEL = re.compile(r"[a-z2-7]{16}")


def _clean(value):
    return "".join(char for char in str(value)
                   if char not in _BIDI and unicodedata.category(char) != "Cc")


def _escaped(value):
    return html.escape(_clean(value), quote=True)


def _values(value):
    return value if isinstance(value, (list, tuple)) else [value]


def _list(value):
    return ", ".join(_escaped(item) for item in _values(value))


def _navigable(row):
    if row.get("transport") != "remote":
        return False
    if row.get("protocol_major") != 2:
        return True
    try:
        capabilities = json.loads(row.get("capabilities") or "[]")
    except (TypeError, ValueError):
        return False
    return isinstance(capabilities, list) and "content.navigate" in capabilities


def _broader_networks(networks):
    for value in networks:
        try:
            network = ipaddress.ip_network(value)
        except (TypeError, ValueError):
            return True
        if not any(network.version == default.version and network.subnet_of(default)
                   for default in DEFAULT_NETWORKS):
            return True
    return False


def _bootstrap_host(url):
    """Return (is_bootstrap, host) without requiring a current resource or domain.

    Old stored navigation must stay private after revocation and domain changes.
    A malformed authority must not turn a recognisable bootstrap into visible
    text either, so there is a conservative fallback when URL parsing fails.
    """
    if not isinstance(url, str) or "#" not in url:
        return False, ""
    prefix = url.partition("#")[0]
    try:
        parts = urlsplit(prefix)
        return unquote(parts.path).rstrip("/") == "/_relay/enter", parts.hostname or ""
    except ValueError:
        path = unquote(prefix.partition("?")[0])
        return path.rstrip("/").endswith("/_relay/enter"), ""


@dataclass(frozen=True)
class RelayDashboardView:
    html: str = ""
    _labels: dict = field(default_factory=dict, repr=False)

    def present_url(self, url):
        """Return raw caption and form value; the caller escapes both contexts."""
        bootstrap, host = _bootstrap_host(url)
        if not bootstrap:
            return url, url
        label = self._labels.get(host.split(".", 1)[0])
        caption = "Ressource relayée" + (f" · {label}" if label else "")
        return caption, ""


class RelayDashboard:
    def __init__(self, controller, check_admin, csrf, done):
        self.controller = controller
        self.check_admin = check_admin
        self.csrf = csrf
        self.done = done

    def _runtime(self):
        hub = self.controller.remote
        if not hub.relay_enabled:
            return None
        try:
            domain = validate_relay_domain(getattr(hub, "relay_domain", ""))
        except ValueError:
            return None
        return (hub, hub.relay_service, domain) if domain else None

    def _required(self):
        runtime = self._runtime()
        if runtime is None:
            raise DisplayError("relay_unavailable", 503)
        return runtime

    def register(self, app):
        @app.post("/relay/<resource_key>/enable", endpoint="relay_enable")
        def enable(resource_key):
            self.check_admin()
            _, service, _ = self._required()
            service.enable(g.workspace_id, resource_key, request.form.get("digest", ""))
            return self._done(resource_key, f"{self._name(service, resource_key)} est activée.")

        @app.post("/relay/<resource_key>/disable", endpoint="relay_disable")
        def disable(resource_key):
            self.check_admin()
            _, service, _ = self._required()
            service.disable(g.workspace_id, resource_key)
            return self._done(resource_key, f"{self._name(service, resource_key)} est désactivée.")

        @app.post("/relay/<resource_key>/assign", endpoint="relay_assign")
        def assign(resource_key):
            self.check_admin()
            hub, service, domain = self._required()
            workspace = g.workspace_id
            screen_id = request.form.get("screen_id", "")
            # The hub lock serializes the fresh grant with the persisted URL.
            # The controller's lock must never enclose a call into the hub.
            with hub.lock:
                resource = next((row for row in service.resources(workspace)
                                 if row["id"] == resource_key), None)
                if resource is None:
                    raise DisplayError("relay_resource_unknown", 404)
                screen = self._screen(workspace, screen_id)
                if not _navigable(screen):
                    raise DisplayError("relay_navigation_required", 400)
                label = resource["host_label"]
                if not isinstance(label, str) or _HOST_LABEL.fullmatch(label) is None:
                    raise DisplayError("relay_unavailable", 503)
                capability = service.assign(workspace, resource_key, screen_id)
                bootstrap = f"https://{label}.{domain}/_relay/enter#{capability}"
                try:
                    self.controller.command(workspace, screen_id, "url", bootstrap)
                except Exception:
                    # The new nonce replaces the old grant. Do not resurrect
                    # that grant when navigation fails; revoke the new one.
                    try:
                        service.unassign(workspace, resource_key, screen_id)
                    except Exception:
                        raise DisplayError("relay_navigation_failed", 503) from None
                    raise DisplayError("relay_navigation_failed", 503) from None
                return self._done(resource_key, f"{self._name(service, resource_key)} est envoyée à "
                                  f"« {_clean(screen['label'])} ».", queued=not hub.online(screen_id))

        @app.post("/relay/<resource_key>/unassign", endpoint="relay_unassign")
        def unassign(resource_key):
            self.check_admin()
            hub, service, _ = self._required()
            with hub.lock:
                screen_id = request.form.get("screen_id", "")
                screen = self._screen(g.workspace_id, screen_id)
                service.unassign(g.workspace_id, resource_key, screen_id)
            return self._done(resource_key, f"{self._name(service, resource_key)} n’est plus accessible "
                              f"depuis « {_clean(screen['label'])} ».")

    def _name(self, service, resource_key):
        label = next((_clean(row["definition"]["label"]) for row in service.resources(g.workspace_id)
                      if row["id"] == resource_key), "")
        return f"La ressource « {label} »"

    def _done(self, resource_key, text, *, queued=False):
        return self.done(f"relay:{resource_key}", text, queued=queued, status=303)

    def _screen(self, workspace, screen_id):
        screen = next((row for row in self.controller.rows(workspace)
                       if row["id"] == screen_id and row["transport"] == "remote"), None)
        if screen is None:
            # Missing and foreign screens share the same failure.
            raise DisplayError("relay_remote_required", 400)
        return screen

    def _owners(self, hub, owner_ids):
        states = {}
        with hub.lock:
            for owner in owner_ids:
                link = hub._links.get(owner)
                online = link is not None and not link.retired and hub.online(owner)
                docker = link.docker if link is not None else None
                capable = (docker is not None and not docker.opening
                           and PROVIDE_CAPABILITY in docker.hello.connection_capabilities
                           and BROKER_CAPABILITY in docker.controller_capabilities)
                states[owner] = "offline" if not online else "ready" if capable else "unsupported"
        return states

    def view(self, workspace_id, rows, feedback_at=lambda place: ""):
        runtime = self._runtime()
        if runtime is None:
            return RelayDashboardView()
        hub, service, _ = runtime
        resources = service.resources(workspace_id)
        assignments = service.assignments(workspace_id)
        screens = {row["id"]: row for row in rows}
        eligible = [row for row in rows if _navigable(row)]
        owners = self._owners(hub, {row["owner_id"] for row in resources})
        labels = {row["host_label"]: _clean(row["definition"]["label"]) for row in resources}
        groups = {}
        for resource in resources:
            groups.setdefault(resource["owner_id"], []).append(resource)
        content = []
        for owner_id, entries in groups.items():
            owner = screens.get(owner_id, {})
            owner_name = _escaped(owner.get("label") or "Agent distant")
            status = {"offline": "Agent hors ligne", "ready": "Agent en ligne",
                      "unsupported": "Mettez à jour l’agent pour activer le partage de ressources."}[owners[owner_id]]
            content.append(f'<div class="panel"><div class="panel-head"><div>'
                           f'<span class="eyebrow">Agent distant</span><h3>{owner_name}</h3>'
                           f'</div></div><p class="muted" role="status">{status}</p>')
            for resource in entries:
                content.append(self._resource_html(
                    resource, eligible, assignments, screens, feedback_at(f"relay:{resource['id']}")))
            content.append("</div>")
        if not resources:
            content.append('<p class="muted">Aucune ressource annoncée. Pour partager une ressource, '
                           'vérifiez la configuration et mettez à jour votre agent distant.</p>')
        section = ('<section class="discovery-section" aria-labelledby="relay-title">'
                   '<div class="section-head"><div><span class="eyebrow">Relais</span>'
                   '<h2 id="relay-title">Ressources partagées</h2></div></div>'
                   + "".join(content) + "</section>")
        return RelayDashboardView(section, labels)

    def _resource_html(self, resource, eligible, assignments, screens, feedback):
        definition = resource["definition"]
        resource_key = resource["id"]
        action = "/relay/" + quote(_clean(resource_key), safe="")
        digest = resource["announced_digest"]
        changed = bool(resource["approved_digest"]) and resource["approved_digest"] != digest
        enabled = bool(resource["enabled"]) and resource["approved_digest"] == digest
        name = _escaped(definition["label"])
        state, pill = (("Activée", "") if enabled else ("Définition modifiée", "pill-off") if changed
                       else ("À approuver", "pill-neutral"))
        fields = (("Identifiant", _escaped(resource["resource_id"])),
                  ("Schéma", _escaped(definition["scheme"])),
                  ("Hôte", _escaped(definition["host"])),
                  ("Port", _escaped(definition["port"])),
                  ("Page de départ", _escaped(definition["start"])),
                  ("Chemins autorisés", _list(definition["paths"])),
                  ("Méthodes autorisées", _list(definition["methods"])),
                  ("Bouclage autorisé", "Oui" if definition["allow_loopback"] else "Non"),
                  ("Empreinte TLS présente", "Oui" if definition["tls_pinned"] else "Non"))
        networks = _values(definition["networks"]) or [str(network) for network in DEFAULT_NETWORKS]
        details = "".join(f"<dt>{title}</dt><dd>{value}</dd>" for title, value in fields)
        details += f'<dt>Réseaux autorisés</dt><dd>{_list(networks)}</dd>'
        warning = ('<p class="notice notice-warning" role="status">Réseaux élargis : cette ressource autorise '
                   'des réseaux en dehors des plages privées habituelles.</p>'
                   if _broader_networks(networks) else "")
        approval = (f'<form method="post" action="{action}/disable">{self.csrf()}'
                    f'<button class="button button-danger" type="submit" aria-label="Désactiver {name}">Désactiver</button></form>'
                    if enabled else
                    f'<form method="post" action="{action}/enable">{self.csrf()}'
                    f'<input type="hidden" name="digest" value="{_escaped(digest)}">'
                    f'<button class="button button-primary" type="submit" aria-label="Activer {name}">Activer</button></form>')
        options = "".join(f'<option value="{_escaped(row["id"])}">{_escaped(row["label"])}</option>'
                          for row in eligible)
        navigate = (f'<form method="post" action="{action}/assign" class="display-url-form">{self.csrf()}'
                    f'<label>Afficher sur…<select name="screen_id" aria-label="Afficher sur… (ressource {name})" required>{options}</select></label>'
                    f'<button class="button" type="submit" aria-label="Afficher la ressource {name}"{"" if enabled else " disabled"}>'
                    'Afficher la ressource</button></form>' if options else
                    '<p class="muted">Ajoutez un écran distant permettant d’afficher une page.</p>')
        grants = []
        for assignment in assignments:
            if assignment["resource_key"] != resource_key:
                continue
            screen = screens.get(assignment["screen_id"])
            if screen is None:
                continue
            grants.append(f'<form method="post" action="{action}/unassign" class="resource-grant">{self.csrf()}'
                          f'<input type="hidden" name="screen_id" value="{_escaped(screen["id"])}">'
                          f'<span>{_escaped(screen["label"])}</span> '
                          f'<button class="button" type="submit" aria-label="Retirer l’accès de {_escaped(screen["label"])} à {name}">'
                          'Retirer l’accès</button></form>')
        # Approval comes first until it is given: nothing can be shown before.
        approve = f'<div class="display-actions">{approval}</div>'
        controls = navigate + approve if enabled else approve + navigate
        return (f'<article class="display-card resource"><div class="panel-head"><h4>{name}</h4>'
                f'<span class="pill {pill}">{state}</span></div>{feedback}<dl class="resource-facts">{details}</dl>{warning}'
                f'{controls}{"".join(grants)}</article>')
