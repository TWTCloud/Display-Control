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

const EVERY_DAY: [Weekday; 7] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
    Weekday::Saturday,
    Weekday::Sunday,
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
            id: String::new(),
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
                id: String::new(),
                days: weekly("", &WEEKDAYS, "00:00", "00:00").days,
                time: time("08:00"),
            },
            Refresh {
                id: String::new(),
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

fn until(mut slot: Slot, day: Date) -> Slot {
    let Days::Weekly { last, .. } = &mut slot.days else {
        unreachable!()
    };
    *last = Some(day);
    slot
}

fn from(mut slot: Slot, day: Date) -> Slot {
    let Days::Weekly { first, .. } = &mut slot.days else {
        unreachable!()
    };
    *first = day;
    slot
}

#[test]
fn slots_of_the_same_level_overlap_from_a_given_day() {
    let lunch = weekly("lunch", &WEEKDAYS, "11:30", "14:30");
    let sunday = [Weekday::Sunday];
    let monday = [Weekday::Monday];
    let spring = date(2027, 3, 1);
    for (first, second, day) in [
        // End to end, then one minute too long.
        (&lunch, weekly("b", &WEEKDAYS, "14:30", "18:00"), None),
        (
            &lunch,
            weekly("b", &WEEKDAYS, "14:29", "18:00"),
            Some(date(2027, 1, 1)),
        ),
        (&lunch, weekly("b", &sunday, "11:30", "14:30"), None),
        // Sunday night runs into Monday.
        (
            &weekly("a", &monday, "01:00", "10:00"),
            weekly("b", &sunday, "18:30", "02:00"),
            Some(date(2027, 1, 4)),
        ),
        (
            &weekly("a", &monday, "02:00", "10:00"),
            weekly("b", &sunday, "18:30", "02:00"),
            None,
        ),
        // One stops before the other begins, then on the same day.
        (
            &until(lunch.clone(), date(2027, 2, 28)),
            from(lunch.clone(), spring),
            None,
        ),
        (
            &until(lunch.clone(), spring),
            from(lunch.clone(), spring),
            Some(spring),
        ),
        (
            &once("a", spring, "19:00", "04:00"),
            once("b", date(2027, 3, 2), "03:00", "05:00"),
            Some(date(2027, 3, 2)),
        ),
        (
            &once("a", spring, "19:00", "04:00"),
            once("b", date(2027, 3, 3), "03:00", "05:00"),
            None,
        ),
        // A single day comes before the week: they never conflict.
        (&lunch, once("b", spring, "11:30", "14:30"), None),
    ] {
        let first_day = |overlap: Option<Overlap>| overlap.map(|overlap| overlap.start.date());
        assert_eq!(
            first_day(first.overlap(&second)),
            day,
            "{first:?} {second:?}"
        );
        assert_eq!(
            first_day(second.overlap(first)),
            day,
            "{second:?} {first:?}"
        );
    }
}

#[test]
fn a_refresh_at_a_time_skipped_in_spring_happens_once_after_the_jump() {
    let schedule = Schedule {
        refreshes: vec![Refresh {
            id: String::new(),
            days: weekly("", &[Weekday::Sunday], "00:00", "00:00").days,
            time: time("02:30"),
        }],
        ..schedule(Vec::new())
    };
    let jump = utc("2027-03-28T01:00:00Z");
    assert_eq!(
        schedule.next_refresh(utc("2027-03-28T00:00:00Z")),
        Some(jump)
    );
    assert_eq!(schedule.next_refresh(jump), Some(local("2027-04-04T02:30")));
    assert_eq!(
        schedule.last_refresh(utc("2027-03-28T02:00:00Z")),
        Some(jump)
    );
}

#[test]
fn a_refresh_keeps_to_its_first_and_last_days() {
    let schedule = Schedule {
        refreshes: vec![Refresh {
            id: String::new(),
            days: Days::Weekly {
                weekdays: vec![Weekday::Monday],
                first: date(2027, 1, 11),
                last: Some(date(2027, 1, 18)),
            },
            time: time("07:00"),
        }],
        ..schedule(Vec::new())
    };
    let (first, last) = (local("2027-01-11T07:00"), local("2027-01-18T07:00"));
    assert_eq!(schedule.last_refresh(local("2027-01-05T12:00")), None);
    assert_eq!(
        schedule.next_refresh(local("2027-01-05T12:00")),
        Some(first)
    );
    assert_eq!(schedule.next_refresh(last), None);
    assert_eq!(schedule.last_refresh(local("2027-01-25T12:00")), Some(last));
    assert_eq!(schedule.last_refresh(local("2027-06-01T12:00")), Some(last));
}

/// The controller refuses these; a restored or edited database may hold them.
#[test]
fn unexpected_schedules_neither_panic_nor_loop() {
    let monday = [Weekday::Monday];
    let now = local("2027-01-04T12:00");

    let overlapping = schedule(vec![
        weekly("a", &monday, "11:00", "13:00"),
        weekly("b", &monday, "11:30", "14:00"),
    ]);
    assert_eq!(followed(&overlapping, now), Some("a"));
    assert_eq!(
        overlapping.next_change(now),
        Some(local("2027-01-04T13:00"))
    );

    let never = schedule(vec![
        weekly("no day", &[], "11:00", "13:00"),
        until(
            weekly("over before it began", &monday, "11:00", "13:00"),
            date(2026, 12, 1),
        ),
        once("last day", Date::MAX, "11:00", "11:00"),
        once("first day", Date::MIN, "11:00", "11:00"),
    ]);
    assert_eq!(followed(&never, now), None);
    for instant in [Timestamp::MIN, Timestamp::MAX] {
        assert_eq!(followed(&never, instant), None);
        never.next_change(instant);
    }
}

#[test]
fn each_schedule_follows_its_own_clock() {
    let restaurant = |name: &str| Schedule {
        time_zone: TimeZone::get(name).unwrap(),
        ..schedule(vec![weekly("lunch", &WEEKDAYS, "11:30", "14:30")])
    };
    let now = utc("2027-01-04T15:00:00Z");
    assert_eq!(followed(&restaurant("Europe/Paris"), now), None);
    assert_eq!(followed(&restaurant("America/Martinique"), now), None);
    assert_eq!(followed(&restaurant("Atlantic/Azores"), now), Some("lunch"));
    assert_eq!(
        followed(
            &restaurant("America/Martinique"),
            utc("2027-01-04T15:30:00Z")
        ),
        Some("lunch")
    );
}

#[test]
fn an_overlap_says_when_and_what_each_slot_could_keep() {
    let hours = |start: &str, end: &str| Some((time(start), time(end)));
    let monday = [Weekday::Monday];
    let sunday = [Weekday::Sunday];
    for (new, old, from, to, move_to, before, after) in [
        // The new one runs over the end of the old one, then over its start.
        (
            weekly("new", &monday, "14:00", "17:30"),
            weekly("old", &WEEKDAYS, "11:30", "14:30"),
            "2027-01-04T14:00",
            "2027-01-04T14:30",
            hours("14:30", "17:30"),
            true,
            false,
        ),
        (
            weekly("new", &monday, "10:00", "12:00"),
            weekly("old", &WEEKDAYS, "11:30", "14:30"),
            "2027-01-04T11:30",
            "2027-01-04T12:00",
            hours("10:00", "11:30"),
            false,
            true,
        ),
        // One inside the other.
        (
            weekly("new", &monday, "12:00", "13:00"),
            weekly("old", &WEEKDAYS, "11:30", "14:30"),
            "2027-01-04T12:00",
            "2027-01-04T13:00",
            None,
            true,
            true,
        ),
        (
            weekly("new", &monday, "11:00", "15:00"),
            weekly("old", &WEEKDAYS, "11:30", "14:30"),
            "2027-01-04T11:30",
            "2027-01-04T14:30",
            hours("14:30", "15:00"),
            false,
            false,
        ),
        // Sunday night runs into Monday.
        (
            weekly("new", &monday, "01:00", "10:00"),
            weekly("old", &sunday, "18:30", "02:00"),
            "2027-01-04T01:00",
            "2027-01-04T02:00",
            hours("02:00", "10:00"),
            true,
            false,
        ),
        // Starting after the old one would move the new one to the next day.
        (
            weekly("new", &sunday, "18:00", "03:00"),
            weekly("old", &sunday, "18:30", "02:00"),
            "2027-01-03T18:30",
            "2027-01-04T02:00",
            hours("18:00", "18:30"),
            false,
            false,
        ),
    ] {
        assert_eq!(
            new.overlap(&old),
            Some(Overlap {
                start: from.parse().unwrap(),
                end: to.parse().unwrap(),
                move_to,
                before,
                after,
            }),
            "{new:?} {old:?}"
        );
    }
}

/// The days, the hours, then the first and last days.
fn described(slots: &[Slot]) -> Vec<String> {
    let describe = |slot: &Slot| {
        let days = match &slot.days {
            Days::Once(day) => day.to_string(),
            Days::Weekly {
                weekdays,
                first,
                last,
            } => {
                let days: Vec<_> = weekdays
                    .iter()
                    .map(|day| day.to_monday_one_offset().to_string())
                    .collect();
                let last = last.map_or(String::new(), |day| day.to_string());
                format!("{} {first}..{last}", days.join(""))
            }
        };
        let hours = |time: Time| format!("{:02}:{:02}", time.hour(), time.minute());
        format!("{}-{} {days}", hours(slot.start), hours(slot.end))
    };
    let mut slots: Vec<_> = slots.iter().map(describe).collect();
    slots.sort();
    slots
}

#[test]
fn a_slot_gives_way_only_on_the_days_and_hours_it_must() {
    let spring = date(2027, 3, 1);
    let lunch = weekly("lunch", &WEEKDAYS, "11:30", "14:30");
    let wednesday = [Weekday::Wednesday];
    let night = weekly("night", &[Weekday::Sunday], "18:30", "07:00");
    let snack = weekly("snack", &wednesday, "14:00", "17:30");
    let event = weekly("event", &wednesday, "11:00", "15:00");
    let early = from(
        weekly("early", &[Weekday::Monday], "01:00", "02:00"),
        date(2027, 1, 11),
    );
    let always = weekly("always", &EVERY_DAY, "23:00", "22:00");

    for (old, new, mut left) in [
        (
            &lunch,
            snack.clone(),
            vec![
                "11:30-14:30 1245 2027-01-01..",
                "11:30-14:00 3 2027-01-01..",
            ],
        ),
        // From March to the end of April only.
        (
            &lunch,
            until(from(snack.clone(), spring), date(2027, 4, 30)),
            vec![
                "11:30-14:30 1245 2027-01-01..",
                "11:30-14:30 3 2027-01-01..2027-02-28",
                "11:30-14:00 3 2027-03-01..2027-04-30",
                "11:30-14:30 3 2027-05-01..",
            ],
        ),
        // Nothing is left on that day, then a hole in the middle.
        (&lunch, event, vec!["11:30-14:30 1245 2027-01-01.."]),
        (
            &lunch,
            weekly("short", &WEEKDAYS, "12:00", "13:00"),
            vec![
                "11:30-12:00 12345 2027-01-01..",
                "13:00-14:30 12345 2027-01-01..",
            ],
        ),
        // Sunday night gives way on Monday: its second part starts on Monday.
        (
            &night,
            early,
            vec![
                "18:30-07:00 7 2027-01-01..2027-01-09",
                "18:30-01:00 7 2027-01-10..",
                "02:00-07:00 1 2027-01-11..",
            ],
        ),
        // It meets the slot of the day and the one of the day before.
        (&night, always, vec!["22:00-23:00 7 2027-01-02.."]),
        (
            &once("party", spring, "19:00", "04:00"),
            once("after", date(2027, 3, 2), "01:00", "02:00"),
            vec!["19:00-01:00 2027-03-01", "02:00-04:00 2027-03-02"],
        ),
        // They do not meet.
        (
            &lunch,
            once("closed", spring, "11:30", "14:30"),
            vec!["11:30-14:30 12345 2027-01-01.."],
        ),
    ] {
        let kept = old.beside(&new);
        left.sort_unstable();
        assert_eq!(described(&kept), left, "{new:?}");
        for slot in &kept {
            assert_eq!(slot.overlap(&new), None);
        }
    }
}

/// There is no day before the first nor after the last to leave to the slot. The
/// time limit fails the test instead of blocking the others.
#[test]
fn a_slot_gives_way_on_the_first_and_last_days_there_are() {
    for day in [Date::MIN, Date::MAX] {
        let on_that_day = |slot: Slot| match slot.days {
            Days::Weekly { last, .. } => Slot {
                days: Days::Weekly {
                    weekdays: vec![day.weekday()],
                    first: day,
                    last,
                },
                ..slot
            },
            Days::Once(_) => slot,
        };
        let old = on_that_day(weekly("old", &[], "10:00", "18:00"));
        let new = on_that_day(weekly("new", &[], "12:00", "14:00"));
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send((old.beside(&new), new)));
        let (kept, new) = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("the slot of {day} never gave way"));
        assert!(!kept.is_empty(), "{day}");
        for slot in &kept {
            assert_eq!(slot.overlap(&new), None, "{day}");
        }
    }
}

