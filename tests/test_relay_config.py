"""T6 configuration is validated before instance I/O and uses its own listener."""

import importlib
import inspect
import io
import os
import tempfile
import unittest
from contextlib import ExitStack, redirect_stdout
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from display_control import __main__ as launcher


DOMAIN = "relay.example.test"
ADMIN = "https://admin.example.test"
READER = "https://reader.example.test"
PRIVATE = "DO-NOT-LOG-PRIVATE-CONFIG"


class RelayConfigTests(unittest.TestCase):
    def parse(self, environment, public_url=ADMIN, reader_url=""):
        parse = getattr(launcher, "parse_relay_config", None)
        self.assertTrue(callable(parse), "T6 has no relay startup configuration parser")
        with patch.dict(os.environ, environment, clear=True):
            return parse(public_url, reader_url)

    def assert_rejected(self, environment, field, public_url=ADMIN, reader_url=""):
        parse = getattr(launcher, "parse_relay_config", None)
        self.assertTrue(callable(parse), "T6 has no relay startup configuration parser")
        with patch.dict(os.environ, environment, clear=True), self.assertRaises(SystemExit) as caught:
            parse(public_url, reader_url)
        self.assertIn(field, str(caught.exception))
        self.assertNotIn(PRIVATE, str(caught.exception))

    def test_empty_domain_disables_relay_without_requiring_a_public_origin(self):
        for index, environment in enumerate(({}, {"DISPLAY_RELAY_DOMAIN": ""},
                                              {"DISPLAY_RELAY_DOMAIN": "",
                                               "DISPLAY_RELAY_PORT": ""})):
            with self.subTest(index=index):
                self.assertEqual(self.parse(environment, public_url=""), ("", 8784))

    def test_isolated_domain_is_lowercase_and_port_is_an_ascii_integer(self):
        for text, port in (("", 8784), (" ", 8784), ("1", 1), ("65535", 65535),
                           ("08784", 8784), (" 9444 ", 9444)):
            with self.subTest(port=port):
                self.assertEqual(self.parse({"DISPLAY_RELAY_DOMAIN": "ReLaY.Example.TEST",
                                             "DISPLAY_RELAY_PORT": text}, reader_url=READER),
                                 (DOMAIN, port))

    def test_invalid_ports_are_rejected_even_when_the_domain_is_disabled(self):
        for index, text in enumerate(("0", "65536", "-1", "+8784", "8784.0", "0x2250",
                                      "٨٧٨٤", "8 784", PRIVATE, "9" * 5000)):
            for domain in ("", DOMAIN):
                with self.subTest(index=index, enabled=bool(domain)):
                    self.assert_rejected({"DISPLAY_RELAY_DOMAIN": domain,
                                          "DISPLAY_RELAY_PORT": text}, "DISPLAY_RELAY_PORT")

    def test_domain_is_a_dns_name_without_scheme_port_path_or_address(self):
        bad = ("relay", "https://relay.example.test", "relay.example.test/private",
               "relay.example.test:443", ".relay.example.test", "relay..example.test",
               "-relay.example.test", "relay_.example.test", "reläy.example.test",
               "127.0.0.1", "[::1]", "a" * 64 + ".example.test", PRIVATE + "/path")
        for index, domain in enumerate(bad):
            with self.subTest(index=index):
                self.assert_rejected({"DISPLAY_RELAY_DOMAIN": domain}, "DISPLAY_RELAY_DOMAIN")

    def test_admin_and_reader_cannot_be_equal_to_or_below_the_relay_domain(self):
        cases = (("https://" + DOMAIN, ""), ("https://control." + DOMAIN + ":9443", ""),
                 (ADMIN, "https://" + DOMAIN), (ADMIN, "https://reader." + DOMAIN))
        for public_url, reader_url in cases:
            with self.subTest(public_url=public_url, reader_url=reader_url):
                self.assert_rejected({"DISPLAY_RELAY_DOMAIN": DOMAIN}, "DISPLAY_RELAY_DOMAIN",
                                     public_url=public_url, reader_url=reader_url)

    def test_origin_isolation_uses_label_boundaries(self):
        for public_url in ("https://notrelay.example.test", "https://relay.example.test.other.test"):
            with self.subTest(public_url=public_url):
                self.assertEqual(self.parse({"DISPLAY_RELAY_DOMAIN": DOMAIN},
                                             public_url=public_url), (DOMAIN, 8784))


    def test_escaped_origin_hosts_cannot_bypass_the_relay_domain_boundary(self):
        cases = (("https://aaaaaaaaaaaaaaaa%2erelay.example.test", ""),
                 ("https://aaaaaaaaaaaaaaaa%2Erelay.example.test", ""),
                 ("https://aaaaaaaaaaaaaaaa.relay.example.test\\outside.example.test", ""),
                 (ADMIN, "https://aaaaaaaaaaaaaaaa%2erelay.example.test"),
                 (ADMIN, "https://aaaaaaaaaaaaaaaa.relay.example.test\\outside.example.test"))
        for public_url, reader_url in cases:
            with self.subTest(public_url=public_url, reader_url=reader_url):
                self.assert_rejected({"DISPLAY_RELAY_DOMAIN": DOMAIN}, "DISPLAY_RELAY_DOMAIN",
                                     public_url=public_url, reader_url=reader_url)


