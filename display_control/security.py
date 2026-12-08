"""Client address behind a declared proxy, and in-memory limits on failed attempts."""

from __future__ import annotations

import hashlib
import ipaddress
import logging
import math
import threading
import time
from collections import OrderedDict, deque
from collections.abc import Callable, Mapping, Sequence

AUTH_LOG = logging.getLogger("display_control.auth")
# Without a handler, Python prints WARNING records to stderr on its own: a process that
# has not called configure_logging() (tests, reset-totp) stays quiet.
AUTH_LOG.addHandler(logging.NullHandler())


def token_hash(token: str) -> str:
    """Only this is stored: a copy of the database does not hold usable tokens."""
    return hashlib.sha256(token.encode()).hexdigest()

Network = ipaddress.IPv4Network | ipaddress.IPv6Network


def parse_trusted_proxies(value: str) -> list[Network]:
    networks = []
    for item in value.split(","):
        item = item.strip()
        if not item:
            continue
        try:
            networks.append(ipaddress.ip_network(item, strict=False))
        except ValueError:
            raise SystemExit(f"DISPLAY_TRUSTED_PROXIES must list IP addresses or CIDR "
                             f"networks separated by commas (invalid: {item[:64]!r})") from None
    return networks


def parse_session_hours(value: str) -> int:
    value = value.strip() or "12"
    if not value.isdigit() or not 1 <= int(value) <= 168:
        raise SystemExit("DISPLAY_SESSION_HOURS must be a whole number of hours "
                         "between 1 and 168")
    return int(value)


def _trusted(address: ipaddress.IPv4Address | ipaddress.IPv6Address,
             trusted_proxies: Sequence[Network]) -> bool:
    return any(address in network for network in trusted_proxies)


def client_ip(remote_addr: str, headers: Mapping[str, str],
              trusted_proxies: Sequence[Network], header_name: str) -> str:
    """The header is believed only from a declared proxy: anyone else could forge it."""
    try:
        peer = ipaddress.ip_address(remote_addr)
    except ValueError:
        return remote_addr
    if not _trusted(peer, trusted_proxies):
        return remote_addr
    value = headers.get(header_name)
    if value is None:
        AUTH_LOG.warning("auth event=client_ip_header_missing header=%s peer=%s",
                         header_name, remote_addr)
        return remote_addr
    for item in reversed(value.split(",")):
        try:
            address = ipaddress.ip_address(item.strip())
        except ValueError:
            continue
        if not _trusted(address, trusted_proxies):
            return str(address)
    AUTH_LOG.warning("auth event=client_ip_header_invalid header=%s peer=%s value=%r",
                     header_name, remote_addr, value[:64])
    return remote_addr


class AttemptLimiter:
    """Per IP: at most 10 failures in 10 minutes. Per (account, IP) pair: from 5 failures
    in 15 minutes, an exponential delay capped at 60 s. Per account, whatever the IP: a
    fixed 60 s delay only from 100 failures in 15 minutes. Keying the exponential delay on
    the pair means failures sent from other addresses cannot keep the owner locked out."""

    IP_WINDOW = 600
    IP_MAX_FAILURES = 10
    ACCOUNT_WINDOW = 900
    PAIR_FREE_FAILURES = 5
    MAX_DELAY = 60
    # 2**6 already exceeds the cap: older failures cannot change the delay.
    PAIR_KEPT_FAILURES = PAIR_FREE_FAILURES + 6
    ACCOUNT_MAX_FAILURES = 100

    def __init__(self, clock: Callable[[], float] = time.monotonic, max_keys: int = 10_000):
        self._clock = clock
        self._max_keys = max_keys
        self._lock = threading.Lock()
        self._failures: OrderedDict[tuple[str, ...], deque[float]] = OrderedDict()

    def _recent(self, key: tuple[str, ...], now: float) -> list[float]:
        window = self.IP_WINDOW if key[0] == "ip" else self.ACCOUNT_WINDOW
        return [moment for moment in self._failures.get(key, ()) if moment > now - window]

    def retry_after(self, ip: str, account: str | None = None) -> int:
        with self._lock:
            now = self._clock()
            wait = 0.0
            recent = self._recent(("ip", ip), now)
            if len(recent) >= self.IP_MAX_FAILURES:
                wait = recent[-self.IP_MAX_FAILURES] + self.IP_WINDOW - now
            if account is not None:
                recent = self._recent(("pair", account, ip), now)
                if len(recent) >= self.PAIR_FREE_FAILURES:
                    delay = min(2 ** (len(recent) - self.PAIR_FREE_FAILURES), self.MAX_DELAY)
                    wait = max(wait, recent[-1] + delay - now)
                recent = self._recent(("account", account), now)
                if len(recent) >= self.ACCOUNT_MAX_FAILURES:
                    wait = max(wait, recent[-1] + self.MAX_DELAY - now)
            return max(0, math.ceil(wait))

    def record_failure(self, ip: str, account: str | None = None) -> None:
        with self._lock:
            now = self._clock()
            self._purge(now)
            self._append(("ip", ip), now, self.IP_MAX_FAILURES)
            if account is not None:
                self._append(("pair", account, ip), now, self.PAIR_KEPT_FAILURES)
                self._append(("account", account), now, self.ACCOUNT_MAX_FAILURES)

    def record_success(self, account: str, ip: str) -> None:
        """Clears the pair only: neither the IP limit nor the account-wide count."""
        with self._lock:
            self._failures.pop(("pair", account, ip), None)

    def size(self) -> int:
        with self._lock:
            return len(self._failures)

    def _append(self, key: tuple[str, ...], now: float, kept: int) -> None:
        failures = self._failures.pop(key, None) or deque(maxlen=kept)
        failures.append(now)
        self._failures[key] = failures
        while len(self._failures) > self._max_keys:
            self._failures.popitem(last=False)

    def _purge(self, now: float) -> None:
        for key in [key for key in self._failures if not self._recent(key, now)]:
            del self._failures[key]
