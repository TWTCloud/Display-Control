"""T8 dashboard contracts; execution is reserved for the GitHub ci-runner."""

import html
import json
import uuid
from dataclasses import replace
from unittest.mock import patch

from flask import Flask, g, redirect, request

from display_control.common import DisplayError
from display_control.relay_dashboard import RelayDashboard
from display_control.remote import Hello
from display_control.screens import SCREEN_CSS
from support import FakeLink, control_names
from test_relay_service import RelayServiceCase, announcement


class RelayDashboardCase(RelayServiceCase):
    def setUp(self):
        super().setUp()
        self.hub.relay_enabled = True
        self.hub.relay_domain = "relay.example.test"
        self.app = Flask(__name__)
        self.app.config["TESTING"] = True

        def check_admin():
            if request.headers.get("X-Test-Admin") != "authenticated":
                raise DisplayError("login_required", 401)
            if request.form.get("csrf") != "synthetic-csrf":
                raise DisplayError("invalid_csrf", 403)
            g.workspace_id = self.workspace

        self.dashboard = RelayDashboard(
            self.controller, check_admin,
            lambda: '<input type="hidden" name="csrf" value="synthetic-csrf">', self.done)
        self.dashboard.register(self.app)

        @self.app.get("/")
        def index():
            return self.view().html

        @self.app.errorhandler(DisplayError)
        def error(exc):
            return exc.code, exc.status

        self.client = self.app.test_client()

    def done(self, place, text, *, queued=False, status=302):
        self.feedback = (place, text, queued)
        return redirect("/", status)

    def view(self):
        return self.dashboard.view(self.workspace, self.controller.rows(self.workspace))

    def post(self, resource, action, **values):
        return self.client.post(f'/relay/{resource["id"]}/{action}',
                                headers={"X-Test-Admin": "authenticated"},
                                data={"csrf": "synthetic-csrf", **values})

    def announced(self, **changes):
        provider, _ = self.enrolled()
        entry = announcement(**changes)
        self.service.announce(provider, [entry])
        return provider, entry, self.row()

    def fake_screen(self, transport, *, workspace=None, capabilities=None):
        ident = str(uuid.uuid4())
        with self.controller._write() as db:
            db.execute("INSERT INTO displays "
                       "(id,agent_url,agent_fingerprint,display_id,label,ticket,state,transport,"
                       "workspace_id,protocol_major,capabilities) "
                       "VALUES (?,'','','synthetic','synthetic',?,'paired',?,?,?,?)",
                       (ident, str(uuid.uuid4()), transport, workspace or self.workspace,
                        2 if capabilities is not None else 1, json.dumps(capabilities or [])))
        return ident


