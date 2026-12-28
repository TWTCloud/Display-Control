// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use indexmap::IndexMap;

const IP_WINDOW: Duration = Duration::from_secs(600);
const ACCOUNT_WINDOW: Duration = Duration::from_secs(900);
const MAX_DELAY: Duration = Duration::from_secs(60);
const IP_MAX_FAILURES: usize = 10;
const PAIR_FREE_FAILURES: usize = 5;
const PAIR_KEPT_FAILURES: usize = PAIR_FREE_FAILURES + 6;
const ACCOUNT_MAX_FAILURES: usize = 100;

/// The network that counts as one source: a device can use every address of its IPv6 /64.
pub(crate) fn source(address: IpAddr) -> IpAddr {
    network(address, 64)
}

pub(crate) fn source_text(ip: &str) -> String {
    network_text(ip, 64)
}

/// The IPv6 network of that prefix length. An IPv4 address always stands for itself.
fn network(address: IpAddr, prefix: u32) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(address) => {
            Ipv6Addr::from(u128::from(address) & (u128::MAX << (128 - prefix))).into()
        }
        address => address,
    }
}

/// One IPv6 subscriber commonly holds many /64, up to a whole /48.
pub(crate) fn site_text(ip: &str) -> String {
    network_text(ip, 48)
}

fn network_text(ip: &str, prefix: u32) -> String {
    ip.parse().map_or_else(
        |_| ip.to_owned(),
        |address| network(address, prefix).to_string(),
    )
}

#[derive(Eq, Hash, PartialEq)]
enum Key {
    Ip(String),
    Pair { account: String, ip: String },
    Account(u64),
}

impl Key {
    fn pair(account: &str, ip: &str) -> Self {
        Self::Pair {
            account: account.to_owned(),
            ip: source_text(ip),
        }
    }

    fn window(&self) -> Duration {
        match self {
            Self::Ip(_) => IP_WINDOW,
            Self::Pair { .. } | Self::Account(_) => ACCOUNT_WINDOW,
        }
    }

    fn kept(&self) -> usize {
        match self {
            Self::Ip(_) => IP_MAX_FAILURES,
            Self::Pair { .. } => PAIR_KEPT_FAILURES,
            Self::Account(_) => ACCOUNT_MAX_FAILURES,
        }
    }
}

type Failures = IndexMap<Key, VecDeque<Instant>>;

/// Keep separate limits for an address, an account at an address, and an account.
pub struct AttemptLimiter {
    clock: Box<dyn Fn() -> Instant + Send + Sync>,
    failures: Mutex<Failures>,
    max_keys: usize,
    hasher: RandomState,
}

impl Default for AttemptLimiter {
    fn default() -> Self {
        Self::new(10_000)
    }
}

impl AttemptLimiter {
    pub fn new(max_keys: usize) -> Self {
        Self::with_clock(max_keys, Instant::now)
    }

    fn with_clock(max_keys: usize, clock: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        Self {
            clock: Box::new(clock),
            failures: Mutex::new(IndexMap::new()),
            max_keys,
            hasher: RandomState::new(),
        }
    }

    /// Accounts share a fixed number of counters, so none has to be dropped to make room.
    fn account_key(&self, account: &str) -> Key {
        Key::Account(self.hasher.hash_one(account) % self.max_keys as u64)
    }

    pub fn retry_after(&self, ip: &str, account: Option<&str>) -> u64 {
        let failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        let now = (self.clock)();
        let ip_key = Key::Ip(source_text(ip));
        let mut wait = recent(&failures, &ip_key, now)
            .nth(IP_MAX_FAILURES - 1)
            .map_or(Duration::ZERO, |first| wait_until(first, IP_WINDOW, now));
        if let Some(account) = account {
            let pair_key = Key::pair(account, ip);
            let mut pair = recent(&failures, &pair_key, now);
            if let Some(last) = pair.next() {
                let count = pair.count() + 1;
                if count >= PAIR_FREE_FAILURES {
                    let delay = Duration::from_secs(1 << (count - PAIR_FREE_FAILURES));
                    wait = wait.max(wait_until(last, delay.min(MAX_DELAY), now));
                }
            }
            let account_key = self.account_key(account);
            let mut all = recent(&failures, &account_key, now);
            if let Some(last) = all.next()
                && all.count() + 1 >= ACCOUNT_MAX_FAILURES
            {
                wait = wait.max(wait_until(last, MAX_DELAY, now));
            }
        }
        wait.as_secs() + u64::from(wait.subsec_nanos() > 0)
    }

    pub fn record_failure(&self, ip: &str, account: Option<&str>) {
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        let now = (self.clock)();
        failures.retain(|key, times| {
            times
                .back()
                .is_some_and(|moment| now.saturating_duration_since(*moment) < key.window())
        });
        self.append(&mut failures, Key::Ip(source_text(ip)), now);
        if let Some(account) = account {
            self.append(&mut failures, Key::pair(account, ip), now);
            self.append(&mut failures, self.account_key(account), now);
        }
    }

    pub fn record_success(&self, account: &str, ip: &str) {
        self.failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shift_remove(&Key::pair(account, ip));
    }

