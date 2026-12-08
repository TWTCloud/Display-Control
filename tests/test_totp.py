"""RFC 6238 time-based one-time passwords."""

import base64
import unittest
from urllib.parse import parse_qs, unquote, urlsplit

from display_control import totp

# RFC 6238, appendix B: the SHA-1 seed is the ASCII string "12345678901234567890".
RFC_SECRET = base64.b32encode(b"12345678901234567890").decode()
RFC_VECTORS = {59: "94287082", 1111111109: "07081804", 1111111111: "14050471",
               1234567890: "89005924", 2000000000: "69279037", 20000000000: "65353130"}


class CodeTests(unittest.TestCase):
    def test_rfc_6238_vectors_with_eight_digits(self):
        for moment, expected in RFC_VECTORS.items():
            self.assertEqual(totp.code_at(RFC_SECRET, moment // 30, digits=8), expected)

    def test_six_digit_codes_are_the_last_six_digits(self):
        for moment, expected in RFC_VECTORS.items():
            self.assertEqual(totp.code_at(RFC_SECRET, moment // 30), expected[-6:])

    def test_generated_secret_is_twenty_random_bytes_in_unpadded_base32(self):
        secret = totp.generate_secret()
        self.assertEqual(len(secret), 32)
        self.assertNotIn("=", secret)
        self.assertEqual(len(base64.b32decode(secret)), 20)
        self.assertNotEqual(secret, totp.generate_secret())


class VerifyTests(unittest.TestCase):
    now = 1111111111
    step = now // 30

    def code(self, offset=0):
        return totp.code_at(RFC_SECRET, self.step + offset)

    def test_current_step_is_accepted_and_returned(self):
        self.assertEqual(totp.verify(RFC_SECRET, "050471", 0, now=self.now), self.step)

    def test_one_step_of_drift_is_accepted_two_are_refused(self):
        for offset in (-1, 1):
            self.assertEqual(totp.verify(RFC_SECRET, self.code(offset), 0, now=self.now),
                             self.step + offset)
        for offset in (-2, 2):
            self.assertIsNone(totp.verify(RFC_SECRET, self.code(offset), 0, now=self.now))

    def test_a_step_already_used_or_older_is_refused(self):
        self.assertIsNone(totp.verify(RFC_SECRET, self.code(), self.step, now=self.now))
        self.assertIsNone(totp.verify(RFC_SECRET, self.code(-1), self.step, now=self.now))
        self.assertEqual(totp.verify(RFC_SECRET, self.code(1), self.step, now=self.now),
                         self.step + 1)

    def test_anything_but_six_ascii_digits_is_refused(self):
        code = self.code()
        for candidate in ("", code[:5], code + "0", " " + code[1:], code[:5] + "a",
                          "٠" * 6, code[:3] + " " + code[3:], "12.345", "-12345"):
            self.assertIsNone(totp.verify(RFC_SECRET, candidate, 0, now=self.now), candidate)

    def test_wrong_code_is_refused(self):
        wrong = f"{(int(self.code()) + 1) % 1_000_000:06d}"
        self.assertIsNone(totp.verify(RFC_SECRET, wrong, 0, now=self.now))


class UriTests(unittest.TestCase):
    def test_otpauth_uri_escapes_the_label_and_parameters(self):
        uri = totp.otpauth_uri("JBSWY3DPEHPK3PXP", "a+b@example.test")
        parts = urlsplit(uri)
        self.assertEqual((parts.scheme, parts.netloc), ("otpauth", "totp"))
        self.assertEqual(unquote(parts.path), "/Display Control:a+b@example.test")
        self.assertNotIn(" ", uri)
        self.assertNotIn("+", uri)
        query = parse_qs(parts.query)
        self.assertEqual(query, {"secret": ["JBSWY3DPEHPK3PXP"], "issuer": ["Display Control"],
                                 "algorithm": ["SHA1"], "digits": ["6"], "period": ["30"]})


if __name__ == "__main__":
    unittest.main()
