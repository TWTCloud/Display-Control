"""Hub logic without sockets: enrolment, authentication and pushes, through a recording link."""

import shutil
import sqlite3
import tempfile
import unittest
import uuid
from contextlib import closing, contextmanager
from pathlib import Path
from unittest.mock import patch

from display_control.common import DisplayError
from display_control.remote import CODE_ALPHABET, ENROLMENT_TOKEN_SECONDS, Hello, ProtocolError
from display_control.remote_hub import RemoteHub
from display_control.restore import restore_invalidate
from display_control.security import token_hash
from display_control.server import Controller
from support import Clock, FakeLink

PUBLIC_URL = "https://display.example.test"
IP = "203.0.113.5"


def hello(outputs=("VGA-1",), tokens=None, enrolment="", agent_id=None, hostname="screen-1"):
    return Hello(agent_id or str(uuid.uuid4()), hostname, tuple(outputs), dict(tokens or {}),
                 enrolment)


class HubCase(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.clock = Clock(1000.0)
        self.controller = Controller(Path(self.temporary.name), "https://10.0.0.1:8780",
                                     "00" * 32, clock=self.clock)
        self.hub = RemoteHub(self.controller, PUBLIC_URL)
        self.controller.remote = self.hub
        self.origin = self.controller.origin_workspace()

    def enrol(self, outputs=("VGA-1",), agent_id=None, hostname="screen-1"):
        """A new link enrolled with a fresh token: returns (link, hello)."""
        link = FakeLink()
        message = hello(outputs, enrolment=self.hub.create_enrolment_token(self.origin),
                        agent_id=agent_id, hostname=hostname)
        self.assertEqual(self.hub.accept(link, IP, message), 0)
        return link, message

    def screens(self, link):
        return link.of_type("enrolled")[-1]["screens"]

    def ident(self, output="VGA-1"):
        return next(row["id"] for row in self.controller.rows(self.origin)
                    if row["display_id"] == output)


class SchemaTests(HubCase):
    def test_remote_columns_exist_and_a_lan_row_stays_lan(self):
        with self.controller._db() as db:
            columns = {row[1] for row in db.execute("PRAGMA table_info(displays)")}
            db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,"
                       "ticket,state,workspace_id) VALUES ('a','https://x','f','VGA-1','l','t',"
                       "'paired',?)", (self.origin,))
        self.assertTrue({"transport", "screen_token_hash", "agent_id", "last_seen"} <= columns)
        self.assertEqual(self.controller.row(self.origin, "a")["transport"], "lan")

    def test_opening_the_same_database_twice_is_harmless(self):
        Controller(Path(self.temporary.name), "https://10.0.0.1:8780", "00" * 32,
                   clock=self.clock)


class TokenEnrolmentTests(HubCase):
    def test_a_token_creates_one_remote_display_per_output(self):
        link, _ = self.enrol(["VGA-1", "HDMI-1"])
        screens = self.screens(link)
        self.assertEqual([screen["output"] for screen in screens], ["VGA-1", "HDMI-1"])
        self.assertEqual([kind for kind, _ in link.sent],
                         ["welcome", "enrolled", "state", "state"])
        self.assertEqual(link.of_type("welcome")[0]["heartbeat_seconds"], 20)
        row = self.controller.row(self.origin, self.ident("VGA-1"))
        self.assertEqual((row["transport"], row["state"], row["label"], row["agent_url"]),
                         ("remote", "paired", "screen-1 · VGA-1", ""))
        self.assertEqual(screens[0]["success_url"],
                         f"{PUBLIC_URL}/pairing/success/{row['ticket']}")
        self.assertTrue(self.hub.online(row["id"]))

    def test_tokens_and_screen_tokens_are_stored_hashed(self):
        token = self.hub.create_enrolment_token(self.origin)
        with self.controller._db() as db:
            stored = [row[0] for row in db.execute("SELECT id_hash FROM enrolment_tokens")]
        self.assertEqual(stored, [token_hash(token)])
        link = FakeLink()
        self.hub.accept(link, IP, hello(enrolment=token))
        screen_token = self.screens(link)[0]["screen_token"]
        self.assertEqual(self.controller.row(self.origin, self.ident())["screen_token_hash"],
                         token_hash(screen_token))

    def test_a_token_works_once(self):
        token = self.hub.create_enrolment_token(self.origin)
        first, second = FakeLink(), FakeLink()
        self.assertEqual(self.hub.accept(first, IP, hello(enrolment=token)), 0)
        self.assertEqual(self.hub.accept(second, IP, hello(enrolment=token)), 1)
        self.assertEqual(second.of_type("error"), [{"code": "enrolment_token_invalid"}])
        self.assertEqual(len(self.controller.rows(self.origin)), 1)

    def test_an_expired_token_is_refused(self):
        token = self.hub.create_enrolment_token(self.origin)
        self.clock.now += ENROLMENT_TOKEN_SECONDS + 1
        link = FakeLink()
        self.assertEqual(self.hub.accept(link, IP, hello(enrolment=token)), 1)
        self.assertEqual(self.controller.rows(self.origin), [])

    def test_an_unknown_token_is_refused(self):
        self.assertEqual(self.hub.accept(FakeLink(), IP, hello(enrolment="made-up")), 1)

    def test_ten_valid_tokens_at_most(self):
        for _ in range(10):
            self.hub.create_enrolment_token(self.origin)
        with self.assertRaises(DisplayError) as raised:
            self.hub.create_enrolment_token(self.origin)
        self.assertEqual(raised.exception.code, "too_many_enrolment_tokens")
        self.clock.now += ENROLMENT_TOKEN_SECONDS + 1
        self.hub.create_enrolment_token(self.origin)

    def test_enrolling_again_replaces_the_display_of_the_same_agent_and_output(self):
        agent_id = str(uuid.uuid4())
        first, _ = self.enrol(agent_id=agent_id)
        old = self.ident()
        second, _ = self.enrol(agent_id=agent_id)
        self.assertEqual(len(self.controller.rows(self.origin)), 1)
        self.assertNotEqual(self.ident(), old)
        self.assertEqual(first.closed_with, "replaced")
        self.assertFalse(self.hub.online(old))