class RelayStartupTests(unittest.TestCase):
    def test_invalid_relay_settings_fail_before_directory_keys_database_or_socket(self):
        cases = (({"DISPLAY_RELAY_DOMAIN": "https://" + PRIVATE}, "DISPLAY_RELAY_DOMAIN"),
                 ({"DISPLAY_RELAY_DOMAIN": DOMAIN,
                   "DISPLAY_PUBLIC_URL": "https://aaaaaaaaaaaaaaaa%2erelay.example.test"},
                  "DISPLAY_RELAY_DOMAIN"),
                 ({"DISPLAY_RELAY_DOMAIN": DOMAIN, "DISPLAY_RELAY_PORT": PRIVATE},
                  "DISPLAY_RELAY_PORT"),
                 ({"DISPLAY_RELAY_DOMAIN": "", "DISPLAY_RELAY_PORT": PRIVATE},
                  "DISPLAY_RELAY_PORT"),
                 ({"DISPLAY_RELAY_DOMAIN": DOMAIN,
                   "DISPLAY_PUBLIC_URL": "https://control." + DOMAIN}, "DISPLAY_RELAY_DOMAIN"),
                 ({"DISPLAY_RELAY_DOMAIN": DOMAIN, "DISPLAY_PUBLIC_URL": ADMIN,
                   "DISPLAY_READER_URL": "https://reader." + DOMAIN}, "DISPLAY_RELAY_DOMAIN"),
                 ({"DISPLAY_RELAY_DOMAIN": DOMAIN,
                   "DISPLAY_PUBLIC_HOST": "control." + DOMAIN}, "DISPLAY_RELAY_DOMAIN"),
                 ({"DISPLAY_RELAY_DOMAIN": DOMAIN,
                   "DISPLAY_SERVER_PORT": PRIVATE}, "DISPLAY_SERVER_PORT"))
        for index, (extra, field) in enumerate(cases):
            for role in ("server", "both"):
                environment = {"DISPLAY_ROLE": role, "DISPLAY_OUTPUTS": "DP-1"}
                if role == "both":
                    environment["DISPLAY_DASHBOARD_OUTPUT"] = "DP-1"
                environment.update(extra)
                error = None
                with self.subTest(index=index, role=role), \
                        patch.dict(os.environ, environment, clear=True), \
                        patch.object(launcher, "data_dir",
                                     side_effect=AssertionError("directory creation attempted")) as directory, \
                        patch.object(launcher, "ensure_certificate") as certificate, \
                        patch.object(launcher, "Controller") as controller, \
                        patch.object(launcher, "serve") as listener:
                    try:
                        launcher.main([])
                    except BaseException as caught:
                        error = caught
                    self.assertIsInstance(error, SystemExit)
                    self.assertIn(field, str(error))
                    self.assertNotIn(PRIVATE, str(error))
                    directory.assert_not_called()
                    certificate.assert_not_called()
                    controller.assert_not_called()
                    listener.assert_not_called()

    def test_agent_ignores_controller_relay_domain_and_port(self):
        class StartupCaptured(Exception):
            pass

        with patch.dict(os.environ, {"DISPLAY_ROLE": "client", "DISPLAY_RELAY_DOMAIN": PRIVATE,
                                     "DISPLAY_RELAY_PORT": PRIVATE}, clear=True), \
                patch.object(launcher, "data_dir", side_effect=StartupCaptured):
            with self.assertRaises(StartupCaptured):
                launcher.main([])

    def run_controller(self, extra):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        directory = Path(temporary.name)
        environment = {"DISPLAY_ROLE": "server", "DISPLAY_DATA_DIR": str(directory),
                       "DISPLAY_ADMIN_PASSWORD": "synthetic-admin-password",
                       "DISPLAY_PUBLIC_HOST": "127.0.0.1"}
        environment.update(extra)
        controllers, listeners = [], []
        real_controller = launcher.Controller

        def capture_controller(*arguments, **keywords):
            controller = real_controller(*arguments, **keywords)
            controllers.append(controller)
            # create_server_app installs the hub after Controller construction.
            # Cleanup must observe that completed startup rather than dereference
            # controller.remote while it is still None inside this callback.
            self.addCleanup(lambda: controller.remote.relay.shutdown()
                            if controller.remote is not None else None)
            return controller

        def capture_listener(app, host, port, *arguments, **keywords):
            server = SimpleNamespace(shutdown=Mock(), server_close=Mock())
            listeners.append((app, host, port, arguments, keywords, server))
            return server

        try:
            front = importlib.import_module("display_control.relay_front")
        except ModuleNotFoundError:
            front = None
        app = object()
        error = None
        with ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, environment, clear=True))
            stack.enter_context(patch.object(launcher, "Controller", side_effect=capture_controller))
            stack.enter_context(patch.object(launcher, "ensure_certificate", return_value=(
                directory / "server.pem", directory / "server.key", "a" * 64)))
            stack.enter_context(patch.object(launcher, "serve", side_effect=capture_listener))
            stack.enter_context(patch.object(launcher.time, "sleep", side_effect=KeyboardInterrupt))
            stack.enter_context(redirect_stdout(io.StringIO()))
            create = (stack.enter_context(patch.object(front, "create_relay_app", return_value=app))
                      if front is not None else None)
            try:
                launcher.main([])
            except BaseException as caught:
                error = caught
        self.assertIsNone(error, "Controller startup raised " + type(error).__name__)
        self.assertEqual(len(controllers), 1)
        return controllers[0], listeners, create, app

    def test_disabled_relay_normalizes_empty_port_without_app_or_extra_listener(self):
        controller, listeners, create, _ = self.run_controller({"DISPLAY_RELAY_DOMAIN": "",
                                                               "DISPLAY_RELAY_PORT": ""})
        self.assertEqual([(host, port) for _, host, port, _, _, _ in listeners],
                         [("0.0.0.0", 8780), ("127.0.0.1", 8782)])
        self.assertTrue(all(not options for _, _, _, _, options, _ in listeners))
        if create is not None:
            create.assert_not_called()
        self.assertIsNotNone(controller.remote.relay_service)

    def test_enabled_relay_uses_separate_factory_and_shutdown_closes_it(self):
        controller, listeners, create, app = self.run_controller({
            "DISPLAY_RELAY_DOMAIN": DOMAIN, "DISPLAY_RELAY_PORT": "9444",
            "DISPLAY_PUBLIC_URL": ADMIN, "DISPLAY_READER_URL": READER,
            "DISPLAY_TRUSTED_PROXIES": "192.0.2.0/24", "DISPLAY_CLIENT_IP_HEADER": "X-Relay-IP"})
        self.assertIsNotNone(create, "T6 has no separate relay application")
        self.assertEqual(len(listeners), 3)
        create.assert_called_once()
        self.assertEqual(create.call_args.args, (controller, DOMAIN))
        options = create.call_args.kwargs
        self.assertEqual(options["public_url"], ADMIN)
        self.assertEqual(options["reader_url"], READER)
        self.assertEqual([str(item) for item in options["trusted_proxies"]], ["192.0.2.0/24"])
        self.assertEqual(options["client_ip_header"], "X-Relay-IP")
        self.assertNotIn("synthetic-admin-password", repr(options))
        relay_app, host, port, arguments, keywords, server = listeners[-1]
        self.assertIs(relay_app, app)
        self.assertEqual((host, port), ("0.0.0.0", 9444))
        self.assertEqual([Path(value).name for value in arguments], ["server.pem", "server.key"])
        http = importlib.import_module("display_control.relay_http")
        self.assertIs(keywords.get("server_factory"), http.make_relay_server)
        self.assertEqual([item[4] for item in listeners[:2]], [{}, {}])
        server.shutdown.assert_called_once_with()
        server.server_close.assert_called_once_with()

    def test_relay_uses_the_validated_lan_admin_origin_when_public_url_is_empty(self):
        _, _, create, _ = self.run_controller({"DISPLAY_RELAY_DOMAIN": DOMAIN,
                                               "DISPLAY_PUBLIC_HOST": "control.example.test",
                                               "DISPLAY_SERVER_PORT": "9443"})
        self.assertIsNotNone(create, "T6 has no separate relay application")
        self.assertEqual(create.call_args.kwargs["public_url"], "https://control.example.test:9443")


class RelayServerFactoryTests(unittest.TestCase):
    def test_dedicated_factory_receives_raw_certificate_paths_without_default_server_or_tls(self):
        self.assertIn("server_factory", inspect.signature(launcher.serve).parameters,
                      "serve cannot select the bounded relay transport")
        app, server = object(), SimpleNamespace(serve_forever=Mock())
        received = []

        def factory(application, host, port, cert=None, key=None):
            received.append((application, host, port, cert, key))
            return server

        with patch.object(launcher, "make_server") as ordinary, \
                patch.object(launcher.ssl, "SSLContext") as ssl_context, \
                patch.object(launcher.threading, "Thread") as thread:
            result = launcher.serve(app, "127.0.0.1", 9444, Path("cert.pem"), Path("key.pem"),
                                    server_factory=factory)
        self.assertIs(result, server)
        self.assertEqual(received, [(app, "127.0.0.1", 9444, Path("cert.pem"), Path("key.pem"))])
        ordinary.assert_not_called()
        ssl_context.assert_not_called()
        self.assertEqual(thread.call_args.kwargs["target"], server.serve_forever)
        thread.return_value.start.assert_called_once_with()


if __name__ == "__main__":
    unittest.main()
