"""Recovery codes remain secret, account-bound and single-use in caller transactions."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import hashlib
import hmac
from pathlib import Path
import sqlite3
import tempfile
import threading
import unittest

from display_control import recovery_codes
from display_control.remote import CODE_ALPHABET


KEY = b"server recovery key: 32 bytes min!"
OTHER_KEY = b"another server recovery key here!"
NOW = 1_700_000_000


def create_tables(db):
    """Keep the fixture independent of the production migration owned by the caller."""
    db.execute("PRAGMA foreign_keys=ON")
    db.execute("CREATE TABLE users (id TEXT PRIMARY KEY, marker TEXT NOT NULL)")
    db.execute("""CREATE TABLE recovery_codes (
        user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        code_hmac TEXT NOT NULL,
        used_at INTEGER,
        PRIMARY KEY (user_id, code_hmac)
    )""")
    db.executemany("INSERT INTO users VALUES (?, ?)", [("alice", "before"), ("bob", "before")])
    db.commit()


class RecoveryCodesTests(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        create_tables(self.db)
        self.addCleanup(self.db.close)

    def generate(self, user_id="alice"):
        self.db.execute("BEGIN")
        codes = recovery_codes.replace_codes(self.db, user_id, KEY, now=NOW)
        self.db.commit()
        return codes

    def test_generation_returns_ten_unique_readable_codes(self):
        codes = self.generate()
        self.assertIsInstance(codes, tuple)
        self.assertEqual(len(codes), 10)
        self.assertEqual(len(set(codes)), 10)
        for code in codes:
            self.assertEqual(len(code), 8)
            self.assertTrue(set(code) <= set(CODE_ALPHABET))
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)
        self.assertEqual(recovery_codes.remaining_codes(self.db, "bob"), 0)

    def test_only_domain_and_account_bound_hmac_sha256_is_stored(self):
        codes = self.generate()
        rows = self.db.execute("SELECT user_id, code_hmac, used_at FROM recovery_codes").fetchall()
        stored = {row[1] for row in rows}
        # The fixed account prefix is constructed independently of production helpers.
        expected = {
            hmac.new(KEY, b"display-control/recovery-code/v1\0\0\0\0\x05alice" +
                     code.encode("ascii"), hashlib.sha256).hexdigest()
            for code in codes
        }
        self.assertEqual(stored, expected)
        self.assertTrue(all(row[0] == "alice" and row[2] is None for row in rows))
        dump = "\n".join(self.db.iterdump())
        for code in codes:
            self.assertNotIn(code, dump)

    def test_a_code_is_consumed_once_and_its_use_is_timestamped(self):
        code = self.generate()[0]
        self.db.execute("BEGIN")
        self.assertTrue(recovery_codes.consume_code(self.db, "alice", KEY, code, now=NOW + 1))
        self.assertFalse(recovery_codes.consume_code(self.db, "alice", KEY, code, now=NOW + 2))
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 9)
        self.assertEqual(self.db.execute(
            "SELECT used_at FROM recovery_codes WHERE used_at IS NOT NULL"
        ).fetchall(), [(NOW + 1,)])
        self.assertTrue(self.db.in_transaction)

    def test_canonical_lowercase_spaces_and_four_four_forms_are_accepted(self):
        codes = self.generate()
        candidates = (codes[0], codes[1].lower(),
                      " \t" + codes[2][:4].lower() + " - " + codes[2][4:].lower() + "\r\n",
                      " ".join(codes[3]))
        self.db.execute("BEGIN")
        for candidate in candidates:
            self.assertTrue(recovery_codes.consume_code(
                self.db, "alice", KEY, candidate, now=NOW + 1), candidate)
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 6)

    def test_invalid_types_lengths_alphabets_and_punctuation_do_not_consume_codes(self):
        code = self.generate()[0]
        candidates = (None, 12345678, code.encode(), [], "", code[:-1], code + code[-1],
                      "0" + code[1:], "I" + code[1:], "é" + code[1:],
                      "ß" + code[2:], code[:4] + "/" + code[4:],
                      "-" + code, code[:3] + "-" + code[3:],
                      code[:4] + "--" + code[4:], code[:4] + "\u00a0" + code[4:])
        self.db.execute("BEGIN")
        for candidate in candidates:
            with self.subTest(candidate=candidate):
                self.assertFalse(recovery_codes.consume_code(
                    self.db, "alice", KEY, candidate, now=NOW))
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)

    def test_wrong_server_key_does_not_consume_a_code(self):
        code = self.generate()[0]
        self.db.execute("BEGIN")
        self.assertFalse(recovery_codes.consume_code(self.db, "alice", OTHER_KEY, code, now=NOW))
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)
        self.assertTrue(recovery_codes.consume_code(self.db, "alice", KEY, code, now=NOW))

    def test_copying_a_digest_to_another_account_cannot_transfer_a_code(self):
        code = self.generate()[0]
        self.db.execute("BEGIN")
        self.db.execute("""INSERT INTO recovery_codes (user_id, code_hmac)
            SELECT 'bob', code_hmac FROM recovery_codes WHERE user_id='alice'""")
        self.assertFalse(recovery_codes.consume_code(self.db, "bob", KEY, code, now=NOW))
        self.assertEqual(recovery_codes.remaining_codes(self.db, "bob"), 10)
        self.assertTrue(recovery_codes.consume_code(self.db, "alice", KEY, code, now=NOW))

    def test_regeneration_invalidates_old_codes_and_preserves_the_other_account(self):
        old_codes = self.generate()
        bob_codes = self.generate("bob")
        self.db.execute("BEGIN")
        new_codes = recovery_codes.replace_codes(self.db, "alice", KEY, now=NOW + 1)
        for code in old_codes:
            self.assertFalse(recovery_codes.consume_code(self.db, "alice", KEY, code, now=NOW + 2))
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)
        self.assertTrue(recovery_codes.consume_code(self.db, "alice", KEY, new_codes[0], now=NOW + 2))
        self.assertTrue(recovery_codes.consume_code(self.db, "bob", KEY, bob_codes[0], now=NOW + 2))

    def test_caller_rollback_restores_the_previous_set_and_unrelated_changes(self):
        old_code = self.generate()[0]
        self.db.execute("BEGIN")
        self.db.execute("UPDATE users SET marker='during' WHERE id='alice'")
        new_code = recovery_codes.replace_codes(self.db, "alice", KEY, now=NOW + 1)[0]
        self.assertTrue(recovery_codes.consume_code(self.db, "alice", KEY, new_code, now=NOW + 2))
        self.assertTrue(self.db.in_transaction)
        self.db.rollback()
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)
        self.assertEqual(self.db.execute("SELECT marker FROM users WHERE id='alice'").fetchone(),
                         ("before",))
        self.db.execute("BEGIN")
        self.assertFalse(recovery_codes.consume_code(self.db, "alice", KEY, new_code, now=NOW + 3))
        self.assertTrue(recovery_codes.consume_code(self.db, "alice", KEY, old_code, now=NOW + 3))

    def test_caller_rollback_restores_a_consumed_code(self):
        code = self.generate()[0]
        self.db.execute("BEGIN")
        self.assertTrue(recovery_codes.consume_code(self.db, "alice", KEY, code, now=NOW + 1))
        self.db.rollback()
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)
        self.db.execute("BEGIN")
        self.assertTrue(recovery_codes.consume_code(self.db, "alice", KEY, code, now=NOW + 2))

    def test_failed_replacement_preserves_old_codes_even_if_caller_catches_the_error(self):
        old_codes = self.generate()
        self.db.execute("""CREATE TRIGGER reject_replacement BEFORE INSERT ON recovery_codes
            BEGIN SELECT RAISE(ABORT, 'replacement refused'); END""")
        self.db.execute("BEGIN")
        self.db.execute("UPDATE users SET marker='during' WHERE id='alice'")
        with self.assertRaises(sqlite3.IntegrityError):
            recovery_codes.replace_codes(self.db, "alice", KEY, now=NOW + 1)
        self.assertTrue(self.db.in_transaction)
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)
        self.assertEqual(self.db.execute("SELECT marker FROM users WHERE id='alice'").fetchone(),
                         ("during",))
        self.assertTrue(recovery_codes.consume_code(self.db, "alice", KEY, old_codes[0], now=NOW + 2))

    def test_deleted_codes_cannot_be_consumed(self):
        code = self.generate()[0]
        self.db.execute("BEGIN")
        self.db.execute("DELETE FROM recovery_codes WHERE user_id='alice'")
        self.assertFalse(recovery_codes.consume_code(self.db, "alice", KEY, code, now=NOW + 1))
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 0)

    def test_writes_require_an_already_open_caller_transaction(self):
        code = self.generate()[0]
        self.assertFalse(self.db.in_transaction)
        with self.assertRaises(ValueError):
            recovery_codes.replace_codes(self.db, "alice", KEY, now=NOW)
        with self.assertRaises(ValueError):
            recovery_codes.consume_code(self.db, "alice", KEY, code, now=NOW)
        self.assertFalse(self.db.in_transaction)
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)

    def test_invalid_server_keys_are_rejected_without_changing_codes(self):
        code = self.generate()[0]
        self.db.execute("BEGIN")
        for key in (b"", b"short", b"x" * 31, "x" * 32, bytearray(b"x" * 32), None):
            with self.subTest(key_type=type(key).__name__):
                with self.assertRaises(ValueError):
                    recovery_codes.replace_codes(self.db, "alice", key, now=NOW)
                with self.assertRaises(ValueError):
                    recovery_codes.consume_code(self.db, "alice", key, code, now=NOW)
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)

    def test_invalid_account_ids_are_rejected_without_changing_codes(self):
        code = self.generate()[0]
        self.db.execute("BEGIN")
        for user_id in ("", None, b"alice", 12):
            with self.subTest(user_id=user_id):
                with self.assertRaises(ValueError):
                    recovery_codes.replace_codes(self.db, user_id, KEY, now=NOW)
                with self.assertRaises(ValueError):
                    recovery_codes.consume_code(self.db, user_id, KEY, code, now=NOW)
                with self.assertRaises(ValueError):
                    recovery_codes.remaining_codes(self.db, user_id)
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)

    def test_invalid_timestamps_are_rejected_without_changing_codes(self):
        code = self.generate()[0]
        self.db.execute("BEGIN")
        for now in (-1, True, NOW + 0.5, "1700000000", None, 2 ** 63):
            with self.subTest(now=now):
                with self.assertRaises(ValueError):
                    recovery_codes.replace_codes(self.db, "alice", KEY, now=now)
                with self.assertRaises(ValueError):
                    recovery_codes.consume_code(self.db, "alice", KEY, code, now=now)
        self.assertEqual(recovery_codes.remaining_codes(self.db, "alice"), 10)


class ConcurrentConsumptionTests(unittest.TestCase):
    def test_two_connections_can_accept_the_same_code_only_once(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "recovery.sqlite"
            with closing(sqlite3.connect(path)) as db:
                create_tables(db)
                db.execute("BEGIN")
                code = recovery_codes.replace_codes(db, "alice", KEY, now=NOW)[0]
                db.commit()
            barrier = threading.Barrier(2)

            def consume():
                with closing(sqlite3.connect(path, timeout=5)) as connection, connection:
                    connection.execute("BEGIN")
                    barrier.wait(timeout=5)
                    return recovery_codes.consume_code(connection, "alice", KEY, code, now=NOW + 1)

            with ThreadPoolExecutor(max_workers=2) as executor:
                outcomes = list(executor.map(lambda _: consume(), range(2)))
            self.assertEqual(sorted(outcomes), [False, True])
            with closing(sqlite3.connect(path)) as db:
                self.assertEqual(recovery_codes.remaining_codes(db, "alice"), 9)
            raw_database = path.read_bytes()
            self.assertNotIn(code.encode("ascii"), raw_database)


if __name__ == "__main__":
    unittest.main()
