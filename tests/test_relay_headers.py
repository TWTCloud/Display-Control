"""Independent controller filtering of the untrusted relay HTTP headers (T6)."""

import unittest

from display_control import relay_headers


RELAY_ORIGIN = "https://abcdefghijklmnop.relay.example"
TARGET_ORIGIN = "http://grafana.lan:3000"


def request(pairs, method="GET"):
    return relay_headers.request_headers(pairs, method=method, relay_origin=RELAY_ORIGIN,
                                         target_origin=TARGET_ORIGIN)


class RequestHeadersTests(unittest.TestCase):
    def assert_refused(self, pairs, status=400, reason="bad_request", *, method="GET"):
        with self.assertRaises(relay_headers.HeaderPolicyError) as caught:
            request(pairs, method)
        self.assertEqual((caught.exception.status, caught.exception.reason), (status, reason))
        self.assertEqual(str(caught.exception), reason)

    def test_only_the_whitelist_reaches_the_agent_without_forwarding_identity(self):
        received = [("accept", "text/html"), ("Accept-Encoding", "gzip"),
                    ("Accept-Language", "fr"), ("Cache-Control", "no-cache"),
                    ("If-Match", '"a"'), ("If-None-Match", '"b"'),
                    ("If-Modified-Since", "Wed, 21 Oct 2026 07:28:00 GMT"),
                    ("Range", "bytes=0-1023"), ("User-Agent", "Kiosk"),
                    ("Authorization", "Basic YTpi"), ("Host", "127.0.0.1"),
                    ("Referer", "https://secret.example/"), ("Proxy-Authorization", "secret"),
                    ("Forwarded", "for=secret"), ("X-Forwarded-For", "secret"),
                    ("X-Forwarded-Host", "secret"), ("X-Real-IP", "secret"),
                    ("True-Client-IP", "secret"), ("CF-Connecting-IP", "secret"),
                    ("Via", "secret"), ("Upgrade", "websocket"),
                    ("Transfer-Encoding", "chunked"), ("TE", "trailers"),
                    ("Content-Length", "0"), ("Expect", "100-continue"),
                    ("Content-Type", "text/plain"), ("X-Unlisted", "secret")]
        self.assertEqual(request(received), [
            ("Accept", "text/html"), ("Accept-Encoding", "gzip"), ("Accept-Language", "fr"),
            ("Cache-Control", "no-cache"), ("If-Match", '"a"'), ("If-None-Match", '"b"'),
            ("If-Modified-Since", "Wed, 21 Oct 2026 07:28:00 GMT"),
            ("Range", "bytes=0-1023"), ("User-Agent", "Kiosk"), ("Authorization", "Basic YTpi")])

    def test_relay_cookie_is_removed_in_every_position_and_case(self):
        cases = [("__Host-relay=SECRET", []),
                 ("a=1; __Host-relay=SECRET; b=2", [("Cookie", "a=1; b=2")]),
                 ("__HOST-Relay = SECRET; a=1; __host-relay=SECRET", [("Cookie", "a=1")])]
        for value, expected in cases:
            with self.subTest(value=value):
                self.assertEqual(request([("Cookie", value)]), expected)

    def test_origin_is_rewritten_only_for_the_current_relay_origin(self):
        self.assertEqual(request([("Origin", RELAY_ORIGIN)]), [("Origin", TARGET_ORIGIN)])
        for origin in ("null", TARGET_ORIGIN, "https://controller.example",
                       "https://ponmlkjihgfedcba.relay.example", RELAY_ORIGIN + "/", ""):
            with self.subTest(origin=origin):
                self.assert_refused([("Origin", origin)], 403, "forbidden")

    def test_fetch_metadata_allows_same_origin_subrequests_and_document_navigations(self):
        cases = [[], [("Sec-Fetch-Site", "same-origin"), ("Sec-Fetch-Dest", "script")],
                 [("Sec-Fetch-Site", "none"), ("Sec-Fetch-Dest", "empty")],
                 [("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Dest", "document")],
                 [("Sec-Fetch-Site", "same-site"), ("Sec-Fetch-Dest", "iframe")],
                 [("Sec-Fetch-Site", "unknown"), ("Sec-Fetch-Dest", "frame")]]
        for pairs in cases:
            for method in ("GET", "HEAD"):
                with self.subTest(pairs=pairs, method=method):
                    self.assertEqual(request(pairs, method), [])

    def test_cross_site_subrequests_and_missing_destination_are_forbidden(self):
        for site in ("cross-site", "same-site", "unknown", ""):
            for dest in (None, "empty", "script", "image", "object"):
                pairs = [("Sec-Fetch-Site", site)]
                if dest is not None:
                    pairs.append(("Sec-Fetch-Dest", dest))
                with self.subTest(site=site, dest=dest):
                    self.assert_refused(pairs, 403, "forbidden")

    def test_connection_cannot_hide_an_invalid_origin_or_fetch_context(self):
        self.assert_refused([("Connection", "Origin"), ("Origin", "null")], 403, "forbidden")
        self.assert_refused([("Connection", "Sec-Fetch-Site, Sec-Fetch-Dest"),
                             ("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Dest", "image")],
                            403, "forbidden")

    def test_connection_nominations_remove_otherwise_whitelisted_fields(self):
        self.assertEqual(request([("Connection", "accept, AUTHORIZATION, Origin"),
                                  ("Accept", "text/html"), ("Authorization", "SECRET"),
                                  ("Origin", RELAY_ORIGIN), ("User-Agent", "Kiosk")]),
                         [("User-Agent", "Kiosk")])

    def test_malformed_names_values_and_pairs_are_refused_even_if_unlisted(self):
        cases = [None, {}, "Accept: x", [("Accept",)], [("Accept", "x", "y")],
                 [(1, "x")], [("Accept", None)], [("", "x")], [("Bad Name", "x")],
                 [("Bad:Name", "x")], [("Bad\x00Name", "x")], [("Bäd", "x")]]
        cases.extend([[("X-Unlisted", value)] for value in
                      ("SECRET\r\nInjected: x", "SECRET\n", "\x00", "\x1f", "\x7f", "é")])
        for pairs in cases:
            with self.subTest(pairs=pairs):
                self.assert_refused(pairs)

    def test_duplicate_request_headers_are_never_chosen_ambiguously(self):
        for name in ("Origin", "Cookie", "Accept", "Connection", "X-Unlisted"):
            with self.subTest(name=name):
                self.assert_refused([(name, "x"), (name.lower(), "x")])

    def test_request_limits_count_raw_fields_before_filtering(self):
        self.assertEqual(request([(f"X-{n}", "") for n in range(40)]), [])
        self.assert_refused([(f"X-{n}", "") for n in range(41)])
        self.assertEqual(request([("X", "x" * 8187)]), [])
        self.assert_refused([("X", "x" * 8188)])

    def test_visible_ascii_and_horizontal_tab_are_preserved(self):
        self.assertEqual(request([("Accept", "text/html;\tq=0.9")]),
                         [("Accept", "text/html;\tq=0.9")])

    def test_non_get_head_methods_never_reach_the_lan(self):
        for method in ("POST", "OPTIONS", "PUT", "get", "", None):
            with self.subTest(method=method):
                self.assert_refused([], 405, "method_not_allowed", method=method)


