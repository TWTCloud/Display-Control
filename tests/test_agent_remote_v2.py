"""Durable Docker command receipts are independent from the LAN command cache."""

import json
import io
import os
import tempfile
import time
import unittest
import uuid
from contextlib import redirect_stdout
from pathlib import Path
from types import ModuleType
from unittest import mock

from display_control.agent import AgentState, NullAdapter
from display_control.common import DisplayError, atomic_json


CAPABILITIES = ("content.navigate", "content.reload", "display.power.on", "display.power.off")


class DurableRemoteCommandsTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.adapter = NullAdapter(["HDMI-1"])
        self.state = AgentState(self.directory, self.adapter)
        self.state.remote_url = "https://machine.example.test"
        self.state.enrol_remote("HDMI-1", "screen-token",
                                "https://machine.example.test/pairing/success/ticket")
        self.state.link_seen = time.monotonic()
        self.adapter.events.clear()
        self.now = 1000.0
        self.surface_id = str(uuid.uuid4())

    def command(self, **changes):
        return {"output": "HDMI-1", "generation": 3, "command_id": str(uuid.uuid4()),
                "action": "reload_content", "target_revision": 0,
                "expires_at": self.now + 90, **changes}

    def receive(self, command):
        return self.state.receive_remote_v2_command(command, CAPABILITIES, self.now,
                                                    surface_id=self.surface_id)

    def key(self, command):
        return self.surface_id + "/" + command["command_id"]

    def grant(self, command, **changes):
        return self.state.execute_remote_v2_command(
            command["output"], command["generation"], command["command_id"],
            CAPABILITIES, self.now, surface_id=self.surface_id, **changes)

    def test_receipt_is_durable_before_a_grant_can_apply_the_effect(self):
        command = self.command()
        self.assertTrue(self.receive(command))
        saved = json.loads((self.directory / "remote-commands.json").read_text())
        self.assertEqual(saved["commands"][self.key(command)]["phase"], "received")
        self.assertEqual(self.adapter.events, [])
        result = self.grant(command)
        self.assertEqual(result, {"status": "applied"})
        self.assertEqual(self.adapter.events, [("HDMI-1", "refresh", None)])
        saved = json.loads((self.directory / "remote-commands.json").read_text())
        self.assertEqual(saved["commands"][self.key(command)]["phase"], "applied")
        self.assertEqual(self.state.displays["HDMI-1"]["revision"], 0)
        self.assertEqual(self.state.commands, {})

    def test_the_executing_phase_is_on_disk_before_the_adapter_is_called(self):
        command = self.command()
        self.receive(command)

        def inspect(*_):
            saved = json.loads((self.directory / "remote-commands.json").read_text())
            self.assertEqual(saved["commands"][self.key(command)]["phase"], "executing")

        self.adapter.apply = inspect
        self.assertEqual(self.grant(command), {"status": "applied"})

    def test_duplicate_command_or_grant_never_applies_again(self):
        command = self.command()
        self.assertTrue(self.receive(command))
        self.assertFalse(self.receive(command))
        self.grant(command)
        self.assertIsNone(self.grant(command))
        self.assertFalse(self.receive(command))
        self.assertEqual(self.adapter.events, [("HDMI-1", "refresh", None)])

    def test_same_uuid_is_independent_for_two_authenticated_surface_ids(self):
        self.state.update_displays(["HDMI-1", "DP-1"])
        self.state.enrol_remote("DP-1", "second-screen-token",
                                "https://machine.example.test/pairing/success/second")
        self.state.health_check("HDMI-1")
        self.adapter.events.clear()
        first_surface, second_surface = str(uuid.uuid4()), str(uuid.uuid4())
        first = self.command()
        second = {**first, "output": "DP-1"}
        self.assertTrue(self.state.receive_remote_v2_command(first, CAPABILITIES, self.now,
                                                            surface_id=first_surface))
        self.assertTrue(self.state.receive_remote_v2_command(second, CAPABILITIES, self.now,
                                                            surface_id=second_surface))
        self.assertIsNone(self.state.execute_remote_v2_command(
            "HDMI-1", 3, first["command_id"], CAPABILITIES, self.now, surface_id=second_surface))
        for output, surface in (("HDMI-1", first_surface), ("DP-1", second_surface)):
            self.assertEqual(self.state.execute_remote_v2_command(
                output, 3, first["command_id"], CAPABILITIES, self.now, surface_id=surface),
                {"status": "applied"})
        self.assertEqual(self.adapter.events, [("HDMI-1", "refresh", None), ("DP-1", "refresh", None)])
        restarted = AgentState(self.directory, NullAdapter(["HDMI-1", "DP-1"]))
        for output, surface, command in (("HDMI-1", first_surface, first),
                                         ("DP-1", second_surface, second)):
            self.assertFalse(restarted.receive_remote_v2_command(command, CAPABILITIES, self.now,
                                                                 surface_id=surface))
            self.assertIsNone(restarted.execute_remote_v2_command(
                output, 3, first["command_id"], CAPABILITIES, self.now, surface_id=surface))
        self.assertEqual(restarted.adapter.events, [])

    def test_reenrolling_an_output_with_a_new_surface_id_has_its_own_command_identity(self):
        first_surface, second_surface = str(uuid.uuid4()), str(uuid.uuid4())
        command = self.command()
        for surface, token in ((first_surface, "first-token"), (second_surface, "replacement-token")):
            self.state.forget_remote("HDMI-1")
            self.state.enrol_remote("HDMI-1", token,
                                    "https://machine.example.test/pairing/success/ticket")
            self.adapter.events.clear()
            self.assertTrue(self.state.receive_remote_v2_command(command, CAPABILITIES, self.now,
                                                                surface_id=surface))
            self.assertEqual(self.state.execute_remote_v2_command(
                "HDMI-1", 3, command["command_id"], CAPABILITIES, self.now, surface_id=surface),
                {"status": "applied"})
            self.assertEqual(self.adapter.events, [("HDMI-1", "refresh", None)])
        saved = json.loads((self.directory / "remote-commands.json").read_text())
        self.assertEqual({entry["surface_id"] for entry in saved["commands"].values()},
                         {first_surface, second_surface})

    def test_reusing_an_id_for_another_payload_is_refused(self):
        command = self.command()
        self.receive(command)
        with self.assertRaises(DisplayError) as raised:
            self.receive({**command, "target_revision": 1})
        self.assertEqual(raised.exception.code, "command_conflict")
        self.assertEqual(self.adapter.events, [])

    def test_restart_never_makes_a_stored_receipt_executable(self):
        for phase in ("received", "executing", "applied"):
            with self.subTest(phase=phase):
                command = self.command()
                self.receive(command)
                if phase == "applied":
                    self.grant(command)
                elif phase == "executing":
                    saved = json.loads((self.directory / "remote-commands.json").read_text())
                    saved["commands"][self.key(command)]["phase"] = "executing"
                    atomic_json(self.directory / "remote-commands.json", saved)
                restarted = AgentState(self.directory, NullAdapter(["HDMI-1"]))
                self.assertFalse(restarted.receive_remote_v2_command(command, CAPABILITIES,
                                                                      self.now, surface_id=self.surface_id))
                self.assertIsNone(restarted.execute_remote_v2_command(
                    "HDMI-1", 3, command["command_id"], CAPABILITIES, self.now, surface_id=self.surface_id))
                self.assertEqual(restarted.adapter.events, [])

    def test_a_failing_receipt_write_does_not_remember_or_apply_anything(self):
        command = self.command()
        with mock.patch("display_control.agent.atomic_json", side_effect=OSError("disk full")):
            with self.assertRaises(OSError):
                self.receive(command)
        self.assertIsNone(self.grant(command))
        self.assertEqual(self.adapter.events, [])
        self.assertTrue(self.receive(command))

    def test_a_failing_executing_write_prevents_the_effect(self):
        command = self.command()
        self.receive(command)
        with mock.patch("display_control.agent.atomic_json", side_effect=OSError("disk full")):
            with self.assertRaises(OSError):
                self.grant(command)
        self.assertEqual(self.adapter.events, [])

    def test_a_result_write_failure_retains_a_nonreplayable_executing_record(self):
        command = self.command()
        self.receive(command)
        writes = 0

        def save(path, value):
            nonlocal writes
            writes += 1
            if writes == 2:
                raise OSError("disk full after effect")
            atomic_json(path, value)

        with mock.patch("display_control.agent.atomic_json", side_effect=save):
            with self.assertRaises(OSError):
                self.grant(command)
        self.assertIsNone(self.grant(command))
        self.assertFalse(self.receive(command))
        saved = json.loads((self.directory / "remote-commands.json").read_text())
        self.assertEqual(saved["commands"][self.key(command)]["phase"], "executing")
        self.assertEqual(self.adapter.events, [("HDMI-1", "refresh", None)])

    def test_expired_unknown_disconnected_off_or_stale_commands_have_no_receipt(self):
        for changes in ({"expires_at": self.now}, {"output": "HDMI-9"},
                        {"target_revision": 1}, {"action": "reload_player"}):
            with self.subTest(changes=changes):
                self.assertFalse(self.receive(self.command(**changes)))
        self.state.displays["HDMI-1"]["power"] = "off"
        self.assertFalse(self.receive(self.command()))
        self.state.displays["HDMI-1"]["power"] = "on"
        self.state.displays["HDMI-1"]["connected"] = False
        self.assertFalse(self.receive(self.command()))
        self.state.displays["HDMI-1"]["connected"] = True
        self.state.displays["HDMI-1"]["server_online"] = False
        self.assertFalse(self.receive(self.command()))
        self.assertEqual(self.adapter.events, [])

    def test_a_grant_checks_the_output_generation_capability_and_current_revision(self):
        command = self.command()
        self.receive(command)
        for output, generation in (("HDMI-9", 3), ("HDMI-1", 2)):
            self.assertIsNone(self.state.execute_remote_v2_command(
                output, generation, command["command_id"], CAPABILITIES, self.now,
                surface_id=self.surface_id))
        self.state.displays["HDMI-1"]["revision"] = 1
        self.assertEqual(self.grant(command), {"status": "failed", "error": "stale_revision"})
        self.assertEqual(self.adapter.events, [])

    def test_pending_ttl_does_not_reject_a_grant_already_consumed_by_the_server(self):
        command = self.command(expires_at=self.now + 1)
        self.receive(command)
        self.now += 2
        self.assertEqual(self.grant(command), {"status": "applied"})

    def test_a_grant_after_the_result_window_is_not_executed(self):
        command = self.command()
        self.receive(command)
        self.now += 121
        self.assertIsNone(self.grant(command))
        self.assertEqual(self.adapter.events, [])

    def test_a_new_connection_clears_grant_eligibility_without_forgetting_the_uuid(self):
        command = self.command()
        self.receive(command)
        self.state.clear_remote_v2_pending()
        self.assertIsNone(self.grant(command))
        self.assertFalse(self.receive(command))
        self.assertEqual(self.adapter.events, [])

    def test_full_store_refuses_a_new_receipt_without_evicting_an_active_uuid(self):
        with mock.patch("display_control.agent.REMOTE_COMMAND_LIMIT", 2):
            first, second, third = self.command(), self.command(), self.command()
            self.assertTrue(self.receive(first))
            self.assertTrue(self.receive(second))
            self.assertFalse(self.receive(third))
            self.assertFalse(self.receive(first))
            self.assertEqual(self.grant(first), {"status": "applied"})
            self.now += 121
            self.assertTrue(self.receive(self.command()))
        self.assertEqual(len(json.loads((self.directory / "remote-commands.json").read_text())[
            "commands"]), 1)

    def test_expired_grant_eligibility_is_bounded_and_purged_only_after_a_successful_write(self):
        with mock.patch("display_control.agent.REMOTE_COMMAND_LIMIT", 2):
            first, second = self.command(), self.command()
            self.receive(first)
            self.receive(second)
            self.now += 121
            third = self.command()
            with mock.patch("display_control.agent.atomic_json", side_effect=OSError("disk full")):
                with self.assertRaises(OSError):
                    self.receive(third)
            self.assertEqual(set(self.state._remote_v2_pending),
                             {self.key(first), self.key(second)})
            self.assertTrue(self.receive(third))
            self.assertEqual(set(self.state._remote_v2_pending), {self.key(third)})
            for _ in range(10):
                self.now += 121
                command = self.command()
                self.assertTrue(self.receive(command))
                self.assertEqual(set(self.state._remote_v2_pending), {self.key(command)})
        self.assertEqual(self.adapter.events, [])

    def test_corrupt_journal_fails_closed_instead_of_forgetting_command_ids(self):
        (self.directory / "remote-commands.json").write_text('{"commands": "lost"}')
        with self.assertRaises(ValueError):
            AgentState(self.directory, NullAdapter(["HDMI-1"]))

    def test_admin_origin_only_changes_the_remote_pairing_qr(self):
        self.assertTrue(self.state.set_remote_admin_origin("https://admin.example.test:8443"))
        self.assertEqual(self.state.pairing_url("HDMI-1", "ABCD2345", "https://local"),
                         "https://admin.example.test:8443/?claim=ABCD2345")
        for invalid in ("http://admin.example.test", "https://u:p@admin.example.test",
                        "https://admin.example.test/elsewhere", "https://admin.example.test?x=y",
                        "https://admin.example.test#fragment", "https://admin.example.test/",
                        "https://admin.example.test:bad", "https://admin.example.test\n"):
            with self.subTest(invalid=invalid):
                self.assertFalse(self.state.set_remote_admin_origin(invalid))
        self.assertEqual(self.state.displays["HDMI-1"]["success_url"],
                         "https://machine.example.test/pairing/success/ticket")

    def test_v2_code_expiry_uses_server_time_and_a_monotonic_deadline(self):
        self.state.forget_remote("HDMI-1")
        for skew in (-3600, 3600):
            with self.subTest(skew=skew), \
                    mock.patch("display_control.agent.time.time", return_value=1000 + skew), \
                    mock.patch("display_control.agent.time.monotonic", return_value=50):
                self.assertTrue(self.state.set_remote_code("HDMI-1", "ABCD2345", 1600,
                                                          server_time=1000))
                self.assertEqual(self.state.pairing_code("HDMI-1"), ("ABCD2345", 1600 + skew))
            with mock.patch("display_control.agent.time.time", return_value=10 ** 6), \
                    mock.patch("display_control.agent.time.monotonic", return_value=649):
                self.assertEqual(self.state.pairing_code("HDMI-1"), ("ABCD2345", 10 ** 6 + 1))
            with mock.patch("display_control.agent.time.time", return_value=1), \
                    mock.patch("display_control.agent.time.monotonic", return_value=650):
                self.assertEqual(self.state.pairing_code("HDMI-1"), ("", 0))

    def test_v2_docker_code_lifetime_cannot_exceed_the_600_second_contract(self):
        self.state.forget_remote("HDMI-1")
        self.assertFalse(self.state.set_remote_code("HDMI-1", "ABCD2345", 1601, server_time=1000))
        self.assertEqual(self.state.pairing_code("HDMI-1"), ("", 0))