class ScreenTokenTests(HubCase):
    def test_a_screen_token_reconnects_and_receives_the_current_state(self):
        link, _ = self.enrol()
        token = self.screens(link)[0]["screen_token"]
        second = FakeLink()
        self.assertEqual(self.hub.accept(second, IP, hello(tokens={"VGA-1": token})), 0)
        self.assertEqual(second.of_type("state"),
                         [{"output": "VGA-1", "revision": 0, "url": "", "power": "on"}])
        self.assertEqual(link.closed_with, "replaced")
        self.assertTrue(self.hub.online(self.ident()))

    def test_an_unknown_screen_token_is_told_it_is_revoked(self):
        link = FakeLink()
        self.assertEqual(self.hub.accept(link, IP, hello(tokens={"VGA-1": "made-up"})), 1)
        self.assertEqual(link.of_type("revoked"), [{"output": "VGA-1"}])
        self.assertEqual(link.of_type("state"), [])

    def test_a_screen_token_belongs_to_its_own_output(self):
        link, _ = self.enrol(["VGA-1", "HDMI-1"])
        vga = self.screens(link)[0]["screen_token"]
        intruder = FakeLink()
        self.assertEqual(self.hub.accept(intruder, IP, hello(["HDMI-1"], {"HDMI-1": vga})), 1)
        self.assertEqual(intruder.of_type("revoked"), [{"output": "HDMI-1"}])

    def test_hello_always_starts_with_welcome(self):
        link = FakeLink()
        self.hub.accept(link, IP, hello())
        self.assertEqual(link.sent[0][0], "welcome")


class PresenceTests(HubCase):
    def test_a_display_is_offline_after_sixty_silent_seconds(self):
        link, _ = self.enrol()
        ident = self.ident()
        self.clock.now += 61
        self.assertFalse(self.hub.online(ident))
        self.hub.heartbeat(link)
        self.assertTrue(self.hub.online(ident))
        self.assertEqual(link.of_type("heartbeat_ack"), [{}])
        self.assertEqual(self.controller.row(self.origin, ident)["last_seen"], 1061)

    def test_heartbeats_are_written_to_the_database_at_most_every_five_seconds(self):
        link, _ = self.enrol()
        ident = self.ident()
        self.clock.now += 2
        self.hub.heartbeat(link)
        self.assertEqual(self.controller.row(self.origin, ident)["last_seen"], 1000)
        self.clock.now += 4
        self.hub.heartbeat(link)
        self.assertEqual(self.controller.row(self.origin, ident)["last_seen"], 1006)
        self.clock.now += 59
        self.assertTrue(self.hub.online(ident))

    def test_presence_stays_exact_between_two_database_writes(self):
        link, _ = self.enrol()
        ident = self.ident()
        self.clock.now += 50
        self.hub.heartbeat(link)
        self.clock.now += 1
        self.hub.heartbeat(link)
        self.clock.now += 59
        self.assertTrue(self.hub.online(ident))
        self.clock.now += 2
        self.assertFalse(self.hub.online(ident))

    def test_a_closed_connection_is_offline_at_once(self):
        link, _ = self.enrol()
        self.hub.disconnect(link)
        self.assertFalse(self.hub.online(self.ident()))


class HasWorkTests(HubCase):
    def test_a_link_has_work_only_with_an_attached_output_or_a_pending_request(self):
        empty, bad, waiting = FakeLink(), FakeLink(), FakeLink()
        self.hub.accept(empty, IP, hello(outputs=()))
        self.hub.accept(bad, IP, hello(tokens={"VGA-1": "made-up"}))
        self.hub.accept(waiting, IP, hello())
        enrolled, _ = self.enrol(["HDMI-1"])
        self.assertEqual([self.hub.has_work(link) for link in (empty, bad, waiting, enrolled)],
                         [False, False, True, True])
        self.hub.disconnect(waiting)
        self.assertFalse(self.hub.has_work(waiting))


