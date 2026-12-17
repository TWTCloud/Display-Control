"""Cross-account isolation corpus (spec lot 5 §5.7), as far as tranche 5a goes: I01 to I09,
I11 to I14, I17, I18 and the part of I22 that exists before sign-up. I10 (account deletion) is
5c, I16 (sign-up race) is 5b, I15 lives in test_migration and I21 in test_accounts.

Each refused case also checks that nothing of the other account changed and that no request
left for an agent."""

import ast
import re
import tempfile
import threading
import uuid
from dataclasses import replace
from pathlib import Path
from types import SimpleNamespace
from typing import NamedTuple
from unittest import TestCase, main
from unittest.mock import patch

from display_control.common import DisplayError
from display_control.discovery import DiscoveredDisplay
from display_control.mqtt_bridge import MqttBridge
from display_control.remote import ENROLMENT_TOKEN_SECONDS, MAX_PENDING_PER_IP, Hello, ProtocolError
from display_control.server import Controller, create_server_app
from support import ACCOUNT_PASSWORD, AGENT_IP, Clock, FakeLink, csrf_of, login_as, two_workspaces

NONCE = re.compile(rb'nonce="[^"]+"|nonce-[\w-]+')
PACKAGE = Path(__file__).resolve().parent.parent / "display_control"


def comparable(response) -> tuple:
    """A response with its per-request nonce removed: everything else must match byte for byte.
    The session cookie is left out because its expiry follows the clock."""
    headers = sorted((name, NONCE.sub(b"", value.encode()).decode())
                     for name, value in response.headers.items() if name != "Set-Cookie")
    return response.status_code, headers, NONCE.sub(b"", response.get_data())


def hello(outputs, tokens=None, enrolment="", agent_id=None, hostname="screen"):
    return Hello(agent_id or str(uuid.uuid4()), hostname, tuple(outputs), dict(tokens or {}),
                 enrolment)


class Discovery:
    def __init__(self, displays):
        self.displays = displays

    def snapshot(self):
        return self.displays

    def get(self, key):
        return next((item for item in self.displays if item.key == key), None)


class IsolationCase(TestCase):
    app_options: dict = {}

    def setUp(self):
        self.f = two_workspaces(self, **self.app_options)
        self.agent_requests = patch("display_control.server.pinned_request",
                                    side_effect=AssertionError("request sent to an agent"))
        self.fingerprints = patch("display_control.server.fetch_fingerprint",
                                  side_effect=AssertionError("connection to an agent"))
        for patcher in (self.agent_requests, self.fingerprints):
            patcher.start()
            self.addCleanup(patcher.stop)

    def page(self, side, path="/"):
        return side.client.get(path).get_data(as_text=True)

    def post(self, side, path, **form):
        return side.client.post(path, data={"csrf": csrf_of(self.page(side)), **form})

    def snapshot(self, side) -> list[dict]:
        return self.f.controller.rows(side.workspace)

    def waiting_code(self, ip="198.51.100.7", hostname="cuisine", output="DP-1"):
        link = FakeLink()
        self.f.hub.accept(link, ip, hello([output], hostname=hostname))
        return link, link.of_type("code")[0]["code"]


class DashboardTests(IsolationCase):
    def test_i01_each_dashboard_shows_only_its_own_screens(self):
        page_a, page_b = self.page(self.f.a), self.page(self.f.b)
        for foreign in (self.f.b.remote_id, self.f.b.hostname, self.f.b.url):
            self.assertNotIn(foreign, page_a)
        for foreign in (self.f.a.remote_id, self.f.a.lan_id, self.f.a.hostname, "salon-a",
                        "192.0.2.11"):
            self.assertNotIn(foreign, page_b)
        self.assertIn("2 écrans</p>", page_a)
        self.assertIn("1 écran</p>", page_b)
        self.assertIn(self.f.b.url, page_b)

    def test_i03_a_workspace_named_by_the_client_is_ignored_on_the_dashboard(self):
        forged = self.f.a.client.get(f"/?workspace_id={self.f.b.workspace}",
                                     headers={"X-Workspace": self.f.b.workspace,
                                              "X-Workspace-Id": self.f.b.workspace})
        self.f.a.client.set_cookie("workspace_id", self.f.b.workspace)
        page = forged.get_data(as_text=True) + self.page(self.f.a)
        self.assertNotIn(self.f.b.url, page)
        self.assertNotIn(self.f.b.remote_id, page)


class ForeignDisplayTests(IsolationCase):
    ACTIONS = (("url", "https://elsewhere.example.test/"), ("power", "off"), ("refresh", ""),
               ("revoke", ""))

    def assert_b_untouched(self, before, sent_before):
        self.assertEqual(self.snapshot(self.f.b), before)
        self.assertEqual(self.f.b.link.sent, sent_before)
        self.assertTrue(self.f.hub.online(self.f.b.remote_id))

    def test_i02_a_foreign_display_answers_exactly_like_a_missing_one(self):
        before, sent_before = self.snapshot(self.f.b), list(self.f.b.link.sent)
        for action, value in self.ACTIONS:
            with self.subTest(action=action):
                foreign = self.post(self.f.a, f"/displays/{self.f.b.remote_id}/{action}",
                                    value=value)
                missing = self.post(self.f.a, f"/displays/{uuid.uuid4()}/{action}",
                                    value=value)
                self.assertEqual(foreign.status_code, 404)
                self.assertIn("Écran introuvable", foreign.get_data(as_text=True))
                self.assertEqual(comparable(foreign), comparable(missing))
        self.assert_b_untouched(before, sent_before)

    def test_i02_b_cannot_reach_the_lan_screen_of_the_origin_workspace(self):
        before = self.snapshot(self.f.a)
        for action, value in self.ACTIONS:
            with self.subTest(action=action):
                response = self.post(self.f.b, f"/displays/{self.f.a.lan_id}/{action}",
                                     value=value)
                self.assertEqual(response.status_code, 404)
        self.assertEqual(self.snapshot(self.f.a), before)

    def test_i02_the_controller_methods_refuse_a_foreign_display(self):
        calls = (lambda: self.f.controller.row(self.f.a.workspace, self.f.b.remote_id),
                 lambda: self.f.controller.command(self.f.a.workspace, self.f.b.remote_id,
                                                   "power", "off"),
                 lambda: self.f.controller.revoke(self.f.a.workspace, self.f.b.remote_id),
                 lambda: self.f.controller.revoke(self.f.b.workspace, self.f.a.lan_id))
        for call in calls:
            with self.assertRaises(DisplayError) as raised:
                call()
            self.assertEqual((raised.exception.code, raised.exception.status),
                             ("unknown_display", 404))
        self.assertEqual(len(self.snapshot(self.f.b)), 1)
        self.assertEqual(len(self.snapshot(self.f.a)), 2)

    def test_i03_a_workspace_named_by_the_client_is_ignored_on_commands(self):
        before, sent_before = self.snapshot(self.f.b), list(self.f.b.link.sent)
        target = f"/displays/{self.f.b.remote_id}/url"
        client = self.f.a.client
        csrf = csrf_of(self.page(self.f.a))
        client.set_cookie("workspace_id", self.f.b.workspace)
        forged = (
            client.post(target, data={"csrf": csrf, "value": "https://x.example.test/",
                                      "workspace_id": self.f.b.workspace}),
            client.post(f"{target}?workspace_id={self.f.b.workspace}",
                        data={"csrf": csrf, "value": "https://x.example.test/"}),
            client.post(target, data={"csrf": csrf, "value": "https://x.example.test/"},
                        headers={"X-Workspace": self.f.b.workspace,
                                 "X-Workspace-Id": self.f.b.workspace}))
        for response in forged:
            self.assertEqual(response.status_code, 404)
        as_json = client.post(target, json={"workspace_id": self.f.b.workspace,
                                            "value": "https://x.example.test/"})
        self.assertIn(as_json.status_code, (403, 404))
        self.assert_b_untouched(before, sent_before)

    def test_i07_an_agent_of_b_claiming_the_identity_of_a_screen_of_a_replaces_nothing(self):
        intruder = FakeLink()
        self.f.hub.accept(intruder, AGENT_IP, hello(
            [self.f.a.output], agent_id=self.f.a.agent_id, hostname=self.f.a.hostname,
            enrolment=self.f.b.waiting_token))
        a_row = self.f.controller.row(self.f.a.workspace, self.f.a.remote_id)
        self.assertEqual(a_row["agent_id"], self.f.a.agent_id)
        self.assertTrue(self.f.hub.online(self.f.a.remote_id))
        self.assertIsNone(self.f.a.link.closed_with)
        self.assertEqual(len(intruder.of_type("enrolled")), 1)
        self.assertEqual(len(self.snapshot(self.f.b)), 2)
        self.assertEqual(len(self.snapshot(self.f.a)), 2)

    def test_enrolling_again_still_replaces_the_screen_of_the_same_workspace(self):
        again = FakeLink()
        self.f.hub.accept(again, AGENT_IP, hello(
            [self.f.a.output], agent_id=self.f.a.agent_id, hostname=self.f.a.hostname,
            enrolment=self.f.a.waiting_token))
        (remote,) = [row for row in self.snapshot(self.f.a) if row["transport"] == "remote"]
        self.assertNotEqual(remote["id"], self.f.a.remote_id)
        self.assertEqual(self.f.a.link.closed_with, "replaced")


