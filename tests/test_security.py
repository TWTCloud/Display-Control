"""Attempt limiter and client address resolution, with a simulated clock."""

import unittest

from display_control.security import AttemptLimiter, client_ip, parse_trusted_proxies
from support import Clock

HEADER = "CF-Connecting-IP"


class AttemptLimiterTests(unittest.TestCase):
    def setUp(self):
        self.clock = Clock()
        self.limiter = AttemptLimiter(clock=self.clock)

    def test_ip_is_blocked_after_ten_failures_until_the_window_frees_a_slot(self):
        for _ in range(10):
            self.assertEqual(self.limiter.retry_after("198.51.100.1"), 0)
            self.limiter.record_failure("198.51.100.1")
            self.clock.now += 10
        self.assertEqual(self.limiter.retry_after("198.51.100.1"), 500)
        self.assertEqual(self.limiter.retry_after("198.51.100.2"), 0)
        self.clock.now += 499.5
        self.assertEqual(self.limiter.retry_after("198.51.100.1"), 1)
        self.clock.now += 0.5
        self.assertEqual(self.limiter.retry_after("198.51.100.1"), 0)

    def test_pair_delay_grows_exponentially_from_five_failures_and_caps_at_sixty(self):
        # 70 s apart: twelve failures fit in 15 minutes but never ten in 10 minutes.
        delays = []
        for _ in range(12):
            self.clock.now += 70
            self.limiter.record_failure("198.51.100.1", "admin")
            delays.append(self.limiter.retry_after("198.51.100.1", "admin"))
        self.assertEqual(delays, [0, 0, 0, 0, 1, 2, 4, 8, 16, 32, 60, 60])
        self.clock.now += 59.5
        self.assertEqual(self.limiter.retry_after("198.51.100.1", "admin"), 1)
        self.clock.now += 0.5
        self.assertEqual(self.limiter.retry_after("198.51.100.1", "admin"), 0)

    def test_failures_from_other_addresses_do_not_delay_the_owner(self):
        for index in range(3):
            for _ in range(6):
                self.limiter.record_failure(f"198.51.100.{index}", "admin")
            self.assertGreater(self.limiter.retry_after(f"198.51.100.{index}", "admin"), 0)
        self.assertEqual(self.limiter.retry_after("203.0.113.9", "admin"), 0)

    def test_account_wide_delay_of_sixty_seconds_from_one_hundred_failures(self):
        for index in range(99):
            self.limiter.record_failure(f"198.51.{index // 4}.{index % 4}", "admin")
        self.assertEqual(self.limiter.retry_after("203.0.113.9", "admin"), 0)
        self.limiter.record_failure("198.51.99.99", "admin")
        self.assertEqual(self.limiter.retry_after("203.0.113.9", "admin"), 60)
        self.assertEqual(self.limiter.retry_after("203.0.113.9", "other"), 0)
        self.clock.now += 60
        self.assertEqual(self.limiter.retry_after("203.0.113.9", "admin"), 0)
        self.clock.now += 841
        self.limiter.record_failure("198.51.99.99", "admin")
        self.assertEqual(self.limiter.retry_after("203.0.113.9", "admin"), 0)

    def test_pair_failures_expire_after_fifteen_minutes(self):
        for _ in range(5):
            self.limiter.record_failure("198.51.100.1", "admin")
        self.clock.now += 900
        self.limiter.record_failure("198.51.100.1", "admin")
        self.assertEqual(self.limiter.retry_after("198.51.100.1", "admin"), 0)

    def test_success_resets_only_the_pair(self):
        for _ in range(10):
            self.limiter.record_failure("198.51.100.1", "admin")
        for index in range(90):
            self.limiter.record_failure(f"198.51.{index // 4}.{index % 4 + 10}", "admin")
        self.limiter.record_success("admin", "198.51.100.1")
        self.assertEqual(self.limiter.retry_after("198.51.100.1", "admin"), 600)
        self.assertEqual(self.limiter.retry_after("203.0.113.9", "admin"), 60)
        self.assertEqual(self.limiter.retry_after("198.51.100.1"), 600)

    def test_success_clears_the_pair_delay(self):
        for _ in range(6):
            self.limiter.record_failure("198.51.100.1", "admin")
        self.limiter.record_success("admin", "198.51.100.1")
        self.assertEqual(self.limiter.retry_after("198.51.100.1", "admin"), 0)

    def test_failures_without_account_only_count_for_the_ip(self):
        for _ in range(9):
            self.limiter.record_failure("198.51.100.1")
        self.assertEqual(self.limiter.retry_after("198.51.100.1", "admin"), 0)

    def test_expired_entries_are_purged(self):
        self.limiter.record_failure("198.51.100.1", "admin")
        self.assertEqual(self.limiter.size(), 3)
        self.clock.now += 901
        self.limiter.record_failure("198.51.100.2")
        self.assertEqual(self.limiter.size(), 1)

    def test_key_count_is_capped_by_evicting_the_oldest(self):
        limiter = AttemptLimiter(clock=self.clock, max_keys=3)
        for _ in range(10):
            limiter.record_failure("198.51.100.1")
        for index in range(2, 5):
            limiter.record_failure(f"198.51.100.{index}")
        self.assertEqual(limiter.size(), 3)
        self.assertEqual(limiter.retry_after("198.51.100.1"), 0)


