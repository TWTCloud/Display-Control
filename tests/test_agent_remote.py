"""The agent's side of remote screens: state, code display and link health, without a socket."""

import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

from display_control.agent import AgentState, NullAdapter, create_agent_app
from display_control.common import DisplayError
from display_control.screens import status_screen

REMOTE = "https://display.example.test"
SUCCESS = REMOTE + "/pairing/success/ticket"


class RemoteAgentCase(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.adapter = NullAdapter(["VGA-1"])
        self.state = AgentState(Path(self.temporary.name), self.adapter)
        self.state.remote_url = REMOTE

    def enrol(self):
        self.assertTrue(self.state.enrol_remote("VGA-1", "screen-secret", SUCCESS))
        self.adapter.events.clear()


class CodeDisplayTests(RemoteAgentCase):
    def test_no_code_is_shown_until_the_controller_sends_one(self):
        self.assertEqual(self.state.pairing_code("VGA-1"), ("", 0))
        self.assertIn("Connexion au contrôleur", self.state.pairing_html("VGA-1", "https://a:1"))

    def test_the_code_and_a_qr_to_the_claim_page_are_shown(self):
        self.state.set_remote_code("VGA-1", "ABCD2345", time.time() + 600)
        code, expiry = self.state.pairing_code("VGA-1")
        self.assertEqual(code, "ABCD2345")
        url = self.state.pairing_url("VGA-1", code, "https://a:1")
        parts = urlsplit(url)
        self.assertEqual((f"{parts.scheme}://{parts.netloc}", parse_qs(parts.query)),
                         (REMOTE, {"claim": ["ABCD2345"]}))
        page = self.state.pairing_html("VGA-1", "https://a:1")
        self.assertIn('id="pair-code-first">ABCD<', page)
        self.assertIn('id="pair-code-last">2345<', page)
        self.assertIn("Ajouter un écran distant", page)
        self.assertNotIn("Adresse de l’agent", page)

    def test_a_code_is_accepted_only_for_a_screen_that_is_not_enrolled(self):
        self.assertTrue(self.state.set_remote_code("VGA-1", "ABCD2345", time.time() + 600))
        self.assertFalse(self.state.set_remote_code("HDMI-9", "ABCD2345", time.time() + 600))
        self.enrol()
        self.assertFalse(self.state.set_remote_code("VGA-1", "ABCD2345", time.time() + 600))

    def test_an_expired_remote_code_is_not_replaced_by_a_local_one(self):
        self.state.set_remote_code("VGA-1", "ABCD2345", time.time() - 1)
        self.assertEqual(self.state.pairing_code("VGA-1"), ("", 0))

    def test_an_empty_code_never_pairs_over_the_lan(self):
        with self.assertRaises(DisplayError) as raised:
            self.state.pair({"display_id": "VGA-1", "code": "", "server_url": "https://c:1",
                             "server_fingerprint": "ab" * 32,
                             "success_url": "https://c:1/pairing/success/t"})
        self.assertEqual(raised.exception.code, "invalid_pairing_code")

    def test_a_remote_code_never_pairs_over_the_lan(self):
        self.state.set_remote_code("VGA-1", "ABCD2345", time.time() + 600)
        for display_id in ("VGA-1", ""):
            with self.assertRaises(DisplayError) as raised:
                self.state.pair({"display_id": display_id, "code": "ABCD2345",
                                 "server_url": "https://c:1", "server_fingerprint": "ab" * 32,
                                 "success_url": "https://c:1/pairing/success/t"})
            self.assertEqual((raised.exception.status, raised.exception.code),
                             (403, "invalid_pairing_code"))
        self.assertFalse(self.state.displays["VGA-1"]["paired"])

    def test_the_lan_pairing_link_is_not_offered_in_remote_mode(self):
        self.state.set_remote_code("VGA-1", "ABCD2345", time.time() + 600)
        client = create_agent_app(self.state).test_client()
        self.assertEqual(client.get("/?display=VGA-1").status_code, 404)
        self.assertEqual(client.get("/?display=VGA-1&pair=ABCD2345").status_code, 404)

    def test_a_hotplug_refresh_keeps_the_remote_code(self):
        self.state.set_remote_code("VGA-1", "ABCD2345", time.time() + 600)
        self.state.update_displays(["VGA-1"])
        self.assertEqual(self.state.pairing_code("VGA-1")[0], "ABCD2345")

    def test_lan_mode_still_shows_six_digits(self):
        self.state.remote_url = ""
        code, _ = self.state.pairing_code("VGA-1")
        self.assertRegex(code, r"^\d{6}$")
        self.assertIn('id="pair-code-first">' + code[:3] + "<",
                      self.state.pairing_html("VGA-1", "https://a:1"))

    def test_the_connecting_screen_exists(self):
        self.assertIn("Connexion au contrôleur", status_screen("connecting", "VGA-1"))


class EnrolmentTests(RemoteAgentCase):
    def test_enrolling_pairs_the_output_and_shows_the_success_page(self):
        self.assertTrue(self.state.enrol_remote("VGA-1", "screen-secret", SUCCESS))
        display = self.state.displays["VGA-1"]
        self.assertTrue(display["paired"] and display["remote"])
        self.assertEqual(self.adapter.events[-1], ("VGA-1", "navigate", SUCCESS))
        self.assertEqual(self.state.remote_tokens(), {"VGA-1": "screen-secret"})
        self.assertEqual(self.state.remote_outputs(), ["VGA-1"])

    def test_the_token_survives_a_restart(self):
        self.enrol()
        again = AgentState(Path(self.temporary.name), NullAdapter(["VGA-1"]))
        self.assertEqual(again.remote_tokens(), {"VGA-1": "screen-secret"})

    def test_a_remote_display_is_not_reachable_through_the_lan_api(self):
        self.enrol()
        with self.assertRaises(DisplayError) as raised:
            self.state.authorize("VGA-1", "Bearer screen-secret")
        self.assertEqual(raised.exception.status, 401)

    def test_forgetting_returns_to_the_code_screen(self):
        self.enrol()
        self.state.forget_remote("VGA-1")
        self.assertFalse(self.state.displays["VGA-1"]["paired"])
        self.assertEqual(self.adapter.events, [("VGA-1", "pairing", None)])
        self.assertEqual(self.state.remote_tokens(), {})

    def test_a_lan_paired_output_is_not_offered_for_enrolment(self):
        self.state.displays["VGA-1"].update({"paired": True, "token": "lan"})
        self.assertEqual(self.state.remote_outputs(), [])


class StateTests(RemoteAgentCase):
    def setUp(self):
        super().setUp()
        self.enrol()
        self.state.link_seen = time.monotonic()
        self.state.health_check("VGA-1")
        self.adapter.events.clear()

    def test_a_new_url_is_shown(self):
        self.assertEqual(self.state.apply_remote_state("VGA-1", 1, "https://example.org/", "on"), "")
        self.assertEqual(self.adapter.events, [("VGA-1", "navigate", "https://example.org/")])
        self.assertEqual(self.state.displays["VGA-1"]["revision"], 1)

    def test_power_off_then_on_restores_the_current_page(self):
        self.state.apply_remote_state("VGA-1", 1, "https://example.org/", "on")
        self.adapter.events.clear()
        self.assertEqual(self.state.apply_remote_state("VGA-1", 2, "https://example.org/", "off"), "")
        self.assertEqual(self.adapter.events, [("VGA-1", "power", "off")])
        self.adapter.events.clear()
        self.state.apply_remote_state("VGA-1", 3, "https://example.org/", "on")
        self.assertEqual(self.adapter.events, [("VGA-1", "power", "on"),
                                               ("VGA-1", "navigate", "https://example.org/")])

    def test_the_same_state_twice_changes_nothing(self):
        self.state.apply_remote_state("VGA-1", 1, "https://example.org/", "on")
        self.adapter.events.clear()
        self.assertEqual(self.state.apply_remote_state("VGA-1", 1, "https://example.org/", "on"), "")
        self.assertEqual(self.adapter.events, [])

    def test_a_stale_revision_is_refused(self):
        self.state.apply_remote_state("VGA-1", 5, "https://example.org/", "on")
        self.assertEqual(self.state.apply_remote_state("VGA-1", 4, "https://other.test/", "on"),
                         "stale_revision")
        self.assertEqual(self.state.displays["VGA-1"]["url"], "https://example.org/")

    def test_bad_values_and_unknown_outputs_are_refused(self):
        self.assertEqual(self.state.apply_remote_state("VGA-1", 1, "ftp://x", "on"), "invalid_url")
        self.assertEqual(self.state.apply_remote_state("VGA-1", 1, "https://x.test/", "sleep"),
                         "invalid_power")
        self.assertEqual(self.state.apply_remote_state("HDMI-9", 1, "https://x.test/", "on"),
                         "unknown_display")
        self.assertEqual(self.state.displays["VGA-1"]["revision"], 0)

    def test_a_failing_output_does_not_advance_the_state(self):
        def boom(*_):
            raise OSError("xrandr failed")
        self.adapter.apply = boom
        self.assertEqual(self.state.apply_remote_state("VGA-1", 1, "https://example.org/", "off"),
                         "display_command_failed")
        self.assertEqual(self.state.displays["VGA-1"]["power"], "on")

    def test_a_failing_xrandr_is_reported_instead_of_unwinding(self):
        for error in (subprocess.CalledProcessError(1, "xrandr"),
                      subprocess.TimeoutExpired("xrandr", 5)):
            with self.subTest(error=type(error).__name__):
                def boom(*_):
                    raise error
                self.adapter.apply = boom
                self.assertEqual(
                    self.state.apply_remote_state("VGA-1", 1, "https://example.org/", "off"),
                    "display_command_failed")
                self.assertEqual(self.state.apply_remote_refresh("VGA-1"),
                                 "display_command_failed")

    def test_a_disconnected_output_refuses_state_and_refresh(self):
        self.state.update_displays([])
        self.assertEqual(self.state.apply_remote_state("VGA-1", 1, "https://example.org/", "on"),
                         "display_disconnected")
        self.assertEqual(self.state.apply_remote_refresh("VGA-1"), "display_disconnected")
        self.assertEqual(self.state.displays["VGA-1"]["revision"], 0)
        self.assertEqual(self.adapter.events, [])

    def test_refresh_follows_the_power_state_and_keeps_the_revision(self):
        self.assertEqual(self.state.apply_remote_refresh("VGA-1"), "")
        self.assertEqual(self.adapter.events, [("VGA-1", "refresh", None)])
        self.assertEqual(self.state.displays["VGA-1"]["revision"], 0)
        self.state.apply_remote_state("VGA-1", 1, "", "off")
        self.assertEqual(self.state.apply_remote_refresh("VGA-1"), "display_off")
        self.assertEqual(self.state.apply_remote_refresh("HDMI-9"), "unknown_display")


class LinkHealthTests(RemoteAgentCase):
    def test_the_page_goes_offline_after_thirty_seconds_without_the_controller(self):
        self.enrol()
        self.state.link_seen = time.monotonic()
        self.assertTrue(self.state.health_check("VGA-1"))
        self.assertEqual(self.adapter.events, [])
        self.state.link_seen = time.monotonic() - 31
        self.assertFalse(self.state.health_check("VGA-1"))
        self.assertEqual(self.adapter.events, [("VGA-1", "offline", None)])

    def test_a_fresh_start_is_offline_until_the_controller_speaks(self):
        self.enrol()
        self.state.displays["VGA-1"]["server_online"] = True
        self.assertEqual(self.state.link_seen, float("-inf"))
        self.assertFalse(self.state.health_check("VGA-1"))

    def test_the_return_is_immediate_and_restores_the_chosen_url(self):
        self.enrol()
        self.state.link_seen = time.monotonic()
        self.state.health_check("VGA-1")
        self.state.apply_remote_state("VGA-1", 1, "https://example.org/", "on")
        self.state.link_seen = time.monotonic() - 31
        self.state.health_check("VGA-1")
        self.adapter.events.clear()
        self.state.link_seen = time.monotonic()
        self.assertTrue(self.state.health_check("VGA-1"))
        self.assertEqual(self.adapter.events, [("VGA-1", "navigate", "https://example.org/")])


if __name__ == "__main__":
    unittest.main()