class CodeEnrolmentTests(HubCase):
    def connect_without_credentials(self, outputs=("VGA-1",), ip=IP, hostname="screen-1"):
        link = FakeLink()
        self.hub.accept(link, ip, hello(outputs, hostname=hostname))
        return link

    def test_a_hello_without_credentials_gets_one_code_per_output(self):
        link = self.connect_without_credentials(["VGA-1", "HDMI-1"])
        codes = link.of_type("code")
        self.assertEqual([item["output"] for item in codes], ["VGA-1", "HDMI-1"])
        for item in codes:
            self.assertEqual(len(item["code"]), 8)
            self.assertTrue(set(item["code"]) <= set(CODE_ALPHABET))
            self.assertEqual(item["expires_at"], 1600)
        self.assertEqual(self.controller.rows(self.origin), [])

    def test_a_refused_token_falls_back_to_a_code(self):
        link = FakeLink()
        self.assertEqual(self.hub.accept(link, IP, hello(enrolment="made-up")), 1)
        self.assertEqual(len(link.of_type("code")), 1)

    def test_the_code_can_be_typed_the_way_people_type_it(self):
        code = self.connect_without_credentials().of_type("code")[0]["code"]
        typed = " " + code[:4].lower() + "-" + code[4:].lower() + " "
        pending = self.hub.find_request(typed)
        self.assertEqual((pending.hostname, pending.output, pending.ip), ("screen-1", "VGA-1", IP))

    def test_claiming_creates_the_display_and_answers_the_waiting_agent(self):
        link = self.connect_without_credentials(hostname="salon")
        code = link.of_type("code")[0]["code"]
        row = self.hub.claim(self.origin, code)
        self.assertEqual((row["transport"], row["display_id"], row["label"]),
                         ("remote", "VGA-1", "salon · VGA-1"))
        self.assertEqual(link.of_type("enrolled")[0]["screens"][0]["output"], "VGA-1")
        self.assertEqual(link.of_type("state")[-1]["output"], "VGA-1")
        self.assertTrue(self.hub.online(row["id"]))
        with self.assertRaises(DisplayError) as raised:
            self.hub.claim(self.origin, code)
        self.assertEqual(raised.exception.code, "invalid_enrolment_code")

    def test_an_unknown_code_is_refused(self):
        with self.assertRaises(DisplayError) as raised:
            self.hub.claim(self.origin, "ABCDEFGH")
        self.assertEqual((raised.exception.code, raised.exception.status),
                         ("invalid_enrolment_code", 403))

    def test_an_expired_code_is_renewed_on_the_next_heartbeat(self):
        link = self.connect_without_credentials()
        code = link.of_type("code")[0]["code"]
        self.clock.now += 601
        self.assertIsNone(self.hub.find_request(code))
        self.hub.heartbeat(link)
        renewed = link.of_type("code")[-1]
        self.assertNotEqual(renewed["code"], code)
        self.assertEqual(renewed["expires_at"], 1601 + 600)
        self.assertIsNotNone(self.hub.find_request(renewed["code"]))
        self.assertIsNone(self.hub.find_request(code))

    def test_a_request_dies_with_its_connection(self):
        link = self.connect_without_credentials()
        code = link.of_type("code")[0]["code"]
        self.hub.disconnect(link)
        self.assertIsNone(self.hub.find_request(code))

    def test_five_pending_requests_per_address(self):
        link = FakeLink()
        with self.assertRaises(ProtocolError) as raised:
            self.hub.accept(link, IP, hello([f"O{index}" for index in range(6)]))
        self.assertEqual(raised.exception.code, "too_many_pending")
        self.assertEqual(len(link.of_type("code")), 5)

    def test_refusals_are_counted_on_the_link_even_when_accept_then_raises(self):
        self.hub.accept(FakeLink(), IP, hello([f"O{index}" for index in range(5)]))
        link = FakeLink()
        with self.assertRaises(ProtocolError):
            self.hub.accept(link, IP, hello(["VGA-1", "VGA-2"], tokens={"VGA-1": "made-up"}))
        self.assertEqual(link.refused, 1)

    def test_a_refused_enrolment_token_is_counted_when_the_code_request_is_refused(self):
        self.hub.accept(FakeLink(), IP, hello([f"O{index}" for index in range(5)]))
        link = FakeLink()
        with self.assertRaises(ProtocolError):
            self.hub.accept(link, IP, hello(["VGA-1"], enrolment="not-a-token"))
        self.assertEqual(link.refused, 1)

    def test_twenty_pending_requests_overall(self):
        for index in range(4):
            self.hub.accept(FakeLink(), f"203.0.113.{index}",
                            hello([f"O{number}" for number in range(5)]))
        with self.assertRaises(ProtocolError) as raised:
            self.hub.accept(FakeLink(), "203.0.113.99", hello(["VGA-1"]))
        self.assertEqual(raised.exception.code, "too_many_pending")


