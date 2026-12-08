"""Politique du relais (lot 4) : lecture stricte d'une entrée de `relay.json`, classement des
adresses, cibles de requête et redirections. Partagée par l'agent, qui l'applique à chaque
requête, et par le contrôleur, qui revalide l'annonce d'un agent avec le même analyseur.

Ce module ne résout aucun nom et n'ouvre aucune connexion. Ses erreurs ne portent qu'un
vocabulaire fixe (nom de champ, code `relay_error`, classe d'adresse), jamais une valeur reçue :
elles finissent dans des journaux où un chemin ou une adresse peuvent être un secret.
"""

from __future__ import annotations

import ipaddress
import re
import unicodedata
from dataclasses import dataclass
from urllib.parse import unquote_to_bytes, urljoin

MAX_TARGET_BYTES = 2048
MAX_LABEL_CHARS = 100
SAFE_METHODS = frozenset({"GET", "HEAD"})
# API de l'agent, du contrôleur, leurs métriques et le listener du relais (C11) : refusés quelle
# que soit l'adresse, pour qu'une ressource ne vise jamais l'agent ni le relais lui-même (B4).
DEFAULT_CONTROL_PORTS = frozenset({8780, 8781, 8782, 8783, 8784})
_CONTROL_PORT_VARIABLES = ("DISPLAY_SERVER_PORT", "DISPLAY_AGENT_PORT",
                           "DISPLAY_SERVER_METRICS_PORT", "DISPLAY_AGENT_METRICS_PORT",
                           "DISPLAY_RELAY_PORT")
_DEFAULT_PORTS = {"http": 80, "https": 443}


def _networks(*texts: str) -> tuple:
    return tuple(ipaddress.ip_network(text) for text in texts)


DEFAULT_NETWORKS = _networks("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7")
_LOOPBACK = _networks("127.0.0.0/8", "::1/128")
# Refusées même si `networks` ou `allow_loopback` les couvrent. Le bloc réservé `::/8` contient
# les formes IPv4-compatible (`::a.b.c.d`), IPv4-traduite et NAT64 (`64:ff9b::/96`,
# `64:ff9b:1::/48`) : aucune n'est une cible LAN, le bloc entier est refusé sans être déballé.
_ALWAYS_DENIED = (
    (_networks("0.0.0.0/8", "::/128"), "unspecified"),
    (_networks("169.254.0.0/16", "fe80::/10"), "link_local"),
    (_networks("100.100.100.200/32", "192.0.0.192/32", "168.63.129.16/32",
               "fd00:ec2::254/128"), "metadata"),
    (_networks("224.0.0.0/4", "ff00::/8"), "multicast"),
    (_networks("240.0.0.0/4", "fec0::/10", "::/8"), "reserved"),
)
_IPV4_MAPPED = ipaddress.ip_network("::ffff:0:0/96")

_FIELDS = frozenset({"id", "label", "url", "paths", "methods", "allow_loopback", "networks",
                     "tls_fingerprint"})
_ID = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
_BIDI = frozenset("؜‎‏‪‫‬‭‮⁦⁧⁨⁩")
_VISIBLE_ASCII = re.compile(r"[\x21-\x7e]+")
_URL = re.compile(r"([A-Za-z]+)://([^/?]*)(.*)")
_DOTTED = re.compile(r"[0-9.]+")
_LABEL = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?")
# Une dernière étiquette décimale ou 0x-hexadécimale fait lire le nom comme une IPv4 par les
# résolveurs (`0x7f.1`, `127.1`), différemment selon la libc (spike §2.2).
_NUMERIC_LABEL = re.compile(r"[0-9]+|0x[0-9a-f]*")
_PORT = re.compile(r":[0-9]{1,5}")
_CIDR = re.compile(r"[0-9a-fA-F:.]+/[0-9]{1,3}")
_SHA256 = re.compile(r"[0-9a-fA-F]{64}")
_PATH_PREFIX = re.compile(r"/[A-Za-z0-9._~!$&'()*+,=:/-]*")
# ASCII visible tel que l'envoient les navigateurs, sauf `"`, `#`, `<`, `>`, `\` ; `%` seulement
# comme échappement valide.
_TARGET = re.compile(r"(?:[!$&-;=?-\[\]-~]|%[0-9A-Fa-f]{2})*")
_ENCODED_SEPARATOR = re.compile(r"%(?:2[fF]|5[cC]|00)")
_DOUBLE_ENCODED = re.compile(r"%(?:2[eEfF]|5[cC]|00)")
_CONTROL = re.compile(r"[\x00-\x1f\x7f-\x9f]")