class RelayResourceViewTests(RelayDashboardCase):
    def test_readiness_is_dynamic_and_requires_a_valid_domain(self):
        self.announced()
        for enabled, domain in ((False, "relay.example.test"), (True, ""),
                                (True, "https://relay.example.test"), (True, "127.0.0.1")):
            with self.subTest(enabled=enabled, domain=domain):
                self.hub.relay_enabled, self.hub.relay_domain = enabled, domain
                self.assertEqual(self.view().html, "")
        self.hub.relay_enabled, self.hub.relay_domain = True, "relay.example.test"
        self.assertIn("Ressources partagées", self.view().html)

    def test_resource_definition_and_approval_digest_are_visible_without_private_grants(self):
        _, _, _, row, capability = self.approved()
        page = self.view().html
        for value in ("Ressources partagées", "grafana", "http", "192.168.1.20", "3000",
                      "/d/kiosk", "GET", "HEAD", "192.168.0.0/16", "fc00::/7", "Activée"):
            self.assertIn(value, page)
        self.assertNotIn(capability, page)
        self.assertNotIn("nonce", page)
        self.service.disable(self.workspace, row["id"])
        self.assertIn(f'value="{row["announced_digest"]}"', self.view().html)

    def test_changed_definition_needs_fresh_approval_and_old_digest_is_rejected(self):
        provider, entry, row = self.announced()
        self.assertIn('<span class="pill pill-neutral">À approuver</span>', self.view().html)
        self.post(row, "enable", digest=entry["digest"])
        self.service.announce(provider, [announcement(paths=["/d"])])
        self.assertIn('<span class="pill pill-off">Définition modifiée</span>', self.view().html)
        stale = self.post(row, "enable", digest=entry["digest"])
        self.assertEqual(stale.status_code, 409)
        self.assertEqual(self.row()["enabled"], 0)

    def test_render_cleans_controls_and_bidi_and_escapes_every_announced_field(self):
        _, _, row = self.announced()
        hostile = '\x01\x7f\u061c\u200e\u202e\u2069<bad "x">&'
        definition = {**row["definition"], **{key: hostile for key in
                      ("label", "scheme", "host", "start")}, "port": hostile,
                      "paths": [hostile], "methods": [hostile], "networks": [hostile]}
        rows = [{**item, "label": hostile} for item in self.controller.rows(self.workspace)]
        damaged = {**row, "definition": definition, "resource_id": hostile,
                   "announced_digest": hostile}
        with patch.object(self.service, "resources", return_value=[damaged]):
            page = self.dashboard.view(self.workspace, rows).html
        self.assertIn("&lt;bad &quot;x&quot;&gt;&amp;", page)
        self.assertNotIn("<bad", page)
        for char in "\x01\x7f\u061c\u200e\u202e\u2069":
            self.assertNotIn(char, page)

    def test_the_definition_is_a_styled_grid_and_approval_comes_before_showing(self):
        _, _, _, row, _ = self.approved()
        page = self.view().html
        self.assertIn('<dl class="resource-facts">', page)
        self.assertRegex(SCREEN_CSS, r"\.resource-facts \{ display: grid; grid-template-columns:")
        for name in ("resource", "resource-grant"):
            self.assertIn(name, page)
            self.assertIn(f".{name} {{", SCREEN_CSS)
        self.assertLess(page.index("/assign"), page.index("/disable"))
        self.service.disable(self.workspace, row["id"])
        page = self.view().html
        self.assertLess(page.index("/enable"), page.index("/assign"))

    def test_each_action_names_its_resource(self):
        provider, _ = self.enrolled()
        self.service.announce(provider, [announcement("first", label="Accueil <b>"),
                                         announcement("second", label="Atelier")])
        first, second = sorted(self.service.resources(self.workspace),
                               key=lambda item: item["resource_id"])
        self.service.enable(self.workspace, second["id"], second["announced_digest"])
        self.fake_screen("remote")
        names = control_names(self.view().html)
        self.assertEqual(sorted(set(names)), sorted(names))
        for name in ("Activer Accueil <b>", "Désactiver Atelier", "Afficher la ressource Atelier",
                     "Afficher sur… (ressource Accueil <b>)"):
            self.assertIn(name, names)

    def test_only_networks_outside_default_ranges_receive_the_expansion_warning(self):
        provider, _, _ = self.announced(networks=["192.168.1.0/24", "fd00::/8"])
        self.assertNotIn("Réseaux élargis", self.view().html)
        self.service.announce(provider, [announcement(networks=["128.0.0.0/1"])])
        self.assertIn('<p class="notice notice-warning" role="status">Réseaux élargis', self.view().html)

    def test_offline_provider_and_reconnected_provider_without_relay_have_distinct_states(self):
        provider, tokens = self.enrolled()
        self.service.announce(provider, [announcement()])
        self.assertIn("Agent en ligne", self.view().html)
        self.hub.disconnect(provider)
        self.assertIn("Agent hors ligne", self.view().html)
        recent, _ = self.enrolled(tokens=tokens, enrolment="")
        recent.docker.hello = replace(recent.docker.hello, connection_capabilities=())
        page = self.view().html
        self.assertIn("Mettez à jour", page)
        self.assertNotIn("Agent en ligne", page)

    def test_navigation_selector_excludes_lan_web_and_v2_without_navigate(self):
        self.announced()
        excluded = [self.fake_screen("lan"), self.fake_screen("web"),
                    self.fake_screen("remote", capabilities=["content.reload"])]
        page = self.view().html
        for ident in excluded:
            self.assertNotIn(f'<option value="{ident}"', page)
        for row in self.controller.rows(self.workspace):
            if row["id"] not in excluded:
                self.assertIn(f'<option value="{row["id"]}"', page)

    def test_workspace_resources_and_assignments_never_appear_in_another_view(self):
        self.approved()
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces VALUES ('dashboard-other',1,0)")
        other = self.dashboard.view("dashboard-other", self.controller.rows("dashboard-other"))
        self.assertNotIn("grafana", other.html)
        self.assertNotIn("/relay/", other.html)


