"""Power of one display output: which command, per backend. No Qt, so the agent tests import it."""

from __future__ import annotations

import json
import os
import subprocess
from collections.abc import Callable, Mapping

BACKEND_VARIABLE = "DISPLAY_POWER_BACKEND"
DEFAULT_BACKEND = "xrandr"
COMMAND_TIMEOUT_SECONDS = 10

CommandRunner = Callable[[list[str]], object]


def _xrandr_command(output: str, value: str | None,
                    position: tuple[int, int] | None) -> list[str]:
    # xrandr controls only this output, leaving other outputs active.
    command = ["xrandr", "--output", output]
    if value == "off":
        command.append("--off")
    else:
        # Sans --pos, --auto replace la sortie en +0+0 : elle recouvre les autres écrans.
        command.append("--auto")
        if position is not None:
            command += ["--pos", "%dx%d" % position]
    return command


def _wlopm_command(output: str, value: str | None,
                   position: tuple[int, int] | None) -> list[str]:
    # Le protocole wlr-output-power-management éteint le signal sans retirer la sortie du
    # compositeur : sa position ne change pas, il n'y a rien à restaurer.
    return ["wlopm", "--json", "--off" if value == "off" else "--on", output]


COMMAND_BUILDERS = {"xrandr": _xrandr_command, "wlopm": _wlopm_command}


def configured_backend(environment: Mapping[str, str] | None = None) -> str:
    environment = os.environ if environment is None else environment
    backend = environment.get(BACKEND_VARIABLE, "").strip().lower() or DEFAULT_BACKEND
    if backend not in COMMAND_BUILDERS:
        raise RuntimeError(f"{BACKEND_VARIABLE} doit valoir "
                           f"{' ou '.join(COMMAND_BUILDERS)}, pas '{backend}'")
    return backend


def power_command(backend: str, output: str, value: str | None,
                  position: tuple[int, int] | None = None) -> list[str]:
    if backend not in COMMAND_BUILDERS:
        raise RuntimeError(f"Backend d'alimentation inconnu : '{backend}'")
    return COMMAND_BUILDERS[backend](output, value, position)


def run_command(command: list[str]) -> None:
    result = subprocess.run(command, check=True, capture_output=True,
                            timeout=COMMAND_TIMEOUT_SECONDS)
    if command[0] == "wlopm":
        try:
            report = json.loads(result.stdout)
        except (ValueError, TypeError):
            raise RuntimeError("Résultat d’alimentation invalide.") from None
        if not isinstance(report, dict) or report.get("errors") != []:
            raise RuntimeError("La commande d’alimentation a été refusée.")


def set_output_power(output: str, value: str | None, position: tuple[int, int] | None = None,
                     *, backend: str | None = None, run: CommandRunner = run_command) -> None:
    """Raises OSError, RuntimeError or subprocess.SubprocessError when the command cannot run."""
    run(power_command(backend or configured_backend(), output, value, position))