    fn append(&self, failures: &mut Failures, key: Key, now: Instant) {
        let mut times = failures.shift_remove(&key).unwrap_or_default();
        if times.len() == key.kept() {
            times.pop_front();
        }
        times.push_back(now);
        failures.insert(key, times);
        let evictable = |key: &Key| !matches!(key, Key::Account(_));
        if failures.keys().filter(|key| evictable(key)).count() > self.max_keys
            && let Some(oldest) = failures.keys().position(evictable)
        {
            failures.shift_remove_index(oldest);
        }
    }
}

fn recent(failures: &Failures, key: &Key, now: Instant) -> impl Iterator<Item = Instant> {
    let window = key.window();
    failures
        .get(key)
        .into_iter()
        .flatten()
        .rev()
        .copied()
        .take_while(move |time| now.saturating_duration_since(*time) < window)
}

fn wait_until(moment: Instant, delay: Duration, now: Instant) -> Duration {
    (moment + delay).saturating_duration_since(now)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn fixture(max_keys: usize) -> (AttemptLimiter, Arc<AtomicU64>) {
        let elapsed = Arc::new(AtomicU64::new(0));
        let clock = Arc::clone(&elapsed);
        let start = Instant::now();
        let limiter = AttemptLimiter::with_clock(max_keys, move || {
            start + Duration::from_millis(clock.load(Ordering::Relaxed))
        });
        (limiter, elapsed)
    }

    #[test]
    fn retries_use_the_existing_windows_and_round_up() {
        let (limiter, elapsed) = fixture(10_000);
        for _ in 0..5 {
            limiter.record_failure("192.0.2.1", Some("account"));
        }
        elapsed.store(500, Ordering::Relaxed);
        assert_eq!(limiter.retry_after("192.0.2.1", Some("account")), 1);
        assert_eq!(limiter.retry_after("192.0.2.2", Some("account")), 0);
        limiter.record_failure("192.0.2.1", Some("account"));
        assert_eq!(limiter.retry_after("192.0.2.1", Some("account")), 2);
        limiter.record_success("account", "192.0.2.1");
        assert_eq!(limiter.retry_after("192.0.2.1", Some("account")), 0);
        for _ in 0..4 {
            limiter.record_failure("192.0.2.1", None);
        }
        assert_eq!(limiter.retry_after("192.0.2.1", None), 600);
        elapsed.store(600_000, Ordering::Relaxed);
        assert_eq!(limiter.retry_after("192.0.2.1", None), 0);
    }

    #[test]
    fn account_limits_outlive_a_successful_pair_and_old_keys_are_evicted() {
        let (limiter, elapsed) = fixture(10_000);
        for index in 1..=100 {
            limiter.record_failure(&format!("192.0.2.{index}"), Some("account"));
        }
        assert_eq!(limiter.retry_after("192.0.2.101", Some("account")), 60);
        limiter.record_success("account", "192.0.2.1");
        elapsed.store(59_001, Ordering::Relaxed);
        assert_eq!(limiter.retry_after("192.0.2.1", Some("account")), 1);
        elapsed.store(60_000, Ordering::Relaxed);
        assert_eq!(limiter.retry_after("192.0.2.1", Some("account")), 0);

        let (limiter, _) = fixture(1);
        for _ in 0..10 {
            limiter.record_failure("192.0.2.1", None);
        }
        assert_eq!(limiter.retry_after("192.0.2.1", None), 600);
        limiter.record_failure("192.0.2.2", None);
        assert_eq!(limiter.retry_after("192.0.2.1", None), 0);
    }

    #[test]
    fn one_ipv6_network_shares_its_limit_and_mapped_ipv4_addresses_do_not() {
        let (limiter, _) = fixture(10_000);
        for host in 1..=10 {
            limiter.record_failure(&format!("2001:db8:0:1::{host}"), None);
            limiter.record_failure(&format!("::ffff:192.0.2.{host}"), None);
        }
        assert_eq!(limiter.retry_after("2001:db8:0:1:ffff::1", None), 600);
        assert_eq!(limiter.retry_after("2001:db8:0:2::1", None), 0);
        assert_eq!(limiter.retry_after("::ffff:192.0.2.1", None), 0);
        for _ in 0..9 {
            limiter.record_failure("192.0.2.1", None);
        }
        assert_eq!(limiter.retry_after("::ffff:192.0.2.1", None), 600);
    }

    #[test]
    fn an_account_keeps_its_count_while_many_other_sources_fail() {
        let (limiter, _) = fixture(1_000);
        for index in 0..99 {
            limiter.record_failure(&format!("192.0.2.{index}"), Some("account"));
        }
        for index in 0..2_000 {
            limiter.record_failure(
                &format!("198.18.{}.{}", index / 250, index % 250),
                Some(&format!("other-{index}")),
            );
        }
        limiter.record_failure("192.0.2.200", Some("account"));
        assert_eq!(limiter.retry_after("192.0.2.201", Some("account")), 60);
        assert!((0..3).any(|index| {
            limiter.retry_after("192.0.2.201", Some(&format!("other-{index}"))) == 0
        }));
    }
}
