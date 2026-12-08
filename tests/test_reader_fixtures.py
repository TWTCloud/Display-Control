"""Les fixtures du contrat v2 (lot 3, tranche T0) restent fidèles à la spec.

Il n'existe pas encore de codec v2 (tranche T2.2) : ce test ne l'exerce pas. Il garantit que chaque
fixture valide tient dans les plafonds du §5.2 et que chaque fixture invalide enfreint bien la règle
qu'elle illustre, pour que T2.2 branche son codec dessus sans les relire."""

import json
import re
import unittest
from pathlib import Path

TESTS = Path(__file__).resolve().parent
FIXTURES = TESTS / "fixtures" / "reader"
CONTRACT_TABLES = TESTS.parent / "contracts" / "reader-v2-tables.md"

KIB = 1024
ENVELOPE_MAX = 2 * KIB
ANNOUNCEMENT_MAX = 3 * KIB
STATE_MAX = 5 * KIB
FRAME_MAX = 128 * KIB
HELLO_16_SURFACES_MAX = 50 * KIB
SNAPSHOT_16_SURFACES_MAX = 82 * KIB
URL_MAX_BYTES = 4096
VERSION_MAX_BYTES = 100
DOCKER_SURFACES_MAX = 16
CAPABILITIES_MAX = 32
CAPABILITY_NAME_MAX = 64
OUTPUT_MAX_CHARS = 100
SAFE_INTEGER_MAX = 2 ** 53 - 1
SURFACE_CEILING = {"hello": ANNOUNCEMENT_MAX, "snapshot": STATE_MAX}
SINGLE_SURFACE = {"state", "state_ack"}


def size(document) -> int:
    return len(json.dumps(document, ensure_ascii=False, separators=(",", ":")).encode())


def walk(value):
    """(clé, valeur) de chaque champ d'un message, à toute profondeur : surfaces et contenu compris."""
    if isinstance(value, dict):
        for key, item in value.items():
            yield key, item
            yield from walk(item)
    elif isinstance(value, list):
        for item in value:
            yield from walk(item)


