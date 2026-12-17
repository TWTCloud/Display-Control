"""The controller speaks and looks like the display screens: same logo, same shell, formal French."""

import re
import tempfile
import unittest
from pathlib import Path

from display_control import totp
from display_control.common import ensure_certificate
from display_control.discovery import DiscoveredDisplay
from display_control.entitlements import WorkspaceLimits
from display_control.screens import BRAND_MARK
from display_control.security import AttemptLimiter
from display_control.server import Controller, create_server_app
from support import Clock, control_names

EMAIL = "demo@example.test"
PASSWORD = "correct horse battery"
OUTSIDE = {"REMOTE_ADDR": "203.0.113.9"}
PUBLIC_URL = "https://display.example.org"

# Words that only a person addressed as « tu » is given ; none may reach a page.
INFORMAL = re.compile(
    r"\b(ton|tes|ta|toi|tu|entre|saisis|vérifie|vérifie-les|réessaie|scanne|appaire|choisis|ajoute|"
    r"crée|confirme|renseigne|lis|ouvre|relève|utilise|active|désactive|retourne|gère|pilote|"
    r"regarde|attends|patiente|clique)\b", re.IGNORECASE)


class Stub:
    def __init__(self, displays):
        self.displays = displays

    def snapshot(self):
        return self.displays

    def get(self, key):
        return next((item for item in self.displays if item.key == key), None)


class BlockingLimiter(AttemptLimiter):
    def retry_after(self, ip, account=None):
        return 30


def visible(page: str) -> str:
    """The page without its style and script: what a person reads, plus attributes such as
    labels and placeholders, which are read too. Inline data URIs go as well: a QR code is random
    base64, where « + » and « / » make word boundaries, so a word such as « ta » turned up in
    about one page in 300 and failed the wording check by chance."""
    without_code = re.sub(r"<(style|script)\b.*?</\1>", "", page, flags=re.DOTALL)
    return re.sub(r"data:[^\"')\s]*", "", without_code)


class VisibleTests(unittest.TestCase):
    def test_inline_images_are_not_read_as_wording(self):
        image = '<img src="data:image/png;base64,Q/Ki0EW3VoR/TA+vnd6U" alt="QR">'
        self.assertIsNone(INFORMAL.search(visible(f"<p>Bonjour</p>{image}")))
        self.assertIsNotNone(INFORMAL.search(visible(f"<p>Entre ton code</p>{image}")),
                             "the wording check must still read the text around the image")


