"""Qt WebEngine kiosk, one window per X11 output."""

from __future__ import annotations

import hashlib
import json
from urllib.parse import urlsplit

import segno

from PyQt6.QtCore import QObject, Qt, QTimer, QUrl, pyqtSignal, pyqtSlot
from PyQt6.QtGui import QColor
from PyQt6.QtWidgets import QApplication, QFrame, QLabel, QProgressBar, QVBoxLayout
from PyQt6.QtWebEngineCore import QWebEnginePage
from PyQt6.QtWebEngineWidgets import QWebEngineView

from .outputs import select_outputs
from .power import set_output_power


class KioskView(QWebEngineView):
    """Native loading feedback, including while a remote page has no DOM yet."""

    def __init__(self):
        super().__init__()
        self.loading = QFrame(self)
        self.loading.setObjectName("loading")
        self.loading.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents)
        self.loading.setStyleSheet("""
            QFrame#loading { background: #141f31; border: 1px solid #30405a;
                             border-radius: 12px; }
            QLabel { color: #e4edff; font-size: 14px; background: transparent; border: none; }
            QProgressBar { border: none; background: #283448; border-radius: 2px; }
            QProgressBar::chunk { background: #91b6ff; border-radius: 2px; }
        """)
        layout = QVBoxLayout(self.loading)
        layout.setContentsMargins(18, 12, 18, 12)
        label = QLabel("Chargement en cours…", self.loading)
        layout.addWidget(label)
        progress = QProgressBar(self.loading)
        progress.setRange(0, 0)
        progress.setTextVisible(False)
        progress.setFixedHeight(4)
        layout.addWidget(progress)
        self.loading.resize(260, 72)
        self.loading.hide()
        self.loading_delay = QTimer(self)
        self.loading_delay.setSingleShot(True)
        self.loading_delay.timeout.connect(self._show_loading)
        self.loadStarted.connect(lambda: self.loading_delay.start(250))
        self.loadFinished.connect(self._finish_loading)

    def _show_loading(self):
        self.loading.move(max(0, (self.width() - self.loading.width()) // 2), 24)
        self.loading.show()
        self.loading.raise_()

    def _finish_loading(self, _ok):
        self.loading_delay.stop()
        self.loading.hide()

    def resizeEvent(self, event):
        super().resizeEvent(event)
        self.loading.move(max(0, (self.width() - self.loading.width()) // 2), 24)


class PinnedPage(QWebEnginePage):
    def __init__(self, view, fingerprint_for_url):
        super().__init__(view)
        self.setBackgroundColor(QColor("#0b1018"))
        self.fingerprint_for_url = fingerprint_for_url
        self.certificateError.connect(self.check_certificate)

    def check_certificate(self, error):
        expected = self.fingerprint_for_url(error.url().toString())
        chain = error.certificateChain()
        actual = hashlib.sha256(bytes(chain[0].toDer())).hexdigest() if chain else ""
        if expected and actual == expected:
            error.acceptCertificate()
        else:
            error.rejectCertificate()


class QtAdapter(QObject):
    command = pyqtSignal(str, str, object)

    def __init__(self, app: QApplication, selected_outputs: list[str] | None = None,
                 dashboard_output: str = "", dashboard_url: str = "",
                 dashboard_fingerprint: str = ""):
        super().__init__()
        self.app = app
        available = [(screen.name() or f"screen-{index}", screen)
                     for index, screen in enumerate(app.screens())]
        selected, dashboard_name = select_outputs(
            [name for name, _ in available], selected_outputs or [], dashboard_output,
            allow_missing_clients=bool(dashboard_output))
        self.screens = [(name, screen) for name, screen in available if name in selected]
        self.dashboard_screen = next(
            ((name, screen) for name, screen in available if name == dashboard_name), None)
        if self.dashboard_screen and (not dashboard_url or not dashboard_fingerprint):
            raise RuntimeError("Le dashboard local exige son URL et son empreinte TLS")
        self.dashboard_url = dashboard_url
        self.dashboard_fingerprint = dashboard_fingerprint
        self.dashboard_view = None
        self.displays = [name for name, _ in self.screens]
        self.views: dict[str, QWebEngineView] = {}
        self.positions: dict[str, tuple[int, int]] = {}
        self.state = None
        self.pairing_pages: dict[str, str] = {}
        self.pairing_codes: dict[str, str] = {}
        self.command.connect(self._perform, Qt.ConnectionType.QueuedConnection)

    def set_state(self, state):
        self.state = state
        if self.dashboard_screen:
            name, screen = self.dashboard_screen
            view = KioskView()
            view.setPage(PinnedPage(view, self._dashboard_certificate))
            view.setWindowTitle("Display Control · Contrôleur")
            view.setContextMenuPolicy(Qt.ContextMenuPolicy.NoContextMenu)
            self._show_on_screen(view, screen)
            view.loadFinished.connect(self._retry_dashboard_on_failure)
            view.load(QUrl(self.dashboard_url))
            self.dashboard_view = view
        for name, screen in self.screens:
            view = KioskView()
            view.setPage(PinnedPage(view, lambda url, name=name: self._fingerprint(name, url)))
            view.setWindowTitle(f"Display Control · {name}")
            view.setContextMenuPolicy(Qt.ContextMenuPolicy.NoContextMenu)
            # Le contrôleur est la seule fenêtre interactive : les écrans pilotés ne lui volent pas le focus.
            view.setAttribute(Qt.WidgetAttribute.WA_ShowWithoutActivating)
            self._show_on_screen(view, screen)
            geometry = screen.geometry()
            self.positions[name] = (geometry.x(), geometry.y())
            self.views[name] = view
            display = state.displays[name]
            if display.get("paired"):
                if display.get("power") == "off":
                    self._perform(name, "power", "off")
                else:
                    self._perform(name, "offline", None)
            else:
                self._perform(name, "pairing", None)
        self.pairing_timer = QTimer(self)
        self.pairing_timer.timeout.connect(self.refresh_pairing_pages)
        self.pairing_timer.start(30000)

    @staticmethod
    def _show_on_screen(view, screen):
        # La fenêtre est placée AVANT d'être affichée : le gestionnaire de fenêtres choisit la
        # sortie du plein écran d'après sa position. La déplacer une fois affichée la laissait
        # « maximisée » (panneau visible) ou sur la mauvaise sortie (recouvrant le contrôleur).
        view.hide()
        view.winId()  # crée la fenêtre native pour pouvoir lui attribuer un écran avant l'affichage
        view.windowHandle().setScreen(screen)
        view.setGeometry(screen.geometry())
        view.showFullScreen()

    def _retry_dashboard_on_failure(self, ok: bool):
        # Le contrôleur peut répondre trop tard (démarrage, charge après un réveil) : sans nouvel
        # essai, l'écran intégré resterait sur la page d'erreur du navigateur.
        if not ok and self.dashboard_view:
            QTimer.singleShot(5000, lambda: self.dashboard_view.load(QUrl(self.dashboard_url)))

    def _restore(self, name: str):
        view = self.views.get(name)
        if not view:
            return
        screen = next((item for item in self.app.screens() if item.name() == name), None)
        if not screen:
            view.showFullScreen()
        elif not (view.isVisible() and view.geometry() == screen.geometry()):
            self._show_on_screen(view, screen)

    def refresh_pairing_pages(self):
        for name in self.displays:
            if not self.state.displays[name].get("paired"):
                self._perform(name, "pairing", None)

    def _fingerprint(self, name: str, url: str) -> str:
        display = self.state.displays.get(name, {})
        base = urlsplit(display.get("server_url", ""))
        requested = urlsplit(url)
        if (requested.scheme == "https" and requested.netloc == base.netloc and
                base.scheme == "https"):
            return display.get("server_fingerprint", "")
        return ""

    def _dashboard_certificate(self, url: str) -> str:
        requested = urlsplit(url)
        expected = urlsplit(self.dashboard_url)
        if requested.scheme == "https" and requested.netloc == expected.netloc:
            return self.dashboard_fingerprint
        return ""

    def apply(self, display_id: str, action: str, value: str | None = None) -> None:
        if action == "power":
            set_output_power(display_id, value, self.positions.get(display_id))
        self.command.emit(display_id, action, value)

    @pyqtSlot(str, str, object)
    def _perform(self, name: str, action: str, value):
        view = self.views.get(name)
        if not view:
            return
        if action == "power":
            if value == "off":
                view.hide()
            else:
                # Qt ne connaît l'écran rallumé qu'après la notification RandR.
                QTimer.singleShot(1000, lambda: self._restore(name))
        elif action == "navigate" and value:
            self.pairing_pages.pop(name, None)
            self.pairing_codes.pop(name, None)
            view.load(QUrl(value))
        elif action == "refresh":
            view.reload()
        elif action == "pairing":
            agent_url = self.state.agent_url
            pairing = self.state.pairing_code(name)
            if name not in self.pairing_pages or not self.pairing_codes.get(name):
                page = self.state.pairing_html(name, agent_url, pairing)
                self.pairing_pages[name] = page
                self.pairing_codes[name] = pairing[0]
                view.setHtml(page)
            elif self.pairing_codes.get(name) != pairing[0]:
                qr_src = segno.make_qr(self.state.pairing_url(name, pairing[0], agent_url),
                                       error="M").png_data_uri(scale=10, border=4)
                payload = json.dumps({"code": pairing[0], "expiresAt": pairing[1] * 1000,
                                      "qrSrc": qr_src})
                view.page().runJavaScript(f"window.updatePairing({payload});")
                self.pairing_codes[name] = pairing[0]
        elif action == "offline":
            self.pairing_pages.pop(name, None)
            self.pairing_codes.pop(name, None)
            view.setHtml(self.state.offline_html(name))