class InvalidResource(ValueError):
    """Entrée de `relay.json` (ou annonce) refusée ; `field` nomme le champ fautif."""

    def __init__(self, field: str):
        super().__init__(field)
        self.field = field


class RelayError(Exception):
    """Requête relayée refusée : `code` est un code `relay_error` de la liste fermée (spec §3.5),
    `reason` une classe journalisable comme `loopback` ou `outside_paths`."""

    def __init__(self, code: str, reason: str = ""):
        super().__init__(code)
        self.code = code
        self.reason = reason or code


@dataclass(frozen=True)
class Resource:
    id: str
    label: str
    scheme: str
    host: str
    port: int
    start: str
    paths: tuple[str, ...]
    methods: frozenset[str]
    allow_loopback: bool
    networks: tuple
    tls_fingerprint: str

    @property
    def address(self) -> ipaddress.IPv4Address | ipaddress.IPv6Address | None:
        """Adresse littérale déclarée, ou None quand l'hôte est un nom à résoudre."""
        try:
            return ipaddress.ip_address(self.host)
        except ValueError:
            return None

    @property
    def host_header(self) -> str:
        host = f"[{self.host}]" if ":" in self.host else self.host
        return host if self.port == _DEFAULT_PORTS[self.scheme] else f"{host}:{self.port}"

    @property
    def origin(self) -> str:
        return f"{self.scheme}://{self.host_header}"


def control_ports(environ) -> frozenset[int]:
    """Ports de l'agent et d'un contrôleur sur le même hôte, lus dans les mêmes variables que
    `__main__`. Les ports par défaut restent refusés quand une variable en déplace un."""
    return DEFAULT_CONTROL_PORTS | {int(environ[name]) for name in _CONTROL_PORT_VARIABLES
                                    if name in environ}


def parse_resource(entry, *, control_ports: frozenset[int]) -> Resource:
    if not isinstance(entry, dict):
        raise InvalidResource("fields")
    if "methods_by_path" in entry:
        # Q6 reste ouverte : accepter un POST par chemin la trancherait (note d'autorisation).
        raise InvalidResource("methods_by_path")
    if not set(entry) <= _FIELDS:
        raise InvalidResource("fields")
    resource_id = entry.get("id")
    if not isinstance(resource_id, str) or not _ID.fullmatch(resource_id):
        raise InvalidResource("id")
    scheme, host, port, start = _declared_url(entry.get("url"))
    if port in control_ports:
        raise InvalidResource("url")
    allow_loopback = entry.get("allow_loopback", False)
    if not isinstance(allow_loopback, bool):
        raise InvalidResource("allow_loopback")
    fingerprint = entry.get("tls_fingerprint", "")
    if not isinstance(fingerprint, str) or (fingerprint and (
            scheme != "https" or not _SHA256.fullmatch(fingerprint))):
        raise InvalidResource("tls_fingerprint")
    resource = Resource(
        id=resource_id, label=_label(entry.get("label", ""), resource_id), scheme=scheme,
        host=host, port=port, start=start, paths=_paths(entry.get("paths", ["/"])),
        methods=_methods(entry.get("methods", ["GET", "HEAD"])), allow_loopback=allow_loopback,
        networks=_declared_networks(entry.get("networks", [])),
        tls_fingerprint=fingerprint.lower())
    try:
        check_target(resource, start)
        # Un littéral que toute requête refuserait est une erreur de configuration : échec au
        # chargement, et le contrôleur écarte de même l'annonce.
        if resource.address is not None:
            check_address(resource, resource.address)
    except RelayError:
        raise InvalidResource("url") from None
    return resource


def _label(value, default: str) -> str:
    if not isinstance(value, str) or len(value) > MAX_LABEL_CHARS:
        raise InvalidResource("label")
    cleaned = "".join(char for char in value
                      if char not in _BIDI and unicodedata.category(char) != "Cc")
    return cleaned or default