def is_safe_revision(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and 0 <= value <= SAFE_INTEGER_MAX


def fits_in_bytes(limit: int):
    return lambda value: isinstance(value, str) and len(value.encode()) <= limit


# Règles de champ du §5.2 que tout message valide respecte, pas seulement la fixture « aux limites » :
# une fixture valide qui les enfreint apprendrait le mauvais contrat à T2.2.
FIELD_RULES = {
    "capabilities": lambda value: isinstance(value, list) and len(value) <= CAPABILITIES_MAX and all(
        isinstance(name, str) and name.isascii() and len(name) <= CAPABILITY_NAME_MAX for name in value),
    "applied_revision": is_safe_revision,
    "revision": is_safe_revision,
    "target_revision": is_safe_revision,
    "application_version": fits_in_bytes(VERSION_MAX_BYTES),
    "build_id": fits_in_bytes(VERSION_MAX_BYTES),
    "hostname": fits_in_bytes(VERSION_MAX_BYTES),
    "url": fits_in_bytes(URL_MAX_BYTES),
    "output": lambda value: isinstance(value, str) and 1 <= len(value) <= OUTPUT_MAX_CHARS,
}


def field_violations(message) -> list[str]:
    return [f"{key}={value!r:.40}" for key, value in walk(message)
            if key in FIELD_RULES and not FIELD_RULES[key](value)]


def _refuse_constant(constant):
    raise ValueError(constant)


def strict_loads(text: str):
    return json.loads(text, parse_constant=_refuse_constant)


def load_directory(directory: str) -> dict:
    return {path.name: strict_loads(path.read_text(encoding="utf-8"))
            for path in sorted((FIXTURES / directory).glob("*.json"))}


def contract_table_names(section_prefix: str, header_prefix: str) -> set[str]:
    """Noms de la première colonne des tables du contrat auxquelles la spec renvoie."""
    lines = CONTRACT_TABLES.read_text(encoding="utf-8").splitlines()
    section = next(i for i, line in enumerate(lines) if line.startswith(section_prefix))
    header = next(i for i in range(section, len(lines)) if lines[i].startswith(header_prefix))
    names: set[str] = set()
    for line in lines[header + 2:]:
        if not line.startswith("|"):
            break
        first_cell = re.sub(r"\([^)]*\)", "", line.split("|")[1])
        names.update(re.findall(r"`([a-z_]+)`", first_cell))
    return names


MESSAGE_TYPES = contract_table_names("## Messages v2", "| Message")
CATALOGUE = contract_table_names("## Codes du protocole v2", "| Code")


class SpecTables(unittest.TestCase):
    def test_the_tables_are_read(self):
        self.assertEqual(len(MESSAGE_TYPES), 16, MESSAGE_TYPES)
        self.assertLessEqual({"hello", "welcome", "command_result", "error"}, MESSAGE_TYPES)
        self.assertLessEqual({"invalid_message", "message_too_large", "unsupported_version",
                              "nothing_to_serve"}, CATALOGUE)


class ValidFixtures(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.messages = load_directory("valid")

    def test_each_is_a_v2_message_of_the_spec_table(self):
        for name, message in self.messages.items():
            with self.subTest(name):
                self.assertEqual(message["protocol_version"], 2)
                self.assertIn(message["type"], MESSAGE_TYPES)

    def test_every_message_of_the_table_has_a_fixture(self):
        covered = {message["type"] for message in self.messages.values()}
        self.assertEqual(MESSAGE_TYPES - covered, set())

    def test_records_stay_under_their_ceilings(self):
        # `state` et `state_ack` portent une seule surface : le message entier est l'état.
        for name, message in self.messages.items():
            with self.subTest(name):
                self.assertLessEqual(size(message), FRAME_MAX)
                envelope = {key: value for key, value in message.items() if key != "surfaces"}
                self.assertLessEqual(size(envelope), STATE_MAX if message["type"] in SINGLE_SURFACE
                                     else ENVELOPE_MAX)
                for surface in message.get("surfaces", []):
                    if message["type"] in SURFACE_CEILING:
                        self.assertLessEqual(size(surface), SURFACE_CEILING[message["type"]])

    def test_every_field_respects_the_bounds_of_the_spec(self):
        for name, message in self.messages.items():
            with self.subTest(name):
                self.assertEqual(field_violations(message), [])

    def test_the_limit_fixtures_really_sit_at_the_limits(self):
        hello = self.messages["hello_surface_at_limit.json"]
        surface = hello["surfaces"][0]
        self.assertEqual(len(surface["capabilities"]), CAPABILITIES_MAX)
        self.assertEqual({len(name) for name in surface["capabilities"]}, {CAPABILITY_NAME_MAX})
        for field in ("application_version", "build_id"):
            self.assertEqual(len(hello[field].encode()), VERSION_MAX_BYTES, field)
        self.assertEqual(len(surface["screen_token"]), 200)
        self.assertEqual(len(hello["enrolment_token"]), 200)
        self.assertEqual(len(surface["output"]), 100)
        self.assertEqual(surface["applied_revision"], 2 ** 53 - 1)
        url = self.messages["state_url_at_limit.json"]["content"]["url"]
        self.assertEqual(len(url.encode()), URL_MAX_BYTES)
        self.assertLess(len(url), URL_MAX_BYTES, "la borne porte sur les octets, pas les caractères")

    def test_sixteen_surfaces_at_the_limits_fit_in_a_frame(self):
        hello = self.messages["hello_surface_at_limit.json"]
        full_hello = {**hello, "surfaces": hello["surfaces"] * DOCKER_SURFACES_MAX}
        self.assertLessEqual(size(full_hello), HELLO_16_SURFACES_MAX)
        state = self.messages["state_url_at_limit.json"]
        record = {key: value for key, value in state.items() if key not in ("protocol_version", "type")}
        snapshot = {"protocol_version": 2, "type": "snapshot",
                    "surfaces": [record] * DOCKER_SURFACES_MAX}
        self.assertLessEqual(size(snapshot), SNAPSHOT_16_SURFACES_MAX)
        self.assertLessEqual(SNAPSHOT_16_SURFACES_MAX, FRAME_MAX)


def first_surface(message: dict) -> dict:
    return message["surfaces"][0]


def set_capabilities(names):
    return lambda message: first_surface(message).update(capabilities=names)


def set_revision(value):
    return lambda message: first_surface(message).update(applied_revision=value)


# Une violation de champ glissée dans une fixture valide : le contrôle ci-dessus ne doit pas être vide.
FIELD_VIOLATIONS = {
    "capacité de 65 caractères": ("hello_web.json", set_capabilities(["x" * 65])),
    "capacité non ASCII": ("hello_web.json", set_capabilities(["é"])),
    "capacité qui n'est pas une chaîne": ("hello_web.json", set_capabilities([1])),
    "33 capacités": ("hello_web.json", set_capabilities(["c"] * 33)),
    "révision 2**53": ("hello_web.json", set_revision(2 ** 53)),
    "révision booléenne": ("hello_web.json", set_revision(True)),
    "révision négative": ("hello_web.json", set_revision(-1)),
    "révision décimale": ("hello_web.json", set_revision(1.5)),
    "révision d'état 2**53": ("state.json", lambda message: message.update(revision=2 ** 53)),
    "révision cible négative": ("command.json", lambda message: message.update(target_revision=-1)),
    "build_id de 101 octets": ("hello_web.json", lambda message: message.update(build_id="é" * 51)),
    "URL de 4097 octets": ("state_url_at_limit.json",
                           lambda message: message["content"].update(url=message["content"]["url"] + "é")),
    "sortie vide": ("hello_web.json", lambda message: first_surface(message).update(output="")),
}


class FieldRules(unittest.TestCase):
    def test_each_violation_is_detected(self):
        for label, (fixture, violate) in FIELD_VIOLATIONS.items():
            with self.subTest(label):
                message = strict_loads((FIXTURES / "valid" / fixture).read_text(encoding="utf-8"))
                self.assertEqual(field_violations(message), [])
                violate(message)
                self.assertNotEqual(field_violations(message), [])


# Une ligne par fixture JSON invalide : vrai quand la règle est bien enfreinte.
BROKEN_RULE = {
    "hello_major_unknown.json": lambda m: m["protocol_version"] == 3,
    "hello_version_string.json": lambda m: m["protocol_version"] == "2",
    "type_unknown.json": lambda m: m["type"] not in MESSAGE_TYPES,
    "type_wrong_direction.json": lambda m: m["type"] == "welcome",
    "type_not_a_string.json": lambda m: not isinstance(m["type"], str),
    "hello_surfaces_not_array.json": lambda m: not isinstance(m["surfaces"], list),
    "hello_docker_17_surfaces.json":
        lambda m: m["client_kind"] == "docker" and len(m["surfaces"]) > DOCKER_SURFACES_MAX,
    "hello_web_two_surfaces.json":
        lambda m: m["client_kind"] == "web" and len(m["surfaces"]) == 2,
    "hello_docker_no_surface.json": lambda m: m["client_kind"] == "docker" and m["surfaces"] == [],
    "hello_client_kind_unknown.json": lambda m: m["client_kind"] not in ("web", "docker"),
    "hello_33_capabilities.json":
        lambda m: len(first_surface(m)["capabilities"]) > CAPABILITIES_MAX,
    "hello_capability_65_characters.json":
        lambda m: any(len(name) > CAPABILITY_NAME_MAX for name in first_surface(m)["capabilities"]),
    "hello_capability_not_ascii.json":
        lambda m: not all(name.isascii() for name in first_surface(m)["capabilities"]),
    "hello_build_id_multibyte_over_100_bytes.json":
        lambda m: len(m["build_id"]) <= VERSION_MAX_BYTES < len(m["build_id"].encode()),
    "hello_applied_revision_boolean.json":
        lambda m: isinstance(first_surface(m)["applied_revision"], bool),
    "hello_surface_over_3kib.json": lambda m: size(first_surface(m)) > ANNOUNCEMENT_MAX,
    "snapshot_surface_over_5kib.json": lambda m: size(first_surface(m)) > STATE_MAX,
    "state_url_over_4096_bytes.json": lambda m: len(m["content"]["url"].encode()) > URL_MAX_BYTES,
}


class InvalidFixtures(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.expected = json.loads((FIXTURES / "invalid" / "expected_errors.json")
                                  .read_text(encoding="utf-8"))
        cls.files = sorted(path.name for path in (FIXTURES / "invalid").iterdir()
                           if path.suffix in (".json", ".raw") and path.name != "expected_errors.json")

    def test_every_fixture_has_exactly_one_expectation(self):
        self.assertEqual(sorted(self.expected), self.files)

    def test_each_expected_code_is_in_the_spec_catalogue(self):
        for name, expectation in self.expected.items():
            with self.subTest(name):
                self.assertIn(expectation["code"], CATALOGUE)
                self.assertIn(expectation["rejected_by"], ("controller", "client"))
                self.assertTrue(expectation["rule"])

    def test_each_json_fixture_breaks_the_rule_it_illustrates(self):
        json_files = {name for name in self.files if name.endswith(".json")}
        self.assertEqual(set(BROKEN_RULE), json_files)
        for name, broken in BROKEN_RULE.items():
            with self.subTest(name):
                message = strict_loads((FIXTURES / "invalid" / name).read_text(encoding="utf-8"))
                self.assertTrue(broken(message))

    def test_raw_fixtures_are_refused_by_a_strict_parser(self):
        raw_files = [name for name in self.files if name.endswith(".raw")]
        self.assertTrue(raw_files)
        for name in raw_files:
            with self.subTest(name):
                with self.assertRaises(ValueError):
                    strict_loads((FIXTURES / "invalid" / name).read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
