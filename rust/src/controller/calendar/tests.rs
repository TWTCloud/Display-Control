// SPDX-License-Identifier: AGPL-3.0-only

use std::net::TcpListener;

use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_server::tls_rustls::RustlsConfig;
use data_encoding::HEXLOWER;
use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::TimeZone;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tempfile::{TempDir, tempdir};

use crate::auth::secrets::Secrets;
use crate::controller::displays::DisplayService;
use crate::entitlements::{Mode, Settings};
use crate::remote::{hub::RemoteHub, store::RemoteStore};
use crate::schedule::{Days, Refresh, Slot};
use crate::storage::schedules::{Reach, ScheduleStore, SlotContent};
use crate::storage::{DATABASE_NAME, connect, schema};

use super::*;

const USUAL: &str = "https://menu.example.test/usual";
const LUNCH: &str = "https://menu.example.test/lunch";
const OTHER: &str = "https://menu.example.test/other";
const ORIGIN: &str = "https://controller.example.test";

/// Nothing listens there: a local display that is switched off at the wall.
const AWAY: &str = "https://127.0.0.1:9";

type Asked = Arc<std::sync::Mutex<Vec<String>>>;

/// The agent of a local display that answers. Returns its address, its
/// fingerprint and what it was asked.
async fn agent(directory: &std::path::Path) -> (String, String, Asked) {
    agent_at(directory, 0).await
}

/// The same agent, once it has followed that many orders.
async fn agent_at(directory: &std::path::Path, revision: i64) -> (String, String, Asked) {
    let certificate = directory.join("agent.pem");
    let key = directory.join("agent.key");
    let output = std::process::Command::new("openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
        ])
        .args(["-subj", "/CN=fixture.example", "-out"])
        .arg(&certificate)
        .arg("-keyout")
        .arg(&key)
        .output()
        .unwrap();
    assert!(output.status.success());
    let pem = std::fs::read(certificate).unwrap();
    let der = rustls_pemfile::certs(&mut pem.as_slice()).next().unwrap();
    let fingerprint = HEXLOWER.encode(&Sha256::digest(der.unwrap()));
    let config = RustlsConfig::from_pem(pem, std::fs::read(key).unwrap())
        .await
        .unwrap();

    let asked = Asked::default();
    let orders = Arc::clone(&asked);
    let state =
        move || async move { Json(json!({"revision": revision, "url": USUAL, "power": "on"})) };
    let order = move |Path((_, action)): Path<(String, String)>, Json(body): Json<Value>| async move {
        let value = body["url"].as_str().or(body["power"].as_str());
        let value = value.unwrap_or(&action).to_owned();
        if body["desired_revision"].as_i64() <= Some(revision) {
            let refusal = json!({"error": "stale_revision"});
            return (StatusCode::CONFLICT, Json(refusal));
        }
        orders.lock().unwrap().push(value);
        let answer = json!({"revision": body["desired_revision"]});
        (StatusCode::OK, Json(answer))
    };
    let router = Router::new()
        .route("/v1/displays/{id}", get(state))
        .route("/v1/displays/{id}/{action}", post(order.clone()).put(order));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = format!("https://{}", listener.local_addr().unwrap());
    let server = axum_server::from_tcp_rustls(listener, config).unwrap();
    tokio::spawn(server.serve(router.into_make_service()));
    (address, fingerprint, asked)
}

struct Bench {
    orders: Arc<ScreenOrders>,
    db: Connection,
    directory: TempDir,
}

fn screen(id: &str) -> Screen {
    Screen {
        workspace: "here".into(),
        id: id.into(),
    }
}

/// A time read on a clock in Paris.
fn local(value: &str) -> Timestamp {
    let time: DateTime = value.parse().unwrap();
    time.in_tz("Europe/Paris").unwrap().timestamp()
}

fn every_day() -> Days {
    Days::Weekly {
        weekdays: vec![
            Weekday::Monday,
            Weekday::Tuesday,
            Weekday::Wednesday,
            Weekday::Thursday,
            Weekday::Friday,
            Weekday::Saturday,
            Weekday::Sunday,
        ],
        first: Date::constant(2026, 1, 1),
        last: None,
    }
}

