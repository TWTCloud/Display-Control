# SPDX-License-Identifier: AGPL-3.0-only
"""Run the real Python LAN agent with an observable, headless display."""

import sys
from pathlib import Path

from werkzeug.serving import make_server

from display_control.agent import AgentState, NullAdapter, create_agent_app
from display_control.common import atomic_json, ensure_certificate


class FixtureDisplay(NullAdapter):
    def __init__(self, path: Path):
        super().__init__(["VGA-1"])
        self.path = path
        atomic_json(self.path, {"events": self.events})

    def apply(self, display_id: str, action: str, value: str | None = None) -> None:
        super().apply(display_id, action, value)
        atomic_json(self.path, {"events": self.events})


def main(directory: Path, controller_url: str) -> None:
    address = "127.0.0.1"
    certificate, key, fingerprint = ensure_certificate(directory, "agent", address)
    state = AgentState(directory, FixtureDisplay(directory / "events.json"))
    server = make_server(address, 0, create_agent_app(state), threaded=True,
                         ssl_context=(str(certificate), str(key)))
    state.agent_url = f"https://{address}:{server.server_port}"
    state.agent_fingerprint = fingerprint
    state.controller_url = controller_url
    try:
        atomic_json(directory / "ready.json", {"port": server.server_port})
        server.serve_forever()
    finally:
        server.server_close()


if __name__ == "__main__":
    main(Path(sys.argv[1]), sys.argv[2])