def _declared_url(value) -> tuple[str, str, int, str]:
    # Refuser plutôt que nettoyer : `urlsplit` supprime les blancs et met le schéma en minuscules
    # sans rien dire (spike §2.2).
    if (not isinstance(value, str) or len(value) > MAX_TARGET_BYTES or
            not _VISIBLE_ASCII.fullmatch(value) or any(char in value for char in "\\@#")):
        raise InvalidResource("url")
    try:
        return _split_url(value, exact_scheme=True)
    except ValueError:
        raise InvalidResource("url") from None


def _split_url(value: str, exact_scheme: bool) -> tuple[str, str, int, str]:
    match = _URL.fullmatch(value)
    if not match:
        raise ValueError("url")
    scheme = match[1] if exact_scheme else match[1].lower()
    if scheme not in _DEFAULT_PORTS:
        raise ValueError("scheme")
    host, port = _authority(match[2], scheme)
    target = match[3] if match[3].startswith("/") else "/" + match[3]
    return scheme, host, port, target


def _authority(authority: str, scheme: str) -> tuple[str, int]:
    if authority.startswith("["):
        text, bracket, rest = authority[1:].partition("]")
        # Un identifiant de zone (`%25eth0`) désigne une interface locale : jamais une cible.
        if not bracket or "%" in text:
            raise ValueError("host")
        host = str(ipaddress.IPv6Address(text))
    else:
        text, colon, port_text = authority.partition(":")
        rest = colon + port_text
        host = _host(text)
    if not rest:
        return host, _DEFAULT_PORTS[scheme]
    if not _PORT.fullmatch(rest) or not 1 <= int(rest[1:]) <= 65535:
        raise ValueError("port")
    return host, int(rest[1:])


def _host(text: str) -> str:
    if _DOTTED.fullmatch(text):
        # `IPv4Address` n'accepte que la forme décimale pointée canonique : ni octal, ni
        # hexadécimal, ni forme courte.
        return str(ipaddress.IPv4Address(text))
    name = text.lower()
    labels = (name[:-1] if name.endswith(".") else name).split(".")
    if (len(name) > 253 or not all(_LABEL.fullmatch(label) for label in labels) or
            _NUMERIC_LABEL.fullmatch(labels[-1])):
        raise ValueError("host")
    return name


def _paths(value) -> tuple[str, ...]:
    if not isinstance(value, list) or not value:
        raise InvalidResource("paths")
    for path in value:
        if (not isinstance(path, str) or len(path) > MAX_TARGET_BYTES or
                not _PATH_PREFIX.fullmatch(path) or
                (path != "/" and (path.endswith("/") or "//" in path)) or
                any(segment in (".", "..") for segment in path.split("/"))):
            raise InvalidResource("paths")
    return tuple(value)


def _methods(value) -> frozenset[str]:
    if (not isinstance(value, list) or not value or
            not all(isinstance(method, str) for method in value) or
            len(set(value)) != len(value) or not set(value) <= SAFE_METHODS):
        raise InvalidResource("methods")
    return frozenset(value)


def _declared_networks(value) -> tuple:
    if not isinstance(value, list):
        raise InvalidResource("networks")
    if not value:
        return DEFAULT_NETWORKS
    networks = []
    for text in value:
        if not isinstance(text, str) or not _CIDR.fullmatch(text):
            raise InvalidResource("networks")
        try:
            network = ipaddress.ip_network(text, strict=True)
        except ValueError:
            raise InvalidResource("networks") from None
        # `/0` ferait de la liste d'autorisation un proxy ouvert (audit B2).
        if network.prefixlen == 0:
            raise InvalidResource("networks")
        networks.append(network)
    return tuple(networks)