class RelayUrlPresentationTests(RelayDashboardCase):
    def test_bootstrap_is_masked_even_without_resource_assignment_or_current_domain(self):
        _, _, _, row, capability = self.approved()
        url = f'https://{row["host_label"]}.old.example.test/_relay/enter#{capability}'
        self.assertEqual(self.view().present_url(url), ("Ressource relayée · grafana", ""))
        self.service.unassign(self.workspace, row["id"], capability.split(".")[0])
        self.assertEqual(self.view().present_url(url), ("Ressource relayée · grafana", ""))
        with self.controller._write() as db:
            db.execute("DELETE FROM relay_resources WHERE workspace_id=? AND id=?",
                       (self.workspace, row["id"]))
        self.hub.relay_enabled = False
        caption, value = self.view().present_url(url)
        self.assertEqual((caption, value), ("Ressource relayée", ""))
        self.assertNotIn(capability, html.escape(caption) + html.escape(value))

    def test_encoded_reserved_path_and_malformed_authority_do_not_expose_fragments(self):
        for url in ("https://old.example.test/%5frelay/enter#sensitive",
                    "https://[invalid/_relay/enter#sensitive",
                    "https://old.example.test/_relay/enter?x=1#sensitive"):
            with self.subTest(url=url):
                self.assertEqual(self.view().present_url(url), ("Ressource relayée", ""))

    def test_ordinary_url_is_returned_unchanged(self):
        url = "https://example.test/a?x=1&y=2#section"
        self.assertEqual(self.view().present_url(url), (url, url))


