"""Output power backends (xrandr, wlopm): commands, selection and failures, without any process."""

import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from display_control import power
from display_control.agent import AgentState
from display_control.common import DisplayError
from display_control.power import (configured_backend, power_command, run_command,
                                   set_output_power)


class Recorder:
    """Injected in place of a process launcher: remembers the commands, launches nothing."""

    def __init__(self, error: Exception | None = None):
        self.commands: list[list[str]] = []
        self.error = error

    def __call__(self, command):
        self.commands.append(command)
        if self.error:
            raise self.error


class CommandTests(unittest.TestCase):
    # Ces trois commandes sont celles que QtAdapter.apply construisait avant le lot 8 :
    # l'agent Docker ne doit pas changer de comportement.
    def test_xrandr_switches_the_output_off(self):
        self.assertEqual(power_command("xrandr", "VGA-1", "off"),
                         ["xrandr", "--output", "VGA-1", "--off"])

    def test_xrandr_switches_back_on_at_the_known_position(self):
        self.assertEqual(power_command("xrandr", "VGA-1", "on", (1920, 0)),
                         ["xrandr", "--output", "VGA-1", "--auto", "--pos", "1920x0"])

    def test_xrandr_without_a_known_position_only_asks_for_the_preferred_mode(self):
        self.assertEqual(power_command("xrandr", "VGA-1", "on"),
                         ["xrandr", "--output", "VGA-1", "--auto"])

    def test_anything_but_off_switches_on(self):
        for value in (None, "", "on"):
            with self.subTest(value=value):
                self.assertEqual(power_command("xrandr", "VGA-1", value),
                                 ["xrandr", "--output", "VGA-1", "--auto"])
                self.assertEqual(power_command("wlopm", "VGA-1", value),
                                 ["wlopm", "--json", "--on", "VGA-1"])

    def test_wlopm_switches_the_output_off_and_on(self):
        self.assertEqual(power_command("wlopm", "HDMI-A-1", "off"),
                         ["wlopm", "--json", "--off", "HDMI-A-1"])
        self.assertEqual(power_command("wlopm", "HDMI-A-1", "on"),
                         ["wlopm", "--json", "--on", "HDMI-A-1"])

    def test_wlopm_ignores_the_position_because_the_output_never_leaves_the_compositor(self):
        self.assertEqual(power_command("wlopm", "HDMI-A-1", "on", (1920, 0)),
                         ["wlopm", "--json", "--on", "HDMI-A-1"])

    def test_an_unknown_backend_is_refused(self):
        with self.assertRaises(RuntimeError) as raised:
            power_command("randr", "VGA-1", "off")
        self.assertIn("randr", str(raised.exception))


class BackendSelectionTests(unittest.TestCase):
    def test_xrandr_is_the_default_so_docker_hosts_keep_their_behaviour(self):
        self.assertEqual(configured_backend({}), "xrandr")
        self.assertEqual(configured_backend({"DISPLAY_POWER_BACKEND": ""}), "xrandr")

    def test_wlopm_is_selected_by_the_environment(self):
        self.assertEqual(configured_backend({"DISPLAY_POWER_BACKEND": "wlopm"}), "wlopm")
        self.assertEqual(configured_backend({"DISPLAY_POWER_BACKEND": " WLOPM "}), "wlopm")

    def test_an_unknown_value_names_the_variable_and_the_accepted_values(self):
        with self.assertRaises(RuntimeError) as raised:
            configured_backend({"DISPLAY_POWER_BACKEND": "cec"})
        message = str(raised.exception)
        for expected in ("DISPLAY_POWER_BACKEND", "cec", "xrandr", "wlopm"):
            self.assertIn(expected, message)

    def test_the_process_environment_is_read_when_none_is_given(self):
        with mock.patch.dict(power.os.environ, {"DISPLAY_POWER_BACKEND": "wlopm"}):
            self.assertEqual(configured_backend(), "wlopm")


class SetOutputPowerTests(unittest.TestCase):
    def test_one_command_goes_through_the_injected_launcher(self):
        recorder = Recorder()
        set_output_power("VGA-1", "off", backend="xrandr", run=recorder)
        self.assertEqual(recorder.commands, [["xrandr", "--output", "VGA-1", "--off"]])

    def test_the_backend_comes_from_the_environment_unless_given(self):
        recorder = Recorder()
        with mock.patch.dict(power.os.environ, {"DISPLAY_POWER_BACKEND": "wlopm"}):
            set_output_power("HDMI-A-1", "off", run=recorder)
            set_output_power("HDMI-A-1", "off", backend="xrandr", run=recorder)
        self.assertEqual(recorder.commands, [["wlopm", "--json", "--off", "HDMI-A-1"],
                                             ["xrandr", "--output", "HDMI-A-1", "--off"]])

    def test_without_any_setting_xrandr_runs(self):
        recorder = Recorder()
        with mock.patch.dict(power.os.environ, clear=True):
            set_output_power("VGA-1", "on", (0, 0), run=recorder)
        self.assertEqual(recorder.commands,
                         [["xrandr", "--output", "VGA-1", "--auto", "--pos", "0x0"]])

    def test_a_failing_process_is_reported_not_swallowed(self):
        for error in (subprocess.CalledProcessError(1, "xrandr"),
                      subprocess.TimeoutExpired("xrandr", 10),
                      FileNotFoundError(2, "No such file or directory", "wlopm")):
            with self.subTest(error=type(error).__name__):
                recorder = Recorder(error)
                with self.assertRaises(type(error)):
                    set_output_power("VGA-1", "off", backend="xrandr", run=recorder)
                self.assertEqual(len(recorder.commands), 1)

    def test_an_invalid_environment_launches_nothing(self):
        recorder = Recorder()
        with mock.patch.dict(power.os.environ, {"DISPLAY_POWER_BACKEND": "cec"}):
            with self.assertRaises(RuntimeError):
                set_output_power("VGA-1", "off", run=recorder)
        self.assertEqual(recorder.commands, [])


