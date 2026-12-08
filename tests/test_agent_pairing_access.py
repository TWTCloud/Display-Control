"""Pairing from the LAN: a guessing address is blocked, and only that address."""

import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

from display_control.agent import AgentState, NullAdapter, create_agent_app

ATTACKER_ADDRESS = "192.0.2.50"
OTHER_ADDRESS = "192.0.2.60"
ATTACKER = {"REMOTE_ADDR": ATTACKER_ADDRESS}
OTHER = {"REMOTE_ADDR": OTHER_ADDRESS}
LOOPBACK = {"REMOTE_ADDR": "127.0.0.1"}
CONTROLLER = "https://controller.example.test"
FINGERPRINT = "ab" * 32


class AgentPairingAccessTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.state = AgentState(Path(self.temporary.name), NullAdapter(["VGA-1", "HDMI-A-1"]))
        self.client = create_agent_app(self.state).test_client()

    def right_code(self, display="VGA-1"):
        return self.state.pairing_code(display)[0]

    def wrong_code(self, display="VGA-1"):
        return "000000" if self.right_code(display) != "000000" else "000001"

    def scan(self, code, environ=ATTACKER, display="VGA-1"):
        return self.client.get(f"/?display={display}&pair={code}", environ_base=environ)

    def pair(self, code, environ=ATTACKER, display="VGA-1"):
        return self.client.post("/v1/pairings", environ_base=environ, json={
            "display_id": display, "code": code, "server_url": CONTROLLER,
            "server_fingerprint": FINGERPRINT,
            "success_url": CONTROLLER + "/pairing/success/ticket"})

    def paired(self, display="VGA-1"):
        return self.state.displays[display]["paired"]

    def test_lan_client_cannot_read_the_code_from_the_preview_pages(self):
        code = self.right_code()
        for path in ("/view", "/preview"):
            response = self.client.get(path, environ_base=ATTACKER)
            self.assertEqual(response.status_code, 403, path)
            self.assertNotIn(code, response.get_data(as_text=True))

    def test_the_kiosk_still_reads_its_own_pairing_page(self):
        response = self.client.get("/view?display=VGA-1", environ_base=LOOPBACK)
        self.assertEqual(response.status_code, 200)
        self.assertIn("VGA-1", response.get_data(as_text=True))

    def test_guesses_through_the_qr_link_block_the_address_before_the_right_code_works(self):
        right, wrong = self.right_code(), self.wrong_code()
        for _ in range(5):
            self.assertEqual(self.scan(wrong).status_code, 410)
        self.assertEqual(self.scan(right).status_code, 429)
        self.assertEqual(self.pair(right).status_code, 429)
        self.assertFalse(self.paired())

    def test_a_concurrent_correct_qr_guess_cannot_overtake_the_fifth_failure(self):
        right, wrong = self.right_code(), self.wrong_code()
        for _ in range(4):
            self.state.record_pairing_failure(ATTACKER_ADDRESS)

        failure_waiting = threading.Event()
        racer_attempted_lock = threading.Event()
        racer_finished = threading.Event()
        real_lock = self.state.lock
        errors = []
        statuses = {}

        class ObservedLock:
            def __enter__(self):
                if threading.current_thread().name == "pairing-racer":
                    racer_attempted_lock.set()
                return real_lock.__enter__()

            def __exit__(self, *args):
                return real_lock.__exit__(*args)

            def _is_owned(self):
                return real_lock._is_owned()

        self.state.lock = ObservedLock()
        original_record = self.state.record_pairing_failure

        def pause_before_recording(address):
            failure_waiting.set()
            if not racer_attempted_lock.wait(5):
                raise AssertionError("concurrent request did not reach the agent lock")
            # With an atomic check, this request owns the lock and must finish
            # recording before the racer can enter. Without it, force the racer
            # to finish first to reproduce the bypass without timing guesses.
            if not self.state.lock._is_owned() and not racer_finished.wait(5):
                raise AssertionError("concurrent request did not finish")
            original_record(address)

        def request_pairing(key, code):
            try:
                with create_agent_app(self.state).test_client() as client:
                    statuses[key] = client.get(
                        f"/?display=VGA-1&pair={code}", environ_base=ATTACKER).status_code
            except Exception as error:
                errors.append(error)
            finally:
                if key == "racer":
                    racer_finished.set()

        with patch.object(self.state, "record_pairing_failure", side_effect=pause_before_recording):
            failure = threading.Thread(target=request_pairing, args=("failure", wrong), daemon=True)
            racer = threading.Thread(target=request_pairing, args=("racer", right),
                                     name="pairing-racer", daemon=True)
            failure.start()
            self.assertTrue(failure_waiting.wait(5), "fifth failure did not reach the guard")
            racer.start()
            failure.join(10)
            racer.join(10)

        self.assertFalse(failure.is_alive())
        self.assertFalse(racer.is_alive())
        self.assertEqual(errors, [])
        self.assertEqual(statuses, {"failure": 410, "racer": 429})

    def test_hostile_pairing_with_guessed_codes_is_refused_and_returns_no_token(self):
        right, wrong = self.right_code(), self.wrong_code()
        for _ in range(5):
            response = self.pair(wrong)
            self.assertEqual(response.status_code, 403)
            self.assertEqual(response.get_json(), {"error": "invalid_pairing_code"})
        response = self.pair(right)
        self.assertEqual(response.status_code, 429)
        self.assertNotIn("token", response.get_json())
        self.assertFalse(self.paired())

    def test_a_limited_address_does_not_block_others_and_retries_after_expiry(self):
        with patch("display_control.agent.time.monotonic", return_value=1000.0) as clock:
            for _ in range(5):
                self.assertEqual(self.pair(self.wrong_code("VGA-1")).status_code, 403)
            self.assertEqual(self.pair(self.right_code("VGA-1")).status_code, 429)

            other = self.pair(self.right_code("VGA-1"), environ=OTHER, display="VGA-1")
            self.assertEqual(other.status_code, 201)
            self.assertTrue(self.paired("VGA-1"))

            self.assertEqual(self.pair(self.right_code("HDMI-A-1"), display="HDMI-A-1").status_code, 429)
            clock.return_value = 1060.0
            retry = self.pair(self.right_code("HDMI-A-1"), display="HDMI-A-1")
            self.assertEqual(retry.status_code, 201)
            self.assertTrue(self.paired("HDMI-A-1"))

    def test_many_addresses_cannot_block_a_new_peer_or_clear_an_active_block(self):
        right, wrong = self.right_code(), self.wrong_code()
        with patch("display_control.agent.time.monotonic", return_value=1000.0):
            for _ in range(5):
                self.assertEqual(self.scan(wrong).status_code, 410)
            for index in range(1, 4097):
                self.scan(wrong, environ={"REMOTE_ADDR": f"2001:db8:1::{index:x}"})

            self.assertEqual(self.scan(right).status_code, 429)
            self.assertEqual(self.scan(right, environ=OTHER).status_code, 200)
            self.assertEqual(self.pair(right, environ=OTHER).status_code, 201)

    def test_partial_failures_expire_after_fifteen_minutes(self):
        right, wrong = self.right_code(), self.wrong_code()
        with patch("display_control.agent.time.monotonic", return_value=1000.0) as clock:
            for _ in range(4):
                self.assertEqual(self.scan(wrong).status_code, 410)
            clock.return_value = 1900.0
            self.assertEqual(self.scan(wrong).status_code, 410)
            self.assertEqual(self.scan(right).status_code, 200)

    def test_a_new_series_after_inactivity_starts_at_the_first_block_delay(self):
        right, wrong = self.right_code(), self.wrong_code()
        with patch("display_control.agent.time.monotonic", return_value=1000.0) as clock:
            for _ in range(5):
                self.assertEqual(self.pair(wrong).status_code, 403)
            clock.return_value = 1900.0
            for _ in range(5):
                self.assertEqual(self.pair(wrong).status_code, 403)
            clock.return_value = 1960.0
            self.assertEqual(self.scan(right).status_code, 200)

    def test_each_block_lasts_twice_as_long_until_the_five_minute_cap(self):
        right, wrong = self.right_code(), self.wrong_code()
        with patch("display_control.agent.time.monotonic", return_value=1000.0) as clock:
            for delay in (60, 120, 240, 300, 300):
                with self.subTest(delay=delay, started=clock.return_value):
                    for _ in range(5):
                        self.assertEqual(self.pair(wrong).status_code, 403)
                    clock.return_value += delay - 1
                    self.assertEqual(self.scan(right).status_code, 429)
                    clock.return_value += 1
                    self.assertEqual(self.scan(right).status_code, 200)

    def test_the_legitimate_journey_pairs_after_a_wrong_guess_and_the_token_works(self):
        right, wrong = self.right_code(), self.wrong_code()
        self.assertEqual(self.scan(wrong, environ=OTHER).status_code, 410)
        landing = self.scan(right, environ=OTHER)
        self.assertEqual(landing.status_code, 200)
        self.assertIn("Appairer VGA-1", landing.get_data(as_text=True))

        response = self.pair(right, environ=OTHER)
        self.assertEqual(response.status_code, 201)
        token = response.get_json()["token"]
        self.assertTrue(self.paired())

        status = self.client.get("/v1/displays/VGA-1", environ_base=OTHER,
                                 headers={"Authorization": "Bearer " + token})
        self.assertEqual(status.status_code, 200)
        self.assertTrue(status.get_json()["paired"])


if __name__ == "__main__":
    unittest.main()
