"""Politique du relais (lot 4, T1) : colonne « U » du corpus SSRF de la spec (§4.9)."""

import ipaddress
import unittest

from display_control.relay_policy import (DEFAULT_CONTROL_PORTS, MAX_TARGET_BYTES,
                                          InvalidResource, RelayError, check_address,
                                          check_method, check_target, control_ports,
                                          parse_resource, rewrite_location)


def declare(**fields):
    entry = {"id": "grafana", "url": "http://grafana.lan:3000/"}
    entry.update(fields)
    return parse_resource(entry, control_ports=DEFAULT_CONTROL_PORTS)


class DeclarationTests(unittest.TestCase):
    def assert_refused(self, field="url", **fields):
        with self.assertRaises(InvalidResource) as caught:
            declare(**fields)
        self.assertEqual(caught.exception.field, field)

    def test_a_minimal_entry_takes_the_documented_defaults(self):
        resource = declare()
        self.assertEqual((resource.scheme, resource.host, resource.port, resource.start),
                         ("http", "grafana.lan", 3000, "/"))
        self.assertEqual(resource.label, "grafana")
        self.assertEqual(resource.paths, ("/",))
        self.assertEqual(resource.methods, frozenset({"GET", "HEAD"}))
        self.assertFalse(resource.allow_loopback)
        self.assertEqual(resource.tls_fingerprint, "")
        self.assertEqual({str(network) for network in resource.networks},
                         {"10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7"})
        self.assertEqual(resource.origin, "http://grafana.lan:3000")

    def test_an_empty_networks_list_means_the_default(self):
        self.assertEqual(declare(networks=[]).networks, declare().networks)

    def test_default_ports_and_the_start_page(self):
        resource = declare(url="https://grafana.lan/d/kiosk?orgId=1", paths=["/d"])
        self.assertEqual((resource.port, resource.start), (443, "/d/kiosk?orgId=1"))
        self.assertEqual(resource.origin, "https://grafana.lan")
        self.assertEqual(declare(url="http://grafana.lan").start, "/")

    def test_the_start_page_must_be_under_the_paths(self):
        self.assert_refused(url="http://grafana.lan/admin", paths=["/d"])

    def test_identifier_rule(self):
        for value in ("grafana-2", "a", "0" + "x" * 31):
            with self.subTest(value=value):
                self.assertEqual(declare(id=value).id, value)
        for value in ("", "Grafana", "-x", "a/b", "a_b", "x" * 33, 7, None, "grafanа"):
            with self.subTest(value=value):
                self.assert_refused("id", id=value)

    def test_label_is_bounded_and_loses_control_and_bidi_characters(self):
        self.assertEqual(declare(label="Sal‮le⁦ 1\x00\n").label, "Salle 1")
        self.assertEqual(declare(label="<b>Grafana</b>").label, "<b>Grafana</b>")
        self.assert_refused("label", label="x" * 101)
        self.assert_refused("label", label=["Grafana"])

    def test_unknown_fields_are_refused_so_a_typo_never_widens_the_policy(self):
        self.assert_refused("fields", path=["/api"])
        with self.assertRaises(InvalidResource):
            parse_resource(["grafana"], control_ports=DEFAULT_CONTROL_PORTS)

    def test_methods_are_get_and_head_only(self):
        self.assertEqual(declare(methods=["GET"]).methods, frozenset({"GET"}))
        for value in (["POST"], ["GET", "PUT"], ["get"], [], "GET", ["GET", "GET"]):
            with self.subTest(value=value):
                self.assert_refused("methods", methods=value)

    def test_methods_by_path_stays_refused_while_q6_is_open(self):
        self.assert_refused("methods_by_path", methods_by_path={"/api/ds/query": ["POST"]})
        self.assert_refused("methods_by_path", methods_by_path={})

    def test_allow_loopback_must_be_a_boolean(self):
        self.assert_refused("allow_loopback", allow_loopback=1)
        self.assert_refused("allow_loopback", allow_loopback="true")

    def test_tls_fingerprint_is_a_sha256_for_https_only(self):
        digest = "AB" * 32
        resource = declare(url="https://grafana.lan/", tls_fingerprint=digest)
        self.assertEqual(resource.tls_fingerprint, digest.lower())
        self.assert_refused("tls_fingerprint", url="https://grafana.lan/",
                            tls_fingerprint="ab" * 31)
        self.assert_refused("tls_fingerprint", url="https://grafana.lan/",
                            tls_fingerprint=":".join(["ab"] * 32))
        self.assert_refused("tls_fingerprint", tls_fingerprint=digest)

    def test_paths_are_segment_prefixes_without_ambiguity(self):
        self.assertEqual(declare(url="http://grafana.lan/api", paths=["/api", "/d/kiosk"]).paths,
                         ("/api", "/d/kiosk"))
        refused = ("api", "/api/", "//api", "/api//x", "/a/../b", "/a/./b", "/..", "/api;x",
                   "/api%2f", "/api?x", "/api#x", "/a b", "/a\\b", "/café", "")
        for value in refused:
            with self.subTest(value=value):
                self.assert_refused("paths", paths=[value])
        self.assert_refused("paths", paths=[])
        self.assert_refused("paths", paths="/api")

    def test_errors_never_echo_the_submitted_value(self):
        with self.assertRaises(InvalidResource) as caught:
            declare(url="http://SECRET@grafana.lan/")
        self.assertNotIn("SECRET", str(caught.exception))
        self.assertEqual(str(caught.exception), "url")


