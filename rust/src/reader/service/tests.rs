// SPDX-License-Identifier: AGPL-3.0-only

use tempfile::{TempDir, tempdir};

use crate::storage::{DATABASE_NAME, accounts::Accounts, schema};

use super::*;

const NOW: i64 = 1_700_000_000;
const ORIGIN: &str = "https://reader.example.test";
const ADMIN: &str = "https://admin.example.test";
const SECRET: [u8; 32] = [27; 32];

fn allow_all(_: &Connection, _: &str, _: u32, _: u32, _: i64) -> Result<(), ReaderError> {
    Ok(())
}

fn fixture(
    admission: impl Fn(&Connection, &str, u32, u32, i64) -> Result<(), ReaderError>
    + Send
    + Sync
    + 'static,
) -> (TempDir, ReaderService, String) {
    let directory = tempdir().unwrap();
    let database = directory.path().join(DATABASE_NAME);
    schema::migrate(&database, NOW).unwrap();
    let workspace = Accounts::new(database.clone()).origin_workspace().unwrap();
    let service = ReaderService::new(database, SECRET, ORIGIN, ADMIN, None, admission).unwrap();
    (directory, service, workspace)
}

fn post<'a>(cookie: &'a str, csrf_token: &'a str, now: i64) -> ReaderPost<'a> {
    ReaderPost {
        cookie,
        csrf_token,
        origin: ORIGIN,
        content_type: "application/json",
        ip: "192.0.2.12",
        user_agent: "fixture Firefox/1",
        now,
    }
}

fn field<'a>(result: &'a ReaderResult, key: &str) -> &'a str {
    result.payload[key].as_str().unwrap()
}

fn begin(service: &ReaderService, workspace: &str) -> (ReaderResult, ClaimedDisplay, ReaderResult) {
    let pending = service.pairing(post("", "", NOW)).unwrap();
    let display = service
        .claim(workspace, field(&pending, "code"), "Salle", "", NOW)
        .unwrap();
    let exchanged = service
        .pairing(post(
            pending.pairing_cookie.as_deref().unwrap(),
            field(&pending, "csrf_token"),
            NOW,
        ))
        .unwrap();
    (pending, display, exchanged)
}

fn protocol_error<T>(result: Result<T, ReaderError>, expected: &str, status: u16) {
    let error = result.err().expect("expected a protocol error");
    assert_eq!(error.code(), expected);
    assert_eq!(error.status(), status);
}

fn display_count(service: &ReaderService) -> i64 {
    service
        .read()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM displays", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn exchange_survives_restart_until_an_authenticated_post() {
    let (_directory, first_service, workspace) = fixture(allow_all);
    let (pending, display, first) = begin(&first_service, &workspace);
    let pairing = pending.pairing_cookie.as_deref().unwrap();
    let cookie = first.reader_cookie.as_deref().unwrap();
    let now = NOW + REFRESH_SECONDS;
    let service = ReaderService::new(
        first_service.path.clone(),
        SECRET,
        ORIGIN,
        ADMIN,
        None,
        allow_all,
    )
    .unwrap();
    service.startup_cleanup(now).unwrap();
    assert_eq!(
        service.bootstrap("", pairing, now).unwrap()["screen"],
        "waiting"
    );
    assert_eq!(
        service.authenticate(cookie, now).unwrap().expires_at,
        NOW + SESSION_SECONDS
    );
    let recovered = service
        .pairing(post(pairing, field(&pending, "csrf_token"), now))
        .unwrap();
    assert!(recovered.reader_cookie.as_deref() == Some(cookie));
    assert!(recovered.clear_pairing);
    assert_eq!(recovered.cookie_max_age, SESSION_SECONDS - REFRESH_SECONDS);

    let issued = service
        .ticket(post(cookie, field(&first, "csrf_token"), now))
        .unwrap();
    let ticket = field(&issued, "ticket");
    protocol_error(
        service.consume_ticket(cookie, ticket, Some(2), now),
        "invalid_ticket",
        403,
    );
    let identity = service
        .consume_ticket(cookie, ticket, Some(1), now)
        .unwrap();
    assert_eq!(identity.surface_id, display.id);
    protocol_error(
        service.consume_ticket(cookie, ticket, Some(1), now),
        "invalid_ticket",
        403,
    );
    assert_eq!(
        service.bootstrap("", pairing, now).unwrap()["screen"],
        "expired"
    );
}