class ClientIpTests(unittest.TestCase):
    def setUp(self):
        self.proxies = parse_trusted_proxies("192.0.2.2/32, 172.16.0.0/12")

    def test_undeclared_peer_header_is_ignored(self):
        with self.assertNoLogs("display_control.auth"):
            self.assertEqual(client_ip("192.168.1.5", {HEADER: "203.0.113.7"},
                                       self.proxies, HEADER), "192.168.1.5")

    def test_trusted_peer_valid_header_is_used(self):
        self.assertEqual(client_ip("192.0.2.2", {HEADER: " 203.0.113.7 "},
                                   self.proxies, HEADER), "203.0.113.7")
        self.assertEqual(client_ip("172.20.0.3", {HEADER: "2001:DB8::1"},
                                   self.proxies, HEADER), "2001:db8::1")

    def test_trusted_peer_missing_header_falls_back_with_a_log(self):
        with self.assertLogs("display_control.auth", "WARNING"):
            self.assertEqual(client_ip("192.0.2.2", {}, self.proxies, HEADER),
                             "192.0.2.2")

    def test_trusted_peer_invalid_header_falls_back_with_a_truncated_log(self):
        forged = "not-an-ip" + "x" * 200
        with self.assertLogs("display_control.auth", "WARNING") as logs:
            self.assertEqual(client_ip("192.0.2.2", {HEADER: forged},
                                       self.proxies, HEADER), "192.0.2.2")
        self.assertNotIn("x" * 60, "".join(logs.output))

    def test_address_list_takes_the_last_untrusted_valid_address(self):
        header = {HEADER: "198.51.100.1, garbage, 203.0.113.7, 172.16.0.9"}
        self.assertEqual(client_ip("192.0.2.2", header, self.proxies, HEADER),
                         "203.0.113.7")

    def test_address_list_of_proxies_only_falls_back(self):
        with self.assertLogs("display_control.auth", "WARNING"):
            self.assertEqual(client_ip("192.0.2.2", {HEADER: "172.16.0.9"},
                                       self.proxies, HEADER), "192.0.2.2")


class TrustedProxiesTests(unittest.TestCase):
    def test_empty_value_trusts_nobody(self):
        self.assertEqual(parse_trusted_proxies(""), [])
        self.assertEqual(parse_trusted_proxies(" , "), [])

    def test_addresses_and_networks_are_accepted(self):
        networks = parse_trusted_proxies("192.0.2.2, 192.168.1.7/24,fd00::/8")
        self.assertEqual([str(network) for network in networks],
                         ["192.0.2.2/32", "192.168.1.0/24", "fd00::/8"])

    def test_invalid_value_refuses_to_start(self):
        with self.assertRaises(SystemExit) as raised:
            parse_trusted_proxies("192.0.2.0/24, firewall")
        self.assertIn("DISPLAY_TRUSTED_PROXIES", str(raised.exception))


if __name__ == "__main__":
    unittest.main()