class ResponseHeadersTests(unittest.TestCase):
    def assert_refused(self, pairs, reason="bad_response"):
        with self.assertRaises(relay_headers.HeaderPolicyError) as caught:
            relay_headers.response_headers(pairs)
        self.assertEqual((caught.exception.status, caught.exception.reason), (502, reason))
        self.assertEqual(str(caught.exception), reason)

    def test_whitelisted_representation_and_security_headers_survive(self):
        received = [("content-type", "text/html"), ("Content-Encoding", "gzip"),
                    ("Content-Language", "fr"), ("ETag", '"abc"'),
                    ("Last-Modified", "Wed, 21 Oct 2026 07:28:00 GMT"),
                    ("Accept-Ranges", "bytes"), ("Content-Range", "bytes 0-9/20"),
                    ("Content-Disposition", 'inline; filename="graph.svg"'),
                    ("Vary", "Accept-Encoding"),
                    ("Content-Security-Policy", "default-src 'self'; frame-ancestors 'none'"),
                    ("Content-Security-Policy-Report-Only", "default-src 'none'"),
                    ("X-Frame-Options", "DENY"), ("Permissions-Policy", "camera=()"),
                    ("Cross-Origin-Opener-Policy", "same-origin"),
                    ("Cross-Origin-Embedder-Policy", "require-corp"),
                    ("Cross-Origin-Resource-Policy", "same-origin"),
                    ("WWW-Authenticate", 'Basic realm="stats"')]
        policy = relay_headers.response_headers(received)
        self.assertEqual(policy.headers[:17], [("Content-Type", "text/html"),
                         ("Content-Encoding", "gzip"), ("Content-Language", "fr"),
                         ("ETag", '"abc"'), ("Last-Modified", "Wed, 21 Oct 2026 07:28:00 GMT"),
                         ("Accept-Ranges", "bytes"), ("Content-Range", "bytes 0-9/20"),
                         ("Content-Disposition", 'inline; filename="graph.svg"'),
                         ("Vary", "Accept-Encoding"),
                         ("Content-Security-Policy", "default-src 'self'; frame-ancestors 'none'"),
                         ("Content-Security-Policy-Report-Only", "default-src 'none'"),
                         ("X-Frame-Options", "DENY"), ("Permissions-Policy", "camera=()"),
                         ("Cross-Origin-Opener-Policy", "same-origin"),
                         ("Cross-Origin-Embedder-Policy", "require-corp"),
                         ("Cross-Origin-Resource-Policy", "same-origin"),
                         ("WWW-Authenticate", 'Basic realm="stats"')])
        self.assertIsNone(policy.content_length)

    def test_cache_cors_proxy_and_target_server_headers_are_not_forwarded(self):
        dropped = ["Strict-Transport-Security", "Alt-Svc", "Public-Key-Pins", "Clear-Site-Data",
                   "Refresh", "Server", "X-Powered-By", "Content-Location", "Connection",
                   "Keep-Alive", "Proxy-Authenticate", "Proxy-Authorization", "Upgrade",
                   "Transfer-Encoding", "TE", "Trailer", "Cache-Control", "Expires", "Age",
                   "CDN-Cache-Control", "Cloudflare-CDN-Cache-Control", "Surrogate-Control",
                   "Access-Control-Allow-Origin", "Access-Control-Allow-Credentials",
                   "X-Content-Type-Options", "Referrer-Policy", "X-Unlisted"]
        headers = relay_headers.response_headers([(name, "injected") for name in dropped]).headers
        self.assertEqual(headers, [
            ("Cache-Control", "private, no-store"), ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"), ("Strict-Transport-Security", "max-age=31536000"),
            ("Content-Security-Policy", "frame-ancestors 'self'")])

    def test_generated_responses_get_the_same_global_cache_and_security_policy(self):
        self.assertEqual(relay_headers.security_headers(), [
            ("Cache-Control", "private, no-store"), ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"), ("Strict-Transport-Security", "max-age=31536000")])
        first = relay_headers.security_headers()
        first.append(("X-Injected", "value"))
        self.assertNotIn(("X-Injected", "value"), relay_headers.security_headers())

    def test_connection_nominations_remove_allowed_target_headers_but_not_our_policy(self):
        headers = relay_headers.response_headers([
            ("Connection", "Content-Type, Content-Security-Policy, Cache-Control"),
            ("Connection", "WWW-Authenticate"), ("Content-Type", "text/plain"),
            ("Content-Security-Policy", "frame-ancestors *"),
            ("WWW-Authenticate", 'Basic realm="secret"'), ("Cache-Control", "public"),
            ("Content-Language", "fr")]).headers
        self.assertEqual(headers, [("Content-Language", "fr"),
                         ("Cache-Control", "private, no-store"),
                         ("X-Content-Type-Options", "nosniff"),
                         ("Referrer-Policy", "no-referrer"),
                         ("Strict-Transport-Security", "max-age=31536000"),
                         ("Content-Security-Policy", "frame-ancestors 'self'")])

    def test_malformed_unlisted_fields_are_refused_before_filtering(self):
        cases = [None, {}, [("X-Unlisted",)], [(False, "value")], [("X-Unlisted", 1)],
                 [("Bad Name", "value")], [("X-Unlisted", "SECRET\r\nInjected: x")],
                 [("X-Unlisted", "SECRET\n")], [("X-Unlisted", "\x00")],
                 [("X-Unlisted", "\x7f")], [("X-Unlisted", "é")]]
        for pairs in cases:
            with self.subTest(pairs=pairs):
                self.assert_refused(pairs)

    def test_raw_response_header_limits_precede_filtering(self):
        self.assertTrue(relay_headers.response_headers([(f"X-{n}", "") for n in range(40)]))
        self.assert_refused([(f"X-{n}", "") for n in range(41)], "too_large")
        self.assertTrue(relay_headers.response_headers([("X", "x" * 8187)]))
        self.assert_refused([("X", "x" * 8188)], "too_large")

    def test_content_length_is_an_out_of_band_body_check_and_is_never_forwarded(self):
        for value, expected in (("0", 0), ("42", 42), ("00042", 42), ("16777216", 16777216)):
            with self.subTest(value=value):
                policy = relay_headers.response_headers([("Content-Length", value)])
                self.assertEqual(policy.content_length, expected)
                self.assertNotIn("content-length", [name.lower() for name, _ in policy.headers])

    def test_oversized_or_invalid_declared_lengths_never_reach_browser_headers(self):
        for value in ("", "-1", "+1", " 1", "1 ", "1, 1", "1.0", "0x1", "\t1", "١"):
            with self.subTest(value=value):
                self.assert_refused([("Content-Length", value)])
        for value in ("16777217", "999999999", "9" * 5000):
            with self.subTest(length=len(value)):
                self.assert_refused([("Content-Length", value)], "too_large")
        self.assertEqual(relay_headers.response_headers([("Content-Length", "0" * 5000)])
                         .content_length, 0)

    def test_declared_length_is_unique_even_if_equal_or_nominated_hop_by_hop(self):
        self.assert_refused([("Content-Length", "5"), ("content-length", "5")])
        self.assert_refused([("Connection", "Content-Length"), ("Content-Length", "SECRET")])
        self.assertEqual(relay_headers.response_headers([
            ("Connection", "Content-Length"), ("Content-Length", "5")]).content_length, 5)

    def test_each_target_cookie_keeps_host_only_scope_and_cannot_replace_relay_cookie(self):
        headers = relay_headers.response_headers([
            ("Set-Cookie", "__Host-relay=SECRET; Secure; Path=/"),
            ("Set-Cookie", "__HOST-Relay = SECRET"),
            ("Set-Cookie", "sid=1; Domain=.relay.example; Path=/; HttpOnly"),
            ("Set-Cookie", "prefs=a; domain=x; secure; DOMAIN=y; SameSite=Lax"),
            ("Set-Cookie", "plain=2; Expires=Wed, 21 Oct 2026 07:28:00 GMT")]).headers
        self.assertEqual([pair for pair in headers if pair[0] == "Set-Cookie"], [
            ("Set-Cookie", "sid=1; Path=/; HttpOnly"),
            ("Set-Cookie", "prefs=a; secure; SameSite=Lax"),
            ("Set-Cookie", "plain=2; Expires=Wed, 21 Oct 2026 07:28:00 GMT")])

    def test_target_cookie_limits_include_cookies_that_would_be_removed(self):
        self.assert_refused([("Set-Cookie", "__Host-relay=SECRET")] * 21, "too_large")
        self.assert_refused([("Set-Cookie", "__Host-relay=" + "x" * 4096)], "too_large")
        headers = relay_headers.response_headers([("Set-Cookie", f"c{n}=x") for n in range(20)])
        self.assertEqual(len([name for name, _ in headers.headers if name == "Set-Cookie"]), 20)
        self.assertIn(("Set-Cookie", "a=" + "x" * 4094),
                      relay_headers.response_headers([("Set-Cookie", "a=" + "x" * 4094)]).headers)

    def test_only_safe_relative_locations_are_forwarded(self):
        for value in ("/", "/d/kiosk?orgId=1", "/d/%2fvalue"):
            with self.subTest(value=value):
                self.assertIn(("Location", value),
                              relay_headers.response_headers([("Location", value)]).headers)
        for value in ("https://controller.example/", "//evil.example/", "/\\evil.example/",
                      "relative", "", "/a b", "/a\tb", "/a\\b"):
            with self.subTest(value=value):
                self.assert_refused([("Location", value)], "redirect_refused")
        self.assert_refused([("Location", "/a"), ("location", "/a")], "redirect_refused")

    def test_location_is_checked_even_when_connection_nominates_it(self):
        self.assert_refused([("Connection", "Location"), ("Location", "//evil.example")],
                            "redirect_refused")

    def test_report_only_cannot_suppress_enforced_frame_ancestor_fallback(self):
        headers = relay_headers.response_headers([
            ("Content-Security-Policy-Report-Only", "frame-ancestors 'none'")]).headers
        self.assertIn(("Content-Security-Policy-Report-Only", "frame-ancestors 'none'"), headers)
        self.assertIn(("Content-Security-Policy", "frame-ancestors 'self'"), headers)

    def test_target_enforced_frame_ancestor_directive_is_preserved_without_fallback(self):
        for value in ("frame-ancestors 'none'", "default-src 'self'; FRAME-ANCESTORS 'self'",
                      "default-src 'none', frame-ancestors https://viewer.example", "frame-ancestors"):
            with self.subTest(value=value):
                headers = relay_headers.response_headers([
                    ("Content-Security-Policy", value)]).headers
                self.assertEqual([pair for pair in headers if pair[0] == "Content-Security-Policy"],
                                 [("Content-Security-Policy", value)])

    def test_csp_directive_names_are_not_confused_with_uri_or_text_substrings(self):
        for value in ("default-src 'self'", "report-uri /frame-ancestors",
                      "frame-ancestors-evil *", "report-uri frame-ancestors"):
            with self.subTest(value=value):
                headers = relay_headers.response_headers([
                    ("Content-Security-Policy", value)]).headers
                self.assertEqual([pair for pair in headers if pair[0] == "Content-Security-Policy"],
                                 [("Content-Security-Policy", value),
                                  ("Content-Security-Policy", "frame-ancestors 'self'")])

    def test_multiple_enforced_policies_are_kept_separate_from_report_only(self):
        csp = [("Content-Security-Policy", "default-src 'none'"),
               ("Content-Security-Policy", "frame-ancestors 'none'"),
               ("Content-Security-Policy-Report-Only", "frame-ancestors *")]
        headers = relay_headers.response_headers(csp).headers
        self.assertEqual([pair for pair in headers if pair[0].startswith("Content-Security-Policy")],
                         csp)


if __name__ == "__main__":
    unittest.main()
