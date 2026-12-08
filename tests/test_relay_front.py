"""T6 public facade contracts; only executed by the ci-runner workflow."""

import importlib
import ipaddress
import re
import unittest
from collections import deque
from types import SimpleNamespace
from unittest.mock import patch

from werkzeug.test import EnvironBuilder

from display_control.relay_broker import BodyChunk, RelayFailure, ResponseHead
from display_control.relay_cookie import RelayCookies
from display_control.server import create_server_app
from support import Clock, csrf_of
from test_relay_service import RelayServiceCase

try:
    front = importlib.import_module("display_control.relay_front")
except ModuleNotFoundError as error:
    if error.name != "display_control.relay_front":
        raise
    front = None

TRANSPORT_ENV = "display_control.relay.transport"
RAW_TARGET_ENV = "display_control.relay.raw_target"


class Delivery:
    def __init__(self, *, method="GET", status=200, headers=(), body=True, chunks=None):
        self.head = ResponseHead(status, tuple(headers), body)
        self.chunks = deque(chunks if chunks is not None else [BodyChunk(0, b"hello", True)])
        self.receipts = []
        self.events = []
        self.closed = False
        self.rejected = False
        self.method = method

    def wait_head(self):
        self.events.append("head")
        return self.head

    def next_chunk(self):
        if not any(item is self.head for item in self.receipts):
            raise AssertionError("Body consumed before the HTTP head was flushed")
        self.events.append("next")
        return self.chunks.popleft() if self.chunks else None

    def acknowledge(self, receipt):
        self.events.append("ack-head" if receipt is self.head else "ack-data")
        self.receipts.append(receipt)
        return True

    def close(self):
        self.events.append("close")
        self.closed = True

    def reject_provider(self):
        self.rejected = True
        self.events.append("reject")

    def observe(self):
        return SimpleNamespace(deadline=None, failed=self.rejected, done=self.closed)


class Transport:
    def __init__(self, events):
        self.events = events
        self.stream = None
        self.aborted = False

    def bind(self, stream):
        self.stream = stream
        self.events.append("bind")

    def writing(self):
        self.events.append("writing")

    def unbind(self):
        self.stream = None
        self.events.append("unbind")

    def abort(self):
        self.aborted = True
        self.events.append("abort")


class RelayFrontCase(RelayServiceCase):
    def setUp(self):
        admin_apps = []

        def capture_admin(*args, **kwargs):
            app = create_server_app(*args, **kwargs)
            admin_apps.append(app)
            return app

        with patch("test_relay_service.create_server_app", side_effect=capture_admin):
            super().setUp()
        self.admin_app = admin_apps[0]
        self.assertTrue(callable(getattr(front, "create_relay_app", None)),
                        "T6 has no isolated relay HTTP application")
        self.provider, self.consumer, self.screen, self.resource, self.capability = self.approved()
        self.label = self.resource["host_label"]
        self.origin = f"https://{self.label}.relay.example.test"
        # Cookie age progresses independently of the still-online provider fixture.
        self.cookie_clock = Clock(self.clock.now)
        self.app = front.create_relay_app(self.controller, "relay.example.test",
                                          public_url="https://control.example.test",
                                          reader_url="https://reader.example.test", clock=self.cookie_clock)
        self.client = self.app.test_client(use_cookies=False)
        self.access = self.service.verify_capability(self.label, self.capability)
        self.cookies = RelayCookies(self.controller.relay_secret, clock=self.cookie_clock)
        self.cookie = self.cookies.issue(self.access, self.label)

    def get(self, path="/", *, cookie=None, headers=None, method="GET", **kwargs):
        fields = dict(headers or {})
        if cookie is not None:
            fields["Cookie"] = "__Host-relay=" + cookie
        return self.client.open(path, method=method, base_url=self.origin, headers=fields, **kwargs)

    def session(self, *, capability=None, origin=None, data=None, **kwargs):
        return self.client.post("/_relay/session", base_url=self.origin,
                                headers={"Origin": self.origin if origin is None else origin},
                                data={"capability": self.capability if capability is None else capability}
                                if data is None else data, **kwargs)

    def wsgi(self, delivery, *, path="/d/kiosk", method="GET", headers=None,
             cookie=True, transport=True, remote="198.51.100.24"):
        fields = dict(headers or {})
        if cookie:
            fields.setdefault("Cookie", "__Host-relay=" + self.cookie)
        builder = EnvironBuilder(path=path, base_url=self.origin, method=method, headers=fields)
        environ = builder.get_environ()
        builder.close()
        environ[RAW_TARGET_ENV] = path
        environ["REMOTE_ADDR"] = remote
        writer = Transport(delivery.events)
        if transport:
            environ[TRANSPORT_ENV] = writer
        result = {"headers": [], "writes": []}

        def start_response(status, received, exc_info=None):
            result["status"] = int(status.split()[0])
            result["headers"] = received

            def write(value):
                delivery.events.append("write-head" if not value else "write-data")
                result["writes"].append(value)

            return write

        patcher = patch.object(self.hub.relay, "open", return_value=delivery)
        opened = patcher.start()
        self.addCleanup(patcher.stop)
        iterator = self.app(environ, start_response)
        return iterator, writer, result, opened

    def consume(self, delivery, **kwargs):
        iterator, writer, result, opened = self.wsgi(delivery, **kwargs)
        try:
            result["body"] = b"".join(iterator)
        finally:
            iterator.close()
        return writer, result, opened

    def assert_security(self, response):
        self.assertEqual(response.headers["Cache-Control"], "private, no-store")
        self.assertEqual(response.headers["Referrer-Policy"], "no-referrer")
        self.assertEqual(response.headers["X-Content-Type-Options"], "nosniff")
        self.assertEqual(response.headers["Strict-Transport-Security"], "max-age=31536000")


