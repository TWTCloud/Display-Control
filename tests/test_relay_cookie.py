"""Relay cookies authenticate bounded, host-bound claims, never DB authority."""

import base64
import hmac
import importlib
import json
import unittest
from dataclasses import FrozenInstanceError, replace

from display_control.reader_protocol import MAX_SAFE_INTEGER
from display_control.relay_service import RelayAccess
from support import Clock

try:
    cookies_module = importlib.import_module("display_control.relay_cookie")
except ModuleNotFoundError:
    cookies_module = None


SECRET = bytes(range(32))
HOST = "abcdefghijklmnop"
OTHER_HOST = "bcdefghijklmnopq"
RESOURCE = "812bbf69-a3d7-46a9-a6f2-402ffbf1d701"
NOW = 1_000_000
ACCESS = RelayAccess("workspace-a", "consumer-b", RESOURCE, 2, b"N" * 32)


def signed_payload(raw, host=HOST, *, secret=SECRET):
    """Independent sender for hostile, correctly authenticated wire fixtures."""
    encoded = base64.urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")
    mac = hmac.digest(secret, b"display-control/relay-cookie/v1\0" + host.encode("ascii") + b"\0" + raw,
                      "sha256")
    return encoded + "." + base64.urlsafe_b64encode(mac).rstrip(b"=").decode("ascii")


def claims(**changes):
    values = {"version": 1, "workspace": "workspace-a", "consumer": "consumer-b", "resource": RESOURCE,
              "generation": 2, "nonce": "4e" * 32, "born": NOW, "issued": NOW, "expires": NOW + 43200}
    values.update(changes)
    return [values[key] for key in ("version", "workspace", "consumer", "resource", "generation",
                                   "nonce", "born", "issued", "expires")]


def signed_claims(**changes):
    return signed_payload(json.dumps(claims(**changes), separators=(",", ":")).encode("ascii"))