class CommandTests(HubCase):
    def setUp(self):
        super().setUp()
        self.link, _ = self.enrol()
        self.ident = self.controller.rows(self.origin)[0]["id"]
        self.link.sent.clear()

    def test_a_url_is_durable_and_pushed_at_once(self):
        result = self.controller.command(self.origin, self.ident, "url", "https://example.org/")
        self.assertEqual(result, {"status": "sent", "revision": 1})
        self.assertEqual(self.link.of_type("state"), [
            {"output": "VGA-1", "revision": 1, "url": "https://example.org/", "power": "on"}])
        self.assertEqual(self.controller.row(self.origin, self.ident)["url"],
                         "https://example.org/")

    def test_a_command_to_an_offline_display_is_kept_and_delivered_on_reconnection(self):
        self.hub.disconnect(self.link)
        self.assertEqual(self.controller.command(self.origin, self.ident, "power", "off"),
                         {"status": "queued", "revision": 1})
        self.controller.command(self.origin, self.ident, "url", "https://example.org/")
        with self.controller._db() as db:
            db.execute("UPDATE displays SET screen_token_hash=? WHERE id=?",
                       (token_hash("known"), self.ident))
        back = FakeLink()
        self.hub.accept(back, IP, hello(tokens={"VGA-1": "known"}))
        self.assertEqual(back.of_type("state"), [
            {"output": "VGA-1", "revision": 2, "url": "https://example.org/", "power": "off"}])

    def test_invalid_values_are_refused(self):
        for action, value, code in (("url", "ftp://example.org", "invalid_url"),
                                    ("url", "https://user:pw@example.org/",
                                     "url_credentials_forbidden"),
                                    ("power", "standby", "invalid_power"),
                                    ("reboot", "", "unknown_action")):
            with self.subTest(action=action, value=value), self.assertRaises(DisplayError) as raised:
                self.controller.command(self.origin, self.ident, action, value)
            self.assertEqual(raised.exception.code, code)
        self.assertEqual(self.controller.row(self.origin, self.ident)["revision"], 0)

    def test_refresh_goes_to_an_online_display_without_changing_the_revision(self):
        self.assertEqual(self.controller.command(self.origin, self.ident, "refresh"),
                         {"status": "sent"})
        (command,) = self.link.of_type("command")
        self.assertEqual((command["output"], command["action"]), ("VGA-1", "refresh"))
        self.assertEqual(len(command["command_id"]), 36)
        self.assertEqual(self.controller.row(self.origin, self.ident)["revision"], 0)

    def test_refresh_is_refused_offline_and_when_the_screen_is_off(self):
        self.controller.command(self.origin, self.ident, "power", "off")
        with self.assertRaises(DisplayError) as raised:
            self.controller.command(self.origin, self.ident, "refresh")
        self.assertEqual(raised.exception.code, "display_off")
        self.controller.command(self.origin, self.ident, "power", "on")
        self.clock.now += 61
        with self.assertRaises(DisplayError) as raised:
            self.controller.command(self.origin, self.ident, "refresh")
        self.assertEqual(raised.exception.code, "display_offline")

    def test_an_ack_marks_the_revision_applied_and_a_failure_is_recorded(self):
        self.controller.command(self.origin, self.ident, "url", "https://example.org/")
        self.assertEqual(self.hub.applied(self.origin, self.ident), 0)
        self.hub.handle(self.link, {"type": "ack", "output": "VGA-1", "revision": 1,
                                    "command_id": None, "status": "applied"})
        self.assertEqual(self.hub.applied(self.origin, self.ident), 1)
        self.hub.handle(self.link, {"type": "ack", "output": "VGA-1", "revision": 1,
                                    "command_id": None, "status": "failed",
                                    "error": "display_command_failed"})
        self.assertEqual(self.controller.row(self.origin, self.ident)["last_error"],
                         "display_command_failed")

    def ack(self, revision, status="applied", error=""):
        self.hub.handle(self.link, {"type": "ack", "output": "VGA-1", "revision": revision,
                                    "command_id": None, "status": status, "error": error})

    def test_an_ack_for_a_revision_never_pushed_is_ignored(self):
        self.controller.command(self.origin, self.ident, "url", "https://example.org/")
        self.ack(6)
        self.ack(6, "failed", "forged")
        self.assertEqual(self.hub.applied(self.origin, self.ident), 0)
        self.assertEqual(self.controller.row(self.origin, self.ident)["last_error"], "")
        self.ack(1)
        self.assertEqual(self.hub.applied(self.origin, self.ident), 1)

    def test_a_late_ack_never_moves_the_applied_revision_backwards(self):
        self.controller.command(self.origin, self.ident, "url", "https://a.example.org/")
        self.controller.command(self.origin, self.ident, "url", "https://b.example.org/")
        self.ack(2)
        self.ack(1)
        self.assertEqual(self.hub.applied(self.origin, self.ident), 2)

    def test_an_ack_for_another_output_is_ignored(self):
        self.hub.handle(self.link, {"type": "ack", "output": "HDMI-9", "revision": 5,
                                    "command_id": None, "status": "applied"})
        self.assertEqual(self.hub.applied(self.origin, self.ident), 0)

    def test_a_second_hello_or_an_unknown_message_is_a_protocol_error(self):
        with self.assertRaises(ProtocolError):
            self.hub.handle(self.link, {"type": "hello"})

    def test_revoking_deletes_the_display_and_tells_the_agent(self):
        self.controller.revoke(self.origin, self.ident)
        self.assertEqual(self.controller.rows(self.origin), [])
        self.assertEqual(self.link.of_type("revoked"), [{"output": "VGA-1"}])
        self.assertFalse(self.hub.online(self.ident))