class DefaultLauncherTests(unittest.TestCase):
    def test_the_default_launcher_keeps_the_previous_subprocess_options(self):
        with mock.patch.object(power.subprocess, "run") as run:
            run_command(["xrandr", "--output", "VGA-1", "--off"])
        run.assert_called_once_with(["xrandr", "--output", "VGA-1", "--off"],
                                    check=True, capture_output=True, timeout=10)

    def test_wlopm_accepts_an_empty_error_list(self):
        command = ["wlopm", "--json", "--off", "HDMI-A-1"]
        result = subprocess.CompletedProcess(command, 0, stdout=b'{"errors":[]}', stderr=b'')
        with mock.patch.object(power.subprocess, "run", return_value=result):
            self.assertIsNone(run_command(command))

    def test_wlopm_rejects_an_operation_error_despite_exit_zero(self):
        command = ["wlopm", "--json", "--off", "HDMI-A-1"]
        result = subprocess.CompletedProcess(
            command, 0, stdout=b'{"errors":[{"error":"refused"}]}', stderr=b'')
        with mock.patch.object(power.subprocess, "run", return_value=result):
            with self.assertRaises(RuntimeError):
                run_command(command)

    def test_wlopm_rejects_missing_or_invalid_json_results(self):
        command = ["wlopm", "--json", "--off", "HDMI-A-1"]
        invalid_results = (
            b'', b'{', b'[]', b'{}', b'{"errors":null}', b'{"errors":{}}',
            b'{"errors":""}',
        )
        for stdout in invalid_results:
            with self.subTest(stdout=stdout):
                result = subprocess.CompletedProcess(command, 0, stdout=stdout, stderr=b'')
                with mock.patch.object(power.subprocess, "run", return_value=result):
                    with self.assertRaises(RuntimeError):
                        run_command(command)

    def test_wlopm_preserves_process_failures(self):
        command = ["wlopm", "--json", "--off", "HDMI-A-1"]
        for error in (subprocess.CalledProcessError(1, command),
                      subprocess.TimeoutExpired(command, 10),
                      FileNotFoundError(2, "No such file or directory", "wlopm")):
            with self.subTest(error=type(error).__name__):
                with mock.patch.object(power.subprocess, "run", side_effect=error):
                    with self.assertRaises(type(error)):
                        run_command(command)


class PowerAdapter:
    """Same call as QtAdapter.apply for `power`, without Qt, with a launcher that fails."""

    def __init__(self, error: Exception):
        self.displays = ["VGA-1"]
        self.error = error

    def apply(self, display_id, action, value=None):
        if action == "power":
            set_output_power(display_id, value, backend="xrandr", run=Recorder(self.error))


class LanCommandFailureTests(unittest.TestCase):
    """C2 : l'échec du processus d'alimentation est un échec d'affichage, comme côté distant."""

    ERRORS = (subprocess.CalledProcessError(1, "xrandr"),
              subprocess.TimeoutExpired("xrandr", 10),
              FileNotFoundError(2, "No such file or directory", "xrandr"),
              RuntimeError("DISPLAY_POWER_BACKEND doit valoir xrandr ou wlopm"))

    def agent(self, error):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        state = AgentState(Path(temporary.name), PowerAdapter(error))
        state.displays["VGA-1"].update({
            "paired": True, "token": "screen-secret", "server_online": True,
            "server_url": "https://controller.example.test", "server_fingerprint": "ab" * 32,
            "success_url": "https://controller.example.test/pairing/success/ticket"})
        return state

    def test_the_lan_path_answers_503_instead_of_unwinding(self):
        for error in self.ERRORS:
            with self.subTest(error=type(error).__name__):
                state = self.agent(error)
                with self.assertRaises(DisplayError) as raised:
                    state.command("VGA-1", "power",
                                  {"command_id": "7d444840-9dc0-11d1-b245-5ffdce74fad2",
                                   "desired_revision": 1, "power": "off"},
                                  "Bearer screen-secret")
                self.assertEqual((raised.exception.status, raised.exception.code),
                                 (503, "display_command_failed"))
                self.assertEqual(state.displays["VGA-1"]["power"], "on")

    def test_the_remote_path_gives_the_same_answer(self):
        for error in self.ERRORS:
            with self.subTest(error=type(error).__name__):
                state = self.agent(error)
                state.displays["VGA-1"]["remote"] = True
                self.assertEqual(
                    state.apply_remote_state("VGA-1", 1, "https://example.org/", "off"),
                    "display_command_failed")


if __name__ == "__main__":
    unittest.main()