class RemoteLauncherTests(unittest.TestCase):
    def test_default_launcher_starts_and_stops_the_negotiating_link(self):
        from display_control import __main__ as launcher

        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        widgets = ModuleType("PyQt6.QtWidgets")
        widgets.QApplication = mock.Mock()
        widgets.QApplication.return_value.exec.return_value = 0
        viewer = ModuleType("display_control.viewer")
        adapter = NullAdapter(["HDMI-1"])
        adapter.set_state = mock.Mock()
        viewer.QtAdapter = mock.Mock(return_value=adapter)
        server = mock.Mock()
        env = {"DISPLAY_ROLE": "client", "DISPLAY_REMOTE_URL": "https://machine.example.test",
               "DISPLAY_OUTPUTS": "HDMI-1", "DISPLAY_ENROLMENT_TOKEN": "enrol-token",
               "DISPLAY_DATA_DIR": temporary.name}
        with mock.patch.dict(os.environ, env, clear=True), \
                mock.patch.dict("sys.modules", {"PyQt6.QtWidgets": widgets,
                                                "display_control.viewer": viewer}), \
                mock.patch.object(launcher, "ensure_certificate", return_value=(
                    Path("certificate.pem"), Path("key.pem"), "ab" * 32)), \
                mock.patch.object(launcher, "serve", return_value=server), \
                mock.patch.object(launcher.threading, "Thread"), \
                mock.patch("display_control.remote_v2_link.NegotiatingRemoteLink") as link, \
                mock.patch("display_control.remote_link.RemoteLink") as legacy, redirect_stdout(io.StringIO()):
            self.assertEqual(launcher.main([]), 0)
        link.assert_called_once()
        self.assertIsInstance(link.call_args.args[0], AgentState)
        self.assertEqual(link.call_args.args[1:], ("https://machine.example.test", "enrol-token"))
        link.return_value.start.assert_called_once_with()
        link.return_value.stop.assert_called_once_with()
        legacy.assert_not_called()


if __name__ == "__main__":
    unittest.main()
