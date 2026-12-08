"""Account-bound recovery codes stored only as HMAC-SHA256 digests.

The canonical form is eight uppercase ASCII characters from ``CODE_ALPHABET``.
Consumption also accepts lowercase, ASCII whitespace and one central hyphen
(``ABCD-EFGH``). Authentication, reauthentication and attempt limits belong to
the caller. Writes require an already open transaction and never commit it.
"""

from __future__ import annotations

import hashlib
import hmac
import secrets
import sqlite3

from .remote import CODE_ALPHABET, CODE_LENGTH


_CODE_COUNT = 10
_DOMAIN = b"display-control/recovery-code/v1\0"
_ASCII_WHITESPACE = " \t\r\n\v\f"


def _account_bytes(user_id: str) -> bytes:
    if not isinstance(user_id, str) or not user_id:
        raise ValueError("a non-empty account id is required")
    try:
        return user_id.encode("utf-8")
    except UnicodeEncodeError:
        raise ValueError("a valid account id is required") from None


def _write_context(db: sqlite3.Connection, user_id: str, key: bytes, now: int) -> bytes:
    account = _account_bytes(user_id)
    if not isinstance(key, bytes) or len(key) < 32:
        raise ValueError("the recovery key must contain at least 32 bytes")
    if (not isinstance(now, int) or isinstance(now, bool) or
            not 0 <= now < 2 ** 63):
        raise ValueError("a non-negative SQLite timestamp is required")
    if not db.in_transaction:
        raise ValueError("recovery code writes require an open caller transaction")
    return account


def _canonical_code(code: str) -> str | None:
    if not isinstance(code, str) or not code.isascii():
        return None
    canonical = "".join(char for char in code if char not in _ASCII_WHITESPACE).upper()
    if len(canonical) == CODE_LENGTH + 1 and canonical[CODE_LENGTH // 2] == "-":
        canonical = canonical[:CODE_LENGTH // 2] + canonical[CODE_LENGTH // 2 + 1:]
    if len(canonical) != CODE_LENGTH or any(char not in CODE_ALPHABET for char in canonical):
        return None
    return canonical


def _digest(account: bytes, key: bytes, code: str) -> str:
    # A domain tag and a byte-length prefix make the account/code binding unambiguous.
    message = _DOMAIN + len(account).to_bytes(4, "big") + account + code.encode("ascii")
    return hmac.new(key, message, hashlib.sha256).hexdigest()


def replace_codes(db: sqlite3.Connection, user_id: str, key: bytes, *, now: int) -> tuple[str, ...]:
    """Replace one account's set and return ten plaintext codes only to this caller.

    A savepoint keeps the previous set intact if insertion fails and the caller
    catches the error. Releasing it leaves the caller's transaction open, so a
    later rollback restores the previous set together with its other changes.
    ``now`` is validated for the same write contract as ``consume_code``; newly
    generated codes have no use timestamp.
    """
    account = _write_context(db, user_id, key, now)
    db.execute("SAVEPOINT recovery_codes_replace")
    try:
        previous = {row[0] for row in db.execute(
            "SELECT code_hmac FROM recovery_codes WHERE user_id=?", (user_id,)
        )}
        codes = []
        digests = set()
        while len(codes) < _CODE_COUNT:
            code = "".join(secrets.choice(CODE_ALPHABET) for _ in range(CODE_LENGTH))
            digest = _digest(account, key, code)
            if digest in previous or digest in digests:
                continue
            codes.append(code)
            digests.add(digest)
        db.execute("DELETE FROM recovery_codes WHERE user_id=?", (user_id,))
        db.executemany("INSERT INTO recovery_codes (user_id, code_hmac, used_at) VALUES (?, ?, NULL)",
                       ((user_id, digest) for digest in digests))
    except BaseException:
        db.execute("ROLLBACK TO SAVEPOINT recovery_codes_replace")
        db.execute("RELEASE SAVEPOINT recovery_codes_replace")
        raise
    db.execute("RELEASE SAVEPOINT recovery_codes_replace")
    return tuple(codes)


def consume_code(db: sqlite3.Connection, user_id: str, key: bytes, code: str, *, now: int) -> bool:
    """Atomically mark a valid unused code as used without committing the caller's work."""
    account = _write_context(db, user_id, key, now)
    canonical = _canonical_code(code)
    if canonical is None:
        return False
    result = db.execute("""UPDATE recovery_codes SET used_at=?
        WHERE user_id=? AND code_hmac=? AND used_at IS NULL""",
                        (now, user_id, _digest(account, key, canonical)))
    return result.rowcount == 1


def remaining_codes(db: sqlite3.Connection, user_id: str) -> int:
    """Return the account's unused count without starting or ending a transaction."""
    _account_bytes(user_id)
    return db.execute("SELECT COUNT(*) FROM recovery_codes WHERE user_id=? AND used_at IS NULL",
                      (user_id,)).fetchone()[0]
