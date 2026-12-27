// SPDX-License-Identifier: AGPL-3.0-only

use jiff::civil::{Date, DateTime, Time, Weekday, date};

use super::*;

const WEEKDAYS: [Weekday; 5] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
];

fn paris() -> TimeZone {
    TimeZone::get("Europe/Paris").unwrap()
}

/// A time read on a clock in Paris.
fn local(value: &str) -> Timestamp {
    let time: DateTime = value.parse().unwrap();
    paris().to_ambiguous_timestamp(time).unambiguous().unwrap()
}

fn utc(value: &str) -> Timestamp {
    value.parse().unwrap()
}

fn time(value: &str) -> Time {
    value.parse().unwrap()
}

fn weekly(id: &str, days: &[Weekday], start: &str, end: &str) -> Slot {
    Slot {
        id: id.to_owned(),
        days: Days::Weekly {
            weekdays: days.to_vec(),
            first: date(2027, 1, 1),
            last: None,
        },
        start: time(start),
        end: time(end),
    }
}

fn once(id: &str, day: Date, start: &str, end: &str) -> Slot {
    Slot {
        id: id.to_owned(),
        days: Days::Once(day),
        start: time(start),
        end: time(end),
    }
}

fn schedule(slots: Vec<Slot>) -> Schedule {
    Schedule {
        time_zone: paris(),
        slots,
        refreshes: Vec::new(),
    }
}

fn followed(schedule: &Schedule, at: Timestamp) -> Option<&str> {
    schedule.slot_at(at).map(|slot| slot.id.as_str())
}

#[test]
fn without_slots_the_usual_page_is_followed_and_nothing_changes() {
    let schedule = schedule(Vec::new());
    let now = local("2027-01-04T12:00");
    assert_eq!(followed(&schedule, now), None);
    assert_eq!(schedule.next_change(now), None);
    assert!(schedule.manual_change_holds(now, local("2028-01-04T12:00")));
}

#[test]
fn a_weekly_slot_runs_on_its_days_from_its_start_to_its_end() {
    let schedule = schedule(vec![weekly("lunch", &WEEKDAYS, "11:30", "14:30")]);
    assert_eq!(followed(&schedule, local("2027-01-08T11:29:59")), None);
    assert_eq!(
        followed(&schedule, local("2027-01-08T11:30")),
        Some("lunch")
    );
    assert_eq!(
        followed(&schedule, local("2027-01-08T14:29:59")),
        Some("lunch")
    );
    assert_eq!(followed(&schedule, local("2027-01-08T14:30")), None);
    assert_eq!(followed(&schedule, local("2027-01-09T12:00")), None);
    assert_eq!(
        schedule.next_change(local("2027-01-08T14:30")),
        Some(local("2027-01-11T11:30"))
    );
}

#[test]
fn a_slot_belongs_to_the_day_it_starts_and_runs_past_midnight() {
    let mut evening = weekly("evening", &[Weekday::Sunday], "18:30", "02:00");
    let Days::Weekly { last, .. } = &mut evening.days else {
        unreachable!()
    };
    *last = Some(date(2027, 1, 10));
    let schedule = schedule(vec![evening]);
    assert_eq!(
        followed(&schedule, local("2027-01-11T01:59")),
        Some("evening")
    );
    assert_eq!(followed(&schedule, local("2027-01-11T02:00")), None);
    assert_eq!(followed(&schedule, local("2027-01-17T19:00")), None);
    assert_eq!(schedule.next_change(local("2027-01-11T02:00")), None);
}

#[test]
fn equal_start_and_end_last_a_whole_day() {
    let schedule = schedule(vec![weekly("day", &WEEKDAYS, "06:00", "06:00")]);
    assert_eq!(followed(&schedule, local("2027-01-04T05:59")), None);
    assert_eq!(followed(&schedule, local("2027-01-04T06:00")), Some("day"));
    assert_eq!(followed(&schedule, local("2027-01-09T05:59")), Some("day"));
    assert_eq!(followed(&schedule, local("2027-01-09T06:00")), None);
}

#[test]
fn a_slot_does_not_run_before_its_first_day() {
    let mut lunch = weekly("lunch", &WEEKDAYS, "11:30", "14:30");
    let Days::Weekly { first, .. } = &mut lunch.days else {
        unreachable!()
    };
    *first = date(2027, 9, 1);
    let schedule = schedule(vec![lunch]);
    assert_eq!(followed(&schedule, local("2027-08-31T12:00")), None);
    assert_eq!(
        schedule.next_change(local("2027-01-04T12:00")),
        Some(local("2027-09-01T11:30"))
    );
}

#[test]
fn a_single_day_comes_before_the_week_and_gives_way_at_its_end() {
    let every_day = [WEEKDAYS.as_slice(), &[Weekday::Saturday, Weekday::Sunday]].concat();
    let schedule = schedule(vec![
        weekly("evening", &every_day, "18:30", "23:00"),
        weekly("off", &every_day, "02:00", "10:00"),
        once("party", date(2027, 1, 9), "19:00", "04:00"),
    ]);
    assert_eq!(
        followed(&schedule, local("2027-01-09T18:59")),
        Some("evening")
    );
    assert_eq!(
        followed(&schedule, local("2027-01-09T19:00")),
        Some("party")
    );
    // "evening" ends and "off" starts behind the party: neither is a change.
    assert_eq!(
        schedule.next_change(local("2027-01-09T19:00")),
        Some(local("2027-01-10T04:00"))
    );
    assert_eq!(followed(&schedule, local("2027-01-10T04:00")), Some("off"));
}