class DesignTestCase(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        root = Path(self.temporary.name)
        _, _, fingerprint = ensure_certificate(root / "server", "server", "127.0.0.1")
        self.controller = Controller(root / "server", "https://127.0.0.1:8780", fingerprint)

    def tearDown(self):
        self.temporary.cleanup()

    def app(self, password="", email="", **options):
        options.setdefault("limiter", AttemptLimiter(clock=Clock()))
        return create_server_app(self.controller, password, admin_email=email, **options)

    def csrf(self, client, path):
        return re.search(r'name=csrf value="([^"]+)"',
                         client.get(path, environ_overrides=OUTSIDE).get_data(as_text=True)).group(1)

    def signed_in(self, app):
        client = app.test_client()
        client.post("/login", data={"csrf": self.csrf(client, "/login"), "email": EMAIL,
                                    "password": PASSWORD})
        return client

    def check(self, name: str, page: str):
        with self.subTest(page=name):
            self.assertNotIn("▣", page)
            self.assertEqual(page.count(BRAND_MARK), 1, "the product logo, once")
            self.assertRegex(page, r'<header( class="(no-clock|with-nav|no-clock with-nav)")?><div class="brand">')
            self.assertEqual(len(re.findall(r"<script\b", page)), 1)
            self.assertRegex(page, r'<script nonce="[A-Za-z0-9_-]+">')
            self.assertNotIn("controller.css", page)
            match = INFORMAL.search(visible(page))
            self.assertIsNone(match, f"informal wording: {match and match.group(0)}")


class AccessPageTests(DesignTestCase):
    def test_setup_pages_in_all_their_views(self):
        app = self.app()
        client = app.test_client()
        self.check("setup screen of the machine", client.get("/setup").get_data(as_text=True))
        self.check("setup form on the machine",
                   client.get("/setup?manual=1").get_data(as_text=True))
        self.check("setup form from elsewhere",
                   client.get("/setup", environ_overrides=OUTSIDE).get_data(as_text=True))
        wrong = client.post("/setup", data={"csrf": self.csrf(client, "/setup"),
                                            "setup_code": "0000-0000-0000-0000"},
                            environ_overrides=OUTSIDE)
        self.check("setup refused", wrong.get_data(as_text=True))

    def test_setup_screen_without_a_public_url(self):
        page = self.app().test_client().get("/setup").get_data(as_text=True)
        self.check("setup screen without QR", page)

    def test_the_setup_screen_follows_the_welcome_screen_layout(self):
        page = self.app(public_url=PUBLIC_URL).test_client().get("/setup").get_data(as_text=True)
        for marker in ('<p class="eyebrow">Bienvenue</p>', '<ol class="steps">',
                       'class="pair-card"', 'class="code code-setup"', 'class="qr-block"',
                       "SCANNEZ POUR CONFIGURER", '<span class="status">'):
            self.assertIn(marker, page)

    def test_login_pages_of_both_modes(self):
        self.controller.create_first_user(EMAIL, PASSWORD)
        client = self.app().test_client()
        self.check("login", client.get("/login").get_data(as_text=True))
        failed = client.post("/login", data={"csrf": self.csrf(client, "/login"), "email": EMAIL,
                                             "password": "wrong password!"})
        self.assertIn("Veuillez réessayer", failed.get_data(as_text=True))
        self.check("login failed", failed.get_data(as_text=True))
        self.check("login, password only",
                   create_server_app(self.controller, "short").test_client()
                   .get("/login").get_data(as_text=True))

    def test_login_pages_carry_no_clock_date_or_status(self):
        ident = self.controller.create_first_user(EMAIL, PASSWORD)
        self.controller.enable_totp(ident, totp.generate_secret(), 0)
        client = self.app().test_client()
        client.post("/login", data={"csrf": self.csrf(client, "/login"), "email": EMAIL,
                                    "password": PASSWORD})
        for name, page in (("login", self.app().test_client().get("/login")),
                           ("second step", client.get("/login/totp"))):
            body = page.get_data(as_text=True)
            with self.subTest(page=name):
                self.assertEqual(page.status_code, 200)
                for absent in ('id="clock"', 'id="date"', "Contrôleur actif", "<footer>"):
                    self.assertNotIn(absent, body)

    def test_second_step_page(self):
        ident = self.controller.create_first_user(EMAIL, PASSWORD)
        self.controller.enable_totp(ident, totp.generate_secret(), 0)
        client = self.app().test_client()
        client.post("/login", data={"csrf": self.csrf(client, "/login"), "email": EMAIL,
                                    "password": PASSWORD})
        self.check("second step", client.get("/login/totp").get_data(as_text=True))

    def test_error_pages_say_something_a_person_understands(self):
        self.controller.create_first_user(EMAIL, PASSWORD)
        client = self.app().test_client()
        refused = client.post("/login", data={"email": EMAIL, "password": PASSWORD})
        self.assertEqual(refused.status_code, 403)
        self.check("csrf refused", refused.get_data(as_text=True))
        self.assertNotIn("invalid_csrf", refused.get_data(as_text=True))
        blocked = self.app(limiter=BlockingLimiter()).test_client()
        slow = blocked.post("/login", data={"csrf": self.csrf(blocked, "/login"), "email": EMAIL,
                                            "password": PASSWORD})
        self.assertEqual(slow.status_code, 429)
        self.assertIn("Veuillez réessayer dans 30 s", slow.get_data(as_text=True))
        self.check("too many attempts", slow.get_data(as_text=True))
        gone = client.post("/setup", data={})
        self.assertEqual(gone.status_code, 404)
        self.assertIn("Page introuvable", gone.get_data(as_text=True))
        self.check("not found", gone.get_data(as_text=True))


class SignedInPageTests(DesignTestCase):
    def setUp(self):
        super().setUp()
        self.controller.create_first_user(EMAIL, PASSWORD)

    def test_account_page_in_its_three_states(self):
        client = self.signed_in(self.app())
        self.check("account", client.get("/account").get_data(as_text=True))
        client.post("/account/totp/start", data={"csrf": self.csrf(client, "/account")})
        pending = client.get("/account").get_data(as_text=True)
        self.assertIn('class="totp-secret"', pending)
        self.check("account, second factor pending", pending)
        self.controller.enable_totp(self.controller.only_user_id(), totp.generate_secret(), 0)
        # The session is already open: turning the factor on afterwards does not end it.
        self.check("account, second factor on", client.get("/account").get_data(as_text=True))

    def test_refused_forms_of_the_account_page(self):
        client = self.signed_in(self.app())
        token = self.csrf(client, "/account")
        client.post("/account/totp/start", data={"csrf": token})
        wrong_code = client.post("/account/totp/enable", data={"csrf": token, "code": "000000"})
        self.assertEqual(wrong_code.status_code, 400)
        self.check("second factor, wrong code", wrong_code.get_data(as_text=True))
        wrong_password = client.post("/account/password", data={
            "csrf": token, "current": "not the password", "password": "another long passphrase",
            "confirmation": "another long passphrase"})
        self.assertEqual(wrong_password.status_code, 401)
        self.check("password change, wrong current", wrong_password.get_data(as_text=True))
        short = client.post("/account/password", data={
            "csrf": token, "current": PASSWORD, "password": "short", "confirmation": "short"})
        self.assertEqual(short.status_code, 400)
        self.check("password change, too short", short.get_data(as_text=True))
        self.controller.enable_totp(self.controller.only_user_id(), totp.generate_secret(), 0)
        disabled = client.post("/account/totp/disable", data={
            "csrf": token, "password": "not the password", "code": "000000"})
        self.assertEqual(disabled.status_code, 401)
        self.check("second factor off, refused", disabled.get_data(as_text=True))

    def test_account_page_when_the_configuration_sets_the_password(self):
        client = self.signed_in(self.app(password=PASSWORD, email=EMAIL))
        self.check("account, password from configuration",
                   client.get("/account").get_data(as_text=True))

    def test_dashboard_without_and_with_screens(self):
        client = self.signed_in(self.app())
        page = client.get("/").get_data(as_text=True)
        self.assertIn("Vos écrans", page)
        self.check("dashboard, no screen", page)
        with self.controller._db() as db:
            origin = self.controller.origin_workspace()
            db.execute("INSERT INTO displays (id, agent_url, agent_fingerprint, display_id, label, "
                       "ticket, state, url, power, revision, workspace_id) VALUES "
                       "('a', 'https://10.0.0.2:8781', ?, 'VGA-1', 'screen-2 · VGA-1', 't1', "
                       "'paired', 'https://exemple.test', 'on', 1, ?), "
                       "('b', 'https://10.0.0.3:8781', ?, 'HDMI-1', 'screen-1 · HDMI-1', 't2', "
                       "'paired', '', 'off', 1, ?)", ("a" * 64, origin, "b" * 64, origin))
        shown = [DiscoveredDisplay("k1", "https://10.0.0.4:8781", "c" * 64, "HDMI-2", "salon"),
                 DiscoveredDisplay("k2", "https://10.0.0.5:8781", "d" * 64, "HDMI-3", "cave", True)]
        client = self.signed_in(self.app(discovery=Stub(shown)))
        page = client.get("/").get_data(as_text=True)
        for text in ("Écran du réseau local", "Allumé", "Éteint", "Écran détecté", "Dissociez-le",
                     "État relevé à la dernière commande"):
            self.assertIn(text, page)
        # Nothing checks a local screen between two commands: no green "on" for it.
        self.assertIn('<span class="pill pill-neutral"><i class="dot"></i> Allumé</span>', page)
        self.assertNotIn('<span class="pill "><i class="dot"></i> Allumé</span>', page)
        self.check("dashboard, screens", page)
        names = control_names(page)
        self.assertEqual(sorted(set(names)), sorted(names), "each action names its own screen")
        for name in ("Dissocier screen-2 · VGA-1", "Éteindre screen-2 · VGA-1",
                     "Allumer screen-1 · HDMI-1", "Rafraîchir screen-1 · HDMI-1",
                     "Afficher la page sur screen-1 · HDMI-1",
                     "Appairer cet écran : salon · HDMI-2", "Code affiché sur l’écran salon · HDMI-2"):
            self.assertIn(name, names)

    def test_a_reached_limit_warns_next_to_the_screens_and_in_the_form(self):
        with self.controller._db() as db:
            db.execute("INSERT INTO displays (id, agent_url, agent_fingerprint, display_id, label, ticket, "
                       "state, transport, workspace_id) VALUES ('r', '', '', 'DP-1', 'hall', 't', 'paired', "
                       "'remote', ?)", (self.controller.origin_workspace(),))
        limits = WorkspaceLimits(self.controller.db_path, 1, clock=self.controller.clock)
        page = self.signed_in(self.app(entitlements=limits)).get("/").get_data(as_text=True)
        warning = page.index('<p class="notice notice-warning" role="status">Vous avez atteint votre limite')
        self.assertLess(warning, page.index('<div class="display-list">'))
        self.assertGreater(page.index("Limite d’écrans atteinte :"), page.index('id="remote-title"'))
        self.assertNotIn('<p class="notice" role="status">Vous avez atteint', page)

    def test_dashboard_when_opened_from_a_pairing_qr_code(self):
        client = self.signed_in(self.app())
        query = ("/?pair=123456&agent_url=https://10.0.0.2:8781&display_id=HDMI-1"
                 f"&agent_fingerprint={'a' * 64}")
        client.get(query)
        page = client.get("/").get_data(as_text=True)
        self.assertIn("Dernière étape", page)
        self.check("dashboard, pairing prefilled", page)

    def test_navigation_lives_in_the_header_of_the_signed_in_pages(self):
        client = self.signed_in(self.app())
        for path in ("/", "/account"):
            with self.subTest(path=path):
                page = client.get(path).get_data(as_text=True)
                header = page[page.index("<header"):page.index("</header>")]
                for expected in ('href="/account"', 'action="/logout"', "Déconnexion"):
                    self.assertIn(expected, header)
                    self.assertNotIn(expected, page[page.index("</main>"):])
        self.assertNotIn("header-actions\"", self.app().test_client().get("/login").get_data(as_text=True))


if __name__ == "__main__":
    unittest.main()