#[test]
fn a_week_lists_what_is_followed_with_its_visible_hours() {
    let weekend = [Weekday::Saturday, Weekday::Sunday];
    let schedule = schedule(vec![
        weekly(
            "night",
            &[Weekday::Friday, Weekday::Saturday],
            "23:00",
            "07:00",
        ),
        weekly("brunch", &weekend, "11:00", "15:00"),
        once("jazz", date(2027, 1, 15), "18:30", "02:00"),
    ]);
    let runs: Vec<_> = schedule
        .followed(local("2027-01-16T00:00"), local("2027-01-17T00:00"))
        .into_iter()
        .map(|(slot, start, end)| (slot.id.as_str(), start, end))
        .collect();
    assert_eq!(
        runs,
        [
            ("jazz", local("2027-01-15T18:30"), local("2027-01-16T02:00")),
            (
                "night",
                local("2027-01-16T02:00"),
                local("2027-01-16T07:00")
            ),
            (
                "brunch",
                local("2027-01-16T11:00"),
                local("2027-01-16T15:00")
            ),
            (
                "night",
                local("2027-01-16T23:00"),
                local("2027-01-17T07:00")
            ),
        ]
    );
    assert_eq!(
        schedule.followed(local("2027-01-19T00:00"), local("2027-01-20T00:00")),
        []
    );
}