class EnrolmentTests(IsolationCase):
    def test_i05_a_token_of_a_enrols_into_a_and_its_cap_spares_b(self):
        link = FakeLink()
        self.assertEqual(self.f.hub.accept(link, AGENT_IP, hello(
            ["DP-1"], hostname="nouveau", enrolment=self.f.a.waiting_token)), 0)
        created = [row for row in self.snapshot(self.f.a) if row["label"] == "nouveau · DP-1"]
        self.assertEqual(len(created), 1)
        self.assertNotIn(created[0]["id"], self.page(self.f.b))
        self.assertNotIn("nouveau", self.page(self.f.b))
        for _ in range(10):
            self.f.hub.create_enrolment_token(self.f.a.workspace)
        refused = self.post(self.f.a, "/remote/tokens")
        self.assertEqual(refused.status_code, 429)
        self.assertIn("Trop de jetons", refused.get_data(as_text=True))
        self.assertEqual(self.post(self.f.b, "/remote/tokens").status_code, 200)

    def test_i06_b_confirms_a_code_and_the_screen_lands_in_b_once(self):
        _, code = self.waiting_code(hostname="cuisine-b")
        a_before = self.snapshot(self.f.a)
        page = self.post(self.f.b, "/remote/claim", code=code).get_data(as_text=True)
        self.assertIn("cuisine-b", page)
        confirmed = self.f.b.client.post("/remote/claim/confirm",
                                         data={"csrf": csrf_of(page), "code": code})
        self.assertEqual(confirmed.status_code, 302)
        created = [row for row in self.snapshot(self.f.b) if row["label"] == "cuisine-b · DP-1"]
        self.assertEqual(len(created), 1)
        self.assertEqual(self.snapshot(self.f.a), a_before)
        self.assertNotIn("cuisine-b", self.page(self.f.a))
        self.assertEqual(self.post(self.f.b, "/remote/claim/confirm", code=code).status_code,
                         403)
        self.assertEqual(self.post(self.f.a, "/remote/claim/confirm", code=code).status_code,
                         403)
        self.assertEqual(self.snapshot(self.f.a), a_before)

    def test_i06_two_simultaneous_confirmations_make_a_single_screen(self):
        _, code = self.waiting_code(hostname="couloir")
        barrier, results = threading.Barrier(2), []

        def confirm(side):
            barrier.wait()
            try:
                results.append(self.f.hub.claim(side.workspace, code)["workspace_id"])
            except DisplayError as error:
                results.append(error.code)

        threads = [threading.Thread(target=confirm, args=(side,)) for side in (self.f.a, self.f.b)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual(results.count("invalid_enrolment_code"), 1)
        made = [row for side in (self.f.a, self.f.b) for row in self.snapshot(side)
                if row["label"] == "couloir · DP-1"]
        self.assertEqual(len(made), 1)

    def test_i08_a_screen_token_of_a_for_an_output_of_b_is_revoked_and_counted(self):
        before, sent_before = self.snapshot(self.f.b), list(self.f.b.link.sent)
        link = FakeLink()
        refused = self.f.hub.accept(link, AGENT_IP, hello(
            [self.f.b.output], tokens={self.f.b.output: self.f.a.screen_token}))
        self.assertEqual(refused, 1)
        self.assertEqual(link.refused, 1)
        self.assertEqual(link.of_type("revoked"), [{"output": self.f.b.output}])
        self.assertEqual(link.of_type("state"), [])
        self.assertEqual(self.snapshot(self.f.b), before)
        self.assertEqual(self.f.b.link.sent, sent_before)
        self.assertTrue(self.f.hub.online(self.f.b.remote_id))

    def test_i09_a_link_serving_a_cannot_be_claimed_by_b(self):
        link = FakeLink()
        self.f.hub.accept(link, AGENT_IP, hello(
            [self.f.a.output, "DP-1"], tokens={self.f.a.output: self.f.a.screen_token},
            agent_id=self.f.a.agent_id, hostname=self.f.a.hostname))
        code = link.of_type("code")[0]["code"]
        before = self.snapshot(self.f.b)
        unknown = self.post(self.f.b, "/remote/claim", code="ABCDEFGH")
        refused = self.post(self.f.b, "/remote/claim", code=code)
        self.assertEqual(refused.status_code, 403)
        # The form shows the typed code again: B learns nothing it did not send.
        unknown.set_data(unknown.get_data().replace(b"ABCDEFGH", code.encode()))
        self.assertEqual(comparable(refused), comparable(unknown))
        self.assertEqual(self.post(self.f.b, "/remote/claim/confirm", code=code).status_code,
                         403)
        self.assertEqual(self.snapshot(self.f.b), before)
        self.assertEqual(link.of_type("enrolled"), [])
        # The code stays usable by the workspace the link already serves.
        self.assertEqual(self.post(self.f.a, "/remote/claim/confirm", code=code).status_code,
                         302)
        self.assertEqual(len(self.snapshot(self.f.a)), 3)

    def test_i09_a_link_serving_a_refuses_bs_enrolment_token_without_using_it(self):
        link = FakeLink()
        before_b = self.snapshot(self.f.b)
        refused = self.f.hub.accept(link, AGENT_IP, hello(
            [self.f.a.output, "DP-2"], tokens={self.f.a.output: self.f.a.screen_token},
            enrolment=self.f.b.waiting_token))

        self.assertEqual((refused, link.refused), (1, 1))
        self.assertEqual(self.f.hub._link_workspaces(link), {self.f.a.workspace})
        self.assertEqual(link.of_type("error"), [{"code": "enrolment_token_invalid"}])
        self.assertEqual(link.of_type("enrolled"), [])
        self.assertEqual([frame["output"] for frame in link.of_type("state")],
                         [self.f.a.output])
        self.assertEqual(self.snapshot(self.f.b), before_b)
        self.assertEqual(link.of_type("code")[0]["output"], "DP-2")

        b_link = FakeLink()
        self.assertEqual(self.f.hub.accept(b_link, AGENT_IP, hello(
            ["DP-2"], enrolment=self.f.b.waiting_token)), 0)
        self.assertEqual(self.f.hub._link_workspaces(b_link), {self.f.b.workspace})
        self.assertEqual(len(b_link.of_type("enrolled")), 1)

    def test_i09_a_link_serving_a_refuses_bs_screen_token(self):
        link = FakeLink()
        before_b, sent_before = self.snapshot(self.f.b), list(self.f.b.link.sent)
        refused = self.f.hub.accept(link, AGENT_IP, hello(
            [self.f.a.output, self.f.b.output], tokens={
                self.f.a.output: self.f.a.screen_token,
                self.f.b.output: self.f.b.screen_token}))

        self.assertEqual((refused, link.refused), (1, 1))
        self.assertEqual(self.f.hub._link_workspaces(link), {self.f.a.workspace})
        self.assertEqual(link.of_type("revoked"), [{"output": self.f.b.output}])
        self.assertEqual([frame["output"] for frame in link.of_type("state")],
                         [self.f.a.output])
        self.assertEqual(self.snapshot(self.f.b), before_b)
        self.assertEqual(self.f.b.link.sent, sent_before)
        self.assertIsNone(self.f.b.link.closed_with)

    def test_i09_two_screen_tokens_from_a_reconnect_on_one_link(self):
        second = FakeLink()
        self.assertEqual(self.f.hub.accept(second, AGENT_IP, hello(
            ["DP-2"], enrolment=self.f.a.waiting_token)), 0)
        second_token = second.of_type("enrolled")[0]["screens"][0]["screen_token"]

        link = FakeLink()
        refused = self.f.hub.accept(link, AGENT_IP, hello(
            [self.f.a.output, "DP-2"], tokens={
                self.f.a.output: self.f.a.screen_token, "DP-2": second_token}))

        self.assertEqual((refused, link.refused), (0, 0))
        self.assertEqual(self.f.hub._link_workspaces(link), {self.f.a.workspace})
        self.assertEqual({frame["output"] for frame in link.of_type("state")},
                         {self.f.a.output, "DP-2"})
        self.assertEqual(link.of_type("revoked"), [])


class CapTests(IsolationCase):
    def test_i18_pending_requests_of_one_address_leave_room_for_another(self):
        for index in range(MAX_PENDING_PER_IP):
            self.waiting_code(ip=AGENT_IP, output=f"O{index}")
        with self.assertRaises(ProtocolError):
            self.waiting_code(ip=AGENT_IP, output="O9")
        _, code = self.waiting_code(ip="198.51.100.20", hostname="ailleurs")
        self.assertEqual(self.f.hub.claim(self.f.b.workspace, code)["workspace_id"],
                         self.f.b.workspace)

    def test_i18_the_instance_cap_on_enrolment_tokens_holds_for_everyone(self):
        expires = int(self.f.clock.now) + ENROLMENT_TOKEN_SECONDS
        with self.f.controller._db() as db:
            db.execute("INSERT INTO workspaces (id, created_at) VALUES ('bulk', 0)")
            db.executemany("INSERT INTO enrolment_tokens (id_hash, expires_at, workspace_id) "
                           "VALUES (?, ?, 'bulk')",
                           [(f"bulk-{index}", expires) for index in range(998)])
        for side in (self.f.a, self.f.b):
            with self.assertRaises(DisplayError) as raised:
                self.f.hub.create_enrolment_token(side.workspace)
            self.assertEqual((raised.exception.code, raised.exception.status),
                             ("enrolment_busy", 429))
        self.assertEqual(self.post(self.f.b, "/remote/tokens").status_code, 429)
        self.f.clock.now += ENROLMENT_TOKEN_SECONDS + 1
        self.assertTrue(self.f.hub.create_enrolment_token(self.f.b.workspace))


class SessionTests(IsolationCase):
    def test_i04_a_session_dies_with_its_account(self):
        with self.f.controller._db() as db:
            db.execute("DELETE FROM users WHERE id = ?", (self.f.b.account,))
        response = self.f.b.client.get("/")
        self.assertEqual(response.status_code, 302)
        self.assertEqual(response.headers["Location"], "/login")
        refused = self.f.b.client.post(f"/displays/{self.f.b.remote_id}/refresh",
                                       data={"csrf": "anything"})
        self.assertEqual(refused.status_code, 303)
        self.assertTrue(self.f.hub.online(self.f.b.remote_id))
        self.assertEqual(self.f.a.client.get("/").status_code, 200)

    def test_i17_a_cookie_planted_before_login_opens_nothing_after_it(self):
        client = self.f.app.test_client()
        client.get("/login")
        planted = client.get_cookie("__Host-session").value
        self.assertEqual(login_as(client, self.f.a.email).status_code, 302)
        self.assertNotEqual(client.get_cookie("__Host-session").value, planted)
        attacker = self.f.app.test_client()
        attacker.set_cookie("__Host-session", planted)
        self.assertEqual(attacker.get("/").status_code, 302)


class LanTests(IsolationCase):
    app_options = {"discovery": Discovery([DiscoveredDisplay(
        "service-1", "https://192.0.2.40:8781", "c" * 64, "HDMI-3", "detecte")])}

    def test_i12_a_workspace_without_lan_access_pairs_nothing_and_connects_nowhere(self):
        before = self.snapshot(self.f.b)
        page = self.page(self.f.b)
        for lan_only in ('action="/pair"', 'action="/pair/discovered"', "Écrans détectés",
                         "detecte", 'href="#pair"'):
            self.assertNotIn(lan_only, page)
        refused = (
            self.post(self.f.b, "/pair", agent_url="https://192.0.2.40:8781",
                      agent_fingerprint="", display_id="", code="123456"),
            self.post(self.f.b, "/pair/discovered", service="service-1", code="123456"))
        for response in refused:
            self.assertEqual(response.status_code, 403)
            self.assertIn("Appairage local indisponible", response.get_data(as_text=True))
        with self.assertRaises(DisplayError) as raised:
            self.f.controller.pair(self.f.b.workspace, "https://192.0.2.40:8781", "", "",
                                   "123456", "")
        self.assertEqual(raised.exception.code, "lan_pairing_unavailable")
        self.assertEqual(self.agent_requests.target.pinned_request.call_count, 0)
        self.assertEqual(self.fingerprints.target.fetch_fingerprint.call_count, 0)
        self.assertEqual(self.snapshot(self.f.b), before)

    def test_the_origin_workspace_keeps_its_lan_sections(self):
        page = self.page(self.f.a)
        for lan_only in ('action="/pair"', 'action="/pair/discovered"', "Écrans détectés",
                         "detecte"):
            self.assertIn(lan_only, page)


class MqttTests(IsolationCase):
    def test_i11_the_bridge_only_sees_and_drives_the_origin_workspace(self):
        with self.f.controller._db() as db:
            db.execute("INSERT INTO displays (id, agent_url, agent_fingerprint, display_id, "
                       "label, ticket, token, state, workspace_id) VALUES ('lan-b', "
                       "'https://192.0.2.50:8781', ?, 'HDMI-1', 'b', 'ticket-lan-b', ?, "
                       "'paired', ?)", ("b" * 64, b"sealed", self.f.b.workspace))
        published = {}
        client = SimpleNamespace(publish=lambda topic, payload, qos, retain:
                                 published.__setitem__(topic, payload),
                                 subscribe=lambda topic, qos: None)
        bridge = MqttBridge(self.f.controller, {"a-host": "192.0.2.11", "b-host": "192.0.2.50"},
                            "broker.local", client=client)
        self.assertEqual([row["id"] for row in bridge._rows_for("a-host")], [self.f.a.lan_id])
        self.assertEqual(bridge._rows_for("b-host"), [])
        with patch("display_control.mqtt_bridge.pinned_request", side_effect=OSError("down")), \
                patch.object(self.f.controller, "command") as command:
            bridge.handle("kiosk/cmd", b"off")
            bridge.handle("kiosk/b-host/url", b"https://example.org/")
            bridge.handle("kiosk/display/lanb/cmd", b"off")
        self.assertEqual([call.args[:2] for call in command.call_args_list],
                         [(self.f.a.workspace, self.f.a.lan_id)])
        self.assertNotIn("homeassistant/switch/display_control_lanb/config", published)
        self.assertIn("homeassistant/switch/display_control_lana/config", published)


class WebReaderIsolationTests(IsolationCase):
    reader_origin = "https://reader.example.test"
    app_options = {"public_url": "https://admin.example.test", "reader_url": reader_origin,
                   "local_addresses": ("localhost",)}

    def reader_post(self, browser, path, payload=None, *, csrf="", headers=None):
        return browser.post(path, base_url=self.reader_origin, json=payload or {},
                            headers={"Origin": self.reader_origin, "X-CSRF-Token": csrf,
                                     **(headers or {})})

    def paired_reader(self, side):
        browser = self.f.app.test_client()
        pending = self.reader_post(browser, "/v2/reader/pairing")
        self.assertEqual(pending.status_code, 200, pending.text)
        claimed = self.post(side, "/reader/claim/confirm", code=pending.json["code"],
                            name=f"lecteur-{side.email[0]}")
        self.assertEqual(claimed.status_code, 302, claimed.text)
        exchanged = self.reader_post(browser, "/v2/reader/pairing", csrf=pending.json["csrf_token"])
        self.assertEqual(exchanged.status_code, 200, exchanged.text)
        (surface,) = [row for row in self.snapshot(side) if row["transport"] == "web"]
        cookie = browser.get_cookie("__Host-reader", domain="reader.example.test").value
        return SimpleNamespace(browser=browser, ident=surface["id"], cookie=cookie,
                               csrf=exchanged.json["csrf_token"], instance=str(uuid.uuid4()))

    def test_i02_web_admin_actions_cannot_reach_another_accounts_reader(self):
        reader = self.paired_reader(self.f.b)
        before = self.snapshot(self.f.b)
        for action in ("url", "refresh", "reload_player", "power", "revoke"):
            with self.subTest(action=action):
                foreign = self.post(self.f.a, f"/displays/{reader.ident}/{action}",
                                    value="https://intruder.example.test/")
                missing = self.post(self.f.a, f"/displays/{uuid.uuid4()}/{action}",
                                    value="https://intruder.example.test/")
                self.assertEqual(foreign.status_code, 404)
                self.assertEqual(comparable(foreign), comparable(missing))
        forged = self.f.a.client.post(
            f"/displays/{reader.ident}/url?workspace_id={self.f.b.workspace}",
            data={"csrf": csrf_of(self.page(self.f.a)), "workspace_id": self.f.b.workspace,
                  "value": "https://intruder.example.test/"},
            headers={"X-Workspace": self.f.b.workspace, "X-Workspace-Id": self.f.b.workspace})
        self.assertEqual(forged.status_code, 404)
        self.assertEqual(self.snapshot(self.f.b), before)

    def test_i14_web_identity_requires_matching_session_surface_and_workspace(self):
        a, b = self.paired_reader(self.f.a), self.paired_reader(self.f.b)
        service, hub = self.f.controller.reader_service, self.f.controller.reader_hub
        identity_a, identity_b = service.authenticate(a.cookie), service.authenticate(b.cookie)
        before_a, before_b = self.snapshot(self.f.a), self.snapshot(self.f.b)
        for fields in ({"workspace_id": identity_b.workspace_id},
                       {"surface_id": identity_b.surface_id},
                       {"session_id": identity_b.session_id},
                       {"workspace_id": identity_b.workspace_id, "surface_id": identity_b.surface_id}):
            with self.subTest(fields=tuple(fields)), self.assertRaises(DisplayError) as raised:
                hub.sync(replace(identity_a, **fields), a.instance, 0)
            self.assertEqual((raised.exception.code, raised.exception.status), ("revoked", 403))
        self.assertEqual(self.snapshot(self.f.a), before_a)
        self.assertEqual(self.snapshot(self.f.b), before_b)

    def test_i11_web_command_receipts_and_results_keep_the_credentials_workspace(self):
        a, b = self.paired_reader(self.f.a), self.paired_reader(self.f.b)
        hub = self.f.controller.reader_hub
        for reader in (a, b):
            reply = self.reader_post(reader.browser, "/v2/reader/sync",
                                     {"instance": reader.instance, "applied_revision": 0, "messages": []},
                                     csrf=reader.csrf)
            self.assertEqual(reply.status_code, 200, reply.text)
            reader.generation = reply.json["snapshot"]["surfaces"][0]["generation"]
        command_id = str(uuid.uuid4())
        for side, reader in ((self.f.a, a), (self.f.b, b)):
            hub.command(side.workspace, reader.ident, "reload_content", command_id=command_id,
                        expected_revision=0)
        before_b = hub.commands(self.f.b.workspace, b.ident)
        for kind, fields in (("command_received", {}), ("command_result", {"status": "applied"})):
            message = {"protocol_version": 2, "type": kind, "output": "web", "generation": a.generation,
                       "command_id": command_id, **fields}
            reply = self.reader_post(
                a.browser, f"/v2/reader/sync?workspace_id={self.f.b.workspace}",
                {"instance": a.instance, "applied_revision": 0, "generation": a.generation,
                 "messages": [message]}, csrf=a.csrf,
                headers={"X-Workspace": self.f.b.workspace, "X-Workspace-Id": self.f.b.workspace})
            self.assertEqual(reply.status_code, 200, reply.text)
            self.assertEqual(hub.commands(self.f.b.workspace, b.ident), before_b)
        self.assertEqual(hub.commands(self.f.a.workspace, a.ident)[0]["status"], "applied")
        self.assertEqual(before_b[0]["status"], "pending")


class LogTests(IsolationCase):
    def test_i13_logs_hold_no_address_password_token_or_code(self):
        waiting = FakeLink()
        with self.assertLogs("display_control", "DEBUG") as logs:
            login_as(self.f.app.test_client(), self.f.a.email, "wrong password!")
            login_as(self.f.app.test_client(), self.f.b.email)
            self.f.hub.accept(FakeLink(), AGENT_IP, hello(["VGA-2"], enrolment=self.f.a.waiting_token))
            self.f.hub.accept(waiting, AGENT_IP, hello(["VGA-3"]))
            self.f.hub.accept(FakeLink(), AGENT_IP, hello(
                [self.f.b.output], tokens={self.f.b.output: self.f.a.screen_token}))
            self.post(self.f.a, f"/displays/{self.f.b.remote_id}/refresh")
            self.post(self.f.b, "/remote/claim/confirm", code=waiting.of_type("code")[0]["code"])
        output = "\n".join(logs.output)
        code = waiting.of_type("code")[0]["code"]
        for secret in ("example.test", ACCOUNT_PASSWORD, "wrong password!",
                       self.f.a.waiting_token, self.f.a.screen_token, self.f.b.screen_token,
                       code, self.f.a.workspace, self.f.b.workspace):
            self.assertNotIn(secret, output)
        self.assertRegex(output, r"user=[0-9a-f]{16}")


class ModeTests(TestCase):
    def test_i22_the_password_only_mode_has_no_account_route(self):
        with tempfile.TemporaryDirectory() as directory:
            controller = Controller(Path(directory), "https://10.0.0.1:8780", "00" * 32,
                                    clock=Clock())
            client = create_server_app(controller, "short").test_client()
            for path in ("/signup", "/join", "/recover", "/setup", "/account"):
                with self.subTest(path=path):
                    self.assertEqual(client.get(path).status_code, 404)


# Every exception is keyed by its exact SQL and the containing function. A new query in
# an exempt function is reviewed independently. Reasons are recorded beside the inventory.
UNSCOPED_ACCESSES = {
    ("remote_hub", "RemoteHub.create_enrolment_token",
     "DELETE FROM enrolment_tokens WHERE expires_at <= ? OR used_at IS NOT NULL"):
        "global purge of expired or consumed capabilities before issuance",
    ("remote_hub", "RemoteHub.create_enrolment_token",
     "SELECT COUNT(*) FROM enrolment_tokens"):
        "global instance capacity metric, returns only a count",
    ("remote_hub", "RemoteHub._legacy_command",
     "UPDATE displays SET {}=?, revision=revision+1, last_error='' WHERE id=? AND workspace_id=?"):
        "dynamic SET column is restricted to url/power; WHERE binds the authenticated workspace",
    ("schema", "_base", "ALTER TABLE displays ADD COLUMN {} {}"):
        "schema migration adds one of four fixed display columns",
    ("schema", "_workspaces",
     "ALTER TABLE {} ADD COLUMN workspace_id TEXT REFERENCES workspaces(id)"):
        "migration iterates fixed WORKSPACE_TABLES to add the ownership column",
    ("schema", "_workspaces", "UPDATE {} SET workspace_id = ?"):
        "migration assigns existing rows in fixed WORKSPACE_TABLES to origin",
    ("schema", "_workspaces",
     "CREATE TRIGGER {}_workspace_insert BEFORE INSERT ON {} WHEN NEW.workspace_id IS NULL BEGIN SELECT RAISE(ABORT, 'workspace_id is required'); END"):
        "migration creates ownership INSERT triggers for fixed WORKSPACE_TABLES",
    ("schema", "_workspaces",
     "CREATE TRIGGER {}_workspace_update BEFORE UPDATE OF workspace_id ON {} WHEN NEW.workspace_id IS NOT OLD.workspace_id BEGIN SELECT RAISE(ABORT, 'workspace_id never changes'); END"):
        "migration creates immutable ownership UPDATE triggers for fixed WORKSPACE_TABLES",
    ("schema", "migrate", "PRAGMA user_version = {}"):
        "migration writes its fixed schema-step number to SQLite metadata",
    ("reader_schema", "migrate_readers", "ALTER TABLE displays ADD COLUMN {} {}"):
        "migration adds only the fixed reader metadata column definitions",
    ("reader_schema", "migrate_readers", "CREATE INDEX {}_workspace ON {} (workspace_id)"):
        "migration indexes the six fixed NOT NULL workspace-owned reader tables",
    ("reader_schema", "migrate_readers",
     "CREATE TRIGGER {}_workspace_update BEFORE UPDATE OF workspace_id ON {} WHEN NEW.workspace_id IS NOT OLD.workspace_id BEGIN SELECT RAISE(ABORT, 'workspace_id never changes'); END"):
        "migration makes ownership immutable in those six fixed reader tables",
    ("reader_service", "ReaderService._purge_pairings",
     "SELECT surface_id, workspace_id, expires_at FROM reader_pairings WHERE {}"):
        "expiry/startup scan keeps bounded live exchange bindings; cleanup keeps each row's owner",
    ("reader_service", "ReaderService._purge_pairings", "DELETE FROM reader_pairing_requests WHERE {}"):
        "same expiry/startup purge of anonymous unclaimed requests, which have no workspace",
    ("reader_service", "ReaderService._delete_surface",
     "DELETE FROM {} WHERE surface_id=? AND workspace_id=?"):
        "five fixed reader tables are deleted using the authenticated workspace and surface",
    ("schema", "_workspaces", "UPDATE users SET config_managed = 1"):
        "migration labels existing local users as configuration managed",
    ("server", "reset_totp",
     "UPDATE users SET totp_secret=NULL, totp_last_step=0 WHERE email=?"):
        "local machine recovery command selects the account by email",
    ("server", "insert_account",
     "SELECT id FROM workspaces WHERE NOT EXISTS (SELECT 1 FROM users WHERE users.workspace_id = workspaces.id) ORDER BY created_at, rowid LIMIT 1"):
        "account creation seeks an ownerless workspace, including migrated origin",
    ("server", "create_account", "SELECT 1 FROM users WHERE email = ?"):
        "local machine account creation checks global email uniqueness",
    ("server", "Controller.sync_admin",
     "SELECT id, password_hash, workspace_id FROM users WHERE email = ?"):
        "configured administrator lookup; following code checks origin workspace",
    ("server", "Controller.sync_admin",
     "SELECT email FROM users WHERE config_managed = 1 AND email != ?"):
        "configuration reconciliation logs removed managed identities",
    ("server", "Controller.sync_admin",
     "DELETE FROM users WHERE config_managed = 1 AND email != ?"):
        "configuration reconciliation removes only obsolete managed accounts",
    ("server", "Controller.sync_admin",
     "UPDATE users SET config_managed = 1 WHERE id = ?"):
        "configured administrator ID was selected and checked against origin above",
    ("server", "Controller.sync_admin",
     "UPDATE users SET password_hash = ? WHERE id = ?"):
        "password rotation of that checked configured administrator ID",
    ("server", "Controller.user_count", "SELECT COUNT(*) FROM users"):
        "global setup status, count only",
    ("server", "Controller.only_user_id", "SELECT id FROM users LIMIT 1"):
        "single-user password-only mode selects its sole account",
    ("server", "Controller.create_first_user", "SELECT 1 FROM users LIMIT 1"):
        "atomic global first-account setup gate",
    ("server", "Controller.signup_user", "SELECT 1 FROM users WHERE email = ?"):
        "public signup checks global email uniqueness before creating a new isolated workspace",
    ("server", "Controller.change_password",
     "UPDATE users SET password_hash = ? WHERE id = ?"):
        "ID comes from the authenticated account changing its password",
    ("server", "Controller.account_workspace",
     "SELECT workspace_id FROM users WHERE id = ?"):
        "authenticated session account ID resolves its own workspace",
    ("server", "Controller.user_by_email", "SELECT * FROM users WHERE email = ?"):
        "login lookup by entered email before the account is authenticated",
    ("server", "Controller.user", "SELECT * FROM users WHERE id = ?"):
        "account ID comes from authenticated session or login challenge",
    ("server", "Controller.enable_totp",
     "UPDATE users SET totp_secret=?, totp_last_step=? WHERE id=?"):
        "ID comes from authenticated account enabling TOTP",
    ("server", "Controller.disable_totp",
     "UPDATE users SET totp_secret=NULL, totp_last_step=0 WHERE id=?"):
        "ID comes from authenticated account disabling TOTP",
    ("server", "Controller.check_totp",
     "UPDATE users SET totp_last_step=? WHERE id=? AND totp_last_step<?"):
        "TOTP replay update for account ID selected by login challenge",
    ("server", "Controller.row_unscoped", "SELECT * FROM displays WHERE id = ?"):
        "hub display ID comes from authenticated screen token or link",
    ("server", "Controller.display_count", "SELECT COUNT(*) FROM displays"):
        "local operator instance metric, count only (spec C9)",
    ("server", "create_server_app.success",
     "SELECT label,state FROM displays WHERE ticket=?"):
        "secret pairing ticket is the success-page capability (spec §3.8)",
    ("server", "create_server_app.success",
     "UPDATE displays SET success_views=success_views+1 WHERE ticket=?"):
        "view count for that same secret pairing ticket",
}
# Dynamic exceptions also lock the names of interpolated expressions and bound arguments.
# The SQL template alone would let a different expression inherit an existing exception.
DYNAMIC_EXEMPTIONS = {
    ("remote_hub", "RemoteHub._legacy_command",
     "UPDATE displays SET {}=?, revision=revision+1, last_error='' WHERE id=? AND workspace_id=?"):
        (("action",), ("value", "ident", "workspace_id")),
    ("schema", "_base", "ALTER TABLE displays ADD COLUMN {} {}"):
        (("name", "definition"), None),
    ("schema", "_workspaces",
     "ALTER TABLE {} ADD COLUMN workspace_id TEXT REFERENCES workspaces(id)"):
        (("name",), None),
    ("schema", "_workspaces", "UPDATE {} SET workspace_id = ?"):
        (("name",), ("origin",)),
    ("schema", "_workspaces",
     "CREATE TRIGGER {}_workspace_insert BEFORE INSERT ON {} WHEN NEW.workspace_id IS NULL BEGIN SELECT RAISE(ABORT, 'workspace_id is required'); END"):
        (("name", "name"), None),
    ("schema", "_workspaces",
     "CREATE TRIGGER {}_workspace_update BEFORE UPDATE OF workspace_id ON {} WHEN NEW.workspace_id IS NOT OLD.workspace_id BEGIN SELECT RAISE(ABORT, 'workspace_id never changes'); END"):
        (("name", "name"), None),
    ("schema", "migrate", "PRAGMA user_version = {}"):
        (("number",), None),
    ("reader_schema", "migrate_readers", "ALTER TABLE displays ADD COLUMN {} {}"):
        (("name", "definition"), None),
    ("reader_schema", "migrate_readers", "CREATE INDEX {}_workspace ON {} (workspace_id)"):
        (("table", "table"), None),
    ("reader_schema", "migrate_readers",
     "CREATE TRIGGER {}_workspace_update BEFORE UPDATE OF workspace_id ON {} WHEN NEW.workspace_id IS NOT OLD.workspace_id BEGIN SELECT RAISE(ABORT, 'workspace_id never changes'); END"):
        (("table", "table"), None),
    ("reader_service", "ReaderService._purge_pairings",
     "SELECT surface_id, workspace_id, expires_at FROM reader_pairings WHERE {}"):
        (("condition",), ("values",)),
    ("reader_service", "ReaderService._purge_pairings", "DELETE FROM reader_pairing_requests WHERE {}"):
        (("condition",), ("values",)),
    ("reader_service", "ReaderService._delete_surface",
     "DELETE FROM {} WHERE surface_id=? AND workspace_id=?"):
        (("table",), ("surface_id", "workspace_id")),
}
# Reviewed statements pin every bound expression, including subscripts and calls.
# An identical template with another workspace or credential must not inherit approval.
REVIEW_REQUIRED_SCOPES = {("reader_service", "ReaderService.claim"),
                          ("reader_service", "ReaderService._purge_pairings"),
                          ("reader_service", "ReaderService._exchange"),
                          ("reader_service", "ReaderService._post"),
                          ("remote_hub", "RemoteHub._create_display"),
                          ("remote_hub", "RemoteHub._prepare_attachment"),
                          ("remote_hub", "RemoteHub._authenticate"),
                          ("remote_hub", "RemoteHub._enrolment_workspace"),
                          ("remote_hub", "RemoteHub._enrol_outputs"),
                          ("remote_hub", "RemoteHub._link_workspaces"),
                          ("remote_hub", "RemoteHub._touch"),
                          ("remote_hub", "RemoteHub._refresh"),
                          ("remote_hub", "RemoteHub._record_ack"),
                          ("remote_hub", "RemoteHub.last_refresh"),
                          ("remote_hub", "RemoteHub.revoke"),
                          ("reader_hub", "ReaderHub.command"),
                          ("reader_hub", "ReaderHub._row"),
                          ("reader_hub", "ReaderHub.commands"),
                          ("docker_control", "DockerControl.prepare"),
                          ("docker_control", "DockerControl._current"),
                          ("docker_control", "DockerControl._state_ack"),
                          ("docker_control", "DockerControl.command"),
                          ("surface_control", "adopt_revision"),
                          ("surface_control", "CommandJournal.sweep"),
                          ("surface_control", "CommandJournal.force"),
                          ("surface_control", "CommandJournal.resume"),
                          ("surface_control", "CommandJournal.receive"),
                          ("surface_control", "CommandJournal.create"),
                          ("relay_schema", "migrate_relay"),
                          ("relay_service", "_delete_resource"),
                          ("relay_service", "remove_display_rows"),
                          ("relay_service", "RelayService._attachments"),
                          ("relay_service", "RelayService._owner"),
                          ("relay_service", "RelayService._insert"),
                          ("relay_service", "RelayService.announce"),
                          ("relay_service", "RelayService.resources"),
                          ("relay_service", "RelayService.assignments"),
                          ("relay_service", "RelayService._resource"),
                          ("relay_service", "RelayService.enable"),
                          ("relay_service", "RelayService.disable"),
                          ("relay_service", "RelayService.assign"),
                          ("relay_service", "RelayService.unassign"),
                          ("relay_service", "RelayService._access_row"),
                          ("relay_service", "RelayService.verify_capability"),
                          ("restore", "restore_invalidate"),
                          ("usage", "usage_report")}
# Repair/exchange and v1 receipts retain their identity, status and deadline even when
# a weaker query would pass the general workspace filter. Every tracked query here is reviewed.
REVIEWED_BINDINGS = {
    # Local operator report opens mode=ro + query_only and validates every workspace UUID.
    # Only IDs and aggregate plan/screen counts are selected; no account or screen details.
    ("usage", "usage_report", "SELECT id FROM workspaces ORDER BY id"):
        None,
    ("usage", "usage_report", "SELECT max_screens FROM workspace_plans WHERE workspace_id = ?"):
        ("workspace_id",),
    ("usage", "usage_report",
     "SELECT transport, COUNT(*) FROM displays WHERE workspace_id = ? AND transport IN ('remote', 'web') GROUP BY transport"):
        ("workspace_id",),
    # Local operator command: email lookup resolves one ID inside BEGIN IMMEDIATE.
    ("account_commands", "reset_password", "SELECT id, config_managed FROM users WHERE email = ?"):
        ("email",),
    ("account_commands", "reset_password", "UPDATE users SET password_hash = ? WHERE id = ?"):
        ("hashed", "account"),
    # That same resolved operator-selected account loses all outstanding login credentials.
    ("account_commands", "reset_password", "DELETE FROM auth_sessions WHERE account = ?"):
        ("account",),
    ("account_commands", "reset_password", "DELETE FROM auth_challenges WHERE account = ?"):
        ("account",),
    # Operator reset invalidates only recovery mail proofs issued to that resolved account.
    ("account_commands", "reset_password", "DELETE FROM email_tokens WHERE user_id = ? AND purpose = ?"):
        ("account", "'recovery'"),
    # The caller supplies an authenticated account, or an ID selected by the offline CLI.
    # Its owner is resolved once under the caller's existing writer transaction.
    ("account_commands", "delete_account_rows",
     "SELECT email, workspace_id, config_managed FROM users WHERE id = ?"):
        ("user_id",),
    # Tombstones come from this owner's session secrets. IGNORE never replaces a foreign hash.
    ("account_commands", "delete_account_rows",
     "INSERT OR IGNORE INTO reader_revocations (id_hash,surface_id,workspace_id,revoked_at,expires_at) VALUES (?,?,?,?,?)"):
        ("secret_hash", "surface_id", "workspace_id", "now", "now + READER_REVOCATION_SECONDS"),
    ("account_commands", "delete_account_rows", "DELETE FROM recovery_codes WHERE user_id = ?"):
        ("user_id",),
    # This workspace ID is taken from the selected user's row, inside the same transaction.
    ("account_commands", "delete_account_rows", "SELECT lan_access FROM workspaces WHERE id = ?"):
        ("workspace_id",),
    ("account_commands", "delete_account_rows", "DELETE FROM auth_sessions WHERE account = ?"):
        ("user_id",),
    ("account_commands", "delete_account_rows", "DELETE FROM auth_challenges WHERE account = ?"):
        ("user_id",),
    # Both identifiers come from the selected user row, never independent client arguments.
    ("account_commands", "delete_account_rows", "DELETE FROM email_tokens WHERE user_id = ? OR email = ?"):
        ("user_id", "email"),
    ("account_commands", "delete_account_rows", "DELETE FROM workspaces WHERE id = ?"):
        ("workspace_id",),
    # Only deleting the origin creates a fresh empty UUID; no existing owner's ID is reused.
    ("account_commands", "delete_account_rows",
     "INSERT INTO workspaces (id, created_at, lan_access) VALUES (?, ?, 1)"):
        ("replacement_origin_id", "now"),
    # Offline operator deletion selects its exact normalized email inside BEGIN IMMEDIATE.
    ("account_commands", "delete_account", "SELECT id FROM users WHERE email = ?"):
        ("email",),
    # account is the signed-in session ID's account or the opaque login challenge's account.
    # Sensitive changes reread this row and compare the verified password hash in the transaction.
    ("account_security", "AccountSecurity._user", "SELECT * FROM users WHERE id=?"):
        ("account",),
    # Replay prevention updates only that reread user's accepted TOTP step.
    ("account_security", "AccountSecurity._factor",
     "UPDATE users SET totp_last_step=? WHERE id=? AND totp_last_step<?"):
        ("step", "user['id']", "step"),
    # Activation verifies its pending secret and refuses a current secret in the same transaction.
    ("account_security", "AccountSecurity.enable_totp",
     "UPDATE users SET totp_secret=?,totp_last_step=? WHERE id=?"):
        ("self.controller.cipher.encrypt(secret.encode())", "step", "account"),
    # Password snapshot equality and a current TOTP/backup proof precede both mutations.
    ("account_security", "AccountSecurity._factor_change",
     "UPDATE users SET totp_secret=NULL,totp_last_step=0 WHERE id=?"):
        ("account",),
    ("account_security", "AccountSecurity._factor_change", "DELETE FROM recovery_codes WHERE user_id=?"):
        ("account",),
    # Both the account and the preserved session come from the current authenticated request.
    ("account_security", "AccountSecurity._end_others",
     "DELETE FROM auth_sessions WHERE account=? AND id_hash!=?"):
        ("account", "token_hash(keep_sid)"),
    ("account_security", "AccountSecurity._end_others", "DELETE FROM auth_challenges WHERE account=?"):
        ("account",),
    # The password-verified login issued this opaque challenge; its hash selects the account.
    ("account_security", "AccountSecurity.finish_challenge",
     "SELECT account,attempts FROM auth_challenges WHERE id_hash=? AND expires_at>?"):
        ("digest", "now"),
    ("account_security", "AccountSecurity.finish_challenge",
     "UPDATE auth_challenges SET attempts=attempts+1 WHERE id_hash=?"):
        ("digest",),
    ("account_security", "AccountSecurity.finish_challenge", "DELETE FROM auth_challenges WHERE id_hash=?"):
        ("digest",),
    # The factor and challenge are consumed in the same transaction as this user's session.
    ("account_security", "AccountSecurity.finish_challenge",
     "INSERT INTO auth_sessions (id_hash,account,created_at,expires_at) VALUES (?,?,?,?)"):
        ("token_hash(sid)", "user['id']", "now", "now + ttl_seconds"),
    # These two identity lookups validate the same authenticated/operator workspace argument.
    ("entitlements", "_check_workspace", "SELECT 1 FROM workspaces WHERE id = ?"):
        ("workspace_id",),
    ("reader_service", "ReaderService.claim", "SELECT 1 FROM workspaces WHERE id=?"):
        ("workspace_id",),
    # Migration creates one fresh origin UUID; signup creates a fresh workspace or adopts
    # only an ownerless one selected by insert_account's separately listed query.
    ("schema", "_workspaces", "INSERT INTO workspaces (id, created_at, lan_access) VALUES (?, ?, 1)"):
        ("origin", "now"),
    ("server", "insert_account", "INSERT INTO workspaces (id, created_at) VALUES (?, ?)"):
        ("workspace", "now"),
    # Startup and credential issuance globally purge expired capabilities only.
    ("server", "Controller.__init__", "DELETE FROM auth_sessions WHERE expires_at <= ?"):
        ("int(clock())",),
    ("server", "Controller.__init__", "DELETE FROM auth_challenges WHERE expires_at <= ?"):
        ("int(clock())",),
    # Configuration reconciliation checks that its selected user belongs to this origin.
    ("server", "Controller.sync_admin", "SELECT id FROM workspaces WHERE lan_access = 1"):
        None,
    ("server", "Controller.sync_admin", "DELETE FROM auth_sessions WHERE account = ?"):
        ("row['id']",),
    # Password-only operator mode uses the single origin; tenant LAN checks use their own ID.
    ("server", "Controller.origin_workspace", "SELECT id FROM workspaces WHERE lan_access = 1"):
        None,
    ("server", "Controller.lan_access", "SELECT lan_access FROM workspaces WHERE id = ?"):
        ("workspace_id",),
    ("server", "Controller.create_session", "DELETE FROM auth_sessions WHERE expires_at <= ?"):
        ("now",),
    # account comes from successful login/setup/signup, including the local password mode.
    ("server", "Controller.create_session",
     "INSERT INTO auth_sessions (id_hash, account, created_at, expires_at) VALUES (?, ?, ?, ?)"):
        ("token_hash(sid)", "account", "now", "now + ttl_seconds"),
    # The opaque session cookie selects its row; expiry is checked before sliding it.
    ("server", "Controller.session_account",
     "SELECT account, expires_at FROM auth_sessions WHERE id_hash = ?"):
        ("token_hash(sid)",),
    ("server", "Controller.session_account",
     "UPDATE auth_sessions SET expires_at = ? WHERE id_hash = ?"):
        ("now + ttl_seconds", "token_hash(sid)"),
    ("server", "Controller.end_session", "DELETE FROM auth_sessions WHERE id_hash = ?"):
        ("token_hash(sid)",),
    # Password changes keep only this authenticated request's own session for that account.
    ("server", "Controller.end_other_sessions",
     "DELETE FROM auth_sessions WHERE account = ? AND id_hash != ?"):
        ("account", "token_hash(keep_sid)"),
    ("server", "Controller.create_challenge", "DELETE FROM auth_challenges WHERE expires_at <= ?"):
        ("now",),
    # A password-verified account gets a new unpredictable challenge, never an entered ID.
    ("server", "Controller.create_challenge",
     "INSERT INTO auth_challenges (id_hash, account, expires_at) VALUES (?, ?, ?)"):
        ("token_hash(cid)", "account", "now + ttl_seconds"),
    ("server", "Controller.challenge_account",
     "SELECT account FROM auth_challenges WHERE id_hash = ? AND expires_at > ?"):
        ("token_hash(cid)", "int(self.clock())"),
    # Legacy challenge helpers retain the same opaque capability for every counted attempt.
    ("server", "Controller.use_challenge_attempt", "DELETE FROM auth_challenges WHERE expires_at <= ?"):
        ("int(self.clock())",),
    ("server", "Controller.use_challenge_attempt",
     "UPDATE auth_challenges SET attempts = attempts + 1 WHERE id_hash = ?"):
        ("token_hash(cid)",),
    ("server", "Controller.use_challenge_attempt",
     "SELECT account, attempts FROM auth_challenges WHERE id_hash = ?"):
        ("token_hash(cid)",),
    ("server", "Controller.use_challenge_attempt", "DELETE FROM auth_challenges WHERE id_hash = ?"):
        ("token_hash(cid)",),
    ("server", "Controller.end_challenge", "DELETE FROM auth_challenges WHERE id_hash = ?"):
        ("token_hash(cid)",),
    # A fresh hashed enrolment capability selects its owner; replacement candidates
    # stay inside that owner and the output. Consuming it retains the same deadline.
    ("remote_hub", "RemoteHub._enrolment_workspace",
     "SELECT workspace_id FROM enrolment_tokens WHERE id_hash=? AND used_at IS NULL AND expires_at > ?"):
        ("token_hash(token)", "now"),
    ("remote_hub", "RemoteHub._enrol_outputs",
     "SELECT id FROM displays WHERE transport='remote' AND agent_id=? AND display_id=? AND workspace_id=?"):
        ("link.agent_id", "output", "workspace_id"),
    ("remote_hub", "RemoteHub._enrol_outputs",
     "UPDATE enrolment_tokens SET used_at=? WHERE workspace_id=? AND id_hash=? AND used_at IS NULL AND expires_at > ?"):
        ("now", "workspace_id", "token_hash(enrolment_token)", "now"),
    # The same v1/v2 registry resolves ownership using the opaque screen credential
    # and output together. Neither agent_id nor a client-selected workspace authenticates it.
    ("remote_hub", "RemoteHub._authenticate",
     "SELECT id, workspace_id FROM displays WHERE transport='remote' AND screen_token_hash=? AND display_id=?"):
        ("token_hash(token)", "output"),
    # Registry-only helpers receive IDs already attached by that credential check.
    # These deliberately unscoped accesses pin the complete argument expressions too.
    ("remote_hub", "RemoteHub._link_workspaces", "SELECT workspace_id FROM displays WHERE id = ?"):
        ("ident",),
    ("remote_hub", "RemoteHub._touch", "UPDATE displays SET last_seen=? WHERE id=?"):
        ("int(now)", "ident"),
    # Replacement IDs were selected in this workspace by _enrol_outputs. Commands and
    # displays are removed together before the new authenticated output is inserted.
    ("remote_hub", "RemoteHub._create_display", "DELETE FROM commands WHERE surface_id=? AND workspace_id=?"):
        ("old", "workspace_id"),
    ("remote_hub", "RemoteHub._create_display", "DELETE FROM displays WHERE id=? AND workspace_id=?"):
        ("old", "workspace_id"),
    ("remote_hub", "RemoteHub._create_display",
     "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,token,state,transport,screen_token_hash,agent_id,last_seen,workspace_id) VALUES (?,?,?,?,?,?,NULL,'paired','remote',?,?,?,?)"):
        ("ident", "''", "''", "output", "label", "ticket", "token_hash(token)", "link.agent_id",
         "int(self.clock())", "workspace_id"),
    # Attachment rechecks the resolved owner/output under the writer before advancing
    # the generation. A v1 receiver clears v2 metadata and render evidence atomically.
    ("remote_hub", "RemoteHub._prepare_attachment",
     "SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("ident", "workspace_id"),
    ("remote_hub", "RemoteHub._prepare_attachment",
     "UPDATE displays SET generation=?,protocol_major=1,protocol_minor=NULL,application_version=NULL,build_id=NULL,capabilities=NULL,render_status='unknown',last_seen=? WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("generation", "int(self.clock())", "ident", "workspace_id"),
    # Admin lookup already checked ownership/remote transport. The journal query returns
    # only this surface's latest inserted refresh, even if the clock moved backwards.
    ("remote_hub", "RemoteHub.last_refresh",
     "SELECT command_id,status,error,created_at,result_at,target_revision FROM commands WHERE surface_id=? AND workspace_id=? AND action=? ORDER BY rowid DESC LIMIT 1"):
        ("ident", "workspace_id", "'reload_content' if row['protocol_major'] == 2 else 'refresh'"),
    # The writer rechecks this owned remote output and the current live link before insert.
    ("remote_hub", "RemoteHub._refresh",
     "SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("ident", "workspace_id"),
    # Persist unknown before send. The instance is generated by the server for the
    # connection; this v1 command has no queue, grant or upsert/replay path.
    ("remote_hub", "RemoteHub._refresh",
     "INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,generation,instance,status,created_at,expires_at) VALUES (?,?,?,'refresh',?,?,?,'unknown',?,?)"):
        ("ident", "command_id", "workspace_id", "row['revision']", "row['generation']",
         "link.instance", "now", "now + REFRESH_RECEIPT_SECONDS"),
    # The authenticated admin's surface and its journal are deleted in the same transaction.
    ("remote_hub", "RemoteHub.revoke", "DELETE FROM commands WHERE surface_id=? AND workspace_id=?"):
        ("ident", "workspace_id"),
    ("remote_hub", "RemoteHub.revoke", "DELETE FROM displays WHERE id=? AND workspace_id=?"):
        ("ident", "workspace_id"),
    # Only the active authenticated link/output reaches this writer. A receipt must
    # match the UUID, owner, server instance and current generation, once and before expiry.
    ("remote_hub", "RemoteHub._record_ack",
     "UPDATE commands SET status=?,error=?,result_at=? WHERE surface_id=? AND command_id=? AND workspace_id=? AND action='refresh' AND instance=? AND generation=? AND status='unknown' AND expires_at>?"):
        ("ack.status", "ack.error", "now", "ident", "ack.command_id", "row['workspace_id']",
         "link.instance", "row['generation']", "now"),
    # State acks cannot decrease applied revision; a success clears only the current state's error.
    ("remote_hub", "RemoteHub._record_ack",
     "UPDATE displays SET applied_revision=MAX(applied_revision,?), last_error=CASE WHEN revision=? THEN '' ELSE last_error END WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("ack.revision", "ack.revision", "ident", "row['workspace_id']"),
    ("remote_hub", "RemoteHub._record_ack",
     "UPDATE displays SET last_error=? WHERE id=? AND workspace_id=? AND transport='remote' AND revision=?"):
        ("ack.error", "ident", "row['workspace_id']", "ack.revision"),
    ("entitlements", "set_plan",
     "INSERT INTO workspace_plans (workspace_id, max_screens, source, updated_at, period_end) VALUES (?, ?, ?, ?, ?) ON CONFLICT(workspace_id) DO UPDATE SET max_screens = excluded.max_screens, source = excluded.source, updated_at = excluded.updated_at, period_end = excluded.period_end"):
        ("workspace_id", "max_screens", "source", "now", "period_end"),
    # Global email uniqueness is checked before creating an isolated account.
    ("email_accounts", "EmailAccounts.request_signup", "SELECT 1 FROM users WHERE email = ?"):
        ("email",),
    # This address comes from the validated, unused signup capability.
    ("email_accounts", "EmailAccounts.confirm_signup", "SELECT 1 FROM users WHERE email = ?"):
        ("email",),
    # Public recovery only selects a recipient; possession is proved by the mailed token.
    ("email_accounts", "EmailAccounts.request_recovery",
     "SELECT id, config_managed FROM users WHERE email = ?"):
        ("email",),
    # The valid recovery token binds the address to the same non-managed user ID.
    ("email_accounts", "EmailAccounts.confirm_recovery",
     "SELECT id, config_managed FROM users WHERE email = ?"):
        ("record['email']",),
    ("email_accounts", "EmailAccounts.confirm_recovery",
     "UPDATE users SET password_hash = ? WHERE id = ?"):
        ("hashed", "account"),
    # Recovery revalidates its one-use proof and matching user ID before invalidating logins.
    ("email_accounts", "EmailAccounts.confirm_recovery", "DELETE FROM auth_sessions WHERE account = ?"):
        ("account",),
    ("email_accounts", "EmailAccounts.confirm_recovery", "DELETE FROM auth_challenges WHERE account = ?"):
        ("account",),
    # Before issuing a proof, only expired anonymous mail capabilities are globally purged.
    ("email_accounts", "EmailAccounts._pending", "DELETE FROM email_tokens WHERE expires_at <= ?"):
        ("now",),
    # The opaque pairing cookie selects its already claimed reservation.
    ("reader_service", "ReaderService._pairing_row",
     "SELECT *, 1 AS claimed FROM reader_pairings WHERE id_hash=?"):
        ("ident",),
    # The credential lookup supplied both fields of this authenticated identity.
    ("reader_service", "ReaderService.bootstrap",
     "SELECT label FROM displays WHERE id=? AND workspace_id=?"):
        ("identity.surface_id", "identity.workspace_id"),
    # Cleanup takes owner and surface together from the expired reservation row.
    ("reader_service", "ReaderService._purge_pairings",
     "SELECT * FROM reader_sessions WHERE surface_id=? AND workspace_id=?"):
        ("row['surface_id']", "row['workspace_id']"),
    # Remove one expired binding only after revoking its session or preserving restored config.
    ("reader_service", "ReaderService._purge_pairings",
     "DELETE FROM reader_pairings WHERE surface_id=? AND workspace_id=?"):
        ("row['surface_id']", "row['workspace_id']"),
    # Expired reservations must not delete a restored surface awaiting its repair.
    ("reader_service", "ReaderService._purge_pairings",
     "SELECT restore_pending FROM displays WHERE id=? AND workspace_id=?"):
        ("row['surface_id']", "row['workspace_id']"),
    # Only expired capabilities/revocation markers are globally purged.
    ("reader_service", "ReaderService.startup_cleanup", "DELETE FROM reader_tickets WHERE expires_at <= ?"):
        ("now",),
    ("reader_service", "ReaderService.startup_cleanup", "DELETE FROM reader_revocations WHERE expires_at <= ?"):
        ("now",),
    # Global pending-reservation budgets return counts, including for this request IP.
    ("reader_service", "ReaderService.pairing", "SELECT COUNT(*) FROM reader_pairings"):
        None,
    ("reader_service", "ReaderService.pairing", "SELECT COUNT(*) FROM reader_pairings WHERE ip=?"):
        ("ip",),
    # Claim binds the anonymous reservation to the authenticated administrator's workspace.
    # Repair instead requires that exact owned, restored web surface to have no lease/reservation.
    ("reader_service", "ReaderService.claim",
     "SELECT id,label FROM displays WHERE id=? AND workspace_id=? AND transport='web' AND restore_pending=1"):
        ("replace_surface_id", "workspace_id"),
    ("reader_service", "ReaderService.claim",
     "SELECT 1 FROM reader_sessions WHERE surface_id=? AND workspace_id=?"):
        ("replace_surface_id", "workspace_id"),
    ("reader_service", "ReaderService.claim",
     "SELECT 1 FROM reader_pairings WHERE surface_id=? AND workspace_id=?"):
        ("replace_surface_id", "workspace_id"),
    # ident remains the ID selected from target; the rename cannot move or unmark the surface.
    ("reader_service", "ReaderService.claim",
     "UPDATE displays SET label=? WHERE id=? AND workspace_id=? AND transport='web' AND restore_pending=1"):
        ("name.strip()", "ident", "workspace_id"),
    # Ordinary claim retains its original insert; repair never enters this branch.
    ("reader_service", "ReaderService.claim",
     "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,token,state,transport,workspace_id,generation) VALUES (?, '', '', 'web', ?, ?, NULL, 'paired', 'web', ?, 1)"):
        ("ident", "name.strip()", "secrets.token_urlsafe(32)", "workspace_id"),
    ("reader_service", "ReaderService.claim", "INSERT INTO reader_pairings VALUES (?,?,?,?,?,?,?)"):
        ("row['id_hash']", "ident", "workspace_id", "row['created_at']", "row['expires_at']",
         "row['ip']", "row['browser_family']"),
    # The just-claimed anonymous request was selected by its current code in this transaction.
    ("reader_service", "ReaderService.claim", "DELETE FROM reader_pairing_requests WHERE id_hash=?"):
        ("row['id_hash']",),
    ("reader_service", "ReaderService.claim", "SELECT * FROM displays WHERE id=? AND workspace_id=?"):
        ("ident", "workspace_id"),
    # Exchange uses the owner/surface of the reservation selected by cookie and CSRF proof.
    ("reader_service", "ReaderService._exchange",
     "SELECT id FROM displays WHERE id=? AND workspace_id=? AND transport='web'"):
        ("pairing['surface_id']", "pairing['workspace_id']"),
    # Lost Set-Cookie recovery uses that same reservation's session, never a supplied ID.
    ("reader_service", "ReaderService._exchange",
     "SELECT * FROM reader_sessions WHERE surface_id=? AND workspace_id=?"):
        ("pairing['surface_id']", "pairing['workspace_id']"),
    ("reader_service", "ReaderService._exchange",
     "INSERT INTO reader_sessions (id,surface_id,workspace_id,created_at,refreshed_at,expires_at,rotated_at,current_secret_hash,ip,browser_family) VALUES (?,?,?,?,?,?,?,?,?,?)"):
        ("ident", "pairing['surface_id']", "pairing['workspace_id']", "now", "now", "now + lifetime",
         "now", "digest", "pairing['ip']", "pairing['browser_family']"),
    ("reader_service", "ReaderService._exchange", "INSERT INTO reader_session_secrets VALUES (?,?,?,?)"):
        ("digest", "ident", "pairing['surface_id']", "pairing['workspace_id']"),
    ("reader_service", "ReaderService._exchange",
     "UPDATE reader_pairings SET expires_at=? WHERE id_hash=? AND workspace_id=?"):
        ("min(now + EXCHANGE_SECONDS, now + lifetime)", "pairing['id_hash']", "pairing['workspace_id']"),
    # An opaque secret selects one session; joins also require matching owners and surfaces.
    ("reader_service", "ReaderService._lookup",
     "SELECT 1 FROM reader_revocations WHERE id_hash=? AND expires_at>?"):
        ("digest", "now"),
    ("reader_service", "ReaderService._lookup",
     "SELECT s.*, d.generation FROM reader_session_secrets k JOIN reader_sessions s ON s.id=k.session_id AND s.workspace_id=k.workspace_id AND s.surface_id=k.surface_id JOIN displays d ON d.id=s.surface_id AND d.workspace_id=s.workspace_id AND d.transport='web' WHERE k.id_hash=?"):
        ("digest",),
    # Read-only authentication refuses an expired unconfirmed exchange for that credential's owner.
    ("reader_service", "ReaderService.authenticate",
     "SELECT expires_at FROM reader_pairings WHERE surface_id=? AND workspace_id=?"):
        ("row['surface_id']", "row['workspace_id']"),
    # Each POST below starts with the credential row from _lookup and its CSRF proof.
    # The first authenticated POST confirms the exchange, closing its recovery window.
    ("reader_service", "ReaderService._post",
     "SELECT expires_at FROM reader_pairings WHERE surface_id=? AND workspace_id=?"):
        ("row['surface_id']", "row['workspace_id']"),
    ("reader_service", "ReaderService._post",
     "DELETE FROM reader_pairings WHERE surface_id=? AND workspace_id=?"):
        ("row['surface_id']", "row['workspace_id']"),
    ("reader_service", "ReaderService._post",
     "UPDATE displays SET last_error='reader_session_reuse' WHERE id=? AND workspace_id=?"):
        ("row['surface_id']", "row['workspace_id']"),
    ("reader_service", "ReaderService._post",
     "UPDATE reader_sessions SET previous_confirmed=1 WHERE id=? AND workspace_id=?"):
        ("row['id']", "row['workspace_id']"),
    ("reader_service", "ReaderService._post",
     "UPDATE reader_sessions SET refreshed_at=?, expires_at=?, ip=?, browser_family=? WHERE id=? AND workspace_id=?"):
        ("now", "expiry", "ip[:64]", "_browser_family(user_agent)", "row['id']", "row['workspace_id']"),
    ("reader_service", "ReaderService._post",
     "UPDATE reader_sessions SET current_secret_hash=?, previous_secret_hash=?, previous_until=?, previous_confirmed=0, rotated_at=? WHERE id=? AND workspace_id=?"):
        ("digest", "token_hash(cookie)", "now + ROTATION_GRACE_SECONDS", "now",
         "row['id']", "row['workspace_id']"),
    ("reader_service", "ReaderService._post", "INSERT INTO reader_session_secrets VALUES (?,?,?,?)"):
        ("digest", "row['id']", "row['surface_id']", "row['workspace_id']"),
    # Ticket housekeeping expires capabilities only; issuance stays on the credential's owner.
    ("reader_service", "ReaderService._post", "DELETE FROM reader_tickets WHERE expires_at <= ?"):
        ("now",),
    ("reader_service", "ReaderService._post", "INSERT INTO reader_tickets VALUES (?,?,?,?,?,?,?)"):
        ("token_hash(ticket)", "row['id']", "row['surface_id']", "row['workspace_id']",
         "row['generation']", "now", "min(now + TICKET_SECONDS, updated['expires_at'])"),
    # The ticket must match the authenticated session, surface, owner and current generation.
    ("reader_service", "ReaderService.consume_ticket",
     "DELETE FROM reader_tickets WHERE id_hash=? AND session_id=? AND surface_id=? AND workspace_id=? AND generation=? AND expires_at>?"):
        ("token_hash(ticket)", "row['id']", "row['surface_id']", "row['workspace_id']", "expected", "now"),
    # Revocation receives either that credential row or a session selected by the admin's owner.
    # values is exactly (row['id'], row['workspace_id']) in this method.
    ("reader_service", "ReaderService._revoke_session",
     "SELECT id_hash FROM reader_session_secrets WHERE session_id=? AND workspace_id=?"):
        ("values",),
    ("reader_service", "ReaderService._revoke_session",
     "INSERT OR REPLACE INTO reader_revocations VALUES (?,?,?,?,?)"):
        ("secret['id_hash']", "row['surface_id']", "row['workspace_id']", "now", "now + SESSION_SECONDS"),
    ("reader_service", "ReaderService._revoke_session",
     "DELETE FROM reader_tickets WHERE session_id=? AND workspace_id=?"):
        ("values",),
    ("reader_service", "ReaderService._revoke_session",
     "DELETE FROM reader_session_secrets WHERE session_id=? AND workspace_id=?"):
        ("values",),
    ("reader_service", "ReaderService._revoke_session",
     "DELETE FROM reader_sessions WHERE id=? AND workspace_id=?"):
        ("values",),
    ("reader_service", "ReaderService._revoke_session",
     "UPDATE commands SET status=CASE status WHEN 'pending' THEN 'expired' ELSE 'unknown' END WHERE surface_id=? AND workspace_id=? AND status IN ('pending','received')"):
        ("row['surface_id']", "row['workspace_id']"),
    # WSS consumes a cookie-bound ticket; HTTPS authenticates the cookie after CSRF.
    # Rechecking that identity requires the same session, surface and workspace in the JOIN.
    ("reader_hub", "ReaderHub._identity_row",
     "SELECT d.*, s.expires_at AS session_expires_at FROM displays d JOIN reader_sessions s ON s.surface_id=d.id AND s.workspace_id=d.workspace_id WHERE d.id=? AND d.workspace_id=? AND d.transport='web' AND s.id=?"):
        ("identity.surface_id", "identity.workspace_id", "identity.session_id"),
    ("reader_hub", "ReaderHub._row",
     "SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='web'"):
        ("surface_id", "workspace_id"),
    ("reader_hub", "ReaderHub.commands",
     "SELECT * FROM commands WHERE surface_id=? AND workspace_id=? ORDER BY created_at,command_id"):
        ("surface_id", "workspace_id"),
    # A new URL revision invalidates the previous page's render confirmation, even offline.
    ("reader_hub", "ReaderHub.command",
     "UPDATE displays SET url=?,revision=?,last_error='',render_status='unknown' WHERE id=? AND workspace_id=?"):
        ("value", "revision", "surface_id", "workspace_id"),
    # Both authenticated hubs supply a checked row in the caller's writer transaction.
    # Recovery adopts only that row's owner/surface and consumes its explicit marker once.
    ("surface_control", "adopt_revision",
     "UPDATE displays SET revision=?,restore_pending=0 WHERE id=? AND workspace_id=? AND restore_pending=1"):
        ("revision", "row['id']", "row['workspace_id']"),
    # The OR only chooses expired/superseded commands after both authenticated owner filters.
    ("surface_control", "CommandJournal.sweep",
     "UPDATE commands SET status='expired' WHERE surface_id=? AND workspace_id=? AND status='pending' AND (expires_at<=? OR target_revision<>?)"):
        ("surface_id", "workspace_id", "now", "revision"),
    ("surface_control", "CommandJournal.sweep",
     "UPDATE commands SET status='unknown',result_at=? WHERE surface_id=? AND workspace_id=? AND status='received' AND received_at<=?"):
        ("now", "surface_id", "workspace_id", "now - RESULT_SECONDS"),
    # Expired/revoked leases may finalize commands only for their last authenticated owner.
    ("surface_control", "CommandJournal.force",
     "UPDATE commands SET status=CASE status WHEN 'pending' THEN 'expired' ELSE 'unknown' END,result_at=? WHERE surface_id=? AND workspace_id=? AND status IN ('pending','received')"):
        ("int(self.clock())", "surface_id", "workspace_id"),
    # Resume verifies the supplied binding's owner and surface against the checked row.
    # Only pending commands of that process instance can gain the new generation;
    # previous grants become unknown and must never execute again after reconnect.
    ("surface_control", "CommandJournal.resume",
     "UPDATE commands SET status='expired' WHERE surface_id=? AND workspace_id=? AND status='pending' AND instance<>?"):
        ("binding.surface_id", "binding.workspace_id", "binding.instance"),
    ("surface_control", "CommandJournal.resume",
     "UPDATE commands SET status='unknown',result_at=? WHERE surface_id=? AND workspace_id=? AND status='received' AND generation<>?"):
        ("int(self.clock())", "binding.surface_id", "binding.workspace_id", "binding.generation"),
    ("surface_control", "CommandJournal.resume",
     "UPDATE commands SET generation=? WHERE surface_id=? AND workspace_id=? AND status='pending' AND instance=?"):
        ("binding.generation", "binding.surface_id", "binding.workspace_id", "binding.instance"),
    ("surface_control", "CommandJournal.resume",
     "SELECT * FROM commands WHERE surface_id=? AND workspace_id=? AND status='pending' AND instance=? ORDER BY created_at,command_id"):
        ("binding.surface_id", "binding.workspace_id", "binding.instance"),
    ("surface_control", "CommandJournal.resume",
     "UPDATE commands SET status='expired' WHERE surface_id=? AND workspace_id=? AND command_id=?"):
        ("binding.surface_id", "binding.workspace_id", "command['command_id']"),
    # UUID selection is scoped to the active binding. Inside the same transaction,
    # receive checks the stored command's instance/generation before either transition.
    ("surface_control", "CommandJournal.receive",
     "SELECT * FROM commands WHERE surface_id=? AND workspace_id=? AND command_id=?"):
        ("binding.surface_id", "binding.workspace_id", "message['command_id']"),
    ("surface_control", "CommandJournal.receive",
     "UPDATE commands SET status='received',received_at=? WHERE surface_id=? AND workspace_id=? AND command_id=? AND status='pending'"):
        ("int(self.clock())", "binding.surface_id", "binding.workspace_id", "command['command_id']"),
    ("surface_control", "CommandJournal.receive",
     "UPDATE commands SET status=?,result_at=?,error=? WHERE surface_id=? AND workspace_id=? AND command_id=? AND status='received'"):
        ("message['status']", "int(self.clock())", "message.get('error', '')",
         "binding.surface_id", "binding.workspace_id", "command['command_id']"),
    # create derives owner/surface from the checked row and resolves a live binding
    # matching both IDs and its generation before creating a durable pending command.
    ("surface_control", "CommandJournal.create",
     "SELECT * FROM commands WHERE surface_id=? AND workspace_id=? AND command_id=?"):
        ("surface_id", "workspace_id", "command_id"),
    ("surface_control", "CommandJournal.create",
     "INSERT INTO commands (surface_id,command_id,workspace_id,action,target_revision,generation,status,created_at,expires_at,instance) VALUES (?,?,?,?,?,?,'pending',?,?,?)"):
        ("surface_id", "command_id", "workspace_id", "action", "target_revision", "binding.generation",
         "now", "now + COMMAND_SECONDS", "binding.instance"),
    # Docker preparation receives only RemoteHub's token-authenticated attachment.
    # The caller commits every output before publishing a replacement receiver.
    ("docker_control", "DockerControl.prepare",
     "UPDATE displays SET generation=?,protocol_major=2,protocol_minor=?,application_version=?,build_id=?,capabilities=?,last_seen=?,applied_revision=MAX(applied_revision,?),render_status='unknown' WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("generation", "hello.protocol_minor", "hello.application_version", "hello.build_id",
         "json.dumps(capabilities)", "int(self.controller.clock())", "announcement.applied_revision",
         "row['id']", "row['workspace_id']"),
    # The shared live registry selects ident; the immutable prepared binding supplies
    # its workspace. _current then checks protocol/generation while the writer is held.
    ("docker_control", "DockerControl._current",
     "SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("ident", "binding.workspace_id"),
    # handle verified the same link/output/generation. Only the currently pushed
    # revision may record rendering, and applied_revision remains monotonic.
    ("docker_control", "DockerControl._state_ack",
     "UPDATE displays SET applied_revision=MAX(applied_revision,?),render_status=?,last_error=? WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("revision", "render", "message.get('error', '')", "binding.surface_id", "binding.workspace_id"),
    ("docker_control", "DockerControl._state_ack",
     "UPDATE displays SET render_status=?,last_error=? WHERE id=? AND workspace_id=? AND transport='remote' AND revision=?"):
        ("render", "message.get('error', '')", "binding.surface_id", "binding.workspace_id", "revision"),
    # Admin mutations reread this owner/surface inside the writer, validate its
    # negotiated capabilities, and invalidate the old page's rendering evidence.
    ("docker_control", "DockerControl.command",
     "SELECT * FROM displays WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("ident", "workspace_id"),
    ("docker_control", "DockerControl.command",
     "UPDATE displays SET url=?,revision=?,last_error='',render_status='unknown' WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("value", "revision", "ident", "workspace_id"),
    ("docker_control", "DockerControl.command",
     "UPDATE displays SET power=?,revision=?,last_error='',render_status='unknown' WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("value", "revision", "ident", "workspace_id"),
    # accept rechecks _identity_row before recording the authenticated reader's hello.
    ("reader_hub", "ReaderHub.accept",
     "UPDATE displays SET generation=?,protocol_major=2,protocol_minor=?,application_version=?,build_id=?,capabilities=?,last_seen=?,applied_revision=?,render_status='unknown' WHERE id=? AND workspace_id=?"):
        ("generation", "hello.protocol_minor", "hello.application_version", "hello.build_id",
         "json.dumps(capabilities)", "int(self.controller.clock())", "hello.surfaces[0].applied_revision", "identity.surface_id",
         "identity.workspace_id"),
    # Frames use the registered link's identity, checked for live session and generation.
    ("reader_hub", "ReaderHub._handle",
     "UPDATE displays SET applied_revision=MAX(applied_revision,?),render_status=?,last_error=? WHERE id=? AND workspace_id=?"):
        ("message['revision']", "render", "message.get('error', '')", "lease.identity.surface_id",
         "lease.identity.workspace_id"),
    ("reader_hub", "ReaderHub._handle",
     "UPDATE displays SET render_status=?,last_error=? WHERE id=? AND workspace_id=?"):
        ("render", "message.get('error', '')", "lease.identity.surface_id", "lease.identity.workspace_id"),
    ("reader_hub", "ReaderHub._touch",
     "UPDATE displays SET last_seen=? WHERE id=? AND workspace_id=?"):
        ("int(self.controller.clock())", "lease.identity.surface_id", "lease.identity.workspace_id"),
    ("reader_hub", "ReaderHub.handle", "SELECT 1 FROM displays WHERE id=? AND workspace_id=?"):
        ("lease.identity.surface_id", "lease.identity.workspace_id"),
    # HTTPS sync authenticates the cookie in the route and rechecks its identity in the hub.
    ("reader_hub", "ReaderHub.sync",
     "UPDATE displays SET generation=?,protocol_major=2,protocol_minor=0,capabilities=?,render_status='unknown' WHERE id=? AND workspace_id=?"):
        ("next_generation", "json.dumps(capabilities)", "identity.surface_id", "identity.workspace_id"),
    ("reader_hub", "ReaderHub.sync",
     "UPDATE displays SET last_seen=?,applied_revision=? WHERE id=? AND workspace_id=?"):
        ("int(self.controller.clock())", "applied_revision", "identity.surface_id", "identity.workspace_id"),
    # Recovery codes are account-owned, never workspace-selected. The caller supplies its
    # authenticated/challenged user_id; digests additionally bind the code to that account.
    ("recovery_codes", "replace_codes", "SELECT code_hmac FROM recovery_codes WHERE user_id=?"):
        ("user_id",),
    ("recovery_codes", "replace_codes", "DELETE FROM recovery_codes WHERE user_id=?"):
        ("user_id",),
    ("recovery_codes", "replace_codes",
     "INSERT INTO recovery_codes (user_id, code_hmac, used_at) VALUES (?, ?, NULL)"):
        ("((user_id, digest) for digest in digests)",),
    ("recovery_codes", "consume_code",
     "UPDATE recovery_codes SET used_at=? WHERE user_id=? AND code_hmac=? AND used_at IS NULL"):
        ("now", "user_id", "_digest(account, key, canonical)"),
    ("recovery_codes", "remaining_codes",
     "SELECT COUNT(*) FROM recovery_codes WHERE user_id=? AND used_at IS NULL"):
        ("user_id",),
    # Offline restore intentionally invalidates every workspace. This exact operation opens
    # only an existing current database, excludes writers and verifies a backup before writes.
    # The generation preflight rejects the whole operation before backup or any mutation.
    ("restore", "restore_invalidate",
     "SELECT 1 FROM displays WHERE typeof(generation)<>'integer' OR generation<1 OR generation>=? LIMIT 1"):
        ("MAX_SAFE_INTEGER",),
    ("restore", "restore_invalidate", "DELETE FROM auth_sessions"):
        None,
    ("restore", "restore_invalidate", "DELETE FROM auth_challenges"):
        None,
    ("restore", "restore_invalidate", "DELETE FROM reader_sessions"):
        None,
    ("restore", "restore_invalidate", "DELETE FROM reader_session_secrets"):
        None,
    ("restore", "restore_invalidate", "DELETE FROM reader_tickets"):
        None,
    ("restore", "restore_invalidate", "DELETE FROM reader_pairings"):
        None,
    # Explicit offline restore also invalidates anonymous, enrollment and backup proofs,
    # so an older database cannot make a consumed credential usable again.
    ("restore", "restore_invalidate", "DELETE FROM reader_pairing_requests"):
        None,
    ("restore", "restore_invalidate", "DELETE FROM email_tokens"):
        None,
    ("restore", "restore_invalidate", "DELETE FROM enrolment_tokens"):
        None,
    ("restore", "restore_invalidate", "DELETE FROM recovery_codes"):
        None,
    # Only unfinished commands are finalized; no result is invented for completed work.
    ("restore", "restore_invalidate",
     "UPDATE commands SET status='expired',result_at=? WHERE status='pending'"):
        ("now",),
    ("restore", "restore_invalidate",
     "UPDATE commands SET status='unknown',result_at=? WHERE status='received'"):
        ("now",),
    # Advance every generation, but grant one reconciliation only to web/v2 surfaces.
    ("restore", "restore_invalidate",
     "UPDATE displays SET generation=generation+1,restore_pending=CASE WHEN transport='web' OR (transport='remote' AND protocol_major=2) THEN 1 ELSE 0 END"):
        None,
    # Explicit offline restoration also checks relay-generation headroom before
    # backup/writes. It disables every resource and replaces each assignment nonce
    # with fresh entropy, using all identity fields selected in that same writer.
    ("restore", "restore_invalidate",
     "SELECT 1 FROM relay_resources WHERE typeof(generation)<>'integer' OR generation<1 OR generation>=? LIMIT 1"):
        ("MAX_SAFE_INTEGER",),
    ("restore", "restore_invalidate",
     "UPDATE relay_resources SET enabled=0,generation=generation+1,updated_at=?"):
        ("now",),
    ("restore", "restore_invalidate", "SELECT workspace_id,screen_id,resource_key FROM relay_assignments"):
        None,
    ("restore", "restore_invalidate",
     "UPDATE relay_assignments SET nonce=? WHERE workspace_id=? AND screen_id=? AND resource_key=?"):
        ("secrets.token_bytes(32)", "workspace_id", "screen_id", "resource_key"),
    # Account deletion resolves workspace_id from the checked account. Relay
    # assignments and resources are removed before their displays/workspace.
    ("account_commands", "delete_account_rows", "DELETE FROM relay_assignments WHERE workspace_id = ?"):
        ("workspace_id",),
    ("account_commands", "delete_account_rows", "DELETE FROM relay_resources WHERE workspace_id = ?"):
        ("workspace_id",),
    # Removed catalogue entries and display dependencies stay within that owner.
    # These helpers perform no network/memory invalidation before their caller commits.
    ("relay_service", "_delete_resource", "DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key=?"):
        ("workspace_id", "resource_key"),
    ("relay_service", "_delete_resource", "DELETE FROM relay_resources WHERE workspace_id=? AND id=?"):
        ("workspace_id", "resource_key"),
    ("relay_service", "remove_display_rows", "SELECT id FROM relay_resources WHERE workspace_id=? AND owner_id=?"):
        ("workspace_id", "surface_id"),
    ("relay_service", "remove_display_rows", "DELETE FROM relay_assignments WHERE workspace_id=? AND screen_id=?"):
        ("workspace_id", "surface_id"),
    # Live attachment IDs come from the sole authenticated registry and its prepared
    # binding. Generation/output/protocol/restore gates are rechecked in the writer.
    ("relay_service", "RelayService._attachments",
     "SELECT id,workspace_id,display_id,generation FROM displays WHERE id=? AND workspace_id=? AND transport='remote' AND protocol_major=2 AND generation=? AND display_id=? AND restore_pending=0"):
        ("ident", "binding.workspace_id", "binding.generation", "output"),
    # Existing ownership is sought separately for each authenticated output. An
    # ambiguous multi-owner catalogue is refused; resource names never select a tenant.
    ("relay_service", "RelayService._owner",
     "SELECT id FROM relay_resources WHERE workspace_id=? AND owner_id=? LIMIT 1"):
        ("row['workspace_id']", "row['id']"),
    # New entries default to disabled/generation 1 through the schema. Only an opaque
    # host-label collision may be ignored; no upsert replaces another approved resource.
    ("relay_service", "RelayService._insert",
     "INSERT INTO relay_resources (id,workspace_id,owner_id,resource_id,definition,announced_digest,host_label,created_at,updated_at) VALUES (?,?,?,?,?,?,?,?,?) ON CONFLICT(host_label) DO NOTHING"):
        ("ident", "workspace_id", "owner_id", "entry.id", "definition", "entry.digest", "label", "now", "now"),
    ("relay_service", "RelayService.announce", "SELECT * FROM relay_resources WHERE workspace_id=? AND owner_id=?"):
        ("workspace_id", "owner_id"),
    # A changed digest disables access and advances the generation; the prior approved
    # digest remains a reference and cannot authorize the changed definition.
    ("relay_service", "RelayService.announce",
     "UPDATE relay_resources SET definition=?,announced_digest=?,enabled=?,generation=?,updated_at=? WHERE id=? AND workspace_id=? AND owner_id=?"):
        ("definition", "entry.digest", "0 if different else row['enabled']", "generation",
         "now", "row['id']", "workspace_id", "owner_id"),
    ("relay_service", "RelayService.resources",
     "SELECT * FROM relay_resources WHERE workspace_id=? ORDER BY owner_id,resource_id"):
        ("workspace_id",),
    # Admin projection contains only workspace-owned pairs, never nonce/timestamps.
    ("relay_service", "RelayService.assignments",
     "SELECT resource_key,screen_id FROM relay_assignments WHERE workspace_id=? ORDER BY resource_key,screen_id"):
        ("workspace_id",),
    ("relay_service", "RelayService._resource", "SELECT * FROM relay_resources WHERE id=? AND workspace_id=?"):
        ("resource_key", "workspace_id"),
    # The admin must approve the displayed digest, never whichever definition won a race.
    ("relay_service", "RelayService.enable",
     "UPDATE relay_resources SET approved_digest=announced_digest,enabled=1,updated_at=? WHERE id=? AND workspace_id=? AND announced_digest=?"):
        ("int(self.controller.clock())", "resource_key", "workspace_id", "displayed_digest"),
    ("relay_service", "RelayService.disable",
     "UPDATE relay_resources SET enabled=0,generation=?,updated_at=? WHERE id=? AND workspace_id=?"):
        ("_next_generation(row)", "int(self.controller.clock())", "resource_key", "workspace_id"),
    # Assignment rereads an approved owned resource and remote consumer. Reassignment
    # deletes exactly this pair and inserts a fresh nonce before post-commit invalidation.
    ("relay_service", "RelayService.assign",
     "SELECT id FROM displays WHERE id=? AND workspace_id=? AND transport='remote'"):
        ("screen_id", "workspace_id"),
    ("relay_service", "RelayService.assign",
     "DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key=? AND screen_id=?"):
        ("workspace_id", "resource_key", "screen_id"),
    ("relay_service", "RelayService.assign",
     "INSERT INTO relay_assignments (workspace_id,screen_id,resource_key,nonce,created_at) VALUES (?,?,?,?,?)"):
        ("workspace_id", "screen_id", "resource_key", "nonce", "int(self.controller.clock())"),
    ("relay_service", "RelayService.unassign",
     "DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key=? AND screen_id=?"):
        ("workspace_id", "resource_key", "screen_id"),
    # One owned assignment must join the same resource and remote consumer. The nonce
    # and generation are then verified/rechecked by capability verification/authorization.
    ("relay_service", "RelayService._access_row",
     "SELECT r.*,a.nonce FROM relay_resources r JOIN relay_assignments a ON a.resource_key=r.id AND a.workspace_id=r.workspace_id JOIN displays s ON s.id=a.screen_id AND s.workspace_id=a.workspace_id WHERE r.id=? AND r.workspace_id=? AND a.workspace_id=? AND a.screen_id=? AND s.workspace_id=? AND s.transport='remote'"):
        ("resource_key", "workspace_id", "workspace_id", "screen_id", "workspace_id"),
    # Sole tenantless public ingress: validated opaque host resolves only IDs. The
    # following scoped joins, HMAC and live-provider checks must all authorize access.
    ("relay_service", "RelayService.verify_capability", "SELECT id,workspace_id FROM relay_resources WHERE host_label=?"):
        ("host_label",),
    # Numbered migration 8 installs these exact guards under migrate's backup/TX.
    # References to NEW/OLD compare row identities, not client-supplied workspaces.
    # These are DDL-only exemptions for their full SQL, never for the whole migration.
    ("relay_schema", "migrate_relay",
     "CREATE TRIGGER relay_resources_owner_insert BEFORE INSERT ON relay_resources "
     "WHEN NOT EXISTS (SELECT 1 FROM displays JOIN workspaces ON workspaces.id=displays.workspace_id "
     "WHERE displays.id=NEW.owner_id AND displays.workspace_id=NEW.workspace_id AND displays.transport='remote') "
     "BEGIN SELECT RAISE(ABORT, 'relay owner must be a remote display in the workspace'); END"):
        None,
    # INSERT OR REPLACE can suppress delete triggers. Existing resource identity
    # remains immutable, including owner/resource-id conflicts; a host collision is ignored.
    ("relay_schema", "migrate_relay",
     "CREATE TRIGGER relay_resources_identity_insert BEFORE INSERT ON relay_resources BEGIN "
     "SELECT CASE WHEN EXISTS (SELECT 1 FROM relay_resources WHERE "
     "(id=NEW.id AND (workspace_id IS NOT NEW.workspace_id OR owner_id IS NOT NEW.owner_id "
     "OR resource_id IS NOT NEW.resource_id OR host_label IS NOT NEW.host_label)) OR "
     "(id IS NOT NEW.id AND owner_id=NEW.owner_id AND resource_id=NEW.resource_id)) "
     "THEN RAISE(ABORT, 'relay resource identity never changes') END; "
     "SELECT CASE WHEN EXISTS (SELECT 1 FROM relay_resources WHERE host_label=NEW.host_label AND id IS NOT NEW.id) "
     "THEN RAISE(IGNORE) END; END"):
        None,
    ("relay_schema", "migrate_relay",
     "CREATE TRIGGER relay_assignments_scope_insert BEFORE INSERT ON relay_assignments "
     "WHEN NOT EXISTS (SELECT 1 FROM displays WHERE id=NEW.screen_id "
     "AND workspace_id=NEW.workspace_id AND transport='remote') OR "
     "NOT EXISTS (SELECT 1 FROM relay_resources WHERE id=NEW.resource_key AND workspace_id=NEW.workspace_id) "
     "BEGIN SELECT RAISE(ABORT, 'relay assignment must stay in its remote workspace'); END"):
        None,
    # Dependency guards require explicit assignment→resource→display/workspace deletion.
    ("relay_schema", "migrate_relay",
     "CREATE TRIGGER relay_resources_assignments_delete BEFORE DELETE ON relay_resources "
     "WHEN EXISTS (SELECT 1 FROM relay_assignments WHERE resource_key=OLD.id) "
     "BEGIN SELECT RAISE(ABORT, 'remove relay assignments before their resource'); END"):
        None,
    ("relay_schema", "migrate_relay",
     "CREATE TRIGGER relay_displays_dependants_delete BEFORE DELETE ON displays "
     "WHEN EXISTS (SELECT 1 FROM relay_resources WHERE owner_id=OLD.id) OR "
     "EXISTS (SELECT 1 FROM relay_assignments WHERE screen_id=OLD.id) "
     "BEGIN SELECT RAISE(ABORT, 'remove relay dependencies before their display'); END"):
        None,
    ("relay_schema", "migrate_relay",
     "CREATE TRIGGER relay_displays_identity_update BEFORE UPDATE OF id,workspace_id,transport ON displays "
     "WHEN (NEW.id IS NOT OLD.id OR NEW.workspace_id IS NOT OLD.workspace_id OR NEW.transport IS NOT 'remote') AND "
     "(EXISTS (SELECT 1 FROM relay_resources WHERE owner_id=OLD.id) OR "
     "EXISTS (SELECT 1 FROM relay_assignments WHERE screen_id=OLD.id)) "
     "BEGIN SELECT RAISE(ABORT, 'referenced relay display must keep its remote identity'); END"):
        None,
    ("relay_schema", "migrate_relay",
     "CREATE TRIGGER relay_displays_dependants_insert BEFORE INSERT ON displays "
     "WHEN EXISTS (SELECT 1 FROM displays WHERE "
     "((id=NEW.id AND (workspace_id IS NOT NEW.workspace_id OR NEW.transport IS NOT 'remote')) "
     "OR (id IS NOT NEW.id AND ticket=NEW.ticket)) AND "
     "(EXISTS (SELECT 1 FROM relay_resources WHERE owner_id=displays.id) OR "
     "EXISTS (SELECT 1 FROM relay_assignments WHERE screen_id=displays.id))) "
     "BEGIN SELECT RAISE(ABORT, 'referenced relay display must keep its remote identity'); END"):
        None,
    ("relay_schema", "migrate_relay",
     "CREATE TRIGGER relay_workspaces_dependants_delete BEFORE DELETE ON workspaces "
     "WHEN EXISTS (SELECT 1 FROM relay_resources WHERE workspace_id=OLD.id) OR "
     "EXISTS (SELECT 1 FROM relay_assignments WHERE workspace_id=OLD.id) "
     "BEGIN SELECT RAISE(ABORT, 'remove relay dependencies before their workspace'); END"):
        None,
    ("relay_schema", "migrate_relay",
     "CREATE TRIGGER relay_workspaces_identity_update BEFORE UPDATE OF id ON workspaces "
     "WHEN NEW.id IS NOT OLD.id AND "
     "(EXISTS (SELECT 1 FROM relay_resources WHERE workspace_id=OLD.id) OR "
     "EXISTS (SELECT 1 FROM relay_assignments WHERE workspace_id=OLD.id)) "
     "BEGIN SELECT RAISE(ABORT, 'referenced relay workspace identity never changes'); END"):
        None,
}
SCOPED_TABLES = ("users", "displays", "enrolment_tokens", "workspace_plans",
                 "reader_pairings", "reader_sessions", "reader_session_secrets",
                 "reader_revocations", "reader_tickets", "commands", "recovery_codes",
                 "workspaces", "auth_sessions", "auth_challenges", "relay_resources", "relay_assignments")
# Anonymous email proofs and reader_pairing_requests have no tenant before claim.
TABLE_NAME = "(?:" + "|".join(SCOPED_TABLES) + ")"
TABLE_IDENT = rf"(?:{TABLE_NAME}|\"{TABLE_NAME}\"|`{TABLE_NAME}`|\[{TABLE_NAME}\]|'{TABLE_NAME}')"
RELAY_TABLE_NAME = "(?:relay_resources|relay_assignments)"
RELAY_TABLE_IDENT = rf"(?:{RELAY_TABLE_NAME}|\"{RELAY_TABLE_NAME}\"|`{RELAY_TABLE_NAME}`|\[{RELAY_TABLE_NAME}\]|'{RELAY_TABLE_NAME}')"
SCHEMA_IDENT = r"(?:[A-Za-z_]\w*|\"[^\"]+\"|`[^`]+`|\[[^]]+\]|'[^']+')"
SCOPED_TABLE = re.compile(rf"\b(?P<verb>FROM|INTO|UPDATE|JOIN)\s+"
                          rf"(?:{SCHEMA_IDENT}\s*\.\s*)?{TABLE_IDENT}(?!\w)", re.I)
RELAY_TABLE = re.compile(rf"\b(?P<verb>FROM|INTO|UPDATE|JOIN)\s+"
                         rf"(?:{SCHEMA_IDENT}\s*\.\s*)?{RELAY_TABLE_IDENT}(?!\w)", re.I)
# Anonymous proofs are not tenant rows. Their destructive operations nevertheless need
# individual review: expiring, consuming or invalidating a capability must stay explicit.
CAPABILITY_NAME = r"(?:email_tokens|reader_pairing_requests)"
CAPABILITY_IDENT = rf"(?:{CAPABILITY_NAME}|\"{CAPABILITY_NAME}\"|`{CAPABILITY_NAME}`|\[{CAPABILITY_NAME}\]|'{CAPABILITY_NAME}')"
CAPABILITY_DELETE = re.compile(rf"\b(?P<verb>DELETE)\s+FROM\s+"
                               rf"(?:{SCHEMA_IDENT}\s*\.\s*)?{CAPABILITY_IDENT}(?!\w)", re.I)
BOUND_WORKSPACE = re.compile(r"(?:^|\bAND\b)\s*workspace_id\s*=\s*\?"
                             r"(?=\s*(?:\bAND\b|$))", re.I)
INSERT_VALUES = re.compile(r"\bINSERT\s+INTO\s+\w+\s*\(([^)]*)\)\s*"
                           r"VALUES\s*\(([^)]*)\)", re.I | re.S)


class SqlAccess(NamedTuple):
    where: tuple[str, str]
    sql: str
    params: ast.AST | None
    dynamic: bool
    interpolations: tuple[str, ...]


def mask_sql(sql: str, *, strings: bool) -> str:
    """Keep offsets while blanking comments, optionally also quoted strings."""
    result = list(sql)
    pos = 0
    while pos < len(sql):
        if sql.startswith("--", pos) or sql.startswith("/*", pos):
            end = sql.find("\n", pos) if sql.startswith("--", pos) else sql.find("*/", pos + 2)
            end = len(sql) if end < 0 else end + (0 if sql.startswith("--", pos) else 2)
        elif sql[pos] in "'\"":
            quote = sql[pos]
            end = pos + 1
            while end < len(sql):
                if sql[end] == quote:
                    if end + 1 < len(sql) and sql[end + 1] == quote:
                        end += 2
                        continue
                    end += 1
                    break
                end += 1
        else:
            pos += 1
            continue
        if sql.startswith(("--", "/*"), pos) or strings:
            for index in range(pos, end):
                result[index] = " "
        pos = end
    return "".join(result)


def sql_code(sql: str) -> str:
    """Comments and strings cannot prove a filter or SQL operation."""
    return mask_sql(sql, strings=True)


def sql_text(node: ast.AST) -> tuple[str, bool]:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value, False
    if isinstance(node, ast.JoinedStr):
        parts = [sql_text(part) if isinstance(part, ast.Constant) else ("{}", True)
                 for part in node.values]
        return "".join(part for part, _ in parts), any(dynamic for _, dynamic in parts)
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
        left, left_dynamic = sql_text(node.left)
        right, right_dynamic = sql_text(node.right)
        return left + right, left_dynamic or right_dynamic
    return "{}", True


def scoped_table_access(sql: str, code: str) -> bool:
    # Comments become whitespace so they cannot hide a table. Preserve quoted
    # identifiers, but require the operation keyword to survive full string masking.
    without_comments = mask_sql(sql, strings=False)
    return any(code[match.start("verb"):match.end("verb")].upper()
               == match.group("verb").upper()
               for pattern in (SCOPED_TABLE, CAPABILITY_DELETE)
               for match in pattern.finditer(without_comments))


def interpolation_names(node: ast.AST) -> tuple[str, ...]:
    names = []
    for part in ast.walk(node):
        if isinstance(part, ast.FormattedValue):
            if (isinstance(part.value, ast.Name) and part.conversion == -1
                    and part.format_spec is None):
                names.append(part.value.id)
            else:
                names.append("<complex>")
    return tuple(names)


def binding_names(params: ast.AST | None) -> tuple[str, ...] | None:
    if params is None:
        return None
    if not isinstance(params, (ast.Tuple, ast.List)):
        return (ast.unparse(params),)
    return tuple(ast.unparse(value) for value in params.elts)


def bound_name(access: SqlAccess, placeholder: int) -> str | None:
    if not isinstance(access.params, (ast.Tuple, ast.List)):
        return None
    if placeholder >= len(access.params.elts):
        return None
    value = access.params.elts[placeholder]
    return value.id if isinstance(value, ast.Name) else None


def scoped_query_reason(access: SqlAccess) -> str | None:
    code = sql_code(access.sql)
    if not scoped_table_access(access.sql, code) and not access.dynamic:
        return None
    key = (*access.where, " ".join(access.sql.split()))
    if key in REVIEWED_BINDINGS:
        return (None if not access.dynamic and binding_names(access.params) == REVIEWED_BINDINGS[key]
                else "liaisons de la requête relue modifiées")
    if (key in UNSCOPED_ACCESSES and
            ((not access.dynamic and key not in DYNAMIC_EXEMPTIONS) or
             (access.dynamic and DYNAMIC_EXEMPTIONS.get(key) ==
              (access.interpolations, binding_names(access.params))))):
        return None
    if access.where in REVIEW_REQUIRED_SCOPES:
        return "requête sensible sans relecture nominative exacte"
    # Approval, generation and nonce are capability boundaries. Even a positive
    # workspace filter cannot authorize a new relay access without individual review.
    if any(code[match.start("verb"):match.end("verb")].upper() == match.group("verb").upper()
           for match in RELAY_TABLE.finditer(mask_sql(access.sql, strings=False))):
        return "accès relais sans relecture nominative exacte"
    if access.dynamic:
        return "SQL dynamique à examiner"
    for deletion in CAPABILITY_DELETE.finditer(mask_sql(access.sql, strings=False)):
        if code[deletion.start("verb"):deletion.end("verb")].upper() == "DELETE":
            return "suppression de preuve anonyme sans relecture nominative"
    if re.search(r"\?\d+|[:@$][A-Za-z_]\w*", code):
        return "paramètre SQLite numéroté ou nommé à examiner"
    if re.search(r"\bUNION\b|;", code, re.I):
        return "requête composée à examiner"
    if re.match(r"\s*INSERT\b", code, re.I):
        match = INSERT_VALUES.fullmatch(code.strip())
        if match is None:
            return "INSERT sans colonnes et valeurs vérifiables"
        columns = [part.strip().lower() for part in match.group(1).split(",")]
        values = [part.strip() for part in match.group(2).split(",")]
        if "workspace_id" not in columns or len(columns) != len(values):
            return "INSERT sans colonne workspace_id identifiable"
        position = columns.index("workspace_id")
        if values[position] != "?":
            return "INSERT workspace_id sans valeur liée"
        placeholder = sum(part == "?" for part in values[:position])
        if bound_name(access, placeholder) not in {"workspace_id", "workspace"}:
            return "INSERT workspace_id sans source d’espace identifiable"
        return None
    where = re.search(r"\bWHERE\b", code, re.I)
    if where is None:
        return "requête sans WHERE workspace_id lié"
    if re.search(r"\bJOIN\b", code, re.I) or len(re.findall(r"\bFROM\b", code, re.I)) > 1:
        return "requête multitable à examiner"
    from_clause = re.search(r"\bFROM\b(.*?)\bWHERE\b", code, re.I | re.S)
    if from_clause and "," in from_clause.group(1):
        return "requête multitable à examiner"
    clause = code[where.end():]
    if (re.search(r"\b(?:OR|NOT|EXISTS|SELECT|JOIN|WITH|CASE|IS|IN|BETWEEN)\b", clause, re.I)
            or "(" in clause or ")" in clause):
        return "WHERE complexe à examiner"
    clause = re.split(r"\bORDER\s+BY\b", clause, maxsplit=1, flags=re.I)[0]
    matches = list(BOUND_WORKSPACE.finditer(clause))
    if len(matches) != 1:
        return "requête sans prédicat workspace_id positif et lié"
    placeholder = code[:where.end() + matches[0].end()].count("?") - 1
    if bound_name(access, placeholder) != "workspace_id":
        return "filtre workspace_id sans source d’espace authentifié"
    return None


class SqlStatements(ast.NodeVisitor):
    def __init__(self, module: str):
        self.module, self.scope, self.found = module, [], []

    def _named(self, node):
        self.scope.append(node.name)
        self.generic_visit(node)
        self.scope.pop()

    visit_FunctionDef = visit_AsyncFunctionDef = visit_ClassDef = _named

    def visit_Call(self, node):
        if (isinstance(node.func, ast.Attribute) and node.func.attr in {"execute", "executemany"}
                and node.args):
            sql, dynamic = sql_text(node.args[0])
            if dynamic or scoped_table_access(sql, sql_code(sql)):
                self.found.append(SqlAccess((self.module, ".".join(self.scope)),
                                            sql,
                                            node.args[1] if len(node.args) > 1 else None,
                                            dynamic, interpolation_names(node.args[0])))
        self.generic_visit(node)


class StaticGuardTests(TestCase):
    def statements(self):
        found = []
        for path in sorted(PACKAGE.glob("*.py")):
            visitor = SqlStatements(path.stem)
            visitor.visit(ast.parse(path.read_text()))
            found += visitor.found
        return found

    def test_i14_every_query_on_a_scoped_table_is_filtered_or_listed(self):
        statements = self.statements()
        self.assertGreater(len(statements), 10)
        unfiltered = [(access.where, access.sql, reason) for access in statements
                      if (reason := scoped_query_reason(access))]
        self.assertEqual(unfiltered, [])

    def test_i14_the_list_names_only_functions_that_still_need_it(self):
        used = {(access.where[0], access.where[1], " ".join(access.sql.split()))
                for access in self.statements()}
        self.assertEqual((set(UNSCOPED_ACCESSES) | set(REVIEWED_BINDINGS)) - used, set())
        self.assertEqual(set(DYNAMIC_EXEMPTIONS) - set(UNSCOPED_ACCESSES), set())
        self.assertEqual(REVIEW_REQUIRED_SCOPES - {access.where for access in self.statements()}, set())

    def test_i14_plans_are_scoped_and_reviewed_upserts_cannot_change_workspace_binding(self):
        self.assert_i14_rejects('def extra(db): db.execute("SELECT * FROM workspace_plans")')
        access = next(access for access in self.statements()
                      if access.where == ("entitlements", "set_plan")
                      and access.sql.lstrip().startswith("INSERT"))
        params = ast.parse("(another_workspace, max_screens, source, now, period_end)", mode="eval").body
        changed = access._replace(params=params)
        self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_v1_receipts_keep_every_correlation_and_state_ack_constraint(self):
        accesses = [access for access in self.statements()
                    if access.where == ("remote_hub", "RemoteHub._record_ack")]
        self.assertEqual(len(accesses), 3)
        receipt = next(access for access in accesses if access.sql.startswith("UPDATE commands"))
        self.assertIsNone(scoped_query_reason(receipt))
        for predicate, position in (("surface_id=? AND ", 3), (" AND command_id=?", 4),
                                    (" AND workspace_id=?", 5), (" AND action='refresh'", None),
                                    (" AND instance=?", 6), (" AND generation=?", 7),
                                    (" AND status='unknown'", None), (" AND expires_at>?", 8)):
            with self.subTest(predicate=predicate):
                self.assertIn(predicate, receipt.sql)
                params = ast.parse(ast.unparse(receipt.params), mode="eval").body
                if position is not None:
                    del params.elts[position]
                changed = receipt._replace(sql=receipt.sql.replace(predicate, ""), params=params)
                self.assertIsNotNone(scoped_query_reason(changed))
        for old, new in (("AND status='unknown'", "OR status='unknown'"), ("expires_at>?", "expires_at>=?")):
            self.assertIsNotNone(scoped_query_reason(receipt._replace(sql=receipt.sql.replace(old, new))))

        applied = next(access for access in accesses if "SET applied_revision=" in access.sql)
        self.assertIsNone(scoped_query_reason(applied))
        changed = applied._replace(sql=applied.sql.replace("MAX(applied_revision,?)", "?"))
        self.assertNotEqual(changed.sql, applied.sql)
        self.assertIsNotNone(scoped_query_reason(changed))
        current_error = "CASE WHEN revision=? THEN '' ELSE last_error END"
        self.assertIn(current_error, applied.sql)
        params = ast.parse(ast.unparse(applied.params), mode="eval").body
        del params.elts[1]
        changed = applied._replace(sql=applied.sql.replace(current_error, "''"), params=params)
        self.assertIsNotNone(scoped_query_reason(changed))
        error = next(access for access in accesses if "SET last_error=" in access.sql)
        self.assertIsNone(scoped_query_reason(error))
        params = ast.parse(ast.unparse(error.params), mode="eval").body
        del params.elts[-1]
        changed = error._replace(sql=error.sql.replace(" AND revision=?", ""), params=params)
        self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_v1_refresh_insert_and_latest_result_cannot_bypass_review(self):
        statements = self.statements()
        insert = next(access for access in statements
                      if access.where == ("remote_hub", "RemoteHub._refresh") and access.sql.startswith("INSERT"))
        self.assertIsNone(scoped_query_reason(insert))
        for sql in (insert.sql.replace("'unknown'", "'pending'"),
                    insert.sql.replace("'refresh'", "'reload_content'"),
                    insert.sql + " ON CONFLICT(surface_id,command_id) DO UPDATE SET "
                    "status='unknown',instance=excluded.instance"):
            with self.subTest(sql=sql):
                self.assertIsNotNone(scoped_query_reason(insert._replace(sql=sql)))
        for position in range(len(insert.params.elts)):
            params = ast.parse(ast.unparse(insert.params), mode="eval").body
            params.elts[position] = ast.Name(id="foreign_value", ctx=ast.Load())
            self.assertIsNotNone(scoped_query_reason(insert._replace(params=params)))

        latest = next(access for access in statements if access.where == ("remote_hub", "RemoteHub.last_refresh"))
        self.assertIsNone(scoped_query_reason(latest))
        for old, new in ((" AND action=?", ""),
                         ("ORDER BY rowid DESC", "ORDER BY rowid ASC"),
                         ("ORDER BY rowid DESC", "ORDER BY created_at DESC,rowid DESC")):
            self.assertIn(old, latest.sql)
            self.assertIsNotNone(scoped_query_reason(latest._replace(sql=latest.sql.replace(old, new))))

    def test_i14_v1_replacement_and_revocation_delete_only_the_reviewed_surface(self):
        scopes = {("remote_hub", "RemoteHub._create_display"), ("remote_hub", "RemoteHub.revoke")}
        deletes = [access for access in self.statements()
                   if access.where in scopes and access.sql.startswith("DELETE")]
        self.assertEqual(len(deletes), 4)
        for access in deletes:
            with self.subTest(where=access.where, sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                for position in range(2):
                    params = ast.parse(ast.unparse(access.params), mode="eval").body
                    params.elts[position] = ast.Name(id="foreign_value", ctx=ast.Load())
                    self.assertIsNotNone(scoped_query_reason(access._replace(params=params)))
                table = access.sql.split()[2]
                changed = access._replace(sql=f"DELETE FROM {table} WHERE workspace_id=?",
                                          params=ast.parse("(workspace_id,)", mode="eval").body)
                self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_web_url_assignment_must_clear_the_previous_render_confirmation(self):
        access = next(access for access in self.statements()
                      if access.where == ("reader_hub", "ReaderHub.command"))
        self.assertIsNone(scoped_query_reason(access))
        self.assertIn(",render_status='unknown'", access.sql)
        for replacement in ("", ",render_status='ready_cooperative'"):
            with self.subTest(replacement=replacement):
                changed = access._replace(sql=access.sql.replace(",render_status='unknown'", replacement))
                self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_docker_commands_cannot_replace_the_authenticated_surface_binding(self):
        accesses = [access for access in self.statements()
                    if access.where == ("docker_control", "DockerControl.command")]
        self.assertEqual(len(accesses), 3)
        for access in accesses:
            with self.subTest(sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                for position in range(len(access.params.elts)):
                    params = ast.parse(ast.unparse(access.params), mode="eval").body
                    params.elts[position] = ast.Name(id="foreign_value", ctx=ast.Load())
                    self.assertIsNotNone(scoped_query_reason(access._replace(params=params)))
                for predicate in ("id=? AND ", " AND workspace_id=?", " AND transport='remote'"):
                    self.assertIn(predicate, access.sql)
                    changed = access._replace(sql=access.sql.replace(predicate, ""))
                    self.assertIsNotNone(scoped_query_reason(changed))
                if access.sql.startswith("UPDATE"):
                    for replacement in ("", ",render_status='ready_cooperative'"):
                        changed = access._replace(sql=access.sql.replace(",render_status='unknown'", replacement))
                        self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_docker_attachments_and_receipts_keep_generation_owner_and_transport(self):
        scopes = {("remote_hub", "RemoteHub._prepare_attachment"),
                  ("docker_control", "DockerControl.prepare"),
                  ("docker_control", "DockerControl._current"),
                  ("docker_control", "DockerControl._state_ack")}
        accesses = [access for access in self.statements() if access.where in scopes]
        self.assertEqual(len(accesses), 6)
        for access in accesses:
            with self.subTest(where=access.where, sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                for predicate in ("id=? AND ", " AND workspace_id=?", " AND transport='remote'"):
                    self.assertIn(predicate, access.sql)
                    changed = access._replace(sql=access.sql.replace(predicate, ""))
                    self.assertIsNotNone(scoped_query_reason(changed))
                # Metadata changes must advance a generation and discard render proof.
                if "SET generation=?" in access.sql:
                    for old, new in (("SET generation=?,", "SET "),
                                     (",render_status='unknown'", ""),
                                     ("render_status='unknown'", "render_status='ready_cooperative'")):
                        self.assertIn(old, access.sql)
                        self.assertIsNotNone(scoped_query_reason(
                            access._replace(sql=access.sql.replace(old, new))))
                if "MAX(applied_revision,?)" in access.sql:
                    changed = access._replace(sql=access.sql.replace("MAX(applied_revision,?)", "?"))
                    self.assertIsNotNone(scoped_query_reason(changed))
                if " AND revision=?" in access.sql:
                    changed = access._replace(sql=access.sql.replace(" AND revision=?", ""))
                    self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_shared_command_journal_keeps_owner_uuid_generation_and_terminal_constraints(self):
        accesses = [access for access in self.statements()
                    if access.where[0] == "surface_control" and access.where[1] != "adopt_revision"]
        self.assertEqual(len(accesses), 14)
        for access in accesses:
            with self.subTest(where=access.where, sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                if access.sql.startswith("INSERT"):
                    for old, new in (("target_revision,generation,", "target_revision,"),
                                     ("expires_at,instance)", "expires_at)"),
                                     ("'pending'", "'received'")):
                        self.assertIn(old, access.sql)
                        self.assertIsNotNone(scoped_query_reason(
                            access._replace(sql=access.sql.replace(old, new))))
                    continue
                for predicate in ("surface_id=? AND ", " AND workspace_id=?", " AND command_id=?",
                                  " AND instance=?", " AND instance<>?", " AND generation<>?",
                                  " AND status='pending'", " AND status='received'",
                                  " AND received_at<=?", " AND (expires_at<=? OR target_revision<>?)",
                                  " AND status IN ('pending','received')"):
                    if predicate in access.sql:
                        changed = access._replace(sql=access.sql.replace(predicate, ""))
                        self.assertIsNotNone(scoped_query_reason(changed))
                if "SET generation=?" in access.sql:
                    changed = access._replace(sql=access.sql.replace("SET generation=?", "SET generation=1"))
                    self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_docker_and_shared_journal_allow_no_unreviewed_scoped_query(self):
        scopes = {(access.where) for access in self.statements()
                  if access.where[0] in {"docker_control", "surface_control"}}
        self.assertEqual(scopes, {
            ("docker_control", "DockerControl.prepare"), ("docker_control", "DockerControl._current"),
            ("docker_control", "DockerControl._state_ack"), ("docker_control", "DockerControl.command"),
            ("surface_control", "adopt_revision"), ("surface_control", "CommandJournal.sweep"),
            ("surface_control", "CommandJournal.force"), ("surface_control", "CommandJournal.resume"),
            ("surface_control", "CommandJournal.receive"), ("surface_control", "CommandJournal.create"),
        })
        for scope in scopes:
            with self.subTest(scope=scope):
                extra = SqlAccess(scope, "SELECT * FROM displays WHERE id=? AND workspace_id=?",
                                  ast.parse("(ident, workspace_id)", mode="eval").body, False, ())
                self.assertIsNotNone(scoped_query_reason(extra))

    def test_i14_relay_queries_cannot_substitute_owner_resource_consumer_or_nonce(self):
        accesses = [access for access in self.statements() if access.where[0] == "relay_service"]
        self.assertEqual(len(accesses), 20)
        for access in accesses:
            with self.subTest(where=access.where, sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                for position in range(len(access.params.elts)):
                    params = ast.parse(ast.unparse(access.params), mode="eval").body
                    params.elts[position] = ast.Name(id="foreign_value", ctx=ast.Load())
                    self.assertIsNotNone(scoped_query_reason(access._replace(params=params)))
                for old, new in ((" AND owner_id=?", ""), (" AND screen_id=?", ""),
                                 (" AND resource_key=?", ""), (" AND announced_digest=?", ""),
                                 (" AND generation=?", ""), (" AND display_id=?", ""),
                                 (" AND protocol_major=2", ""), (" AND restore_pending=0", ""),
                                 (" AND transport='remote'", ""), ("generation=?", "generation=1"),
                                 ("approved_digest=announced_digest", "approved_digest=''"),
                                 ("a.workspace_id=r.workspace_id", "1=1"),
                                 ("s.workspace_id=a.workspace_id", "1=1"),
                                 ("a.resource_key=r.id", "1=1"), ("s.id=a.screen_id", "1=1"),
                                 ("SELECT r.*,a.nonce", "SELECT r.*,X'' AS nonce"),
                                 ("SELECT resource_key,screen_id", "SELECT *"),
                                 ("WHERE workspace_id=? ORDER BY resource_key,screen_id",
                                  "ORDER BY resource_key,screen_id"),
                                 ("ORDER BY resource_key,screen_id", "ORDER BY screen_id,resource_key")):
                    if old in access.sql:
                        self.assertIsNotNone(scoped_query_reason(
                            access._replace(sql=access.sql.replace(old, new))))

    def test_i14_relay_restore_can_only_rotate_the_reviewed_assignment_and_generation(self):
        accesses = [access for access in self.statements()
                    if access.where == ("restore", "restore_invalidate") and "relay_" in access.sql]
        self.assertEqual(len(accesses), 4)
        for access in accesses:
            with self.subTest(sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                changed = access._replace(where=("restore", "online_repair"))
                self.assertIsNotNone(scoped_query_reason(changed))
                for old, new in (("enabled=0,", "enabled=1,"),
                                 ("generation=generation+1", "generation=generation"),
                                 ("generation>=?", "generation>?"),
                                 (" AND screen_id=?", ""), (" AND resource_key=?", "")):
                    if old in access.sql:
                        self.assertIsNotNone(scoped_query_reason(
                            access._replace(sql=access.sql.replace(old, new))))

    def test_i14_new_relay_accesses_require_individual_review_even_with_a_workspace_filter(self):
        for table in ("relay_resources", "relay_assignments"):
            for quoted in (table, f'main."{table}"', f"`{table}`", f"[{table}]", f"'{table}'"):
                with self.subTest(table=quoted):
                    sql = f"SELECT * FROM {quoted} WHERE workspace_id=?"
                    self.assert_i14_rejects('def extra(db, workspace_id): db.execute('
                                            f'{sql!r}, '
                                            '(workspace_id,))')

    def test_i14_relay_migration_guards_keep_owner_workspace_and_replace_constraints(self):
        accesses = [access for access in self.statements() if access.where == ("relay_schema", "migrate_relay")]
        self.assertEqual(len(accesses), 9)
        for access in accesses:
            with self.subTest(sql=access.sql):
                self.assertTrue(access.sql.startswith("CREATE TRIGGER"))
                self.assertIsNone(scoped_query_reason(access))
                for old, new in (("displays.workspace_id=NEW.workspace_id", "1=1"),
                                 ("workspace_id=NEW.workspace_id", "1=1"),
                                 ("workspace_id IS NOT NEW.workspace_id", "0=1"),
                                 ("owner_id IS NOT NEW.owner_id", "0=1"),
                                 ("host_label IS NOT NEW.host_label", "0=1"),
                                 ("owner_id=NEW.owner_id AND resource_id=NEW.resource_id", "0=1"),
                                 ("host_label=NEW.host_label AND id IS NOT NEW.id", "0=1"),
                                 ("id IS NOT NEW.id AND ticket=NEW.ticket", "0=1"),
                                 ("transport='remote'", "1=1"),
                                 ("NEW.transport IS NOT 'remote'", "0=1"),
                                 ("resource_key=OLD.id", "0=1"), ("owner_id=OLD.id", "0=1"),
                                 ("screen_id=OLD.id", "0=1"), ("workspace_id=OLD.id", "0=1")):
                    if old in access.sql:
                        self.assertIsNotNone(scoped_query_reason(
                            access._replace(sql=access.sql.replace(old, new))))

    def test_i14_discovers_reader_and_account_bound_tables(self):
        for table in ("reader_pairings", "reader_sessions", "reader_session_secrets",
                      "reader_revocations", "reader_tickets", "commands", "recovery_codes",
                      "workspaces", "auth_sessions", "auth_challenges", "relay_resources", "relay_assignments"):
            with self.subTest(table=table):
                visitor = SqlStatements("reader_service")
                visitor.visit(ast.parse(f'def extra(db): db.execute("SELECT * FROM {table}")'))
                self.assertEqual(len(visitor.found), 1)
                self.assertIsNotNone(scoped_query_reason(visitor.found[0]))

    def test_i14_new_modules_do_not_exempt_additional_queries(self):
        for module, scope in (("email_accounts", "EmailAccounts.confirm_recovery"),
                              ("account_security", "AccountSecurity._user"),
                              ("account_commands", "delete_account_rows"),
                              ("restore", "restore_invalidate"),
                              ("reader_service", "ReaderService._lookup"),
                              ("reader_hub", "ReaderHub._identity_row"),
                              ("reader_schema", "migrate_readers"),
                              ("recovery_codes", "replace_codes")):
            with self.subTest(module=module):
                access = SqlAccess((module, scope), "SELECT * FROM users", None, False, ())
                self.assertIsNotNone(scoped_query_reason(access))

    def test_i14_anonymous_proofs_are_not_tenant_tables(self):
        for table in ("email_tokens", "reader_pairing_requests"):
            with self.subTest(table=table):
                visitor = SqlStatements("reader_service")
                visitor.visit(ast.parse(f'def extra(db): db.execute("SELECT * FROM {table}")'))
                self.assertEqual(visitor.found, [])

    def test_i14_anonymous_proof_deletions_require_individual_review(self):
        for table in ("email_tokens", "reader_pairing_requests"):
            for sql in (f"DELETE FROM {table}", f'DELETE FROM main."{table}"',
                        f"DELETE /* comment */ FROM `{table}` WHERE 1=1"):
                with self.subTest(sql=sql):
                    visitor = SqlStatements("server")
                    visitor.visit(ast.parse(f'def extra(db): db.execute({sql!r})'))
                    self.assertEqual(len(visitor.found), 1)
                    self.assertIsNotNone(scoped_query_reason(visitor.found[0]))
            visitor = SqlStatements("server")
            visitor.visit(ast.parse('def extra(db, workspace_id): db.execute('
                                    f'"DELETE FROM {table} WHERE workspace_id=?", (workspace_id,))'))
            self.assertEqual(len(visitor.found), 1)
            self.assertIsNotNone(scoped_query_reason(visitor.found[0]))

    def test_i14_new_tables_still_reject_permissive_workspace_filters(self):
        for table in ("reader_pairings", "reader_sessions", "reader_session_secrets",
                      "reader_revocations", "reader_tickets", "commands", "recovery_codes",
                      "workspaces", "auth_sessions", "auth_challenges", "relay_resources", "relay_assignments"):
            with self.subTest(table=table):
                visitor = SqlStatements("reader_service")
                visitor.visit(ast.parse('def extra(db, workspace_id): db.execute('
                                        f'"SELECT * FROM {table} WHERE workspace_id=? OR 1=1", '
                                        '(workspace_id,))'))
                self.assertEqual(len(visitor.found), 1)
                self.assertIsNotNone(scoped_query_reason(visitor.found[0]))

    def test_i14_every_reviewed_query_pins_every_parameter_and_sql(self):
        reviewed = [access for access in self.statements()
                    if (*access.where, " ".join(access.sql.split())) in REVIEWED_BINDINGS]
        self.assertEqual({(*access.where, " ".join(access.sql.split())) for access in reviewed},
                         set(REVIEWED_BINDINGS))
        for access in reviewed:
            with self.subTest(where=access.where, sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                changed = access._replace(sql=access.sql + " UNION SELECT * FROM users")
                self.assertIsNotNone(scoped_query_reason(changed))
                params = access.params
                if params is None:
                    changed = access._replace(params=ast.parse("(foreign_value,)", mode="eval").body)
                    self.assertIsNotNone(scoped_query_reason(changed))
                    continue
                if not isinstance(params, (ast.Tuple, ast.List)):
                    changed = access._replace(params=ast.parse("foreign_values", mode="eval").body)
                    self.assertIsNotNone(scoped_query_reason(changed))
                    continue
                for position in range(len(params.elts)):
                    changed_params = ast.parse(ast.unparse(params), mode="eval").body
                    changed_params.elts[position] = ast.Name(id="foreign_value", ctx=ast.Load())
                    self.assertIsNotNone(scoped_query_reason(access._replace(params=changed_params)))

    def test_i14_account_reads_cannot_substitute_an_untrusted_identity(self):
        scopes = {("account_security", "AccountSecurity._user"),
                  ("account_commands", "delete_account_rows")}
        accesses = [access for access in self.statements()
                    if access.where in scopes and re.search(r"FROM users\b", access.sql)]
        self.assertEqual({access.where for access in accesses}, scopes)
        for access in accesses:
            with self.subTest(where=access.where):
                self.assertIsNone(scoped_query_reason(access))
                for expression in ("unknown_id", "request.form['user_id']"):
                    changed = access._replace(params=ast.parse(f"({expression},)", mode="eval").body)
                    self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_authentication_cannot_mix_accounts_and_session_or_challenge_secrets(self):
        cases = (
            (("account_security", "AccountSecurity._end_others"), "DELETE FROM auth_sessions",
             ("(foreign_account, token_hash(keep_sid))", "(account, token_hash(foreign_sid))")),
            (("account_security", "AccountSecurity.finish_challenge"), "INSERT INTO auth_sessions",
             ("(token_hash(sid), foreign_account, now, now + ttl_seconds)",)),
            (("server", "Controller.session_account"), "SELECT account, expires_at",
             ("(token_hash(foreign_sid),)",)),
            (("server", "Controller.challenge_account"), "SELECT account FROM auth_challenges",
             ("(token_hash(foreign_challenge), int(self.clock()))",)),
        )
        statements = self.statements()
        for scope, prefix, replacements in cases:
            access = next(access for access in statements
                          if access.where == scope and access.sql.startswith(prefix))
            with self.subTest(where=scope):
                self.assertIsNone(scoped_query_reason(access))
                for params in replacements:
                    changed = access._replace(params=ast.parse(params, mode="eval").body)
                    self.assertIsNotNone(scoped_query_reason(changed))
                if access.sql.startswith("DELETE"):
                    self.assertIsNotNone(scoped_query_reason(access._replace(sql=access.sql + " OR 1=1")))

    def test_i14_account_deletion_cannot_widen_or_rebind_an_owned_delete(self):
        deletes = [access for access in self.statements()
                   if access.where == ("account_commands", "delete_account_rows")
                   and access.sql.startswith("DELETE")]
        self.assertEqual({access.sql.split()[2] for access in deletes},
                         set(SCOPED_TABLES) | {"email_tokens"})
        for access in deletes:
            with self.subTest(sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                self.assertIsNotNone(scoped_query_reason(access._replace(sql=access.sql + " OR 1=1")))
                names = binding_names(access.params)
                owner = "workspace_id" if "workspace_id" in names else "user_id"
                self.assertIn(owner, names)
                changed_params = ast.parse(ast.unparse(access.params), mode="eval").body
                changed_params.elts[names.index(owner)] = ast.Name(id="foreign_owner", ctx=ast.Load())
                self.assertIsNotNone(scoped_query_reason(access._replace(params=changed_params)))

    def test_i14_restore_global_accesses_belong_only_to_the_exact_offline_operation(self):
        accesses = [access for access in self.statements() if access.where[0] == "restore"]
        self.assertTrue(accesses)
        self.assertEqual({access.sql.split()[2] for access in accesses if access.sql.startswith("DELETE")},
                         {"auth_sessions", "auth_challenges", "reader_sessions", "reader_session_secrets",
                          "reader_tickets", "reader_pairings", "reader_pairing_requests", "email_tokens",
                          "enrolment_tokens", "recovery_codes"})
        for access in accesses:
            with self.subTest(sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                for scope in (("restore", "online_invalidate"), ("server", "create_server_app.account")):
                    self.assertIsNotNone(scoped_query_reason(access._replace(where=scope)))
                changed = access._replace(sql=access.sql + "; DELETE FROM users")
                self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_restore_reconciliation_requires_and_consumes_its_one_time_marker(self):
        access = next(access for access in self.statements()
                      if access.where == ("surface_control", "adopt_revision"))
        self.assertIsNone(scoped_query_reason(access))
        for old, new in ((",restore_pending=0", ""), (" AND restore_pending=1", ""),
                         ("restore_pending=0", "restore_pending=1"),
                         ("AND restore_pending=1", "OR restore_pending=1")):
            with self.subTest(old=old, new=new):
                self.assertIn(old, access.sql)
                self.assertIsNotNone(scoped_query_reason(access._replace(sql=access.sql.replace(old, new))))

        restore = next(access for access in self.statements()
                       if access.where == ("restore", "restore_invalidate")
                       and access.sql.startswith("UPDATE displays"))
        self.assertIsNone(scoped_query_reason(restore))
        changed = restore._replace(sql=restore.sql.replace("WHEN transport='web'", "WHEN 1=1"))
        self.assertNotEqual(changed.sql, restore.sql)
        self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_restore_repair_preserves_the_target_identity_owner_and_marker(self):
        scopes = {("reader_service", "ReaderService.claim"),
                  ("reader_service", "ReaderService._purge_pairings")}
        accesses = [access for access in self.statements() if access.where in scopes and
                    ("restore_pending" in access.sql or "replace_surface_id" in binding_names(access.params))]
        self.assertEqual(len(accesses), 5)
        for access in accesses:
            with self.subTest(where=access.where, sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                for position in range(len(access.params.elts)):
                    params = ast.parse(ast.unparse(access.params), mode="eval").body
                    params.elts[position] = ast.Name(id="foreign_value", ctx=ast.Load())
                    self.assertIsNotNone(scoped_query_reason(access._replace(params=params)))
                for predicate in (" AND restore_pending=1", " AND transport='web'"):
                    if predicate in access.sql:
                        changed = access._replace(sql=access.sql.replace(predicate, ""))
                        self.assertIsNotNone(scoped_query_reason(changed))
                if access.where[1] == "ReaderService._purge_pairings":
                    changed = access._replace(sql=access.sql.replace("SELECT restore_pending", "SELECT 1"))
                    self.assertIsNotNone(scoped_query_reason(changed))

        for scope in scopes:
            with self.subTest(scope=scope):
                extra = SqlAccess(scope, "SELECT id FROM displays WHERE workspace_id=?",
                                  ast.parse("(workspace_id,)", mode="eval").body, False, ())
                self.assertIsNotNone(scoped_query_reason(extra))

    def test_i14_pairing_exchange_recovery_keeps_its_owner_and_fixed_deadline(self):
        cases = (
            ("ReaderService._purge_pairings", "SELECT surface_id, workspace_id, expires_at"),
            ("ReaderService._purge_pairings", "SELECT * FROM reader_sessions"),
            ("ReaderService._purge_pairings", "DELETE FROM reader_pairings"),
            ("ReaderService._exchange", "SELECT * FROM reader_sessions"),
            ("ReaderService._exchange", "UPDATE reader_pairings"),
            ("ReaderService.authenticate", "SELECT expires_at FROM reader_pairings"),
            ("ReaderService._post", "SELECT expires_at FROM reader_pairings"),
            ("ReaderService._post", "DELETE FROM reader_pairings"),
        )
        statements = self.statements()
        for function, prefix in cases:
            access = next(access for access in statements
                          if access.where == ("reader_service", function) and access.sql.startswith(prefix))
            with self.subTest(function=function, sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                if access.dynamic:
                    changed = access._replace(sql=access.sql.replace(", expires_at", ""))
                    self.assertIsNotNone(scoped_query_reason(changed))
                    continue
                for position in range(len(access.params.elts)):
                    params = ast.parse(ast.unparse(access.params), mode="eval").body
                    params.elts[position] = ast.Name(id="foreign_value", ctx=ast.Load())
                    self.assertIsNotNone(scoped_query_reason(access._replace(params=params)))
                changed = access._replace(sql=access.sql.replace(" AND workspace_id=?", ""))
                self.assertNotEqual(changed.sql, access.sql)
                self.assertIsNotNone(scoped_query_reason(changed))
                if function == "ReaderService._exchange" and access.sql.startswith("UPDATE"):
                    params = ast.parse(ast.unparse(access.params), mode="eval").body
                    params.elts[0] = ast.parse("now + lifetime", mode="eval").body
                    self.assertIsNotNone(scoped_query_reason(access._replace(params=params)))
                if (function in {"ReaderService.authenticate", "ReaderService._post"}
                        and access.sql.startswith("SELECT")):
                    changed = access._replace(sql=access.sql.replace("SELECT expires_at", "SELECT 1"))
                    self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_usage_report_allows_only_the_reviewed_operator_aggregates(self):
        scope = ("usage", "usage_report")
        accesses = [access for access in self.statements() if access.where == scope]
        self.assertEqual(len(accesses), 3)
        for access in accesses:
            with self.subTest(sql=access.sql):
                self.assertTrue(access.sql.startswith("SELECT"))
                self.assertIsNone(scoped_query_reason(access))
        global_read = next(access for access in accesses if access.params is None)
        self.assertIsNotNone(scoped_query_reason(global_read._replace(where=("usage", "online_report"))))
        for sql, params in (("SELECT email FROM users WHERE workspace_id=?", "(workspace_id,)"),
                            ("UPDATE displays SET url=? WHERE workspace_id=?", "(value, workspace_id)")):
            with self.subTest(sql=sql):
                access = SqlAccess(scope, sql, ast.parse(params, mode="eval").body, False, ())
                self.assertIsNotNone(scoped_query_reason(access))

    def test_i14_reader_hub_join_cannot_lose_session_or_workspace_checks(self):
        access = next(access for access in self.statements()
                      if access.where == ("reader_hub", "ReaderHub._identity_row"))
        self.assertIsNone(scoped_query_reason(access))
        for predicate in ("AND s.workspace_id=d.workspace_id ", " AND s.id=?"):
            with self.subTest(predicate=predicate):
                self.assertIn(predicate, access.sql)
                self.assertIsNotNone(scoped_query_reason(
                    access._replace(sql=access.sql.replace(predicate, " "))))

    def test_i14_reader_dynamic_exceptions_pin_interpolations_and_bindings(self):
        modules = {"reader_schema", "reader_service"}
        reviewed = [access for access in self.statements()
                    if access.dynamic and access.where[0] in modules]
        self.assertTrue(reviewed)
        for access in reviewed:
            with self.subTest(where=access.where, sql=access.sql):
                self.assertIsNone(scoped_query_reason(access))
                changed = access._replace(interpolations=("foreign_expression",))
                self.assertIsNotNone(scoped_query_reason(changed))
                changed = access._replace(params=ast.parse("foreign_values", mode="eval").body)
                self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_reviewed_bindings_identify_the_whole_expression(self):
        access = next(access for access in self.statements()
                      if access.where == ("remote_hub", "RemoteHub._enrol_outputs")
                      and access.sql.lstrip().startswith("UPDATE enrolment_tokens"))
        self.assertIsNone(scoped_query_reason(access))
        changed = access._replace(params=ast.parse(
            "(now, workspace_id, token_hash(foreign_token), now)", mode="eval").body)
        self.assertIsNotNone(scoped_query_reason(changed))

    def test_i14_reader_binding_cannot_use_another_row_field(self):
        access = next(access for access in self.statements()
                      if access.where == ("reader_service", "ReaderService.bootstrap"))
        self.assertIsNone(scoped_query_reason(access))
        changed = access._replace(params=ast.parse(
            "(identity.surface_id, identity.foreign_workspace_id)", mode="eval").body)
        self.assertIsNotNone(scoped_query_reason(changed))

    def assert_i14_rejects(self, source: str, module: str = "server"):
        visitor = SqlStatements(module)
        visitor.visit(ast.parse(source))
        with patch.object(self, "statements", return_value=self.statements() + visitor.found):
            with self.assertRaises(AssertionError):
                self.test_i14_every_query_on_a_scoped_table_is_filtered_or_listed()

    def assert_i14_accepts(self, source: str):
        visitor = SqlStatements("server")
        visitor.visit(ast.parse(source))
        self.assertTrue(visitor.found)
        with patch.object(self, "statements", return_value=self.statements() + visitor.found):
            self.test_i14_every_query_on_a_scoped_table_is_filtered_or_listed()

    def test_i14_rejects_unscoped_users_query(self):
        self.assert_i14_rejects('def extra(db): db.execute("SELECT * FROM users")')

    def test_i14_rejects_self_comparison(self):
        self.assert_i14_rejects('def extra(db): db.execute('
                                '"SELECT * FROM displays WHERE workspace_id = workspace_id")')

    def test_i14_rejects_permissive_or(self):
        self.assert_i14_rejects('def extra(db): db.execute('
                                '"SELECT * FROM displays WHERE workspace_id = ? OR 1=1", '
                                '(workspace_id,))')

    def test_i14_rejects_union_after_scoped_select(self):
        self.assert_i14_rejects('def extra(db): db.execute('
                                '"SELECT id FROM displays WHERE workspace_id=? "'
                                '"UNION SELECT id FROM displays", (workspace_id,))')

    def test_i14_rejects_negated_workspace_filter(self):
        self.assert_i14_rejects('def extra(db): db.execute('
                                '"SELECT id FROM displays WHERE NOT workspace_id=?", '
                                '(workspace_id,))')

    def test_i14_rejects_workspace_filter_only_in_subquery(self):
        self.assert_i14_rejects('def extra(db): db.execute('
                                '"SELECT id FROM displays WHERE EXISTS "'
                                '"(SELECT 1 FROM users WHERE workspace_id=?)", '
                                '(workspace_id,))')

    def test_i14_rejects_numbered_placeholders(self):
        self.assert_i14_rejects('def extra(db): db.execute('
                                '"SELECT id FROM displays WHERE id=?2 AND workspace_id=?1", '
                                '(other, workspace_id))')

    def test_i14_rejects_multiple_insert_rows(self):
        self.assert_i14_rejects('def extra(db): db.execute('
                                '"INSERT INTO displays (id,workspace_id) VALUES (?,?), "'
                                '"(\'new-foreign\',\'foreign\')", (ident, workspace_id))')

    def test_i14_rejects_schema_qualified_table_without_filter(self):
        self.assert_i14_rejects('def extra(db): db.execute("SELECT id FROM main.displays")')

    def test_i14_discovers_tables_after_interleaved_comments(self):
        statements = (
            "SELECT id FROM {gap} displays",
            "SELECT 1 FROM workspaces JOIN {gap} displays ON 1=1",
            "INSERT INTO {gap} displays (id,workspace_id) VALUES ('x','foreign')",
            "UPDATE {gap} displays SET state='paired' WHERE id='foreign'",
        )
        for gap in ("/* ordinary comment */", "-- ordinary comment\n"):
            for statement in statements:
                with self.subTest(gap=gap, statement=statement):
                    sql = statement.format(gap=gap)
                    self.assert_i14_rejects(f'def extra(db): db.execute({sql!r})')

    def test_i14_rejects_quoted_table_without_filter(self):
        for sql in ('SELECT id FROM "displays"', 'SELECT id FROM main."users"',
                    'SELECT id FROM `enrolment_tokens`'):
            with self.subTest(sql=sql):
                self.assert_i14_rejects(f'def extra(db): db.execute({sql!r})')

    def test_i14_ignores_table_names_in_comments_and_strings(self):
        for sql in ("SELECT 'FROM users'", "SELECT 1 /* FROM displays */",
                    "SELECT 'DELETE FROM email_tokens'", "SELECT 1 /* DELETE FROM reader_pairing_requests */"):
            with self.subTest(sql=sql):
                visitor = SqlStatements("server")
                visitor.visit(ast.parse(f'def extra(db): db.execute({sql!r})'))
                self.assertEqual(visitor.found, [])

    def test_i14_rejects_other_interpolation_in_exempt_query(self):
        self.assert_i14_rejects('class RemoteHub:\n'
                                '    def _legacy_command(self, db, injected):\n'
                                '        db.execute(f"UPDATE displays SET {injected}=?, "'
                                '"revision=revision+1, last_error=\'\' "'
                                '"WHERE id=? AND workspace_id=?", '
                                '(value, ident, workspace_id))', module="remote_hub")

    def test_i14_rejects_other_bindings_in_exempt_dynamic_query(self):
        self.assert_i14_rejects('class RemoteHub:\n'
                                '    def _legacy_command(self, db, action):\n'
                                '        db.execute(f"UPDATE displays SET {action}=?, "'
                                '"revision=revision+1, last_error=\'\' "'
                                '"WHERE id=? AND workspace_id=?", '
                                '(value, ident, foreign))', module="remote_hub")

    def test_i14_rejects_new_query_in_exempt_function(self):
        self.assert_i14_rejects('class Controller:\n'
                                '    def row_unscoped(self, db):\n'
                                '        db.execute("SELECT * FROM displays")')

    def test_i14_rejects_comment_and_string_as_filter(self):
        for sql in ('SELECT * FROM displays WHERE id=? /* workspace_id = ? */',
                    "SELECT * FROM displays WHERE note='workspace_id = ?'"):
            with self.subTest(sql=sql):
                self.assert_i14_rejects(f'def extra(db): db.execute({sql!r})')

    def test_i14_rejects_literal_workspace_and_insert(self):
        for sql in ("SELECT * FROM displays WHERE workspace_id = 'foreign'",
                    "INSERT INTO users (id, workspace_id) VALUES (?, 'foreign')"):
            with self.subTest(sql=sql):
                self.assert_i14_rejects(f'def extra(db): db.execute({sql!r})')

    def test_i14_rejects_ambiguous_dynamic_sql(self):
        self.assert_i14_rejects('def extra(db, clause):\n'
                                '    db.execute("SELECT * FROM displays WHERE " + clause)')

    def test_i14_rejects_sql_entirely_assembled_at_runtime(self):
        self.assert_i14_rejects('def extra(db, sql): db.execute(sql)')

    def test_i14_rejects_workspace_placeholder_bound_to_another_value(self):
        self.assert_i14_rejects('def extra(db, other): db.execute('
                                '"SELECT * FROM displays WHERE workspace_id=?", (other,))')

    def test_i14_rejects_insert_with_unknown_workspace_source(self):
        self.assert_i14_rejects('def extra(db, other): db.execute('
                                '"INSERT INTO displays (id,workspace_id) VALUES (?,?)", '
                                '(ident, other))')

    def test_i14_accepts_bound_workspace_filter(self):
        self.assert_i14_accepts('def extra(db, workspace_id, ident): db.execute('
                                '"SELECT * FROM displays WHERE id=? AND workspace_id=?", '
                                '(ident, workspace_id))')

    def test_i14_accepts_qualified_table_with_bound_filter(self):
        self.assert_i14_accepts('def extra(db, workspace_id): db.execute('
                                '"SELECT id FROM main.displays WHERE workspace_id=?", '
                                '(workspace_id,))')

    def test_i14_accepts_insert_with_identifiable_workspace_source(self):
        self.assert_i14_accepts('def extra(db, workspace_id, ident): db.execute('
                                '"INSERT INTO displays (id,workspace_id) VALUES (?,?)", '
                                '(ident, workspace_id))')


if __name__ == "__main__":
    main()