class RelayActionTests(RelayDashboardCase):
    def test_actions_are_post_only_and_require_authentication_and_csrf(self):
        _, _, row = self.announced()
        for action in ("enable", "disable", "assign", "unassign"):
            path = f'/relay/{row["id"]}/{action}'
            with self.subTest(action=action):
                self.assertEqual(self.client.get(path).status_code, 405)
                self.assertEqual(self.client.post(path).status_code, 401)
                self.assertEqual(self.client.post(path,
                    headers={"X-Test-Admin": "authenticated"}).status_code, 403)
        self.assertEqual(self.row()["enabled"], 0)
        self.assertEqual(self.service.assignments(self.workspace), [])

    def test_disabled_relay_refuses_every_action_before_mutating(self):
        _, entry, row = self.announced()
        self.hub.relay_enabled = False
        for action in ("enable", "disable", "assign", "unassign"):
            with self.subTest(action=action):
                response = self.post(row, action, digest=entry["digest"], screen_id="absent")
                self.assertIn(response.status_code, (404, 503))
        self.assertEqual(self.row()["enabled"], 0)

    def test_session_workspace_overrides_client_workspace_and_foreign_resources_are_absent(self):
        _, entry, row = self.announced()
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces VALUES ('dashboard-other',1,0)")
        enabled = self.post(row, "enable", digest=entry["digest"], workspace_id="dashboard-other")
        self.assertEqual(enabled.status_code, 303)
        self.assertEqual(enabled.headers["Location"], "/")
        label = self.row()["definition"]["label"]
        self.assertEqual(self.feedback, (f'relay:{row["id"]}', f"La ressource « {label} » est activée.", False))
        self.assertEqual(self.row()["enabled"], 1)
        self.workspace = "dashboard-other"
        for key in (row["id"], str(uuid.uuid4())):
            response = self.post({"id": key}, "disable", workspace_id=row["workspace_id"])
            self.assertEqual((response.status_code, response.text), (404, "relay_resource_unknown"))

    def test_assign_navigates_v2_and_redirects_without_the_bootstrap_secret(self):
        _, _, screen, row, old = self.approved()
        response = self.post(row, "assign", screen_id=screen)
        self.assertEqual((response.status_code, response.headers["Location"]), (303, "/"))
        url = self.controller.row(self.workspace, screen)["url"]
        self.assertTrue(url.startswith(f'https://{row["host_label"]}.relay.example.test/_relay/enter#'))
        capability = url.split("#", 1)[1]
        self.assertIsNotNone(self.service.verify_capability(row["host_label"], capability))
        self.assertIsNone(self.service.verify_capability(row["host_label"], old))
        self.assertNotIn(capability, response.get_data(as_text=True) + str(response.headers))
        self.assertIn("Retirer l’accès", self.view().html)

    def test_assignment_and_navigation_share_hub_lock_without_outer_controller_lock(self):
        _, _, screen, row, _ = self.approved()
        original = self.controller.command

        def navigate(*args):
            self.assertTrue(self.hub.lock._is_owned())
            self.assertFalse(self.controller.lock._is_owned())
            return original(*args)

        with patch.object(self.controller, "command", side_effect=navigate):
            self.assertEqual(self.post(row, "assign", screen_id=screen).status_code, 303)

    def test_offline_remote_navigation_is_persisted_for_reconnection(self):
        _, consumer, screen, row, _ = self.approved()
        self.hub.disconnect(consumer)
        revision = self.controller.row(self.workspace, screen)["revision"]
        self.assertEqual(self.post(row, "assign", screen_id=screen).status_code, 303)
        self.assertGreater(self.controller.row(self.workspace, screen)["revision"], revision)
        _, text, queued = self.feedback
        self.assertIn("est envoyée à « ", text)
        self.assertNotIn("_relay/enter", text)
        self.assertTrue(queued)

    def test_v1_remote_consumer_can_navigate_without_a_v2_capability_list(self):
        _, _, row = self.announced()
        self.service.enable(self.workspace, row["id"], row["announced_digest"])
        link = FakeLink()
        self.hub.accept(link, "198.51.100.22", Hello(str(uuid.uuid4()), "legacy", ("VGA-1",), {},
                        self.hub.create_enrolment_token(self.workspace)))
        screen = link.outputs["VGA-1"]
        self.assertEqual(self.post(row, "assign", screen_id=screen).status_code, 303)
        self.assertIn("/_relay/enter#", self.controller.row(self.workspace, screen)["url"])

    def test_invalid_consumers_are_rejected_before_rotating_a_valid_assignment(self):
        _, _, screen, row, capability = self.approved()
        with self.controller._write() as db:
            db.execute("INSERT INTO workspaces VALUES ('dashboard-other',1,0)")
        excluded = [self.fake_screen("lan"), self.fake_screen("web"),
                    self.fake_screen("remote", capabilities=["content.reload"]),
                    self.fake_screen("remote", workspace="dashboard-other"), str(uuid.uuid4())]
        for ident in excluded:
            with self.subTest(ident=ident):
                self.assertIn(self.post(row, "assign", screen_id=ident).status_code, (400, 404))
                self.assertIsNotNone(self.service.verify_capability(row["host_label"], capability))
        self.assertEqual(self.service.assignments(self.workspace),
                         [{"resource_key": row["id"], "screen_id": screen}])

    def test_failed_command_revokes_new_access_and_does_not_echo_exception_url(self):
        _, _, screen, row, old = self.approved()
        with patch.object(self.controller, "command", side_effect=RuntimeError("secret-bootstrap-url")):
            response = self.post(row, "assign", screen_id=screen)
        self.assertEqual((response.status_code, response.text), (503, "relay_navigation_failed"))
        self.assertNotIn("secret-bootstrap-url", response.text)
        self.assertEqual(self.service.assignments(self.workspace), [])
        self.assertIsNone(self.service.verify_capability(row["host_label"], old))

    def test_unassign_revokes_access_and_disable_keeps_resource_visible(self):
        _, _, screen, row, capability = self.approved()
        self.assertEqual(self.post(row, "unassign", screen_id=screen).status_code, 303)
        self.assertIsNone(self.service.verify_capability(row["host_label"], capability))
        self.assertEqual(self.service.assignments(self.workspace), [])
        self.assertEqual(self.post(row, "disable").status_code, 303)
        self.assertEqual(self.row()["enabled"], 0)
        self.assertIn("grafana", self.view().html)
