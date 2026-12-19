# SPDX-License-Identifier: AGPL-3.0-only
"""Render the shared fixture with the installed Python kiosk adapter."""

import sys
from pathlib import Path

from PyQt6.QtWidgets import QApplication

from display_control.viewer import QtAdapter


class PairingFixture:
    agent_url = "https://agent.example.invalid:8781"

    def __init__(self, names, page):
        self.displays = dict.fromkeys(names, {"paired": False})
        self.page = page

    def pairing_code(self, _name):
        return "314159", 0

    def pairing_html(self, _name, _agent_url, _pairing):
        return self.page


app = QApplication(["display-control"])
adapter = QtAdapter(app)
adapter.set_state(PairingFixture(adapter.displays, Path(sys.argv[1]).read_text(encoding="utf-8")))
for view in adapter.views.values():
    view.titleChanged.connect(view.setWindowTitle)
sys.exit(app.exec())