class UrlSyntaxTests(unittest.TestCase):
    """S07, S08, S11, S16, S18 : refus à l'analyse, avant toute résolution."""

    def assert_refused(self, url, **fields):
        with self.subTest(url=url), self.assertRaises(InvalidResource) as caught:
            declare(url=url, **fields)
        self.assertEqual(caught.exception.field, "url")

    def test_s07_non_canonical_ipv4_forms(self):
        for host in ("2130706433", "0177.0.0.1", "017700000001", "0x7f000001", "0x7f.0.0.1",
                     "127.1", "127.0.1", "0x7f.1", "１２７.０.０.１",
                     "1.2.3.04", "foo.0x10", "foo.123"):
            self.assert_refused(f"http://{host}/", allow_loopback=True, networks=["::/1"])

    def test_s08_credentials_are_refused_whatever_side_of_the_at_sign(self):
        for url in ("http://grafana.lan@127.0.0.1/", "http://127.0.0.1@grafana.lan/",
                    "http://grafana.lan:80@evil.example/", "http://a\\@127.0.0.1/",
                    "http://user:pass@grafana.lan/", "http://grafana.lan/@x"):
            self.assert_refused(url, allow_loopback=True)

    def test_s11_schemes_and_blanks(self):
        for url in ("file:///etc/passwd", "gopher://127.0.0.1:6379/_PING", "ftp://grafana.lan/",
                    "dict://grafana.lan/", "ldap://grafana.lan/", "javascript:alert(1)",
                    "data:text/html,x", "ws://grafana.lan/", "wss://grafana.lan/",
                    " http://grafana.lan/", "http://grafana.lan/ ", "ht\ttp://grafana.lan/",
                    "HTTP://grafana.lan/", "Https://grafana.lan/", "http:/grafana.lan/",
                    "http:grafana.lan", "//grafana.lan/", "http://grafana.lan/#x",
                    "http://grafana.lan/a b", "http://grafana.lan/\x00"):
            self.assert_refused(url)

    def test_hosts_are_lowercased_names_or_canonical_addresses(self):
        self.assertEqual(declare(url="http://Grafana.LAN:3000/").host, "grafana.lan")
        self.assertEqual(declare(url="http://192.168.1.20/").host, "192.168.1.20")
        self.assertEqual(declare(url="http://[FD00::0:1]/").host, "fd00::1")
        self.assertEqual(declare(url="http://[fd00::1]:8443/").origin, "http://[fd00::1]:8443")
        for url in ("http:///", "http://:80/", "http://-grafana.lan/", "http://grafana-.lan/",
                    "http://gra_fana.lan/", "http://grafana..lan/", "http://" + "a" * 64 + ".lan/",
                    "http://fd00::1/", "http://[fd00::1/", "http://[192.168.1.20]/",
                    "http://[fd00::1]x/"):
            self.assert_refused(url)

    def test_s17_names_are_accepted_and_left_to_the_resolved_address(self):
        for host in ("localhost", "localhost.", "LOCALHOST", "foo.localhost", "127.0.0.1.nip.io",
                     "localtest.me", "metadata.google.internal"):
            with self.subTest(host=host):
                self.assertEqual(declare(url=f"http://{host}/").host, host.lower())

    def test_s16_ports(self):
        for url in ("http://grafana.lan:0/", "http://grafana.lan:65536/", "http://grafana.lan:/",
                    "http://grafana.lan:80@x/", "http://grafana.lan:+80/", "http://grafana.lan:8a/",
                    "http://grafana.lan:80:80/", "http://[fd00::1]:/"):
            self.assert_refused(url)
        self.assertEqual(declare(url="http://grafana.lan:65535/").port, 65535)

    def test_s16_control_ports_are_refused_whatever_the_address(self):
        for port in sorted(DEFAULT_CONTROL_PORTS):
            self.assert_refused(f"http://192.168.1.20:{port}/")
            self.assert_refused(f"http://grafana.lan:{port}/")
            self.assert_refused(f"http://127.0.0.1:{port}/", allow_loopback=True)
        self.assertEqual(sorted(DEFAULT_CONTROL_PORTS), [8780, 8781, 8782, 8783, 8784])

    def test_control_ports_follow_the_environment_and_keep_the_defaults(self):
        ports = control_ports({"DISPLAY_AGENT_PORT": "9001", "DISPLAY_AGENT_METRICS_PORT": "9003",
                               "DISPLAY_SERVER_PORT": "9000", "DISPLAY_SERVER_METRICS_PORT": "9002",
                               "DISPLAY_RELAY_PORT": "9004", "UNRELATED_PORT": "9005"})
        self.assertEqual(ports, DEFAULT_CONTROL_PORTS | {9000, 9001, 9002, 9003, 9004})
        self.assertEqual(control_ports({}), DEFAULT_CONTROL_PORTS)
        with self.assertRaises(InvalidResource):
            parse_resource({"id": "x", "url": "http://grafana.lan:9001/"},
                           control_ports=ports)

    def test_s18_zone_identifiers_and_non_ascii_names(self):
        for url in ("http://[fe80::1%25eth0]/", "http://[fe80::1%eth0]/", "http://fe80::1%eth0/",
                    "http://grafаna.lan/", "http://bücher.lan/"):
            self.assert_refused(url, networks=["fe80::/10"])
        self.assertEqual(declare(url="http://xn--bcher-kva.lan/").host, "xn--bcher-kva.lan")