#[test]
fn quota_decision_follows_expired_binding_cleanup_and_does_not_consume_refused_code() {
    let (_directory, service, workspace) = fixture(|db, workspace, adding, replacing, _| {
        assert!(!db.is_autocommit());
        let used: i64 = db.query_row(
            "SELECT COUNT(*) FROM displays WHERE workspace_id=? AND transport='web'",
            [workspace],
            |row| row.get(0),
        )?;
        if used + i64::from(adding) - i64::from(replacing) > 1 {
            return Err(ReaderError::protocol("screen_limit_reached", 403));
        }
        Ok(())
    });
    let (_, first, exchanged) = begin(&service, &workspace);
    let next = service.pairing(post("", "", NOW + 100)).unwrap();
    let code = field(&next, "code");
    protocol_error(
        service.claim(&workspace, code, "Bureau", "", NOW + 100),
        "screen_limit_reached",
        403,
    );
    assert!(service.claimable(code, NOW + 100).unwrap().is_some());

    let now = NOW + EXCHANGE_SECONDS;
    let cookie = exchanged.reader_cookie.as_deref().unwrap();
    assert_eq!(
        service.bootstrap(cookie, "", now).unwrap()["screen"],
        "revoked"
    );
    assert_eq!(display_count(&service), 1);
    let replacement = service.claim(&workspace, code, "Bureau", "", now).unwrap();
    assert!(replacement.id != first.id);
    assert_eq!(display_count(&service), 1);
    protocol_error(service.authenticate(cookie, now), "revoked", 403);
}

#[test]
fn repeated_rotation_recovers_cookie_and_thereafter_enforces_the_grace_window() {
    let (_directory, service, workspace) = fixture(allow_all);
    let (_, _, first) = begin(&service, &workspace);
    let old = first.reader_cookie.as_deref().unwrap();
    let csrf = field(&first, "csrf_token");
    service.refresh(post(old, csrf, NOW)).unwrap();

    let now = NOW + ROTATION_SECONDS;
    let rotated = service.renew(post(old, csrf, now)).unwrap();
    let current = rotated.reader_cookie.as_deref().unwrap();
    assert!(old != current);
    let retry = service.renew(post(old, csrf, now + 1)).unwrap();
    assert!(retry.reader_cookie.as_deref() == Some(current));
    service.refresh(post(current, csrf, now + 2)).unwrap();
    protocol_error(service.renew(post(old, csrf, now + 3)), "invalid_csrf", 403);
    assert!(service.authenticate(current, now + 3).is_ok());
    protocol_error(
        service.renew(post(old, csrf, now + ROTATION_GRACE_SECONDS)),
        "revoked",
        403,
    );
    protocol_error(
        service.authenticate(current, now + ROTATION_GRACE_SECONDS),
        "revoked",
        403,
    );
}

#[test]
fn waiting_pairing_keeps_its_original_deadline() {
    let (_directory, service, _) = fixture(allow_all);
    let service = service.with_code_lifetime(CODE_SECONDS + 1).unwrap();
    let started = service.pairing(post("", "", NOW)).unwrap();
    let cookie = started.pairing_cookie.as_deref().unwrap();
    let csrf = field(&started, "csrf_token");
    for _ in 1..MAX_PAIRINGS_PER_IP {
        service.pairing(post("", "", NOW + 1)).unwrap();
    }

    let deadline = NOW + PAIRING_SECONDS;
    for now in ((NOW + REFRESH_SECONDS)..deadline).step_by(REFRESH_SECONDS as usize) {
        service.pairing(post(cookie, csrf, now)).unwrap();
    }
    let last = service.pairing(post(cookie, csrf, deadline - 1)).unwrap();
    assert!(last.pairing_cookie.as_deref() == Some(cookie));
    let code = field(&last, "code");
    assert!(service.claimable(code, deadline - 1).unwrap().is_some());

    assert!(service.pairing(post("", "", deadline)).is_ok());
    assert!(service.claimable(code, deadline).unwrap().is_none());
    assert_eq!(last.payload["expires_in"], 1);
}