class BootstrapTests(RelayFrontCase):
    def test_bootstrap_clears_fragment_before_posting_without_an_url_secret(self):
        response = self.get("/_relay/enter")
        self.assertEqual(response.status_code, 200)
        self.assert_security(response)
        page = response.get_data(as_text=True)
        self.assertIn("location.hash", page)
        self.assertIn("history.replaceState", page)
        self.assertLess(page.index("history.replaceState"), page.index(".submit()"))
        self.assertIn("/_relay/session", page)
        self.assertNotIn(self.capability, page)
        nonce = re.search(r'<script nonce="([^"]+)"', page).group(1)
        self.assertIn("'nonce-" + nonce + "'", response.headers["Content-Security-Policy"])
        self.assertIn("form-action 'self'", response.headers["Content-Security-Policy"])

    def test_bootstrap_is_generic_even_for_a_nonexistent_syntactically_valid_label(self):
        response = self.client.get("/_relay/enter", base_url="https://aaaaaaaaaaaaaaaa.relay.example.test")
        self.assertEqual(response.status_code, 200)
        self.assertNotIn(self.resource["id"], response.get_data(as_text=True))

    def test_post_sets_a_host_only_cookie_then_redirects_once_to_the_start(self):
        response = self.session()
        self.assertEqual(response.status_code, 303)
        self.assertEqual(response.headers["Location"], "/d/kiosk")
        cookie = response.headers["Set-Cookie"]
        for marker in ("__Host-relay=", "Secure", "HttpOnly", "Path=/", "SameSite=Lax"):
            self.assertIn(marker, cookie)
        self.assertNotIn("Domain=", cookie)
        self.assertNotIn(self.capability, cookie)
        value = cookie.split(";", 1)[0].split("=", 1)[1]
        self.assertEqual(self.cookies.read(value, self.label).access, self.access)
        self.assert_security(response)

    def test_bad_capability_foreign_origin_and_wrong_host_have_the_same_forbidden_body(self):
        replies = [self.session(capability="invalid"), self.session(origin="https://other.example.test"),
                   self.client.post("/_relay/session", base_url="https://aaaaaaaaaaaaaaaa.relay.example.test",
                                    headers={"Origin": "https://aaaaaaaaaaaaaaaa.relay.example.test"},
                                    data={"capability": self.capability}), self.get(cookie="invalid")]
        self.assertEqual({r.status_code for r in replies}, {403})
        self.assertEqual(len({r.data for r in replies}), 1)

    def test_invalid_browser_context_is_not_hidden_by_connection_nominations(self):
        response = self.get(cookie=self.cookie, headers={"Origin": "null", "Connection": "Origin"})
        self.assertEqual(response.status_code, 403)

    def test_oversized_bootstrap_body_and_duplicate_fields_never_issue_a_cookie(self):
        for data in ({"capability": "x" * 2049}, b"capability=a&capability=b"):
            response = self.session(data=data, content_type="application/x-www-form-urlencoded")
            self.assertIn(response.status_code, (400, 413))
            self.assertNotIn("Set-Cookie", response.headers)
            self.assert_security(response)


