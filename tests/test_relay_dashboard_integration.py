"""T8 admin wiring and capability redaction, reserved for ci-runner."""

from unittest.mock import patch
from urllib.parse import urlsplit

from display_control.relay_front import create_relay_app
from display_control.server import create_server_app
from support import csrf_of, login
from test_relay_service import RelayServiceCase


class RelayDashboardIntegrationTests(RelayServiceCase):
    def setUp(self):
        apps = []

        def capture(*args, **kwargs):
            app = create_server_app(*args, **kwargs)
            apps.append(app)
            return app

        with patch("test_relay_service.create_server_app", side_effect=capture):
            super().setUp()
        self.app = apps[0]
        self.client = self.app.test_client()
        self.assertEqual(login(self.client, "synthetic-admin-password").status_code, 302)
        self.provider, self.consumer, self.screen, self.resource, self.capability = self.approved()

    def page(self):
        return self.client.get("/").get_data(as_text=True)

    def configure(self, domain="relay.example.test"):
        return create_relay_app(self.controller, domain,
                                public_url="https://control.example.test")

    def post(self, action, **values):
        return self.client.post(f'/relay/{self.resource["id"]}/{action}',
                                data={"csrf": csrf_of(self.page()), **values})

    def test_admin_created_before_the_facade_observes_its_validated_domain(self):
        self.assertFalse(self.hub.relay_enabled)
        self.assertEqual(self.hub.relay_domain, "")
        self.assertNotIn("Ressources partagées", self.page())
        self.configure("RELAY.EXAMPLE.TEST")
        self.assertEqual(self.hub.relay_domain, "relay.example.test")
        self.assertIn("Ressources partagées", self.page())

    def test_invalid_facade_never_exposes_actions_or_a_domain(self):
        with self.assertRaises(ValueError):
            self.configure("control.example.test")
        self.assertFalse(self.hub.relay_enabled)
        self.assertEqual(self.hub.relay_domain, "")
        self.assertNotIn("Ressources partagées", self.page())
        self.assertEqual(self.post("disable").status_code, 503)

    def test_real_assignment_sends_bootstrap_but_never_renders_its_capability(self):
        self.configure()
        response = self.post("assign", screen_id=self.screen)
        self.assertEqual(response.status_code, 303)
        row = next(row for row in self.controller.rows(self.workspace) if row["id"] == self.screen)
        target = urlsplit(row["url"])
        self.assertEqual(target.scheme, "https")
        self.assertEqual(target.netloc, self.resource["host_label"] + ".relay.example.test")
        self.assertEqual(target.path, "/_relay/enter")
        self.assertIsNotNone(self.service.verify_capability(self.resource["host_label"], target.fragment))
        self.assertIsNone(self.service.verify_capability(self.resource["host_label"], self.capability))
        rendered = self.page()
        self.assertIn("Ressource relayée", rendered)
        self.assertNotIn(target.fragment, rendered)
        self.assertNotIn(row["url"], rendered)
        self.assertNotIn(target.fragment, response.get_data(as_text=True))
        self.assertNotIn(target.fragment, response.headers["Location"])
        self.assertIn('name="value" value=""', rendered)

    def test_unassignment_and_catalogue_removal_keep_the_stale_bootstrap_hidden(self):
        self.configure()
        self.assertEqual(self.post("assign", screen_id=self.screen).status_code, 303)
        target = next(row["url"] for row in self.controller.rows(self.workspace) if row["id"] == self.screen)
        self.assertEqual(self.post("unassign", screen_id=self.screen).status_code, 303)
        self.service.announce(self.provider, [])
        self.hub.relay_domain = "replacement.example.test"
        rendered = self.page()
        self.assertIn("Ressource relayée", rendered)
        self.assertNotIn(target, rendered)
        self.assertNotIn(urlsplit(target).fragment, rendered)

    def test_redaction_also_applies_when_the_relay_is_disabled(self):
        self.configure()
        self.assertEqual(self.post("assign", screen_id=self.screen).status_code, 303)
        target = next(row["url"] for row in self.controller.rows(self.workspace) if row["id"] == self.screen)
        self.hub.relay_enabled, self.hub.relay_domain = False, ""
        rendered = self.page()
        self.assertNotIn("Ressources partagées", rendered)
        self.assertIn("Ressource relayée", rendered)
        self.assertNotIn(urlsplit(target).fragment, rendered)

    def test_ordinary_url_still_appears_in_the_form_and_current_page(self):
        url = "https://ordinary.example.test/dashboard?theme=dark&lang=fr"
        self.controller.command(self.workspace, self.screen, "url", url)
        rendered = self.page()
        self.assertIn('value="https://ordinary.example.test/dashboard?theme=dark&amp;lang=fr"', rendered)
        self.assertIn('<strong>https://ordinary.example.test/dashboard?theme=dark&amp;lang=fr</strong>', rendered)

    def test_registered_actions_use_the_real_session_and_csrf_checks(self):
        self.configure()
        path = f'/relay/{self.resource["id"]}/disable'
        self.assertEqual(self.app.test_client().post(path).status_code, 303)
        self.assertEqual(self.client.post(path).status_code, 403)
        self.assertTrue(self.service.resources(self.workspace)[0]["enabled"])
        self.assertEqual(self.post("disable", workspace_id="someone-else").status_code, 303)
        self.assertFalse(self.service.resources(self.workspace)[0]["enabled"])
