"""Public announcements commit to private T1 definitions without exporting them."""

import dataclasses
import hashlib
import json
import unittest

from display_control import relay_catalogue as catalogue
from display_control.relay_policy import DEFAULT_CONTROL_PORTS, InvalidResource, Resource, parse_resource


def compact(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def resource(**changes):
    entry = {"id": "grafana", "label": "Écran", "url": "https://NAS.LAN:9443/d/start?view=kiosk",
             "paths": ["/d", "/api"], "methods": ["HEAD", "GET"],
             "networks": ["192.168.1.0/24", "10.0.0.0/8"], "tls_fingerprint": "A" * 64}
    return parse_resource({**entry, **changes}, control_ports=DEFAULT_CONTROL_PORTS)


def redigest(entry):
    """Model a hostile announcer which can recalculate its own public hash."""
    public = {key: value for key, value in entry.items() if key != "digest"}
    return {**public, "digest": hashlib.sha256(compact(public).encode()).hexdigest()}


class RelayCatalogueTests(unittest.TestCase):
    def test_public_projection_contains_approval_fields_and_no_executable_private_definition(self):
        announced = catalogue.announce_resource(resource())
        self.assertEqual(set(announced), {"id", "label", "scheme", "host", "port", "start", "paths",
                                         "methods", "allow_loopback", "networks", "tls_pinned",
                                         "definition_digest", "digest"})
        self.assertEqual({key: announced[key] for key in ("host", "port", "start", "tls_pinned")},
                         {"host": "nas.lan", "port": 9443, "start": "/d/start?view=kiosk", "tls_pinned": True})
        self.assertEqual(announced["paths"], ["/api", "/d"])
        self.assertEqual(announced["methods"], ["GET", "HEAD"])
        self.assertEqual(announced["networks"], ["10.0.0.0/8", "192.168.1.0/24"])
        serialized = compact(announced)
        for private in ("tls_fingerprint", "url", "headers", "credentials", "a" * 64, "A" * 64):
            self.assertNotIn(private, serialized)
        parsed = catalogue.parse_announcement(announced)
        self.assertIsInstance(parsed, catalogue.ResourceAnnouncement)
        self.assertNotIsInstance(parsed, Resource)
        self.assertFalse(hasattr(parsed, "tls_fingerprint"))
        self.assertFalse(hasattr(parsed, "origin"))
        self.assertEqual(parsed.to_wire(), announced)
        announced["paths"].clear()
        self.assertEqual(parsed.paths, ("/api", "/d"))
        with self.assertRaises(dataclasses.FrozenInstanceError):
            parsed.host = "elsewhere.lan"

    def test_commitments_cover_the_full_normalized_private_definition_and_public_projection(self):
        expected_definition = {"id": "grafana", "label": "Écran", "scheme": "https", "host": "nas.lan",
                               "port": 9443, "start": "/d/start?view=kiosk", "paths": ["/api", "/d"],
                               "methods": ["GET", "HEAD"], "allow_loopback": False,
                               "networks": ["10.0.0.0/8", "192.168.1.0/24"], "tls_fingerprint": "a" * 64}
        expected = hashlib.sha256(compact(expected_definition).encode()).hexdigest()
        announced = catalogue.announce_resource(resource())
        self.assertEqual(catalogue.definition_digest(resource()), expected)
        self.assertEqual(announced["definition_digest"], expected)
        self.assertEqual(announced["digest"], redigest(announced)["digest"])
        self.assertEqual(catalogue.announcement_digest(announced), announced["digest"])

    def test_semantic_set_order_and_duplicates_do_not_change_the_approval_digest(self):
        first = catalogue.announce_resource(resource())
        reordered = resource(paths=["/d", "/api", "/d"], methods=["GET", "HEAD"],
                             networks=["10.0.0.0/8", "192.168.1.0/24", "10.0.0.0/8"],
                             tls_fingerprint="a" * 64)
        self.assertEqual(catalogue.announce_resource(reordered), first)
        wire_order = {**first, "paths": ["/d", "/api"], "methods": ["HEAD", "GET"],
                      "networks": ["192.168.1.0/24", "10.0.0.0/8"]}
        self.assertEqual(catalogue.parse_announcement(wire_order).to_wire(), first)

    def test_pin_rotation_changes_the_approved_digest_without_serializing_the_pin(self):
        first = catalogue.announce_resource(resource())
        rotated = catalogue.announce_resource(resource(tls_fingerprint="b" * 64))
        self.assertNotEqual(first["definition_digest"], rotated["definition_digest"])
        self.assertNotEqual(first["digest"], rotated["digest"])
        self.assertEqual({key: value for key, value in first.items() if "digest" not in key},
                         {key: value for key, value in rotated.items() if "digest" not in key})
        self.assertNotIn("b" * 64, compact(rotated))

    def test_definition_changes_affect_approval_and_digest_tampering_is_rejected(self):
        announced = catalogue.announce_resource(resource())
        for field, value in (("label", "New"), ("host", "other.lan"), ("port", 9444),
                             ("start", "/d/new"), ("paths", ["/d"]), ("methods", ["GET"]),
                             ("allow_loopback", True), ("networks", ["192.168.1.0/24"]),
                             ("definition_digest", "0" * 64), ("tls_pinned", False)):
            with self.subTest(field=field):
                with self.assertRaises(InvalidResource):
                    catalogue.parse_announcement({**announced, field: value})

    def test_a_recomputed_public_digest_cannot_bypass_t1_policy(self):
        announced = catalogue.announce_resource(resource())
        for changes in ({"scheme": "ftp"}, {"host": "169.254.169.254"}, {"host": "127.0.0.1"},
                        {"host": "0x7f.1"}, {"host": "user@lan"}, {"port": 8781}, {"port": True},
                        {"paths": ["/d/../api"]}, {"networks": ["0.0.0.0/0"]}, {"methods": ["POST"]},
                        {"start": "/d/%2e%2e/admin"}, {"start": "/outside"},
                        {"allow_loopback": 1}, {"tls_pinned": 1}, {"label": "evil\nlabel"},
                        {"scheme": "http", "tls_pinned": True}):
            with self.subTest(changes=changes):
                with self.assertRaises(InvalidResource):
                    catalogue.parse_announcement(redigest({**announced, **changes}))
        with self.assertRaises(InvalidResource):
            catalogue.parse_announcement(announced, control_ports=frozenset({9443}))

    def test_public_fields_are_required_closed_and_digest_strings_are_strict(self):
        announced = catalogue.announce_resource(resource())
        for field in announced:
            with self.subTest(missing=field):
                with self.assertRaises(InvalidResource):
                    catalogue.parse_announcement({key: value for key, value in announced.items() if key != field})
        for field, value in (("tls_fingerprint", "a" * 64), ("url", "http://lan/"),
                             ("headers", []), ("methods_by_path", {}), ("future", 1)):
            with self.subTest(extra=field):
                with self.assertRaises(InvalidResource):
                    catalogue.parse_announcement(redigest({**announced, field: value}))
        for field in ("definition_digest", "digest"):
            for value in (None, True, "f" * 63, "F" * 64, "g" * 64):
                with self.subTest(field=field, value=value):
                    with self.assertRaises(InvalidResource):
                        catalogue.parse_announcement({**announced, field: value})

    def test_locally_forged_resource_objects_are_revalidated_before_announcement(self):
        for changes in ({"port": 8781}, {"host": "169.254.169.254"}, {"methods": frozenset({"POST"})},
                        {"tls_fingerprint": "not-a-pin"}, {"label": "wrong\nlabel"}):
            with self.subTest(changes=changes):
                with self.assertRaises(InvalidResource):
                    catalogue.announce_resource(dataclasses.replace(resource(), **changes))

    def test_valid_t1_target_at_whole_url_limit_can_be_announced_with_default_ports(self):
        for origin in ("http://nas.lan", "https://nas.lan"):
            with self.subTest(origin=origin):
                url = origin + "/" + "x" * (2048 - len(origin) - 1)
                checked = resource(url=url, paths=["/"], tls_fingerprint="")
                announced = catalogue.announce_resource(checked)
                self.assertEqual(announced["start"], "/" + "x" * (2048 - len(origin) - 1))
                self.assertEqual(catalogue.parse_announcement(announced).start, checked.start)

    def test_catalogue_has_unique_ids_and_sixteen_entry_limit(self):
        items = [resource(id=f"resource-{index}") for index in range(16)]
        announced = catalogue.announce_catalogue(items)
        self.assertEqual(len(catalogue.parse_catalogue(announced)), 16)
        self.assertEqual(catalogue.announce_catalogue([]), [])
        self.assertEqual(catalogue.parse_catalogue([]), ())
        for value in ([*announced, announced[0]], [announced[0], announced[0]], {}, None):
            with self.subTest(value_type=type(value).__name__):
                with self.assertRaises(InvalidResource):
                    catalogue.parse_catalogue(value)
        with self.assertRaises(InvalidResource):
            catalogue.announce_catalogue([*items, resource(id="seventeenth")])

    def test_catalogue_budget_counts_compact_utf8_bytes_at_limit_and_one_above(self):
        items = [resource(id=f"r-{index}", label="é" * 100,
                          paths=["/d", "/" + "a" * 2000]) for index in range(4)]
        announced = catalogue.announce_catalogue(items)
        missing = 12 * 1024 - len(compact(announced).encode())
        self.assertGreater(missing, 0)
        # Extra allowed path prefixes can fill the list without changing a live target.
        last_paths = ["/d", "/" + "a" * 2000, "/" + "b" * (missing - 4)]
        items[-1] = resource(id="r-3", label="é" * 100, paths=last_paths)
        at_limit = catalogue.announce_catalogue(items)
        self.assertEqual(len(compact(at_limit).encode()), 12 * 1024)
        self.assertEqual(len(catalogue.parse_catalogue(at_limit)), 4)
        last_paths[-1] += "b"
        with self.assertRaises(InvalidResource):
            catalogue.announce_catalogue([*items[:-1], resource(id="r-3", label="é" * 100, paths=last_paths)])


if __name__ == "__main__":
    unittest.main()