class StateReceiptTests(HubCase):
    def setUp(self):
        super().setUp()
        self.link, _ = self.enrol()
        self.surface = self.ident()

    def ack(self, revision, *, link=None, output="VGA-1", status="applied", error=""):
        self.hub.handle(link or self.link, {"type": "ack", "output": output,
            "revision": revision, "command_id": None, "status": status, "error": error})

    def test_state_ack_is_durable_across_hub_restart(self):
        self.controller.command(self.origin, self.surface, "url", "https://content.example.test/")
        self.ack(1)
        self.assertEqual(self.controller.row(self.origin, self.surface)["applied_revision"], 1)
        controller = Controller(Path(self.temporary.name), "https://10.0.0.1:8780",
                                "00" * 32, clock=self.clock)
        restarted = RemoteHub(controller, PUBLIC_URL)
        self.assertEqual(restarted.applied(self.origin, self.surface), 1)
        self.assertFalse(restarted.online(self.surface))

    def test_old_state_ack_cannot_regress_persisted_revision_after_restart(self):
        self.controller.command(self.origin, self.surface, "url", "https://first.example.test/")
        self.controller.command(self.origin, self.surface, "url", "https://second.example.test/")
        self.ack(2)
        token = self.screens(self.link)[0]["screen_token"]
        self.hub = RemoteHub(self.controller, PUBLIC_URL)
        self.controller.remote = self.hub
        self.link = FakeLink()
        self.hub.accept(self.link, IP, hello(tokens={"VGA-1": token}))
        self.ack(1)
        self.assertEqual(self.controller.row(self.origin, self.surface)["applied_revision"], 2)

    def test_an_old_failure_cannot_replace_the_current_state_error(self):
        self.controller.command(self.origin, self.surface, "url", "https://first.example.test/")
        self.controller.command(self.origin, self.surface, "url", "https://second.example.test/")
        self.ack(2, status="failed", error="current_failure")
        self.ack(1, status="failed", error="old_failure")
        self.assertEqual(self.controller.row(self.origin, self.surface)["last_error"], "current_failure")

    def test_success_on_reconnection_clears_the_error_of_the_same_state_revision(self):
        self.controller.command(self.origin, self.surface, "url", "https://content.example.test/")
        self.ack(1, status="failed", error="temporary_failure")
        replacement = FakeLink()
        self.hub.accept(replacement, IP, hello(tokens={
            "VGA-1": self.screens(self.link)[0]["screen_token"]}))
        self.ack(1, link=replacement)
        row = self.controller.row(self.origin, self.surface)
        self.assertEqual((row["applied_revision"], row["last_error"]), (1, ""))

    def test_old_success_does_not_clear_the_current_state_error(self):
        self.controller.command(self.origin, self.surface, "url", "https://first.example.test/")
        self.controller.command(self.origin, self.surface, "url", "https://second.example.test/")
        self.ack(2, status="failed", error="current_failure")
        self.ack(1)
        row = self.controller.row(self.origin, self.surface)
        self.assertEqual((row["applied_revision"], row["last_error"]), (1, "current_failure"))

    def test_replaced_link_cannot_ack_state_even_with_its_old_output_mapping(self):
        self.controller.command(self.origin, self.surface, "url", "https://content.example.test/")
        replacement = FakeLink()
        self.hub.accept(replacement, IP, hello(tokens={
            "VGA-1": self.screens(self.link)[0]["screen_token"]}))
        self.ack(1)
        self.ack(1, status="failed", error="stale_link")
        row = self.controller.row(self.origin, self.surface)
        self.assertEqual((row["applied_revision"], row["last_error"]), (0, ""))
        self.ack(1, link=replacement)
        self.assertEqual(self.controller.row(self.origin, self.surface)["applied_revision"], 1)

    def test_a_replacement_cannot_ack_state_that_was_only_pushed_to_the_old_link(self):
        self.controller.command(self.origin, self.surface, "url", "https://content.example.test/")
        replacement = FakeLink()
        send = replacement.send

        def reject_state(kind, **fields):
            if kind == "state":
                raise OSError("test state send failed")
            send(kind, **fields)

        with patch.object(replacement, "send", side_effect=reject_state):
            with self.assertRaises(OSError):
                self.hub.accept(replacement, IP, hello(tokens={
                    "VGA-1": self.screens(self.link)[0]["screen_token"]}))
        self.ack(1, link=replacement)
        self.ack(1, link=replacement, status="failed", error="never_pushed")
        row = self.controller.row(self.origin, self.surface)
        self.assertEqual((row["applied_revision"], row["last_error"]), (0, ""))

    def test_applied_is_owned_and_accepts_only_a_remote_surface(self):
        with self.controller._db() as db:
            db.execute("INSERT INTO workspaces VALUES ('other',1,0)")
            db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,"
                       "ticket,state,workspace_id) VALUES ('lan','https://x','f','VGA-1','l','t',"
                       "'paired',?)", (self.origin,))
        for workspace, surface in (("other", self.surface), (self.origin, "missing"),
                                   (self.origin, "lan")):
            with self.subTest(workspace=workspace, surface=surface):
                with self.assertRaises(DisplayError) as raised:
                    self.hub.applied(workspace, surface)
                self.assertEqual((raised.exception.code, raised.exception.status), ("unknown_display", 404))