class LiteralTargetTests(unittest.TestCase):
    """S01 à S06 sur une déclaration à adresse littérale : refus dès le chargement."""

    def assert_refused(self, url, **fields):
        with self.subTest(url=url, fields=fields), self.assertRaises(InvalidResource):
            declare(url=url, **fields)

    def test_s01_s02_loopback_needs_allow_loopback(self):
        for url in ("http://127.0.0.1:8080/", "http://[::1]:8080/", "http://127.9.9.9:8080/"):
            self.assert_refused(url)
            self.assert_refused(url, networks=["127.0.0.0/8", "::1/128"])
            self.assertTrue(declare(url=url, allow_loopback=True).allow_loopback)

    def test_s03_metadata_is_refused_even_when_covered(self):
        self.assert_refused("http://169.254.169.254/latest/meta-data/", allow_loopback=True,
                            networks=["128.0.0.0/1"])

    def test_s03_slash_zero_networks_are_refused_at_reading(self):
        for networks in (["0.0.0.0/0"], ["::/0"], ["10.0.0.0/8", "::/0"]):
            with self.subTest(networks=networks), self.assertRaises(InvalidResource) as caught:
                declare(networks=networks)
            self.assertEqual(caught.exception.field, "networks")

    def test_networks_are_strict_cidr(self):
        self.assertEqual([str(n) for n in declare(networks=["192.0.2.0/24"]).networks],
                         ["192.0.2.0/24"])
        for value in (["10.0.0.1/8"], ["10.0.0.0"], ["10.0.0.0/255.0.0.0"], ["010.0.0.0/8"],
                      [" 10.0.0.0/8"], ["fe80::%eth0/64"], ["10.0.0.0/33"], [10], "10.0.0.0/8"):
            with self.subTest(value=value), self.assertRaises(InvalidResource) as caught:
                declare(networks=value)
            self.assertEqual(caught.exception.field, "networks")

    def test_s04_s05_s06_literals(self):
        for host in ("[fd00:ec2::254]", "100.100.100.200", "168.63.129.16", "192.0.0.192",
                     "[::ffff:127.0.0.1]", "[::ffff:7f00:1]", "[0:0:0:0:0:ffff:127.0.0.1]",
                     "[::ffff:169.254.169.254]", "[64:ff9b::7f00:1]", "[2002:7f00:1::]",
                     "[2001:0:c000:201::80ff:fffe]", "[::127.0.0.1]", "[64:ff9b:1::1]",
                     "0.0.0.0", "[::]", "255.255.255.255", "224.0.0.1", "[ff02::1]"):
            self.assert_refused(f"http://{host}/", allow_loopback=True,
                                networks=["::/1", "100.64.0.0/10", "168.63.0.0/16",
                                          "192.0.0.0/24", "128.0.0.0/1", "fc00::/7"])

    def test_s05b_a_mapped_private_address_is_classified_as_its_ipv4(self):
        self.assertEqual(declare(url="http://[::ffff:10.0.0.1]/").host,
                         str(ipaddress.ip_address("::ffff:10.0.0.1")))
        self.assert_refused("http://[::ffff:10.0.0.1]/", networks=["192.168.0.0/16"])

    def test_public_and_shared_addresses_need_an_explicit_network(self):
        self.assert_refused("http://192.0.2.20:3000/")
        self.assert_refused("http://100.64.1.2/")
        self.assertEqual(declare(url="http://100.64.1.2/", networks=["100.64.0.0/10"]).host,
                         "100.64.1.2")