#[test]
fn a_manual_change_holds_until_a_slot_starts_or_ends() {
    let schedule = schedule(vec![
        weekly("lunch", &WEEKDAYS, "11:30", "14:30"),
        weekly("evening", &WEEKDAYS, "18:30", "22:00"),
    ]);
    let holds = |made: &str, now: &str| schedule.manual_change_holds(local(made), local(now));
    assert!(holds("2027-01-04T14:00", "2027-01-04T14:29:59"));
    assert!(!holds("2027-01-04T14:00", "2027-01-04T14:30"));
    assert!(holds("2027-01-04T14:30", "2027-01-04T18:29"));
    assert!(!holds("2027-01-04T14:30", "2027-01-04T18:30"));
    assert!(!holds("2027-01-04T14:00", "2027-01-05T14:00"));
}

#[test]
fn a_manual_change_ends_when_a_slot_starts_again_the_next_day() {
    let schedule = schedule(vec![weekly("day", &WEEKDAYS, "06:00", "06:00")]);
    assert_eq!(
        schedule.next_change(local("2027-01-04T12:00")),
        Some(local("2027-01-05T06:00"))
    );
}

#[test]
fn the_hour_skipped_in_spring_leaves_no_gap_and_no_overlap() {
    let day = date(2027, 3, 28);
    let after_the_jump = utc("2027-03-28T01:00:00Z");
    let schedule = schedule(vec![
        once("skipped", day, "02:00", "02:30"),
        once("early", day, "02:30", "05:00"),
        once("morning", day, "05:00", "07:00"),
    ]);
    assert_eq!(
        followed(&schedule, utc("2027-03-28T00:59:59Z")),
        None,
        "1:59:59"
    );
    assert_eq!(followed(&schedule, after_the_jump), Some("early"), "03:00");
    assert_eq!(
        schedule.next_change(utc("2027-03-28T00:00:00Z")),
        Some(after_the_jump)
    );
    assert_eq!(
        schedule.next_change(after_the_jump),
        Some(local("2027-03-28T05:00"))
    );
    assert_eq!(
        followed(&schedule, local("2027-03-28T05:00")),
        Some("morning")
    );
}

#[test]
fn a_weekly_slot_lost_to_the_spring_jump_comes_back_the_next_week() {
    let schedule = schedule(vec![weekly("night", &[Weekday::Sunday], "02:00", "02:30")]);
    assert_eq!(
        schedule.next_change(local("2027-03-21T12:00")),
        Some(local("2027-04-04T02:00"))
    );
}

#[test]
fn the_hour_repeated_in_autumn_counts_once() {
    let day = date(2027, 10, 31);
    let schedule = Schedule {
        refreshes: vec![Refresh {
            days: Days::Once(day),
            time: time("02:30"),
        }],
        ..schedule(vec![once("night", day, "02:00", "02:30")])
    };
    let first_pass = utc("2027-10-31T00:00:00Z");
    assert_eq!(followed(&schedule, first_pass), Some("night"));
    assert_eq!(followed(&schedule, utc("2027-10-31T00:30:00Z")), None);
    assert_eq!(followed(&schedule, utc("2027-10-31T01:00:00Z")), None);
    assert_eq!(schedule.next_change(utc("2027-10-31T00:30:00Z")), None);

    let refresh = utc("2027-10-31T00:30:00Z");
    assert_eq!(schedule.next_refresh(first_pass), Some(refresh));
    assert_eq!(schedule.next_refresh(refresh), None);
    assert_eq!(
        schedule.last_refresh(utc("2027-11-02T00:00:00Z")),
        Some(refresh)
    );
}

#[test]
fn a_refresh_is_an_instant_that_never_ends_a_manual_change() {
    let schedule = Schedule {
        refreshes: vec![
            Refresh {
                days: weekly("", &WEEKDAYS, "00:00", "00:00").days,
                time: time("08:00"),
            },
            Refresh {
                days: Days::Once(date(2027, 1, 5)),
                time: time("07:00"),
            },
        ],
        ..schedule(vec![weekly("lunch", &WEEKDAYS, "11:30", "14:30")])
    };
    let monday = local("2027-01-04T07:00");
    assert_eq!(
        schedule.next_change(monday),
        Some(local("2027-01-04T11:30"))
    );
    assert_eq!(
        schedule.last_refresh(monday),
        Some(local("2027-01-01T08:00"))
    );
    assert_eq!(
        schedule.next_refresh(local("2027-01-04T08:00")),
        Some(local("2027-01-05T07:00"))
    );
    assert_eq!(
        schedule.last_refresh(local("2027-01-04T08:00")),
        Some(local("2027-01-04T08:00"))
    );
}