def check_address(resource: Resource, address) -> None:
    """Refuser une adresse (déclarée ou résolue) que la ressource n'a pas le droit d'atteindre.

    Chaque vue de l'adresse doit passer : une IPv6 qui embarque une IPv4 (6to4, serveur et
    client Teredo) est jugée sur l'IPv6 *et* sur chaque IPv4 extraite, car les drapeaux seuls ne
    voient pas que `2002:7f00:1::` est 127.0.0.1 (B2). Une IPv6 « IPv4-mappée » n'est qu'une
    notation de son IPv4.
    """
    if isinstance(address, ipaddress.IPv6Address) and address.scope_id is not None:
        raise RelayError("target_denied", "link_local")
    if isinstance(address, ipaddress.IPv6Address) and address in _IPV4_MAPPED:
        views = [(address.ipv4_mapped, True)]
    elif isinstance(address, ipaddress.IPv6Address):
        embedded = ((address.sixtofour,) if address.sixtofour else ()) + (address.teredo or ())
        views = [(address, False)] + [(ipv4, True) for ipv4 in embedded]
    else:
        views = [(address, False)]
    # Refus absolus d'abord, pour que la classe journalisée soit la plus parlante.
    to_match = []
    for view, is_embedded in views:
        if any(view in network for network in _LOOPBACK):
            # L'hôte lui-même seulement, écrit tel quel, et seulement si la ressource l'ouvre (B4).
            if is_embedded or not resource.allow_loopback:
                raise RelayError("target_denied", "loopback")
            continue
        for networks, reason in _ALWAYS_DENIED:
            if any(view in network for network in networks):
                raise RelayError("target_denied", reason)
        to_match.append(view)
    for view in to_match:
        if not any(view in network for network in resource.networks):
            raise RelayError("target_denied", "outside_networks")


def check_method(resource: Resource, method) -> None:
    if not isinstance(method, str) or method not in resource.methods:
        raise RelayError("method_not_allowed")


def check_target(resource: Resource, target) -> str:
    """Valider une cible de requête brute (`RAW_URI` : chemin et requête, jamais un chemin déjà
    décodé) et la rendre inchangée : les octets envoyés à la cible sont ceux qui ont été vérifiés.
    """
    if (not isinstance(target, str) or len(target) > MAX_TARGET_BYTES or
            not target.startswith("/") or target.startswith("//") or
            not _TARGET.fullmatch(target)):
        raise RelayError("bad_request")
    path = target.split("?", 1)[0]
    if "@" in path or _ENCODED_SEPARATOR.search(path):
        raise RelayError("bad_request")
    # Décodé une fois, comme le fera le serveur cible ; un second décodage est refusé, pas fait.
    try:
        decoded = unquote_to_bytes(path).decode("utf-8")
    except UnicodeDecodeError:
        raise RelayError("bad_request") from None
    if "@" in decoded or _CONTROL.search(decoded) or _DOUBLE_ENCODED.search(decoded):
        raise RelayError("bad_request")
    segments = decoded[1:].split("/")
    # `..;` et `.;` sont des segments point pour les serveurs qui lisent `;` comme paramètre.
    if any(segment.split(";", 1)[0] in (".", "..") for segment in segments):
        raise RelayError("bad_request")
    if not any(_under(segments, prefix) for prefix in resource.paths):
        raise RelayError("target_denied", "outside_paths")
    return target


def _under(segments: list[str], prefix: str) -> bool:
    if prefix == "/":
        return True
    wanted = prefix[1:].split("/")
    return segments[:len(wanted)] == wanted


def rewrite_location(resource: Resource, request_target: str, location) -> str:
    """Réécrire une redirection de la cible en `/chemin?requête` relatif de la même ressource,
    ou la refuser.

    La redirection n'est jamais suivie : le navigateur suit le saut relatif, qui repasse par
    toute la politique, DNS compris. La valeur rendue est vérifiée comme une cible de requête :
    elle ne peut ni commencer par `//` ni contenir de barre oblique inverse ou de blanc (B1).
    """
    if (not isinstance(location, str) or not _VISIBLE_ASCII.fullmatch(location) or
            any(char in location for char in "\\@#")):
        raise RelayError("redirect_refused")
    joined = urljoin(resource.origin + request_target, location)
    try:
        scheme, host, port, target = _split_url(joined, exact_scheme=False)
        if (scheme, host, port) != (resource.scheme, resource.host, resource.port):
            raise ValueError("origin")
        return check_target(resource, target)
    except (ValueError, RelayError):
        raise RelayError("redirect_refused") from None