/// Every hour of eight weeks: the new slot takes its hours, and
/// nothing else changes.
#[test]
fn giving_way_changes_nothing_but_the_hours_of_the_new_slot() {
    // A small generator: the cases are the same at every run.
    let mut state = 20_270_104_u64;
    let mut pick = |below: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % below
    };
    let first = date(2027, 1, 4);
    for _ in 0..100 {
        let mut any = |id: &str| {
            let weekdays: Vec<_> = EVERY_DAY.into_iter().filter(|_| pick(2) == 0).collect();
            let from = later(first, pick(21) as i32).unwrap();
            let clock = |hour: u64| Time::constant(hour as i8, 0, 0, 0);
            Slot {
                id: id.to_owned(),
                days: Days::Weekly {
                    weekdays,
                    first: from,
                    last: (pick(2) == 0).then(|| later(from, pick(28) as i32).unwrap()),
                },
                start: clock(pick(24)),
                end: clock(pick(24)),
            }
        };
        let (old, new) = (any("old"), any("new"));
        let before = schedule(vec![old.clone()]);
        let added = schedule(vec![new.clone()]);
        let kept = old.beside(&new);
        let after = schedule(kept.clone());
        let mut instant = local("2027-01-03T00:00");
        while instant < local("2027-03-01T00:00") {
            let expected =
                followed(&before, instant).is_some() && followed(&added, instant).is_none();
            assert_eq!(
                followed(&after, instant).is_some(),
                expected,
                "{instant} {old:?} {new:?} {kept:?}"
            );
            instant += SignedDuration::from_mins(60);
        }
    }
}