class RelayCookieTests(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(cookies_module, "T6 has no purpose-separated relay cookie codec")
        self.clock = Clock(NOW)
        self.cookies = cookies_module.RelayCookies(SECRET, clock=self.clock)

    def assertInvalid(self, value, host=HOST):
        result = self.cookies.read(value, host)
        self.assertIsNone(result.access)
        self.assertFalse(result.signature_valid)
        self.assertFalse(result.expired)
        self.assertFalse(result.refresh)
        self.assertIsNone(result.born_at)

    def test_signed_cookie_binds_every_access_claim_and_expires_at_twelve_hours(self):
        value = self.cookies.issue(ACCESS, HOST)
        self.assertLessEqual(len(value), 2048)
        self.assertRegex(value, r"^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]{43}$")
        result = self.cookies.read(value, HOST)
        self.assertEqual(result.access, ACCESS)
        self.assertTrue(result.signature_valid)
        self.assertFalse(result.expired)
        self.assertFalse(result.refresh)
        self.assertEqual(result.born_at, NOW)
        self.clock.now += 43199
        self.assertFalse(self.cookies.read(value, HOST).expired)
        self.clock.now += 1
        expired = self.cookies.read(value, HOST)
        self.assertTrue(expired.expired)
        self.assertTrue(expired.signature_valid)
        self.assertEqual(expired.access, ACCESS)
        self.assertFalse(expired.refresh)

    def test_issued_payload_has_a_canonical_independently_authenticated_representation(self):
        # This literal catches missing fields, ambiguous concatenations and purpose changes.
        raw = (b'[1,"workspace-a","consumer-b","812bbf69-a3d7-46a9-a6f2-402ffbf1d701",2,'
               b'"4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e",'
               b'1000000,1000000,1043200]')
        self.assertEqual(self.cookies.issue(ACCESS, HOST), signed_payload(raw))
        self.assertEqual(self.cookies.read(signed_payload(raw), HOST).access, ACCESS)

    def test_cookie_for_another_host_or_secret_is_not_authentic_for_rate_limit_exemption(self):
        value = self.cookies.issue(ACCESS, HOST)
        self.assertInvalid(value, OTHER_HOST)
        other = cookies_module.RelayCookies(b"X" * 32, clock=self.clock)
        self.assertFalse(other.read(value, HOST).signature_valid)

    def test_mac_uses_a_separate_purpose_from_the_capability_and_binds_the_host(self):
        value = self.cookies.issue(ACCESS, HOST)
        encoded, _ = value.split(".")
        raw = base64.urlsafe_b64decode(encoded + "=" * (-len(encoded) % 4))
        capability_mac = hmac.digest(SECRET, raw, "sha256")
        self.assertInvalid(encoded + "." + base64.urlsafe_b64encode(capability_mac).rstrip(b"=").decode())
        # Signing the same payload as a different host must still fail.
        self.assertInvalid(signed_payload(raw, OTHER_HOST))

    def test_renewal_starts_after_one_hour_and_preserves_the_original_birth(self):
        original = self.cookies.issue(ACCESS, HOST)
        self.clock.now += 3599
        self.assertFalse(self.cookies.read(original, HOST).refresh)
        self.clock.now += 1
        first = self.cookies.read(original, HOST)
        self.assertTrue(first.refresh)
        refreshed = self.cookies.issue(first.access, HOST, born_at=first.born_at)
        self.assertNotEqual(refreshed, original)
        renewed = self.cookies.read(refreshed, HOST)
        self.assertEqual(renewed.born_at, NOW)
        self.assertFalse(renewed.refresh)
        self.clock.now = NOW + 43200
        self.assertTrue(self.cookies.read(original, HOST).expired)
        self.assertFalse(self.cookies.read(refreshed, HOST).expired)

    def test_renewal_cannot_extend_the_absolute_seven_day_lifetime(self):
        self.clock.now = NOW + 604800 - 3601
        value = self.cookies.issue(ACCESS, HOST, born_at=NOW)
        self.clock.now = NOW + 604800 - 1
        result = self.cookies.read(value, HOST)
        self.assertTrue(result.refresh)
        final = self.cookies.issue(result.access, HOST, born_at=result.born_at)
        self.assertFalse(self.cookies.read(final, HOST).expired)
        self.clock.now += 1
        result = self.cookies.read(final, HOST)
        self.assertTrue(result.expired)
        self.assertTrue(result.signature_valid)
        self.assertFalse(result.refresh)
        with self.assertRaisesRegex(ValueError, "^invalid_relay_cookie$"):
            self.cookies.issue(ACCESS, HOST, born_at=result.born_at)

    def test_structural_claim_types_are_strict_even_for_a_valid_mac(self):
        cases = [{"version": True}, {"version": 2}, {"workspace": None}, {"workspace": 1},
                 {"workspace": ""}, {"workspace": "a" * 129}, {"workspace": "a b"},
                 {"workspace": "é"}, {"consumer": []}, {"consumer": "a" * 129},
                 {"resource": "not-a-uuid"}, {"resource": RESOURCE.upper()},
                 {"resource": "{" + RESOURCE + "}"}, {"generation": True}, {"generation": 0},
                 {"generation": -1}, {"generation": 1.0}, {"generation": MAX_SAFE_INTEGER + 1},
                 {"nonce": "4e" * 31}, {"nonce": "4E" * 32}, {"nonce": [1] * 32},
                 {"born": False}, {"issued": float(NOW)}, {"expires": str(NOW + 43200)}]
        for changes in cases:
            with self.subTest(changes=changes):
                self.assertInvalid(signed_claims(**changes))

    def test_signed_cookie_with_inconsistent_or_future_timestamps_is_not_authentic(self):
        cases = [{"born": -1}, {"born": NOW + 1},
                 {"issued": NOW + 1, "expires": NOW + 43201},
                 {"issued": NOW - 1, "expires": NOW + 43199},
                 {"expires": NOW}, {"expires": NOW + 43201}, {"expires": NOW + 43199},
                 {"born": NOW - 604800}, {"born": MAX_SAFE_INTEGER},
                 {"issued": MAX_SAFE_INTEGER + 1}, {"expires": MAX_SAFE_INTEGER + 1}]
        for changes in cases:
            with self.subTest(changes=changes):
                self.assertInvalid(signed_claims(**changes))

    def test_noncanonical_signed_json_and_base64_do_not_authenticate(self):
        valid = self.cookies.issue(ACCESS, HOST)
        encoded, signature = valid.split(".")
        raw = base64.urlsafe_b64decode(encoded + "=" * (-len(encoded) % 4))
        cases = [encoded + "=." + signature, encoded + "." + signature + "=",
                 encoded + "." + signature[:-1] + "B", valid + ".suffix",
                 signed_payload(b" " + raw), signed_payload(raw + b"\n"),
                 signed_payload(raw.replace(b"workspace", b"\\u0077orkspace")),
                 signed_payload(json.dumps(claims()).encode()),
                 signed_payload(b"{}")]  # Valid MAC alone never establishes authentic claims.
        for value in cases:
            with self.subTest(value=value):
                self.assertInvalid(value)

    def test_base64_unused_bits_cannot_create_an_alias_of_a_valid_cookie(self):
        encoded, signature = self.cookies.issue(ACCESS, HOST).split(".")
        alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
        # SHA-256 occupies 256 bits: its final base64url character has two unused bits.
        alias = signature[:-1] + alphabet[alphabet.index(signature[-1]) + 1]
        self.assertInvalid(encoded + "." + alias)

    def test_mutating_any_authenticated_access_claim_without_a_new_mac_fails(self):
        value = self.cookies.issue(ACCESS, HOST)
        _, mac = value.split(".")
        for changes in ({"workspace": "workspace-b"}, {"consumer": "consumer-c"},
                        {"resource": "d12bbf69-a3d7-46a9-a6f2-402ffbf1d701"},
                        {"generation": 3}, {"nonce": "58" * 32}):
            changed = signed_claims(**changes).split(".")[0] + "." + mac
            self.assertInvalid(changed)

    def test_arbitrary_inputs_are_bounded_and_return_no_secrets_or_exceptions(self):
        class Hostile:
            def __str__(self):
                raise AssertionError("secret repr called")

            def __repr__(self):
                raise AssertionError("secret repr called")

        values = [None, True, 1, b"secret", [], {}, Hostile(), "", "secret", "a" * 2049,
                  "é", "a.a", "a.a.a", "a\x00.a", "\r\n.secret", "😀.secret"]
        for index, value in enumerate(values):
            with self.subTest(index=index):
                self.assertInvalid(value)
        value = self.cookies.issue(ACCESS, HOST)
        for host in (None, True, 1, [], Hostile(), "", HOST.upper(), "a" * 17, HOST + ".", "é" * 16):
            self.assertInvalid(value, host)
        for raw in (b"\xff", b"[" * 800, b"[1,NaN]", b"[1,Infinity]", b'"secret"'):
            self.assertInvalid(signed_payload(raw))
        self.assertNotIn(ACCESS.nonce.hex(), repr(self.cookies))
        self.assertNotIn(ACCESS.nonce.hex(), repr(self.cookies.read(value, HOST)))
        self.assertNotIn(repr(ACCESS.nonce), repr(self.cookies.read(value, HOST)))

    def test_issue_rejects_untrusted_claims_with_one_secret_free_error(self):
        bad_access = [None, {}, replace(ACCESS, workspace_id="secret value"),
                      replace(ACCESS, consumer_id=1), replace(ACCESS, resource_key="secret-url"),
                      replace(ACCESS, generation=True), replace(ACCESS, generation=0),
                      replace(ACCESS, nonce=b"secret"), replace(ACCESS, nonce=bytearray(b"N" * 32))]
        for value in bad_access:
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "^invalid_relay_cookie$"):
                self.cookies.issue(value, HOST)
        for born in (True, float(NOW), -1, NOW + 1, NOW - 604800, MAX_SAFE_INTEGER):
            with self.subTest(born=born), self.assertRaisesRegex(ValueError, "^invalid_relay_cookie$"):
                self.cookies.issue(ACCESS, HOST, born_at=born)
        with self.assertRaisesRegex(ValueError, "^invalid_relay_cookie$"):
            self.cookies.issue(ACCESS, "secret-host")

    def test_result_is_immutable_and_does_not_lose_the_authorized_generation_or_nonce(self):
        result = self.cookies.read(self.cookies.issue(ACCESS, HOST), HOST)
        with self.assertRaises(FrozenInstanceError):
            result.expired = True
        self.assertEqual(result.access.generation, 2)
        self.assertEqual(result.access.nonce, b"N" * 32)

    def test_invalid_clock_values_fail_closed_with_a_fixed_issue_error(self):
        value = self.cookies.issue(ACCESS, HOST)
        for index, invalid in enumerate((float("nan"), float("inf"), -1, True, "secret", 10 ** 10000)):
            with self.subTest(index=index):
                self.clock.now = invalid
                self.assertInvalid(value)
                with self.assertRaisesRegex(ValueError, "^invalid_relay_cookie$"):
                    self.cookies.issue(ACCESS, HOST)

    def test_cookie_key_requires_the_full_private_instance_secret(self):
        for index, secret in enumerate((None, "secret", b"", b"x" * 31, b"x" * 33, bytearray(32))):
            with self.subTest(index=index), self.assertRaisesRegex(ValueError, "^invalid_relay_cookie_key$"):
                cookies_module.RelayCookies(secret)


if __name__ == "__main__":
    unittest.main()