class AddressTests(unittest.TestCase):
    """§4.4 : classement de chaque adresse résolue (liste d'autorisation + refus absolu)."""

    def reason(self, resource, text):
        with self.assertRaises(RelayError) as caught:
            check_address(resource, ipaddress.ip_address(text))
        self.assertEqual(caught.exception.code, "target_denied")
        return caught.exception.reason

    def accepted(self, resource, text):
        self.assertIsNone(check_address(resource, ipaddress.ip_address(text)))

    def test_private_networks_by_default(self):
        resource = declare()
        for text in ("10.1.2.3", "172.16.0.1", "192.168.1.20", "fd12::1", "::ffff:192.168.1.20"):
            with self.subTest(text=text):
                self.accepted(resource, text)
        for text in ("8.8.8.8", "100.64.0.1", "2001:db8::1", "172.32.0.1", "192.0.2.1"):
            with self.subTest(text=text):
                self.assertEqual(self.reason(resource, text), "outside_networks")

    def test_loopback_is_only_the_host_itself_and_only_with_allow_loopback(self):
        closed = declare(networks=["127.0.0.0/8", "::1/128"])
        opened = declare(allow_loopback=True)
        for text in ("127.0.0.1", "127.255.0.1", "::1"):
            with self.subTest(text=text):
                self.assertEqual(self.reason(closed, text), "loopback")
                self.accepted(opened, text)
        self.assertEqual(self.reason(opened, "8.8.8.8"), "outside_networks")

    def test_embedded_loopback_stays_refused_even_with_allow_loopback(self):
        opened = declare(allow_loopback=True, networks=["::/1", "2000::/3"])
        for text in ("::ffff:127.0.0.1", "::ffff:7f00:1", "2002:7f00:1::",
                     "2001:0:c000:201::80ff:fffe", "2001:0:7f00:1::"):
            with self.subTest(text=text):
                self.assertEqual(self.reason(opened, text), "loopback")

    def test_reserved_ipv6_block_is_refused_without_extraction(self):
        covering = declare(allow_loopback=True, networks=["::/1"])
        for text in ("64:ff9b::7f00:1", "64:ff9b::a00:1", "64:ff9b:1::1", "::127.0.0.1",
                     "::a00:1", "::ffff:0:7f00:1", "::2"):
            with self.subTest(text=text):
                self.assertEqual(self.reason(covering, text), "reserved")

    def test_absolute_deny_list_wins_over_networks_and_allow_loopback(self):
        resource = declare(allow_loopback=True,
                           networks=["128.0.0.0/1", "0.0.0.0/1", "fc00::/7", "fe80::/10",
                                     "ff00::/8", "::/1"])
        cases = {"169.254.169.254": "link_local", "fe80::1": "link_local",
                 "fd00:ec2::254": "metadata", "100.100.100.200": "metadata",
                 "192.0.0.192": "metadata", "168.63.129.16": "metadata",
                 "0.0.0.0": "unspecified", "0.1.2.3": "unspecified", "::": "unspecified",
                 "224.0.0.1": "multicast", "ff02::1": "multicast",
                 "255.255.255.255": "reserved", "240.0.0.1": "reserved",
                 "::ffff:169.254.169.254": "link_local", "fec0::1": "reserved"}
        for text, reason in cases.items():
            with self.subTest(text=text):
                self.assertEqual(self.reason(resource, text), reason)

    def test_embedded_ipv4_must_pass_the_networks_too(self):
        resource = declare(networks=["2002::/16", "2001::/32"])
        self.assertEqual(self.reason(resource, "2002:a00:1::1"), "outside_networks")
        both = declare(networks=["2002::/16", "10.0.0.0/8"])
        self.accepted(both, "2002:a00:1::1")
        self.assertEqual(self.reason(declare(networks=["10.0.0.0/8"]), "2002:a00:1::1"),
                         "outside_networks")

    def test_scoped_addresses_are_refused(self):
        resource = declare(networks=["fd00::/8"])
        self.assertEqual(self.reason(resource, "fd00::1%eth0"), "link_local")

    def test_errors_carry_the_class_never_the_address(self):
        with self.assertRaises(RelayError) as caught:
            check_address(declare(), ipaddress.ip_address("8.8.4.4"))
        self.assertNotIn("8.8.4.4", str(caught.exception))
        self.assertNotIn("8.8.4.4", caught.exception.reason)


