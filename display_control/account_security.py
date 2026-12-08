"""Atomic second-factor proofs, backup codes and authenticated account changes."""

from __future__ import annotations

import secrets
import json
import threading
from collections import OrderedDict

from werkzeug.security import check_password_hash

from . import totp
from .recovery_codes import consume_code, remaining_codes, replace_codes
from .security import token_hash


class AccountSecurity:
    def __init__(self, controller):
        self.controller = controller
        self._disclosures = OrderedDict()
        self._disclosure_lock = threading.Lock()

    def disclose(self, account, sid, codes):
        """Only an opaque reference goes into the signed browser cookie."""
        reference = secrets.token_urlsafe(32)
        sealed = self.controller.cipher.encrypt(json.dumps(codes).encode())
        now = self.controller.clock()
        with self._disclosure_lock:
            stale = [key for key, value in self._disclosures.items() if value[3] <= now or value[0] == account]
            for key in stale:
                del self._disclosures[key]
            if len(self._disclosures) >= 100:
                self._disclosures.popitem(last=False)
            self._disclosures[reference] = (account, token_hash(sid), sealed, now + 300)
        return reference

    def take_disclosure(self, reference, account, sid):
        with self._disclosure_lock:
            record = self._disclosures.get(reference)
            if record is None or record[0] != account or record[1] != token_hash(sid):
                return ()
            del self._disclosures[reference]
        if record[3] <= self.controller.clock():
            return ()
        return tuple(json.loads(self.controller.cipher.decrypt(record[2])))

    def _forget_disclosures(self, account):
        with self._disclosure_lock:
            for reference in [key for key, value in self._disclosures.items() if value[0] == account]:
                del self._disclosures[reference]

    @staticmethod
    def _user(db, account):
        return db.execute("SELECT * FROM users WHERE id=?", (account,)).fetchone()

    def _factor(self, db, user, code, now):
        if user is None or user["totp_secret"] is None:
            return False
        secret = self.controller.cipher.decrypt(user["totp_secret"]).decode()
        step = totp.verify(secret, code, user["totp_last_step"], now=now)
        if step is not None:
            return db.execute("UPDATE users SET totp_last_step=? WHERE id=? AND totp_last_step<?",
                              (step, user["id"], step)).rowcount == 1
        return consume_code(db, user["id"], self.controller.session_secret, code, now=int(now))

    @staticmethod
    def _end_others(db, account, keep_sid):
        db.execute("DELETE FROM auth_sessions WHERE account=? AND id_hash!=?",
                   (account, token_hash(keep_sid)))
        db.execute("DELETE FROM auth_challenges WHERE account=?", (account,))

    def remaining(self, account):
        with self.controller._db() as db:
            return remaining_codes(db, account)

    def enable_totp(self, account, secret, code, *, keep_sid):
        now = self.controller.clock()
        with self.controller._write() as db:
            user = self._user(db, account)
            if user is None or user["totp_secret"] is not None:
                return None
            step = totp.verify(secret, code, 0, now=now)
            if step is None:
                return None
            db.execute("UPDATE users SET totp_secret=?,totp_last_step=? WHERE id=?",
                       (self.controller.cipher.encrypt(secret.encode()), step, account))
            codes = replace_codes(db, account, self.controller.session_secret, now=int(now))
            self._end_others(db, account, keep_sid)
        return codes

    def finish_challenge(self, challenge, code, ttl_seconds):
        """Consume the proof and create its session in one transaction."""
        now = int(self.controller.clock())
        digest = token_hash(challenge)
        with self.controller._write() as db:
            row = db.execute("SELECT account,attempts FROM auth_challenges "
                             "WHERE id_hash=? AND expires_at>?", (digest, now)).fetchone()
            if row is None or row["attempts"] >= 5:
                return None
            db.execute("UPDATE auth_challenges SET attempts=attempts+1 WHERE id_hash=?", (digest,))
            user = self._user(db, row["account"])
            if not self._factor(db, user, code, now):
                if row["attempts"] + 1 >= 5 or user is None:
                    db.execute("DELETE FROM auth_challenges WHERE id_hash=?", (digest,))
                return None
            db.execute("DELETE FROM auth_challenges WHERE id_hash=?", (digest,))
            sid = secrets.token_urlsafe(24)
            db.execute("INSERT INTO auth_sessions (id_hash,account,created_at,expires_at) VALUES (?,?,?,?)",
                       (token_hash(sid), user["id"], now, now + ttl_seconds))
        return user["id"], sid

    def _password_snapshot(self, account, password):
        user = self.controller.user(account)
        return (user if user is not None and isinstance(password, str)
                and check_password_hash(user["password_hash"], password) else None)

    def _factor_change(self, account, password, code, *, keep_sid, regenerate):
        previous = self._password_snapshot(account, password)
        if previous is None:
            return None
        now = self.controller.clock()
        with self.controller._write() as db:
            user = self._user(db, account)
            if (user is None or user["password_hash"] != previous["password_hash"]
                    or not self._factor(db, user, code, now)):
                return None
            if regenerate:
                result = replace_codes(db, account, self.controller.session_secret, now=int(now))
            else:
                db.execute("UPDATE users SET totp_secret=NULL,totp_last_step=0 WHERE id=?", (account,))
                db.execute("DELETE FROM recovery_codes WHERE user_id=?", (account,))
                result = True
            self._end_others(db, account, keep_sid)
        if not regenerate:
            self._forget_disclosures(account)
        return result

    def regenerate(self, account, password, code, *, keep_sid):
        return self._factor_change(account, password, code, keep_sid=keep_sid, regenerate=True)

    def disable(self, account, password, code, *, keep_sid):
        return bool(self._factor_change(account, password, code, keep_sid=keep_sid, regenerate=False))

    def delete(self, account, password, code=""):
        from .account_commands import delete_account_rows
        previous = self._password_snapshot(account, password)
        if previous is None:
            return None
        now = self.controller.clock()
        with self.controller._write() as db:
            user = self._user(db, account)
            if user is None or user["password_hash"] != previous["password_hash"]:
                return None
            if user["totp_secret"] is not None and not self._factor(db, user, code, now):
                return None
            result = delete_account_rows(db, account, now=int(now))
        self._forget_disclosures(account)
        return result