class AuthorizationTests(RelayFrontCase):
    def test_missing_forged_revoked_and_disabled_access_are_uniform(self):
        missing, forged = self.get(), self.get(cookie="invalid")
        self.service.unassign(self.workspace, self.resource["id"], self.screen)
        revoked = self.get(cookie=self.cookie)
        self.service.assign(self.workspace, self.resource["id"], self.screen)
        self.service.disable(self.workspace, self.resource["id"])
        disabled = self.get(cookie=self.cookie)
        replies = [missing, forged, revoked, disabled]
        self.assertEqual({r.status_code for r in replies}, {403})
        self.assertEqual(len({r.data for r in replies}), 1)
        for r in replies:
            self.assert_security(r)

    def test_relay_never_accepts_an_admin_cookie_or_a_host_alias(self):
        for host in ("control.example.test", "x." + self.label + ".relay.example.test",
                     self.label + ".relay.example.test:8784", self.label + ".relay.example.test."):
            r = self.client.get("/", base_url="https://" + host,
                                headers={"Cookie": "__Host-session=" + self.cookie,
                                         "X-Forwarded-Host": self.label + ".relay.example.test"})
            self.assertEqual(r.status_code, 403)

    def test_two_relay_cookies_are_rejected_instead_of_choosing_one(self):
        r = self.get(headers={"Cookie": "__Host-relay=" + self.cookie + "; __Host-relay=" + self.cookie})
        self.assertEqual(r.status_code, 403)

    def test_wrong_host_cannot_use_an_authentic_cookie(self):
        r = self.client.get("/", base_url="https://aaaaaaaaaaaaaaaa.relay.example.test",
                            headers={"Cookie": "__Host-relay=" + self.cookie})
        self.assertEqual(r.status_code, 403)

    def test_distinct_limiter_groups_ipv6_by_64_and_does_not_penalize_authentic_revocations(self):
        for index in range(10):
            r = self.get(cookie="invalid", environ_overrides={"REMOTE_ADDR": f"2001:db8:1:2::{index+1}"})
            self.assertEqual(r.status_code, 403)
        blocked = self.get(cookie="invalid", environ_overrides={"REMOTE_ADDR": "2001:db8:1:2::fff"})
        self.assertEqual(blocked.status_code, 429)
        self.assertIn("Retry-After", blocked.headers)
        self.assertEqual(self.get(cookie="invalid", environ_overrides={"REMOTE_ADDR": "2001:db8:1:3::1"}).status_code, 403)
        self.service.unassign(self.workspace, self.resource["id"], self.screen)
        self.assertEqual(self.get(cookie=self.cookie, environ_overrides={"REMOTE_ADDR": "2001:db8:1:2::fff"}).status_code, 403)
        for _ in range(15):
            self.assertEqual(self.get(cookie=self.cookie, environ_overrides={"REMOTE_ADDR": "198.51.100.40"}).status_code, 403)
        self.assertEqual(self.get(cookie="invalid", environ_overrides={"REMOTE_ADDR": "198.51.100.40"}).status_code, 403)

    def test_expired_authentic_cookie_is_exempt_from_bad_cookie_attempts(self):
        self.cookie_clock.now += 12 * 3600
        for _ in range(12):
            self.assertEqual(self.get(cookie=self.cookie).status_code, 403)
        self.assertEqual(self.get(cookie="invalid").status_code, 403)

    def test_public_errors_never_include_private_paths_or_exceptions(self):
        with self.assertLogs("display_control.relay", level="ERROR") as logs:
            with patch.object(self.service, "resolve", side_effect=RuntimeError("SECRET_RAW_PATH")):
                r = self.get("/SECRET_PATH?api_key=SECRET_QUERY", cookie=self.cookie)
        self.assertEqual(r.status_code, 500)
        self.assertNotIn("SECRET", r.get_data(as_text=True))
        self.assertNotIn("SECRET", "\n".join(logs.output))
        self.assertNotIn("Traceback", "\n".join(logs.output))

    def test_relay_failures_do_not_lock_the_administrator_on_the_same_ip(self):
        admin = self.admin_app.test_client()
        for _ in range(10):
            self.assertEqual(self.get(cookie="invalid").status_code, 403)
        self.assertEqual(self.get(cookie="invalid").status_code, 429)
        page = admin.get("/login", base_url="https://control.example.test")
        result = admin.post("/login", base_url="https://control.example.test",
                            data={"csrf": csrf_of(page.get_data(as_text=True)),
                                  "password": "synthetic-admin-password"})
        self.assertEqual(result.status_code, 302)

    def test_untrusted_proxy_headers_cannot_rotate_the_attempt_bucket(self):
        for index in range(10):
            result = self.get(cookie="invalid", headers={"CF-Connecting-IP": f"198.51.100.{index+1}"})
            self.assertEqual(result.status_code, 403)
        result = self.get(cookie="invalid", headers={"CF-Connecting-IP": "198.51.100.99"})
        self.assertEqual(result.status_code, 429)

    def test_invalid_trusted_proxy_header_is_never_logged(self):
        app = front.create_relay_app(self.controller, "relay.example.test",
                                    public_url="https://control.example.test", clock=self.cookie_clock,
                                    trusted_proxies=[ipaddress.ip_network("192.0.2.0/24")])
        with self.assertNoLogs(level="WARNING"):
            result = app.test_client(use_cookies=False).get(
                "/PRIVATE_PATH?api_key=PRIVATE_QUERY", base_url=self.origin,
                headers={"CF-Connecting-IP": "PRIVATE_INVALID_PROXY_VALUE"},
                environ_overrides={"REMOTE_ADDR": "192.0.2.2"})
        self.assertEqual(result.status_code, 403)