class RefreshReceiptTests(HubCase):
    def setUp(self):
        super().setUp()
        self.link, self.message = self.enrol()
        self.surface = self.ident()
        self.token = self.screens(self.link)[0]["screen_token"]
        self.link.sent.clear()

    def commands(self):
        with self.controller._db() as db:
            return [dict(row) for row in db.execute(
                "SELECT * FROM commands WHERE workspace_id=? ORDER BY rowid", (self.origin,))]

    def refresh(self, *, surface=None):
        self.assertEqual(self.controller.command(self.origin, surface or self.surface, "refresh"),
                         {"status": "sent"})
        return self.link.of_type("command")[-1]["command_id"]

    def ack(self, command_id, *, link=None, output="VGA-1", status="applied", error="", revision=0):
        self.hub.handle(link or self.link, {"type": "ack", "output": output,
            "revision": revision, "command_id": command_id, "status": status, "error": error})

    def reconnect(self):
        link = FakeLink()
        self.hub.accept(link, IP, hello(tokens={"VGA-1": self.token}, agent_id=self.message.agent_id))
        return link

    def test_refresh_is_committed_before_send_without_changing_the_v1_frame(self):
        self.controller.command(self.origin, self.surface, "url", "https://content.example.test/")
        observed = []
        send = self.link.send

        def observe(kind, **fields):
            if kind == "command":
                # This opens a separate connection, so an uncommitted row is invisible.
                rows = self.commands()
                self.assertEqual(len(rows), 1)
                observed.append(rows[0])
            send(kind, **fields)

        with patch.object(self.link, "send", side_effect=observe):
            command_id = self.refresh()
        (stored,) = observed
        self.assertEqual((stored["surface_id"], stored["workspace_id"], stored["command_id"],
                          stored["action"], stored["target_revision"], stored["generation"],
                          stored["status"], stored["created_at"], stored["expires_at"],
                          stored["result_at"], stored["error"]),
                         (self.surface, self.origin, command_id, "refresh", 1, 2,
                          "unknown", 1000, 1090, None, ""))
        self.assertEqual(str(uuid.UUID(stored["instance"])), stored["instance"])
        self.assertNotEqual(stored["instance"], self.message.agent_id)
        self.assertEqual(self.link.of_type("command"), [{"output": "VGA-1",
            "command_id": command_id, "action": "refresh"}])
        row = self.controller.row(self.origin, self.surface)
        self.assertEqual((row["revision"], row["applied_revision"]), (1, 0))

    def test_a_failed_insert_cannot_send_a_refresh(self):
        with self.controller._db() as db:
            db.execute("CREATE TRIGGER refuse_refresh BEFORE INSERT ON commands "
                       "BEGIN SELECT RAISE(ABORT,'test write failure'); END")
        with self.assertRaises(sqlite3.Error):
            self.controller.command(self.origin, self.surface, "refresh")
        self.assertEqual(self.commands(), [])
        self.assertEqual(self.link.of_type("command"), [])
        self.assertTrue(self.hub.online(self.surface))

    def test_a_failed_commit_rolls_back_the_refresh_without_sending(self):
        with self.controller._db() as db:
            db.execute("CREATE TABLE commit_parent (id TEXT PRIMARY KEY)")
            db.execute("CREATE TABLE commit_child (id TEXT REFERENCES commit_parent(id) "
                       "DEFERRABLE INITIALLY DEFERRED)")
            db.execute("CREATE TRIGGER refuse_commit AFTER INSERT ON commands "
                       "BEGIN INSERT INTO commit_child VALUES (NEW.command_id); END")
        connect = self.controller._db

        @contextmanager
        def enforce_foreign_keys():
            with connect() as db:
                db.execute("PRAGMA foreign_keys=ON")
                yield db

        # The INSERT succeeds with a deferred constraint; SQLite itself refuses COMMIT.
        with patch.object(self.controller, "_db", enforce_foreign_keys):
            with self.assertRaises(sqlite3.IntegrityError) as raised:
                self.controller.command(self.origin, self.surface, "refresh")
        self.assertIn("FOREIGN KEY", str(raised.exception))
        self.assertEqual(self.commands(), [])
        self.assertEqual(self.link.of_type("command"), [])
        self.assertEqual(self.link.outputs, {"VGA-1": self.surface})

    def test_a_send_failure_keeps_the_committed_result_unknown(self):
        with patch.object(self.link, "send", side_effect=OSError("test closed socket")):
            with self.assertRaises(OSError):
                self.controller.command(self.origin, self.surface, "refresh")
        (stored,) = self.commands()
        self.assertEqual((stored["status"], stored["result_at"]), ("unknown", None))
        self.hub.disconnect(self.link)
        back = self.reconnect()
        self.assertEqual(back.of_type("command"), [])
        self.assertEqual(self.commands(), [stored])

    def test_first_refresh_result_is_durable_and_replays_cannot_change_it(self):
        for first in ("applied", "failed"):
            with self.subTest(first=first):
                command_id = self.refresh()
                self.clock.now += 1
                error = "refresh_failed" if first == "failed" else ""
                self.ack(command_id, status=first, error=error)
                stored = self.commands()[-1]
                self.assertEqual((stored["status"], stored["error"], stored["result_at"]),
                                 (first, error, int(self.clock())))
                self.clock.now += 1
                self.ack(command_id, status=first, error=error)
                self.ack(command_id, status="failed" if first == "applied" else "applied",
                         error="contradictory_replay")
                self.assertEqual(self.commands()[-1], stored)
                restarted = RemoteHub(self.controller, PUBLIC_URL)
                self.assertEqual(restarted.last_refresh(self.origin, self.surface)["status"], first)

    def test_a_refresh_result_never_confirms_state_revision_or_changes_its_error(self):
        self.controller.command(self.origin, self.surface, "url", "https://content.example.test/")
        self.hub.handle(self.link, {"type": "ack", "output": "VGA-1", "revision": 1,
            "command_id": None, "status": "failed", "error": "state_failed"})
        command_id = self.refresh()
        self.ack(command_id, revision=777)
        self.assertEqual(self.commands()[0]["status"], "applied")
        row = self.controller.row(self.origin, self.surface)
        self.assertEqual((row["applied_revision"], row["last_error"]), (0, "state_failed"))

    def test_unknown_uuid_and_wrong_output_do_not_confirm_a_refresh(self):
        command_id = self.refresh()
        self.ack(str(uuid.uuid4()))
        self.ack(command_id, output="HDMI-9")
        self.assertEqual(self.commands()[0]["status"], "unknown")
        self.ack(command_id)
        self.assertEqual(self.commands()[0]["status"], "applied")

    def test_an_authenticated_second_output_cannot_answer_for_the_first(self):
        link, _ = self.enrol(["VGA-1", "HDMI-1"])
        self.surface = link.outputs["VGA-1"]
        self.controller.command(self.origin, self.surface, "refresh")
        command_id = link.of_type("command")[-1]["command_id"]
        self.ack(command_id, link=link, output="HDMI-1")
        self.assertEqual(self.commands()[0]["status"], "unknown")
        self.ack(command_id, link=link)
        self.assertEqual(self.commands()[0]["status"], "applied")

    def test_another_workspace_cannot_answer_for_a_refresh(self):
        command_id = self.refresh()
        with self.controller._db() as db:
            db.execute("INSERT INTO workspaces VALUES ('other',1,0)")
        foreign = FakeLink()
        self.hub.accept(foreign, IP, hello(enrolment=self.hub.create_enrolment_token("other")))
        self.ack(command_id, link=foreign, status="failed", error="foreign_failure")
        self.assertEqual(self.commands()[0]["status"], "unknown")
        self.ack(command_id)
        self.assertEqual(self.commands()[0]["status"], "applied")

    def test_a_command_with_the_wrong_workspace_is_not_correlated_by_surface_alone(self):
        command_id = str(uuid.uuid4())
        with self.controller._db() as db:
            db.execute("INSERT INTO workspaces VALUES ('other',1,0)")
            db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,"
                       "target_revision,generation,instance,status,created_at,expires_at) "
                       "VALUES (?,?,'other','refresh',0,1,?,'unknown',1000,1090)",
                       (self.surface, command_id, self.link.instance))
        self.ack(command_id)
        with self.controller._db() as db:
            row = db.execute("SELECT status,result_at FROM commands WHERE workspace_id='other' "
                             "AND surface_id=? AND command_id=?", (self.surface, command_id)).fetchone()
        self.assertEqual(tuple(row), ("unknown", None))

    def test_the_same_uuid_on_two_surfaces_has_two_independent_results(self):
        link, _ = self.enrol(["VGA-1", "HDMI-1"])
        fixed = uuid.UUID("82a73a0f-4801-40fb-8565-e8a78f518693")
        with patch("display_control.remote_hub.uuid.uuid4", return_value=fixed):
            for output in ("VGA-1", "HDMI-1"):
                self.controller.command(self.origin, link.outputs[output], "refresh")
        self.ack(str(fixed), link=link, output="HDMI-1", status="failed", error="hdmi_failed")
        self.assertEqual([row["status"] for row in self.commands()], ["unknown", "failed"])
        self.ack(str(fixed), link=link)
        self.assertEqual([row["status"] for row in self.commands()], ["applied", "failed"])

    def test_refresh_correlation_expires_after_ninety_seconds(self):
        timely = self.refresh()
        late = self.refresh()
        self.clock.now += 89
        self.ack(timely)
        self.clock.now += 1
        self.ack(late)
        self.assertEqual([(row["status"], row["result_at"]) for row in self.commands()],
                         [("applied", 1089), ("unknown", None)])

    def test_disconnect_and_replacement_never_replay_or_accept_an_old_refresh(self):
        for disconnect in (False, True):
            with self.subTest(disconnect=disconnect):
                command_id = self.refresh()
                old = self.link
                if disconnect:
                    self.hub.disconnect(old)
                self.link = self.reconnect()
                self.assertEqual(self.link.of_type("command"), [])
                self.ack(command_id, link=old)
                self.ack(command_id)
                self.assertEqual(self.commands()[-1]["status"], "unknown")

    def test_restart_keeps_unknown_without_replay_and_rejects_old_ack(self):
        command_id = self.refresh()
        stored = self.commands()[0]
        self.controller = Controller(Path(self.temporary.name), "https://10.0.0.1:8780",
                                     "00" * 32, clock=self.clock)
        self.hub = RemoteHub(self.controller, PUBLIC_URL)
        self.controller.remote = self.hub
        self.ack(command_id)
        self.link = self.reconnect()
        self.assertEqual(self.link.of_type("command"), [])
        self.ack(command_id)
        self.assertEqual(self.commands(), [stored])
        self.assertEqual(self.hub.last_refresh(self.origin, self.surface)["status"], "unknown")

    def test_generation_change_rejects_the_old_connection_result(self):
        command_id = self.refresh()
        with self.controller._db() as db:
            db.execute("UPDATE displays SET generation=generation+1 WHERE id=? AND workspace_id=?",
                       (self.surface, self.origin))
        self.ack(command_id)
        self.assertEqual(self.commands()[0]["status"], "unknown")

    def test_lost_receipt_stays_unknown_and_heartbeats_never_retransmit(self):
        self.refresh()
        before = self.commands()
        for _ in range(6):
            self.clock.now += 20
            self.hub.heartbeat(self.link)
        self.assertTrue(self.hub.online(self.surface))
        self.assertEqual(len(self.link.of_type("command")), 1)
        self.assertEqual(self.commands(), before)
        self.assertEqual(self.hub.last_refresh(self.origin, self.surface)["status"], "unknown")

    def test_account_cleanup_can_commit_before_the_live_link_is_dropped(self):
        command_id = self.refresh()
        with self.controller._write() as db:
            db.execute("DELETE FROM commands WHERE surface_id=? AND workspace_id=?",
                       (self.surface, self.origin))
            db.execute("DELETE FROM displays WHERE id=? AND workspace_id=?",
                       (self.surface, self.origin))
        self.ack(command_id)
        self.hub.handle(self.link, {"type": "ack", "output": "VGA-1", "revision": 0,
            "command_id": None, "status": "applied"})
        with self.hub.lock:
            self.hub._drop(self.surface, workspace_id=self.origin)
        self.assertEqual(self.commands(), [])
        self.assertEqual(self.link.outputs, {})
        self.assertFalse(self.hub.online(self.surface))

    def test_each_click_creates_its_own_command_and_last_refresh_breaks_time_ties(self):
        first = self.refresh()
        second = self.refresh()
        self.assertNotEqual(first, second)
        self.assertEqual(len(self.link.of_type("command")), 2)
        self.ack(first)
        self.assertEqual(self.hub.last_refresh(self.origin, self.surface), {
            "command_id": second, "status": "unknown", "error": "", "created_at": 1000,
            "result_at": None, "target_revision": 0})

    def test_last_refresh_follows_insert_order_if_the_wall_clock_moves_backwards(self):
        first = self.refresh()
        self.ack(first)
        self.clock.now = 999
        second = self.refresh()
        self.assertEqual(self.hub.last_refresh(self.origin, self.surface), {
            "command_id": second, "status": "unknown", "error": "", "created_at": 999,
            "result_at": None, "target_revision": 0})
        restarted = RemoteHub(self.controller, PUBLIC_URL)
        self.assertEqual(restarted.last_refresh(self.origin, self.surface)["command_id"], second)

    def test_last_refresh_is_scoped_to_the_owned_remote_surface_and_action(self):
        self.assertIsNone(self.hub.last_refresh(self.origin, self.surface))
        command_id = self.refresh()
        with self.controller._db() as db:
            db.execute("INSERT INTO workspaces VALUES ('other',1,0)")
            db.execute("INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,"
                       "ticket,state,workspace_id) VALUES ('lan','https://x','f','VGA-1','l','t',"
                       "'paired',?)", (self.origin,))
            db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,"
                       "target_revision,generation,status,created_at,expires_at) "
                       "VALUES (?,?,?,'reload_content',0,1,'applied',2000,2090)",
                       (self.surface, str(uuid.uuid4()), self.origin))
            db.execute("INSERT INTO commands (surface_id,command_id,workspace_id,action,"
                       "target_revision,generation,status,created_at,expires_at) "
                       "VALUES (?,?,?,'refresh',0,1,'failed',3000,3090)",
                       (self.surface, str(uuid.uuid4()), "other"))
        self.assertEqual(self.hub.last_refresh(self.origin, self.surface)["command_id"], command_id)
        for workspace, surface in (("other", self.surface), (self.origin, "missing"),
                                   (self.origin, "lan")):
            with self.subTest(workspace=workspace, surface=surface):
                with self.assertRaises(DisplayError) as raised:
                    self.hub.last_refresh(workspace, surface)
                self.assertEqual((raised.exception.code, raised.exception.status), ("unknown_display", 404))

    def test_offline_or_off_refresh_never_creates_a_command(self):
        self.controller.command(self.origin, self.surface, "power", "off")
        with self.assertRaises(DisplayError):
            self.controller.command(self.origin, self.surface, "refresh")
        self.controller.command(self.origin, self.surface, "power", "on")
        self.hub.disconnect(self.link)
        with self.assertRaises(DisplayError):
            self.controller.command(self.origin, self.surface, "refresh")
        self.assertEqual(self.commands(), [])

    def test_real_restore_preserves_saved_results_and_unknown_without_accepting_old_ack(self):
        known = self.refresh()
        self.ack(known)
        self.clock.now += 1
        unknown = self.refresh()
        saved_rows = self.commands()
        saved = Path(self.temporary.name) / "saved.sqlite3"
        with self.controller._db() as source, closing(sqlite3.connect(saved)) as destination:
            source.backup(destination)
        self.ack(unknown)
        self.clock.now += 1
        self.refresh()
        shutil.copyfile(saved, self.controller.db_path)
        restore_invalidate(Path(self.temporary.name), clock=self.clock)
        old = self.link
        self.hub = RemoteHub(self.controller, PUBLIC_URL)
        self.controller.remote = self.hub
        self.ack(unknown, link=old)
        self.link = self.reconnect()
        self.ack(unknown)
        self.assertEqual(self.link.of_type("command"), [])
        self.assertEqual(self.commands(), saved_rows)
        self.assertEqual(self.hub.last_refresh(self.origin, self.surface)["status"], "unknown")
        # Initial attachment, restore invalidation and the new attachment each
        # advance the internal generation; the frozen v1 frame still has none.
        self.assertEqual(self.controller.row(self.origin, self.surface)["generation"], 4)

    def test_revoke_deletes_only_that_surfaces_commands(self):
        self.refresh()
        other, _ = self.enrol(["HDMI-1"])
        other_surface = other.outputs["HDMI-1"]
        self.controller.command(self.origin, other_surface, "refresh")
        self.controller.revoke(self.origin, self.surface)
        self.assertEqual([row["surface_id"] for row in self.commands()], [other_surface])
        self.assertEqual(self.link.of_type("revoked"), [{"output": "VGA-1"}])
        self.assertFalse(self.hub.online(self.surface))

    def test_failed_revoke_preserves_the_journal_and_live_connection(self):
        self.refresh()
        before = self.commands()
        with self.controller._db() as db:
            db.execute("CREATE TRIGGER refuse_delete BEFORE DELETE ON displays "
                       "BEGIN SELECT RAISE(ABORT,'test delete failure'); END")
        with self.assertRaises(sqlite3.Error):
            self.controller.revoke(self.origin, self.surface)
        self.assertEqual(self.commands(), before)
        self.assertEqual(self.link.of_type("revoked"), [])
        self.assertTrue(self.hub.online(self.surface))
        self.assertEqual(self.link.outputs, {"VGA-1": self.surface})
        self.assertIsNone(self.link.closed_with)

    def test_reenrolment_removes_the_replaced_surfaces_commands(self):
        self.refresh()
        replacement, _ = self.enrol(agent_id=self.message.agent_id)
        self.assertEqual(self.commands(), [])
        self.assertEqual(self.link.closed_with, "replaced")
        self.assertEqual(self.hub.last_refresh(self.origin, replacement.outputs["VGA-1"]), None)

    def test_failed_reenrolment_rolls_back_journal_and_preserves_pending_code_and_old_link(self):
        self.refresh()
        before = self.commands()
        waiting = FakeLink()
        self.hub.accept(waiting, IP, hello(agent_id=self.message.agent_id))
        code = waiting.of_type("code")[0]["code"]
        with self.controller._db() as db:
            db.execute("CREATE TRIGGER refuse_replacement BEFORE INSERT ON displays "
                       "BEGIN SELECT RAISE(ABORT,'test replacement failure'); END")
        with self.assertRaises(DisplayError):
            self.hub.claim(self.origin, code)
        self.assertEqual(self.commands(), before)
        self.assertIsNotNone(self.hub.find_request(code))
        self.assertEqual(waiting.of_type("enrolled"), [])
        self.assertEqual(self.link.outputs, {"VGA-1": self.surface})
        self.assertTrue(self.hub.online(self.surface))
        self.assertIsNone(self.link.closed_with)


if __name__ == "__main__":
    unittest.main()