class MethodTests(unittest.TestCase):
    def test_only_declared_safe_methods_pass(self):
        resource = declare(methods=["GET"])
        self.assertIsNone(check_method(resource, "GET"))
        for method in ("HEAD", "get", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "TRACE",
                       "CONNECT", "", None):
            with self.subTest(method=method), self.assertRaises(RelayError) as caught:
                check_method(resource, method)
            self.assertEqual(caught.exception.code, "method_not_allowed")


class TargetTests(unittest.TestCase):
    """S12 : chemin demandé par l'écran, comparé brut puis décodé une seule fois."""

    def setUp(self):
        self.resource = declare(paths=["/api", "/d/kiosk"], url="http://grafana.lan/api")

    def code(self, target, resource=None):
        with self.assertRaises(RelayError) as caught:
            check_target(resource or self.resource, target)
        return caught.exception.code

    def test_accepted_targets_are_returned_byte_for_byte(self):
        for target in ("/api", "/api/", "/api/x?y=1&z=%2Fhome", "/ap%69/x", "/api/caf%C3%A9",
                       "/d/kiosk/a?b", "/api/x?q=a|b&r[]=1", "/api/a;v=1", "/api/x?", "/api//x"):
            with self.subTest(target=target):
                self.assertEqual(check_target(self.resource, target), target)

    def test_s12_malformed_or_ambiguous_targets_are_bad_requests(self):
        refused = ("/..", "/api/..", "/api/%2e%2e", "/api/%2E%2E/", "/api/..%2f", "/api/%252e%252e",
                   "/api/ok/../secret", "/api/./x", "/api\\x", "/api/%5c", "/api/%5C",
                   "//evil.example/x", "/@evil.example/", "/api/@x", "/api/%00", "/api/%0d%0a",
                   "/api/%ff", "/api/%c3", "/api/..;/admin", "/api/.;/x", "/api;jsessionid=1/../x",
                   "/api/%2fadmin", "/api%2F", "/api/%252f", "/api/%255c", "/api/x#y", "/api/x y",
                   "/api/\tx", "/api/é", "/api/%zz", "/api/%4", "api", "", "*",
                   "http://127.0.0.1/", "/api/" + "x" * MAX_TARGET_BYTES, None, b"/api")
        for target in refused:
            with self.subTest(target=target):
                self.assertEqual(self.code(target), "bad_request")

    def test_b3_prefixes_are_compared_by_whole_segment(self):
        for target in ("/api-admin", "/apix", "/d/kiosk2", "/d", "/", "/API", "/admin?/api",
                       "/api;x=1/foo", "/ap%69-admin"):
            with self.subTest(target=target), self.assertRaises(RelayError) as caught:
                check_target(self.resource, target)
            self.assertEqual((caught.exception.code, caught.exception.reason),
                             ("target_denied", "outside_paths"))

    def test_the_length_limit_is_in_bytes_of_the_raw_target(self):
        target = "/api/" + "a" * (MAX_TARGET_BYTES - 5)
        self.assertEqual(len(target), MAX_TARGET_BYTES)
        self.assertEqual(check_target(self.resource, target), target)