impl Bench {
    /// `hall` is reached over the Internet, `bar` on the local network. Both
    /// are away.
    fn new() -> Self {
        let directory = tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, 100).unwrap();
        let secrets = Secrets::load(directory.path()).unwrap();
        let db = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        db.execute_batch(&format!(
            "INSERT INTO workspaces (id, created_at) VALUES ('here', 1);
             INSERT INTO displays (id, agent_url, agent_fingerprint, display_id, label, ticket,
                state, url, power, workspace_id, transport)
             VALUES ('hall', '', '', 'HDMI-1', 'Hall', 't-hall', 'paired', '{USUAL}', 'on',
                'here', 'remote'),
                ('bar', '{AWAY}', '{}', 'HDMI-1', 'Bar', 't-bar', 'paired', '{USUAL}', 'on',
                'here', 'lan');",
            "ab".repeat(32)
        ))
        .unwrap();
        db.execute(
            "UPDATE displays SET token = ? WHERE id = 'bar'",
            [secrets.seal(b"agent-token")],
        )
        .unwrap();
        let mut entitlements = Settings::from_environment().unwrap();
        entitlements.mode = Mode::AllowAll;
        let remote = RemoteStore::new(path.clone(), ORIGIN.into(), entitlements);
        Self {
            orders: Arc::new(ScreenOrders {
                displays: Arc::new(DisplayService::new(
                    path.clone(),
                    ORIGIN.into(),
                    "FINGERPRINT".into(),
                    8781,
                )),
                remote: Arc::new(RemoteHub::new(remote, ORIGIN.into(), None)),
                reader: None,
                secrets: Arc::new(secrets),
                schedules: ScheduleStore::new(path, TimeZone::get("Europe/Paris").unwrap()),
                turns: Default::default(),
            }),
            db,
            directory,
        }
    }

    fn lunch(&self, id: &str, start: &str, end: &str) {
        let schedules = &self.orders.schedules;
        let page = schedules
            .pages("here")
            .unwrap()
            .pop()
            .unwrap_or_else(|| schedules.add_page("here", "Lunch", LUNCH).unwrap());
        self.slot(id, start, end, SlotContent::Page(&page.id));
    }

    fn slot(&self, id: &str, start: &str, end: &str, content: SlotContent<'_>) -> String {
        let slot = Slot {
            id: String::new(),
            days: every_day(),
            start: start.parse().unwrap(),
            end: end.parse().unwrap(),
        };
        let at = local("2027-01-04T08:00");
        let schedules = &self.orders.schedules;
        schedules
            .add_slot(&screen(id), &slot, content, &[], at)
            .unwrap()
    }

    /// `LUNCH` for 30 seconds, then `OTHER` for 15.
    fn rotation(&self, id: &str, start: &str, end: &str) {
        let schedules = &self.orders.schedules;
        let lunch = schedules.add_page("here", "Lunch", LUNCH).unwrap();
        let other = schedules.add_page("here", "Other", OTHER).unwrap();
        let turns = vec![(lunch.id.as_str(), 30), (other.id.as_str(), 15)];
        self.slot(id, start, end, SlotContent::Rotation(turns));
    }

    fn power(&self, id: &str) -> String {
        self.db
            .query_row("SELECT power FROM displays WHERE id = ?", [id], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn refresh(&self, id: &str, time: &str) {
        let refresh = Refresh {
            id: String::new(),
            days: every_day(),
            time: time.parse().unwrap(),
        };
        self.orders
            .schedules
            .add_refresh(&screen(id), &refresh, local("2027-01-04T08:00"))
            .unwrap();
    }

    /// Where the agent of a local display is reached.
    fn moves(&self, id: &str, address: &str, fingerprint: &str) {
        self.db
            .execute(
                "UPDATE displays SET agent_url = ?, agent_fingerprint = ? WHERE id = ?",
                [address, fingerprint, id],
            )
            .unwrap();
    }

    /// The calendar has its own handle on the same services.
    fn calendar(&self, changed: &Arc<Notify>) -> Calendar {
        let orders = ScreenOrders {
            displays: Arc::clone(&self.orders.displays),
            remote: Arc::clone(&self.orders.remote),
            reader: None,
            secrets: Arc::clone(&self.orders.secrets),
            schedules: self.orders.schedules.clone(),
            turns: Arc::clone(&self.orders.turns),
        };
        Calendar::start(orders, Arc::clone(changed))
    }

    /// When the program changes next, and what went wrong.
    async fn follow(&self, at: &str) -> (Option<Timestamp>, Result<(), String>) {
        self.follow_on("hall", at).await
    }

    async fn follow_on(&self, id: &str, at: &str) -> (Option<Timestamp>, Result<(), String>) {
        follow(&self.orders, &screen(id), local(at)).await
    }

    async fn order(&self, action: &str, value: &str) {
        self.orders
            .send(Order {
                workspace: "here".into(),
                display_id: "hall".into(),
                action: action.into(),
                value: value.into(),
            })
            .await
            .unwrap();
    }

    /// Someone switches `hall` on or off.
    async fn by_hand(&self, power: &str, at: &str) {
        self.db
            .execute("UPDATE displays SET power = ? WHERE id = 'hall'", [power])
            .unwrap();
        let schedules = &self.orders.schedules;
        schedules
            .power_chosen(&screen("hall"), power, local(at))
            .unwrap();
    }

    async fn power_after(&self, at: &str) -> String {
        self.follow(at).await.1.unwrap();
        self.power("hall")
    }

    /// The page and the number of orders the screen was given.
    fn asked(&self, id: &str) -> (String, i64) {
        self.db
            .query_row(
                "SELECT url, revision FROM displays WHERE id = ?",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    fn refreshed_at(&self) -> Option<Timestamp> {
        let program = self.orders.schedules.program(&screen("hall")).unwrap();
        program.unwrap().refreshed_at
    }

    async fn until(&self, id: &str, url: &str) {
        for _ in 0..200 {
            if self.asked(id).0 == url {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{id} still shows {}", self.asked(id).0);
    }
}

#[tokio::test]
async fn a_screen_is_only_sent_what_changes() {
    let bench = Bench::new();
    let (_, before) = bench.asked("hall");
    assert_eq!(bench.follow("2027-01-04T12:00").await, (None, Ok(())));
    assert_eq!(bench.asked("hall"), (USUAL.into(), before));

    bench.lunch("hall", "11:30", "14:30");
    let noon = (Some(local("2027-01-04T11:30")), Ok(()));
    assert_eq!(bench.follow("2027-01-04T09:00").await, noon);
    assert_eq!(bench.asked("hall"), (USUAL.into(), before));

    let end = (Some(local("2027-01-04T14:30")), Ok(()));
    for at in ["2027-01-04T11:30", "2027-01-04T12:00"] {
        assert_eq!(bench.follow(at).await, end);
        assert_eq!(bench.asked("hall"), (LUNCH.into(), before + 1));
    }
    // The controller was off during a whole day: only the current page is sent.
    bench.follow("2027-01-05T18:00").await.1.unwrap();
    assert_eq!(bench.asked("hall"), (USUAL.into(), before + 2));
}

#[tokio::test]
async fn a_screen_without_a_chosen_page_returns_to_the_one_it_opened() {
    let bench = Bench::new();
    bench
        .db
        .execute("UPDATE displays SET url = '' WHERE id = 'hall'", [])
        .unwrap();
    bench.lunch("hall", "11:30", "14:30");
    bench.follow("2027-01-04T12:00").await.1.unwrap();
    assert_eq!(bench.asked("hall").0, LUNCH);
    bench.follow("2027-01-04T15:00").await.1.unwrap();
    assert_eq!(bench.asked("hall").0, "");
}

/// Slots are set around the current time when an order is recorded now.
fn clock(now: Timestamp, minutes: i64) -> String {
    let time = now + jiff::SignedDuration::from_mins(minutes);
    let time = time.in_tz("Europe/Paris").unwrap().time();
    format!("{:02}:{:02}", time.hour(), time.minute())
}

#[tokio::test]
async fn a_screen_is_switched_off_then_on_with_the_right_page() {
    let bench = Bench::new();
    let (address, fingerprint, asked) = agent(bench.directory.path()).await;
    bench.moves("bar", &address, &fingerprint);
    bench.slot("bar", "23:00", "07:00", SlotContent::Off);
    bench.lunch("bar", "07:00", "09:00");
    for (at, power) in [
        ("2027-01-04T22:59", "on"),
        ("2027-01-04T23:00", "off"),
        ("2027-01-05T03:00", "off"),
        ("2027-01-05T07:00", "on"),
        ("2027-01-05T08:00", "on"),
    ] {
        bench.follow_on("bar", at).await.1.unwrap();
        assert_eq!(bench.power("bar"), power, "{at}");
    }
    // Nothing is loaded during the night, and the old page does not come back
    // for an instant in the morning.
    assert_eq!(*asked.lock().unwrap(), ["off", LUNCH, "on"]);
}

#[tokio::test]
async fn a_screen_is_switched_on_again_when_its_night_is_removed() {
    let bench = Bench::new();
    let night = bench.slot("hall", "23:00", "07:00", SlotContent::Off);
    bench.follow("2027-01-04T23:30").await.1.unwrap();
    assert_eq!(bench.power("hall"), "off");
    let at = local("2027-01-05T00:30");
    let schedules = &bench.orders.schedules;
    schedules
        .delete_slot(&screen("hall"), &night, Reach::Always, at)
        .unwrap();
    bench.follow("2027-01-05T00:30").await.1.unwrap();
    assert_eq!(bench.power("hall"), "on");
}

#[tokio::test]
async fn a_screen_someone_switches_off_comes_back_only_if_its_schedule_switches_it_off() {
    let now = Timestamp::now();
    let later = now + jiff::SignedDuration::from_mins(61);
    for (with_night, power) in [(false, "off"), (true, "on")] {
        let bench = Bench::new();
        let hall = screen("hall");
        bench.lunch("hall", &clock(now, -60), &clock(now, 60));
        if with_night {
            let (start, end) = (clock(now, 180), clock(now, 240));
            bench.slot("hall", &start, &end, SlotContent::Off);
        }
        follow(&bench.orders, &hall, now).await.1.unwrap();
        bench.order("power", "off").await;
        // The page chosen meanwhile does not switch it on.
        bench.order("url", OTHER).await;
        follow(&bench.orders, &hall, now).await.1.unwrap();
        assert_eq!(bench.power("hall"), "off");
        follow(&bench.orders, &hall, later).await.1.unwrap();
        assert_eq!(bench.asked("hall").0, USUAL);
        assert_eq!(bench.power("hall"), power, "night planned: {with_night}");
    }
}

/// The night between two days, and lunch every day.
fn with_nights() -> (Bench, String) {
    let bench = Bench::new();
    bench.lunch("hall", "11:30", "14:30");
    let night = bench.slot("hall", "23:00", "07:00", SlotContent::Off);
    (bench, night)
}

#[tokio::test]
async fn a_screen_left_off_stays_off_once_its_night_is_removed() {
    let (bench, night) = with_nights();
    bench.by_hand("off", "2027-01-04T09:30").await;
    let schedules = &bench.orders.schedules;
    let at = local("2027-01-04T10:00");
    schedules
        .delete_slot(&screen("hall"), &night, Reach::Always, at)
        .unwrap();
    for at in ["2027-01-04T10:01", "2027-01-04T11:30", "2027-01-05T07:00"] {
        assert_eq!(bench.power_after(at).await, "off", "{at}");
    }
    // The calendar does not hold on to what was asked before either.
    bench.by_hand("on", "2027-01-05T09:00").await;
    assert_eq!(bench.power_after("2027-01-05T09:01").await, "on");
}

#[tokio::test]
async fn a_screen_left_off_comes_back_at_the_next_change_once_it_has_nights() {
    let bench = Bench::new();
    bench.lunch("hall", "11:30", "14:30");
    bench.by_hand("off", "2027-01-04T15:00").await;
    assert_eq!(bench.power_after("2027-01-05T11:30").await, "off");
    let night = Slot {
        id: String::new(),
        days: every_day(),
        start: "23:00".parse().unwrap(),
        end: "07:00".parse().unwrap(),
    };
    let at = local("2027-01-05T12:00");
    let schedules = &bench.orders.schedules;
    schedules
        .add_slot(&screen("hall"), &night, SlotContent::Off, &[], at)
        .unwrap();
    assert_eq!(bench.power_after("2027-01-05T12:01").await, "off");
    assert_eq!(bench.power_after("2027-01-05T14:30").await, "on");
}

#[tokio::test]
async fn a_night_that_is_over_leaves_the_power_alone() {
    let bench = Bench::new();
    bench.lunch("hall", "11:30", "14:30");
    let closed = Slot {
        id: String::new(),
        days: Days::Once(Date::constant(2027, 1, 4)),
        start: "20:00".parse().unwrap(),
        end: "22:00".parse().unwrap(),
    };
    let at = local("2027-01-04T08:00");
    let schedules = &bench.orders.schedules;
    schedules
        .add_slot(&screen("hall"), &closed, SlotContent::Off, &[], at)
        .unwrap();
    assert_eq!(bench.power_after("2027-01-04T21:00").await, "off");
    assert_eq!(bench.power_after("2027-01-04T22:00").await, "on");
    bench.by_hand("off", "2027-01-05T09:00").await;
    assert_eq!(bench.power_after("2027-01-05T11:30").await, "off");
    bench.by_hand("on", "2027-01-08T09:00").await;
    assert_eq!(bench.power_after("2027-01-08T09:01").await, "on");
}

#[tokio::test]
async fn an_order_that_repeats_the_schedule_is_not_a_manual_change() {
    let bench = Bench::new();
    let closed = Slot {
        id: String::new(),
        days: Days::Once(Date::constant(2027, 1, 4)),
        start: "20:00".parse().unwrap(),
        end: "22:00".parse().unwrap(),
    };
    let at = local("2027-01-04T08:00");
    let schedules = &bench.orders.schedules;
    let hall = screen("hall");
    schedules
        .add_slot(&hall, &closed, SlotContent::Off, &[], at)
        .unwrap();
    let manual = || schedules.program(&hall).unwrap().unwrap().manual;
    bench.by_hand("off", "2027-01-04T09:00").await;
    assert!(manual().is_some());
    bench.by_hand("on", "2027-01-04T10:00").await;
    assert_eq!(manual(), None);

    assert_eq!(bench.power_after("2027-01-04T20:00").await, "off");
    bench.by_hand("on", "2027-01-04T20:30").await;
    assert!(manual().is_some());
    bench.by_hand("off", "2027-01-04T20:45").await;
    assert_eq!(manual(), None);
    assert_eq!(bench.power_after("2027-01-04T21:00").await, "off");
    assert_eq!(bench.power_after("2027-01-04T22:00").await, "on");
}

#[tokio::test]
async fn an_order_to_switch_off_is_given_until_it_is_answered() {
    let bench = Bench::new();
    bench.slot("bar", "23:00", "07:00", SlotContent::Off);
    bench
        .db
        .execute("UPDATE displays SET power = 'off' WHERE id = 'bar'", [])
        .unwrap();
    let away = bench.follow_on("bar", "2027-01-04T23:00").await;
    assert!(away.1.is_err());

    let (address, fingerprint, asked) = agent(bench.directory.path()).await;
    bench.moves("bar", &address, &fingerprint);
    for at in ["2027-01-04T23:01", "2027-01-05T01:00", "2027-01-05T07:00"] {
        bench.follow_on("bar", at).await.1.unwrap();
    }
    assert_eq!(*asked.lock().unwrap(), ["off", "on"]);
}

/// The order was carried out, but its answer was lost: what is stored is wrong.
#[tokio::test]
async fn the_power_does_not_depend_on_an_answer_that_was_lost() {
    let bench = Bench::new();
    let (address, fingerprint, asked) = agent(bench.directory.path()).await;
    bench.moves("bar", &address, &fingerprint);
    bench.slot("bar", "23:00", "07:00", SlotContent::Off);
    for (at, stored) in [("2027-01-04T23:00", "off"), ("2027-01-05T07:00", "on")] {
        bench
            .db
            .execute("UPDATE displays SET power = ? WHERE id = 'bar'", [stored])
            .unwrap();
        bench.follow_on("bar", at).await.1.unwrap();
    }
    assert_eq!(*asked.lock().unwrap(), ["off", "on"]);
}

#[tokio::test]
async fn a_screen_someone_switches_on_at_night_stays_on_until_the_next_change() {
    let bench = Bench::new();
    let now = Timestamp::now();
    let hall = screen("hall");
    bench.slot("hall", &clock(now, -60), &clock(now, 60), SlotContent::Off);
    follow(&bench.orders, &hall, now).await.1.unwrap();
    assert_eq!(bench.power("hall"), "off");
    bench.order("power", "on").await;
    follow(&bench.orders, &hall, now).await.1.unwrap();
    assert_eq!(bench.power("hall"), "on");

    bench.orders.schedules.resume_program(&hall).unwrap();
    follow(&bench.orders, &hall, now).await.1.unwrap();
    assert_eq!(bench.power("hall"), "off");
}

#[tokio::test]
async fn several_pages_take_turns_on_a_screen() {
    let bench = Bench::new();
    bench.rotation("hall", "11:30", "14:30");
    let (_, before) = bench.asked("hall");
    for (at, page, next, orders) in [
        ("11:30:00", LUNCH, "11:30:30", 1),
        ("11:30:12", LUNCH, "11:30:30", 1),
        ("11:30:30", OTHER, "11:30:45", 2),
        ("12:00:00", LUNCH, "12:00:30", 3),
    ] {
        let next = Some(local(&format!("2027-01-04T{next}")));
        let followed = bench.follow(&format!("2027-01-04T{at}")).await;
        assert_eq!(followed, (next, Ok(())), "{at}");
        assert_eq!(bench.asked("hall"), (page.into(), before + orders), "{at}");
    }
}

#[tokio::test]
async fn a_page_someone_chose_stops_the_turns() {
    let bench = Bench::new();
    let now = Timestamp::now();
    bench.rotation("hall", &clock(now, -5), &clock(now, 30));
    bench.order("url", USUAL).await;
    let (_, before) = bench.asked("hall");
    let (next, sent) = follow(&bench.orders, &screen("hall"), now).await;
    assert_eq!(sent, Ok(()));
    assert_eq!(bench.asked("hall"), (USUAL.into(), before));
    assert!(next.unwrap() > now + jiff::SignedDuration::from_mins(20));
}

#[tokio::test]
async fn a_screen_that_does_not_answer_is_not_tried_at_each_turn() {
    let bench = Bench::new();
    bench.rotation("bar", "11:30", "14:30");
    let (next, sent) = bench.follow_on("bar", "2027-01-04T12:00").await;
    assert!(sent.is_err());
    assert_eq!(next, Some(local("2027-01-04T14:30")));
}

#[tokio::test]
async fn a_page_someone_chose_stays_until_the_next_change() {
    let bench = Bench::new();
    let now = Timestamp::now();
    bench.lunch("hall", &clock(now, -60), &clock(now, 60));
    let at = |minutes: i64| now + jiff::SignedDuration::from_mins(minutes);
    let hall = screen("hall");
    follow(&bench.orders, &hall, now).await.1.unwrap();
    assert_eq!(bench.asked("hall").0, LUNCH);

    bench.order("url", &format!("  {OTHER} ")).await;
    follow(&bench.orders, &hall, at(30)).await.1.unwrap();
    assert_eq!(bench.asked("hall").0, OTHER);

    follow(&bench.orders, &hall, at(61)).await.1.unwrap();
    assert_eq!(bench.asked("hall").0, USUAL);
    let program = bench.orders.schedules.program(&hall).unwrap().unwrap();
    assert_eq!(program.manual, None);
}

#[tokio::test]
async fn a_missed_refresh_is_caught_up_once_and_only_for_the_same_page() {
    let bench = Bench::new();
    bench.refresh("hall", "07:00");
    let seven = |day: &str| Some(local(&format!("{day}T07:00")));
    let planned = bench.follow("2027-01-04T09:00").await;
    assert_eq!(planned, (seven("2027-01-05"), Ok(())));

    // The screen is away: it stays due.
    let away = (seven("2027-01-06"), Err("display_offline".to_owned()));
    assert_eq!(bench.follow("2027-01-05T07:00").await, away);
    assert_eq!(bench.follow("2027-01-05T09:00").await, away);

    // It got another page since: nothing is left to refresh.
    bench.lunch("hall", "11:30", "14:30");
    bench.follow("2027-01-05T12:00").await.1.unwrap();
    assert_eq!(bench.refreshed_at(), Some(local("2027-01-05T12:00")));
    bench.follow("2027-01-05T13:00").await.1.unwrap();

    // A screen that is off loads its page when it is switched on.
    bench.follow("2027-01-05T15:00").await.1.unwrap();
    bench
        .db
        .execute("UPDATE displays SET power = 'off' WHERE id = 'hall'", [])
        .unwrap();
    bench.follow("2027-01-06T07:00").await.1.unwrap();
    assert_eq!(bench.refreshed_at(), Some(local("2027-01-06T07:00")));
}

/// Put back from a backup, a controller is behind the screens it gave orders to since.
#[tokio::test]
async fn a_screen_ahead_of_a_restored_controller_follows_the_next_page() {
    let bench = Bench::new();
    let (address, fingerprint, asked) = agent_at(bench.directory.path(), 7).await;
    bench.moves("bar", &address, &fingerprint);
    let ScreenOrders {
        displays, secrets, ..
    } = &*bench.orders;
    displays
        .command(secrets, "here", "bar", "url", LUNCH)
        .await
        .unwrap();
    assert_eq!(*asked.lock().unwrap(), [LUNCH]);
    assert_eq!(bench.asked("bar"), (LUNCH.into(), 8));
}

#[tokio::test]
async fn a_screen_is_refreshed_once_and_one_that_cannot_be_is_left_alone() {
    let bench = Bench::new();
    let (address, fingerprint, asked) = agent(bench.directory.path()).await;
    bench.moves("bar", &address, &fingerprint);
    bench.refresh("bar", "07:00");
    for at in ["2027-01-05T07:00", "2027-01-05T07:01", "2027-01-05T09:00"] {
        bench.follow_on("bar", at).await.1.unwrap();
    }
    assert_eq!(*asked.lock().unwrap(), ["refresh"]);

    bench
        .db
        .execute(
            "UPDATE displays SET protocol_major = 2, capabilities = '[\"content.navigate\"]'
             WHERE id = 'hall'",
            [],
        )
        .unwrap();
    bench.refresh("hall", "07:00");
    bench.follow("2027-01-05T07:00").await.1.unwrap();
    assert_eq!(bench.refreshed_at(), Some(local("2027-01-05T07:00")));
}

#[tokio::test]
async fn an_order_waits_for_the_calendar_and_counts_from_when_it_was_given() {
    let bench = Bench::new();
    bench.lunch("hall", "00:00", "00:00");
    let before = bench.asked("hall");
    let turn = bench.orders.turns.take("hall").await;
    let orders = Arc::clone(&bench.orders);
    let given = tokio::spawn(async move {
        let order = Order {
            workspace: "here".into(),
            display_id: "hall".into(),
            action: "url".into(),
            value: OTHER.into(),
        };
        orders
            .send(order)
            .await
            .map(|_| ())
            .map_err(|error| error.code)
    });
    let orders = Arc::clone(&bench.orders);
    let followed =
        tokio::spawn(async move { follow(&orders, &screen("hall"), Timestamp::now()).await });
    // Times are kept in seconds.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(bench.asked("hall"), before);
    let released = Timestamp::now().as_second();
    drop(turn);
    given.await.unwrap().unwrap();
    followed.await.unwrap().1.unwrap();
    let program = bench.orders.schedules.program(&screen("hall")).unwrap();
    let manual = program.unwrap().manual.unwrap();
    assert_eq!(manual.url.as_deref(), Some(OTHER));
    assert!(manual.at.as_second() < released);
}

#[tokio::test]
async fn the_starting_page_someone_asked_for_is_a_manual_change() {
    let bench = Bench::new();
    bench.lunch("hall", "00:00", "00:00");
    bench.order("reset", "").await;
    let program = bench.orders.schedules.program(&screen("hall")).unwrap();
    assert_eq!(program.unwrap().manual.unwrap().url.as_deref(), Some(""));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_local_screen_does_not_hold_the_others() {
    let bench = Bench::new();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("https://{}", silent.local_addr().unwrap());
    bench.moves("bar", &address, &"ab".repeat(32));
    bench
        .db
        .execute(
            "INSERT INTO displays (id, agent_url, agent_fingerprint, display_id, label, ticket,
                state, url, power, workspace_id, transport, token)
             SELECT 'shop', '', '', 'HDMI-1', 'Shop', 't-shop', state, url, power, workspace_id,
                transport, token FROM displays WHERE id = 'bar'",
            [],
        )
        .unwrap();
    let (address, fingerprint, asked) = agent(bench.directory.path()).await;
    bench.moves("shop", &address, &fingerprint);
    bench.lunch("bar", "00:00", "00:00");
    let changed = Arc::new(Notify::new());
    let calendar = bench.calendar(&changed);
    // The silent screen is being asked.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = Instant::now();
    bench.lunch("shop", "00:00", "00:00");
    changed.notify_one();
    bench.until("shop", LUNCH).await;
    let order = Order {
        workspace: "here".into(),
        display_id: "shop".into(),
        action: "url".into(),
        value: OTHER.into(),
    };
    assert!(bench.orders.send(order).await.is_ok());
    assert_eq!(*asked.lock().unwrap(), [LUNCH, OTHER]);
    assert!(started.elapsed() < Duration::from_secs(3));
    calendar.shutdown().await;
}

#[tokio::test]
async fn a_new_schedule_applies_at_once() {
    let bench = Bench::new();
    let changed = Arc::new(Notify::new());
    let calendar = bench.calendar(&changed);
    tokio::time::sleep(Duration::from_millis(100)).await;
    bench.lunch("bar", "00:00", "00:00");
    bench.lunch("hall", "00:00", "00:00");
    changed.notify_one();
    bench.until("hall", LUNCH).await;
    assert_eq!(bench.asked("bar").0, USUAL);

    let page = bench.orders.schedules.pages("here").unwrap().remove(0);
    let moved = crate::storage::schedules::SavedPage {
        url: OTHER.into(),
        ..page
    };
    bench.orders.schedules.change_page("here", &moved).unwrap();
    changed.notify_one();
    bench.until("hall", OTHER).await;

    calendar.shutdown().await;
}

#[test]
fn a_screen_that_does_not_answer_is_tried_less_and_less_often() {
    let mut look = Look {
        at: Instant::now(),
        retry: Duration::ZERO,
        running: None,
        again: false,
    };
    let hall = screen("hall");
    let mut waits = Vec::new();
    let away = || Err("agent_unreachable".to_owned());
    for _ in 0..6 {
        let before = Instant::now();
        look.finish(&hall, (None, away()));
        waits.push((look.at - before).as_secs());
    }
    assert_eq!(waits, [5, 10, 20, 40, 60, 60]);

    let before = Instant::now();
    look.finish(&hall, (None, Ok(())));
    assert_eq!((look.at - before).as_secs(), 60);
    look.finish(&hall, (None, away()));
    assert_eq!(look.retry, FIRST_RETRY);

    // It is looked at again when its program changes, even while it is away.
    for outcome in [Ok(()), away()] {
        look.retry = LONGEST_WAIT;
        let before = Instant::now();
        let next = Timestamp::now() + Duration::from_secs(20);
        look.finish(&hall, (Some(next), outcome));
        assert!((19..=20).contains(&(look.at - before).as_secs()));
    }

    // The schedule changed while the screen was being asked.
    look.again = true;
    look.finish(&hall, (None, Ok(())));
    assert!(look.at <= Instant::now());
}