#[test]
fn a_less_busy_source_can_join_a_full_queue() {
    for addresses in [
        [
            "192.0.2.12",
            "::ffff:192.0.2.12",
            "192.0.2.12",
            "::ffff:192.0.2.12",
            "192.0.2.12",
        ],
        [
            "2001:db8:0:1::1",
            "2001:db8:0:1::2",
            "2001:db8:0:1::3",
            "2001:db8:0:1::4",
            "2001:db8:0:1::5",
        ],
    ] {
        let (_directory, service, workspace) = fixture(allow_all);
        let pair = |ip: &str, now| {
            service
                .pairing(ReaderPost {
                    ip,
                    ..post("", "", now)
                })
                .unwrap()
        };
        let shared = "198.51.100.12";
        let first = pair(shared, NOW);
        let confirmed = pair(addresses[0], NOW + 1);
        let display = service
            .claim(&workspace, field(&confirmed, "code"), "Salle", "", NOW + 1)
            .unwrap();
        let oldest = pair(addresses[1], NOW + 2);
        let next = pair(addresses[2], NOW + 3);
        pair(addresses[3], NOW + 4);
        pair(addresses[4], NOW + 5);
        for host in 1..=(MAX_PAIRINGS - MAX_PAIRINGS_PER_IP - 1) {
            pair(&format!("203.0.113.{host}"), NOW + 6);
        }

        let now = NOW + 7;
        let admitted = pair(shared, now);
        assert!(
            service
                .claimable(field(&oldest, "code"), now)
                .unwrap()
                .is_none()
        );
        for pending in [&first, &next, &admitted] {
            assert!(
                service
                    .claimable(field(pending, "code"), now)
                    .unwrap()
                    .is_some()
            );
        }
        let exchanged = service
            .pairing(post(
                confirmed.pairing_cookie.as_deref().unwrap(),
                field(&confirmed, "csrf_token"),
                now,
            ))
            .unwrap();
        let identity = service
            .authenticate(exchanged.reader_cookie.as_deref().unwrap(), now)
            .unwrap();
        assert_eq!(identity.surface_id, display.id);
        let places: u32 = service
            .read()
            .unwrap()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM reader_pairing_requests)
                      + (SELECT COUNT(*) FROM reader_pairings)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(places as usize, MAX_PAIRINGS);
    }
}

#[test]
fn a_screen_alone_on_its_network_keeps_its_code_when_the_queue_is_full() {
    let (_directory, service, _) = fixture(allow_all);
    let pair = |ip: &str| {
        service.pairing(ReaderPost {
            ip,
            ..post("", "", NOW)
        })
    };
    let waiting = (1..=MAX_PAIRINGS)
        .map(|host| pair(&format!("203.0.113.{host}")).unwrap())
        .collect::<Vec<_>>();
    for ip in ["198.51.100.1", "2001:db8:1::1"] {
        protocol_error(pair(ip), "too_many_pairings", 429);
    }
    for pending in &waiting {
        assert!(
            service
                .claimable(field(pending, "code"), NOW)
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn a_wide_ipv6_network_gives_a_place_back_to_a_screen_from_elsewhere() {
    let (_directory, service, _) = fixture(allow_all);
    let pair = |ip: &str, now| {
        service.pairing(ReaderPost {
            ip,
            ..post("", "", now)
        })
    };
    let alone = pair("198.51.100.1", NOW).unwrap();
    let wide = (1..MAX_PAIRINGS)
        .map(|network| pair(&format!("2001:db8:0:{network:x}::1"), NOW + 1).unwrap())
        .collect::<Vec<_>>();
    protocol_error(
        pair("2001:db8:0:ffff::1", NOW + 2),
        "too_many_pairings",
        429,
    );

    let newcomer = pair("2001:db8:1::1", NOW + 2).unwrap();
    let claimable = |pending: &ReaderResult| {
        service
            .claimable(field(pending, "code"), NOW + 2)
            .unwrap()
            .is_some()
    };
    assert!(claimable(&alone));
    assert!(claimable(&newcomer));
    assert_eq!(
        wide.iter().filter(|pending| claimable(pending)).count(),
        MAX_PAIRINGS - 2
    );
}

#[test]
fn a_shared_source_can_finish_a_pairing_after_code_rotation() {
    let (_directory, service, workspace) = fixture(allow_all);
    let started = service.pairing(post("", "", NOW)).unwrap();
    for _ in 1..MAX_PAIRINGS_PER_IP {
        service.pairing(post("", "", NOW)).unwrap();
    }
    let cookie = started.pairing_cookie.as_deref().unwrap();
    let csrf = field(&started, "csrf_token");
    let now = NOW + PAIRING_SECONDS - 1;
    let refreshed = service.pairing(post(cookie, csrf, now)).unwrap();
    assert!(refreshed.pairing_cookie.as_deref() == Some(cookie));
    assert!(
        service
            .claimable(field(&started, "code"), now)
            .unwrap()
            .is_none()
    );
    let display = service
        .claim(&workspace, field(&refreshed, "code"), "Salle", "", now)
        .unwrap();
    let now = now + REFRESH_SECONDS;
    let exchanged = service.pairing(post(cookie, csrf, now)).unwrap();
    let identity = service
        .authenticate(exchanged.reader_cookie.as_deref().unwrap(), now)
        .unwrap();
    assert_eq!(identity.surface_id, display.id);
}

#[test]
fn one_ipv6_network_shares_its_waiting_pairings() {
    let (_directory, service, _) = fixture(allow_all);
    let pair = |ip: &str| {
        service.pairing(ReaderPost {
            ip,
            ..post("", "", NOW)
        })
    };
    for host in 1..=5 {
        pair(&format!("2001:db8:0:1::{host}")).unwrap();
    }
    protocol_error(pair("2001:db8:0:1::6"), "too_many_pairings", 429);
    pair("2001:db8:0:2::1").unwrap();
}
