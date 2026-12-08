"""T7 file loading contracts. Written before implementation; CI execution pending."""

import json
import os
import tempfile
import unittest
from pathlib import Path

from display_control.relay_config import load_configuration


def entry(resource_id="grafana", **changes):
    return {"id": resource_id, "url": "https://nas.lan/d/kiosk", "paths": ["/d"],
            "tls_fingerprint": "ab" * 32, **changes}


class ConfigurationLoadTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.path = self.directory / "relay.json"

    def write(self, value, mode=0o600):
        self.path.write_text(json.dumps(value), encoding="utf-8")
        self.path.chmod(mode)

    def assert_disabled(self, configuration, code="config_invalid"):
        self.assertFalse(configuration.configured)
        self.assertEqual(configuration.resources, ())
        self.assertEqual(configuration.announcements, ())
        self.assertEqual(configuration.error, code)

    def test_absent_file_disables_only_provider_without_an_error(self):
        configuration = load_configuration(self.directory, environ={})
        self.assertFalse(configuration.configured)
        self.assertEqual(configuration.error, "")
        self.assertEqual(configuration.resources, ())

    def test_present_empty_catalogue_is_an_explicit_announcement(self):
        self.write({"resources": []})
        configuration = load_configuration(self.directory, environ={})
        self.assertTrue(configuration.configured)
        self.assertEqual(configuration.resources, ())
        self.assertEqual(configuration.announcements, ())
        self.assertEqual(configuration.error, "")

    def test_loads_once_and_never_publishes_the_private_certificate_pin(self):
        self.write({"resources": [entry()]})
        configuration = load_configuration(self.directory, environ={})
        self.path.unlink()
        self.assertTrue(configuration.configured)
        self.assertEqual(configuration.resources[0].host, "nas.lan")
        self.assertEqual(configuration.resources[0].tls_fingerprint, "ab" * 32)
        announcement = configuration.announcements[0].to_wire()
        self.assertEqual(announcement["id"], "grafana")
        self.assertTrue(announcement["tls_pinned"])
        self.assertNotIn("tls_fingerprint", announcement)
        self.assertNotIn("ab" * 32, repr(configuration))
        self.assertNotIn("nas.lan", repr(configuration))

    def test_rejects_the_whole_catalogue_instead_of_keeping_a_valid_prefix(self):
        for value in ({"resources": [entry(), entry("bad", url="http://127.0.0.1/")]},
                      {"resources": [entry(), entry()]},
                      {"resources": [entry()], "reload": True}, {}, [],
                      {"resources": "not a list"}):
            with self.subTest(value=value):
                self.write(value)
                self.assert_disabled(load_configuration(self.directory, environ={}))

    def test_duplicate_json_keys_and_non_finite_values_are_refused(self):
        for raw in ('{"resources":[],"resources":[]}',
                    '{"resources":[],"secret":NaN}', '{', '\udcff'):
            with self.subTest(raw=ascii(raw)):
                self.path.write_bytes(raw.encode("utf-8", errors="surrogatepass"))
                self.path.chmod(0o600)
                self.assert_disabled(load_configuration(self.directory, environ={}))

    def test_config_file_and_public_catalogue_have_independent_byte_limits(self):
        self.path.write_bytes(b" " * (64 * 1024 + 1))
        self.path.chmod(0o600)
        self.assert_disabled(load_configuration(self.directory, environ={}))
        self.write({"resources": [entry(f"r{i}") for i in range(17)]})
        self.assert_disabled(load_configuration(self.directory, environ={}))
        # Each declaration is valid T1, but its public projection exceeds 12 KiB.
        self.write({"resources": [entry(f"r{i}", paths=["/d", "/" + "p" * 1000])
                                   for i in range(16)]})
        self.assert_disabled(load_configuration(self.directory, environ={}))

    @unittest.skipUnless(os.name == "posix", "POSIX permissions")
    def test_group_or_world_permissions_fail_closed(self):
        for mode in (0o640, 0o604, 0o660, 0o601):
            with self.subTest(mode=oct(mode)):
                self.write({"resources": []}, mode)
                self.assert_disabled(load_configuration(self.directory, environ={}),
                                     "config_unreadable")

    @unittest.skipUnless(os.name == "posix", "POSIX no-follow open")
    def test_symlink_directory_and_fifo_are_never_opened_as_configuration(self):
        target = self.directory / "elsewhere.json"
        target.write_text('{"resources":[]}', encoding="utf-8")
        target.chmod(0o600)
        self.path.symlink_to(target)
        self.assert_disabled(load_configuration(self.directory, environ={}), "config_unreadable")
        self.path.unlink()
        self.path.mkdir()
        self.assert_disabled(load_configuration(self.directory, environ={}), "config_unreadable")
        self.path.rmdir()
        os.mkfifo(self.path, 0o600)
        self.assert_disabled(load_configuration(self.directory, environ={}), "config_unreadable")

    def test_default_and_environment_control_ports_stay_forbidden(self):
        for port, environment in ((8780, {}), (8784, {"DISPLAY_RELAY_PORT": "9988"}),
                                  (9988, {"DISPLAY_AGENT_PORT": " 09988 "})):
            with self.subTest(port=port):
                self.write({"resources": [entry(url=f"http://nas.lan:{port}/d")]})
                self.assert_disabled(load_configuration(self.directory, environ=environment))

    def test_invalid_or_blank_control_ports_disable_provider_without_raising(self):
        self.write({"resources": []})
        for value in ("", " ", "0", "65536", "-1", "1.0", "１２", "9" * 5000, None, True):
            with self.subTest(value=repr(value)[:25]):
                self.assert_disabled(load_configuration(
                    self.directory, environ={"DISPLAY_AGENT_PORT": value}))

    def test_error_reporting_never_contains_path_or_invalid_data(self):
        self.write({"resources": [entry(url="private-secret://password/")]})
        configuration = load_configuration(self.directory, environ={})
        self.assert_disabled(configuration)
        self.assertNotIn(str(self.directory), repr(configuration))
        self.assertNotIn("private-secret", repr(configuration))


if __name__ == "__main__":
    unittest.main()