class LocationTests(unittest.TestCase):
    """§4.5, S10, S10b, S11 (L) : une redirection n'est jamais suivie, seulement réécrite."""

    def setUp(self):
        self.resource = declare(url="http://grafana.lan:3000/app/", paths=["/app"])

    def rewrite(self, location, target="/app/page"):
        return rewrite_location(self.resource, target, location)

    def assert_refused(self, location, target="/app/page"):
        with self.subTest(location=location), self.assertRaises(RelayError) as caught:
            self.rewrite(location, target)
        self.assertEqual(caught.exception.code, "redirect_refused")

    def test_same_origin_redirects_become_relative(self):
        cases = {"/app/login": "/app/login", "login?next=%2Fapp": "/app/login?next=%2Fapp",
                 "http://grafana.lan:3000/app/x": "/app/x",
                 "HTTP://GRAFANA.LAN:3000/app/x?Y=1": "/app/x?Y=1",
                 "//grafana.lan:3000/app/y": "/app/y", "/app/../app/z": "/app/z",
                 "?tab=2": "/app/page?tab=2"}
        for location, expected in cases.items():
            with self.subTest(location=location):
                self.assertEqual(self.rewrite(location), expected)

    def test_default_port_is_the_same_origin(self):
        resource = declare(url="https://grafana.lan/")
        self.assertEqual(rewrite_location(resource, "/", "https://grafana.lan:443/x"), "/x")
        self.assertEqual(rewrite_location(resource, "/", "https://grafana.lan/x"), "/x")

    def test_s10_internal_or_foreign_targets_are_refused(self):
        for location in ("http://127.0.0.1:8783/metrics",
                         "http://169.254.169.254/latest/meta-data/", "//127.0.0.1/", "/\\127.0.0.1", "/\\evil.example",
                         "http://grafana.lan:3000/\\evil.example", "/app/a b", "/app/a\tb",
                         "/app/\x01", " /app/x", "/app/x ", "http://grafana.lan:3000@127.0.0.1/",
                         "http://other.lan:3000/app/", "http://grafana.lan.:3000/app/",
                         "http://2130706433:3000/app/", "http://[::ffff:127.0.0.1]:3000/app/",
                         "", "/app/x#frag", "/app/café", None):
            self.assert_refused(location)

    def test_s10b_out_of_paths_other_scheme_or_port(self):
        for location in ("/../admin", "/autre/", "https://grafana.lan:3000/app/",
                         "http://grafana.lan/app/", "http://grafana.lan:3001/app/",
                         "/app/%2e%2e/admin", "/app/%2fadmin", "/app-admin"):
            self.assert_refused(location)

    def test_s11_other_schemes_are_refused(self):
        for location in ("file:///etc/passwd", "gopher://127.0.0.1:6379/_PING",
                         "ftp://grafana.lan/", "javascript:alert(1)", "data:text/html,x", "ws://grafana.lan:3000/app/",
                         "ht\ttp://grafana.lan:3000/app/"):
            self.assert_refused(location)

    def test_b1_the_final_value_never_starts_with_two_slashes_or_holds_a_backslash(self):
        for location in ("http://grafana.lan:3000//evil.example/", "////evil.example/",
                         "http://grafana.lan:3000/app/..//evil.example"):
            self.assert_refused(location)


if __name__ == "__main__":
    unittest.main()