class StreamingTests(RelayFrontCase):
    def test_header_flush_precedes_head_ack_and_chunk_ack_waits_for_writer_resume(self):
        delivery = Delivery(headers=(("Content-Type", "text/plain"), ("Content-Length", "5")))
        iterator, transport, result, opened = self.wsgi(delivery)
        self.assertEqual(next(iterator), b"hello")
        self.assertEqual(delivery.receipts, [delivery.head])
        self.assertLess(delivery.events.index("write-head"), delivery.events.index("ack-head"))
        with self.assertRaises(StopIteration):
            next(iterator)
        self.assertEqual(len(delivery.receipts), 2)
        self.assertEqual(result["status"], 200)
        self.assertNotIn("Content-Length", dict(result["headers"]))
        self.assertFalse(transport.aborted)
        opened.assert_called_once()

    def test_closing_the_iterator_before_the_write_never_acknowledges_undelivered_data(self):
        delivery = Delivery()
        iterator, _, _, _ = self.wsgi(delivery)
        self.assertEqual(next(iterator), b"hello")
        iterator.close()
        self.assertEqual(delivery.receipts, [delivery.head])
        self.assertTrue(delivery.closed)

    def test_head_and_bodyless_statuses_ack_the_real_head_without_needing_a_body_iterator(self):
        for method, status in (("HEAD", 200), ("GET", 204), ("GET", 304)):
            with self.subTest(method=method, status=status):
                delivery = Delivery(method=method, status=status, body=False, chunks=[])
                _, result, _ = self.consume(delivery, method=method)
                self.assertEqual(result["status"], status)
                self.assertEqual(result["body"], b"")
                self.assertEqual(delivery.receipts, [delivery.head])
                self.assertLess(delivery.events.index("write-head"), delivery.events.index("ack-head"))

    def test_hostile_headers_reject_provider_before_any_success_head_or_credit(self):
        for fields in ((("Location", "//foreign.invalid/"),), (("Content-Length", "16777217"),),
                       (("X-Private", "bad\r\nvalue"),)):
            with self.subTest(fields=fields):
                delivery = Delivery(headers=fields)
                _, result, _ = self.consume(delivery)
                self.assertEqual(result["status"], 502)
                self.assertTrue(delivery.rejected)
                self.assertEqual(delivery.receipts, [])

    def test_mismatched_body_length_is_rejected_before_acknowledging_last_chunk(self):
        for declared in ("4", "6"):
            delivery = Delivery(headers=(("Content-Length", declared),))
            iterator, transport, _, _ = self.wsgi(delivery)
            with self.assertRaises(ConnectionError):
                list(iterator)
            self.assertTrue(delivery.rejected)
            self.assertTrue(transport.aborted)
            self.assertEqual(delivery.receipts, [delivery.head])

    def test_transport_absent_fails_closed_without_opening_a_broker_flow(self):
        delivery = Delivery()
        _, result, opened = self.consume(delivery, transport=False)
        self.assertEqual(result["status"], 503)
        opened.assert_not_called()

    def test_invalid_context_method_target_and_reserved_path_never_reach_provider(self):
        cases = [("GET", "/d/kiosk", {"Origin": "null"}, 403),
                 ("GET", "/d/kiosk", {"Sec-Fetch-Site": "same-site", "Sec-Fetch-Dest": "empty"}, 403),
                 ("POST", "/d/kiosk", {}, 405), ("GET", "//private/path", {}, 400),
                 ("GET", "/_relay/private", {}, 404), ("GET", "/%5frelay/private", {}, 404),
                 ("GET", "/_r%65lay/private", {}, 404), ("GET", "/%2fprivate", {}, 400)]
        for method, path, headers, status in cases:
            with self.subTest(method=method, path=path):
                _, result, opened = self.consume(Delivery(), method=method, path=path, headers=headers)
                self.assertEqual(result["status"], status)
                opened.assert_not_called()

    def test_forwarded_request_and_target_response_are_rebuilt_from_the_whitelists(self):
        delivery = Delivery(headers=(("Content-Type", "text/plain"), ("Cache-Control", "public"),
                                     ("Set-Cookie", "theme=dark; Domain=target.invalid; Secure"),
                                     ("Set-Cookie", "__Host-relay=target-forgery")))
        _, result, opened = self.consume(delivery, headers={"Origin": self.origin,
                                             "Cookie": "theme=light; __Host-relay=" + self.cookie,
                                             "X-Forwarded-For": "SECRET", "Referer": "SECRET"})
        request = opened.call_args.args[1]
        fields = dict(request.headers)
        self.assertEqual(fields.get("Origin"), "http://192.168.1.20:3000")
        self.assertNotIn("__Host-relay", fields.get("Cookie", ""))
        self.assertNotIn("X-Forwarded-For", fields)
        self.assertNotIn("Referer", fields)
        self.assertIn(("Cache-Control", "private, no-store"), result["headers"])
        self.assertEqual([v for k, v in result["headers"] if k == "Set-Cookie"], ["theme=dark; Secure"])

    def test_cookie_refresh_requires_current_access_and_keeps_absolute_birth(self):
        self.cookie_clock.now += 3600
        _, result, _ = self.consume(Delivery())
        values = [v for k, v in result["headers"] if k == "Set-Cookie" and v.startswith("__Host-relay=")]
        self.assertEqual(len(values), 1)
        refreshed = self.cookies.read(values[0].split(";", 1)[0].split("=", 1)[1], self.label)
        self.assertEqual(refreshed.born_at, 1000)
        self.assertFalse(refreshed.refresh)

    def test_failure_before_head_keeps_an_http_error_and_unbinds_transport(self):
        delivery = Delivery()
        delivery.wait_head = lambda: (_ for _ in ()).throw(RelayFailure("busy", 503, 1))
        transport, result, _ = self.consume(delivery)
        self.assertEqual(result["status"], 503)
        self.assertIn(("Retry-After", "1"), result["headers"])
        self.assertFalse(transport.aborted)
        self.assertIn("unbind", delivery.events)


if __name__ == "__main__":
    unittest.main()
