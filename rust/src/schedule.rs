// SPDX-License-Identifier: AGPL-3.0-only

//! What a screen follows at a given instant, computed from its schedule alone.

use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{SignedDuration, Span, Timestamp};

/// Yesterday's slot may still run, and a weekly slot lost to the spring jump
/// comes back a week later: two weeks after today are enough.
const DAYS_AROUND: usize = 16;

/// The days a slot starts on, or a refresh happens on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Days {
    Weekly {
        weekdays: Vec<Weekday>,
        first: Date,
        last: Option<Date>,
    },
    Once(Date),
}

/// Times are read on a clock. An end that is not after the start is on the
/// next day.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Slot {
    pub id: String,
    pub days: Days,
    pub start: Time,
    pub end: Time,
}

/// The first time two slots of the same level are both due.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Overlap {
    pub start: DateTime,
    pub end: DateTime,
    /// The hours the first slot could take instead, on the same day.
    pub move_to: Option<(Time, Time)>,
    /// Whether the second slot is due before `start`, and after `end`.
    pub before: bool,
    pub after: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refresh {
    pub id: String,
    pub days: Days,
    pub time: Time,
}

pub struct Schedule {
    pub time_zone: TimeZone,
    pub slots: Vec<Slot>,
    pub refreshes: Vec<Refresh>,
}

/// One run of a slot, from `start` up to but not including `end`.
#[derive(Clone, Copy, Debug)]
struct Run<'a> {
    slot: &'a Slot,
    start: Timestamp,
    end: Timestamp,
}

impl Schedule {
    /// The slot to follow, or none for the usual page.
    pub fn slot_at(&self, instant: Timestamp) -> Option<&Slot> {
        self.run_at(instant).map(|run| run.slot)
    }

    /// When the slot to follow started.
    pub fn followed_since(&self, instant: Timestamp) -> Option<Timestamp> {
        self.run_at(instant).map(|run| run.start)
    }

    /// The first instant after `after` when another slot, or the usual page, is
    /// followed. A slot hidden by a single day is not a change.
    pub fn next_change(&self, after: Timestamp) -> Option<Timestamp> {
        let followed = |instant| self.run_at(instant).map(|run| (&run.slot.id, run.start));
        let current = followed(after);
        let mut instant = after;
        loop {
            instant = self.next_boundary(instant)?;
            if followed(instant) != current {
                return Some(instant);
            }
        }
    }

    pub fn manual_change_holds(&self, made_at: Timestamp, now: Timestamp) -> bool {
        self.next_change(made_at).is_none_or(|change| now < change)
    }

    /// The slots followed between two instants, with the hours they are visible.
    pub fn followed(&self, from: Timestamp, to: Timestamp) -> Vec<(&Slot, Timestamp, Timestamp)> {
        // A slot lasts a day at most: two days before `from`, none is cut.
        let mut instant = from
            .saturating_sub(SignedDuration::from_hours(48))
            .unwrap_or(from);
        let mut runs = Vec::new();
        while instant < to {
            let end = self.next_change(instant);
            if let (Some(slot), Some(end)) = (self.slot_at(instant), end)
                && end > from
            {
                runs.push((slot, instant, end));
            }
            instant = end.unwrap_or(to);
        }
        runs
    }

    pub fn next_refresh(&self, after: Timestamp) -> Option<Timestamp> {
        let today = self.date_at(after);
        self.refreshes
            .iter()
            .flat_map(|refresh| {
                refresh
                    .days
                    .from(today)
                    .filter_map(|day| self.instant(day.to_datetime(refresh.time)))
                    .find(|instant| *instant > after)
            })
            .min()
    }

    /// The latest refresh due at `now`, to catch up on one that was missed.
    pub fn last_refresh(&self, now: Timestamp) -> Option<Timestamp> {
        let today = self.date_at(now);
        self.refreshes
            .iter()
            .flat_map(|refresh| {
                refresh
                    .days
                    .until(today)
                    .filter_map(|day| self.instant(day.to_datetime(refresh.time)))
                    .find(|instant| *instant <= now)
            })
            .max()
    }

    fn run_at(&self, instant: Timestamp) -> Option<Run<'_>> {
        self.slots
            .iter()
            .filter_map(|slot| {
                self.runs(slot, instant)
                    .next()
                    .filter(|run| run.start <= instant)
            })
            .min_by_key(|run| matches!(run.slot.days, Days::Weekly { .. }))
    }

    fn next_boundary(&self, after: Timestamp) -> Option<Timestamp> {
        self.slots
            .iter()
            .filter_map(|slot| {
                let run = self.runs(slot, after).next()?;
                Some(if run.start > after {
                    run.start
                } else {
                    run.end
                })
            })
            .min()
    }

    /// Whether a slot is running or still to come.
    pub fn is_ahead(&self, slot: &Slot, instant: Timestamp) -> bool {
        self.runs(slot, instant).next().is_some()
    }

    /// The runs of a slot that are not over at `instant`, in order.
    fn runs<'a>(&'a self, slot: &'a Slot, instant: Timestamp) -> impl Iterator<Item = Run<'a>> {
        slot.days
            .from(self.date_at(instant))
            .filter_map(move |day| {
                let (start, end) = slot.on(day)?;
                Some(Run {
                    slot,
                    start: self.instant(start)?,
                    end: self.instant(end)?,
                })
            })
            .filter(move |run| run.end > instant)
    }

    fn date_at(&self, instant: Timestamp) -> Date {
        self.time_zone.to_datetime(instant).date()
    }

    /// A time skipped by the clock is the first instant after the jump; a time
    /// read twice is its first pass. The order of times is kept, so slots that
    /// follow each other neither overlap nor leave a gap.
    fn instant(&self, time: DateTime) -> Option<Timestamp> {
        match self.time_zone.to_ambiguous_timestamp(time).offset() {
            AmbiguousOffset::Unambiguous { offset } => offset.to_timestamp(time).ok(),
            AmbiguousOffset::Fold { before, .. } => before.to_timestamp(time).ok(),
            AmbiguousOffset::Gap { after, .. } => {
                let before_the_jump = after.to_timestamp(time).ok()?;
                let jump = self.time_zone.following(before_the_jump).next()?;
                Some(jump.timestamp())
            }
        }
    }
}

impl Slot {
    /// The first time this slot and another of the same level are both due.
    pub fn overlap(&self, other: &Slot) -> Option<Overlap> {
        let (day, other_day) = self.meeting(other)?;
        let (start, end) = self.on(day)?;
        let (other_start, other_end) = other.on(other_day)?;
        let move_to = if other_end < end && other_end.date() == day {
            Some((other_end.time(), self.end))
        } else {
            (start < other_start).then(|| (self.start, other_start.time()))
        };
        let (from, to) = (start.max(other_start), end.min(other_end));
        Some(Overlap {
            start: from,
            end: to,
            move_to,
            before: other_start < from,
            after: to < other_end,
        })
    }

    /// The first days on which the two slots start and meet.
    fn meeting(&self, other: &Slot) -> Option<(Date, Date)> {
        if matches!(self.days, Days::Once(_)) != matches!(other.days, Days::Once(_)) {
            return None;
        }
        let both = self.days.first().max(other.days.first());
        self.days
            .from(both)
            .filter_map(|day| Some((day, self.on(day)?)))
            .flat_map(|(day, (start, end))| {
                other
                    .days
                    .from(both)
                    .filter_map(|other_day| Some((other_day, other.on(other_day)?)))
                    .filter(move |(_, (other_start, other_end))| {
                        start < *other_end && *other_start < end
                    })
                    .map(move |(other_day, (other_start, _))| {
                        (start.max(other_start), (day, other_day))
                    })
            })
            .min()
            .map(|(_, days)| days)
    }

    /// What is left of this slot once it gives way to all the others.
    pub fn apart<'a>(&self, others: impl Iterator<Item = &'a Slot>) -> Vec<Slot> {
        others.fold(vec![self.clone()], |parts, other| {
            parts.iter().flat_map(|part| part.beside(other)).collect()
        })
    }

    /// What is left of this slot when it gives way to another of the same
    /// level: other days and other hours are kept.
    pub fn beside(&self, other: &Slot) -> Vec<Slot> {
        let mut kept: Vec<Slot> = Vec::new();
        let mut left = vec![self.clone()];
        while let Some(slot) = left.pop() {
            match slot.without(other) {
                Some(parts) => left.extend(parts),
                None => kept.push(slot),
            }
        }
        // Days were set apart one by one: put back together those alike.
        kept.sort_by_key(|slot| (slot.days.first(), slot.start));
        let mut slots: Vec<Slot> = Vec::new();
        for slot in kept {
            let alike = slots.iter_mut().find(|other| {
                (other.start, other.end) == (slot.start, slot.end)
                    && other.days.period() == slot.days.period()
            });
            match (alike.map(|slot| &mut slot.days), &slot.days) {
                (Some(Days::Weekly { weekdays, .. }), Days::Weekly { weekdays: more, .. }) => {
                    weekdays.extend(more);
                    weekdays.sort_by_key(|day| day.to_monday_zero_offset());
                }
                _ => slots.push(slot),
            }
        }
        slots
    }

    /// Cuts out the first meeting, on every week it comes back.
    fn without(&self, other: &Slot) -> Option<Vec<Slot>> {
        let (day, other_day) = self.meeting(other)?;
        let (start, end) = self.on(day)?;
        let (other_start, other_end) = other.on(other_day)?;
        let mut parts = Vec::new();
        if start < other_start {
            parts.push((day, self.start, other_start.time()));
        }
        if other_end < end {
            parts.push((other_end.date(), other_end.time(), self.end));
        }
        let Days::Weekly {
            weekdays,
            first,
            last,
        } = &self.days
        else {
            let part = |(day, start, end)| Slot {
                days: Days::Once(day),
                start,
                end,
                ..self.clone()
            };
            return Some(parts.into_iter().map(part).collect());
        };

        let gap = days_between(other_day, day);
        let (other_first, other_last) = other.days.period();
        let from = later(other_first, gap).map_or(*first, |day| day.max(*first));
        let to = match (other_last.and_then(|day| later(day, gap)), *last) {
            (Some(one), Some(other)) => Some(one.min(other)),
            (one, other) => one.or(other),
        };
        let weekday = day.weekday();
        let on = |weekdays: Vec<Weekday>, first, last| Slot {
            days: Days::Weekly {
                weekdays,
                first,
                last,
            },
            ..self.clone()
        };
        let others = weekdays
            .iter()
            .copied()
            .filter(|day| *day != weekday)
            .collect();
        let mut slots = vec![on(others, *first, *last)];
        if let Some(eve) = later(from, -1) {
            slots.push(on(vec![weekday], *first, Some(eve)));
        }
        if let Some(next) = to.and_then(|to| later(to, 1)) {
            slots.push(on(vec![weekday], next, *last));
        }
        for (part_day, start, end) in parts {
            let gap = days_between(day, part_day);
            let Some(first) = later(from, gap) else {
                continue;
            };
            let last = to.and_then(|to| later(to, gap));
            slots.push(Slot {
                start,
                end,
                ..on(vec![part_day.weekday()], first, last)
            });
        }
        slots.retain(|slot| slot.days.happen());
        Some(slots)
    }

    /// The start and the end read on a clock, when the slot starts on `day`.
    fn on(&self, day: Date) -> Option<(DateTime, DateTime)> {
        let last_day = if self.end > self.start {
            day
        } else {
            day.tomorrow().ok()?
        };
        Some((day.to_datetime(self.start), last_day.to_datetime(self.end)))
    }
}

fn days_between(from: Date, to: Date) -> i32 {
    (to - from).get_days()
}

/// None past the last day there is, or before the first one: staying on it
/// would leave the same day to cut again, without end.
fn later(day: Date, days: i32) -> Option<Date> {
    day.checked_add(Span::new().days(days)).ok()
}

impl Days {
    fn first(&self) -> Date {
        self.period().0
    }

    /// The first day, and the last one if there is one.
    pub fn period(&self) -> (Date, Option<Date>) {
        match self {
            Self::Weekly { first, last, .. } => (*first, *last),
            Self::Once(day) => (*day, Some(*day)),
        }
    }

    /// Those from `day` on, if there are any.
    pub fn since(&self, day: Date) -> Option<Self> {
        let days = match self {
            Self::Weekly {
                weekdays,
                first,
                last,
            } => Self::Weekly {
                weekdays: weekdays.clone(),
                first: day.max(*first),
                last: *last,
            },
            Self::Once(once) if *once >= day => self.clone(),
            Self::Once(_) => return None,
        };
        days.happen().then_some(days)
    }

    /// Those before `day`, if there are any.
    pub fn before(&self, day: Date) -> Option<Self> {
        let eve = day.yesterday().ok()?;
        let days = match self {
            Self::Weekly {
                weekdays,
                first,
                last,
            } => Self::Weekly {
                weekdays: weekdays.clone(),
                first: *first,
                last: Some(last.map_or(eve, |last| last.min(eve))),
            },
            Self::Once(once) if *once < day => self.clone(),
            Self::Once(_) => return None,
        };
        days.happen().then_some(days)
    }

    /// Whether one of these days exists.
    pub fn happen(&self) -> bool {
        self.from(self.first()).next().is_some()
    }

    /// The days from the eve of `day` on, soonest first.
    fn from(&self, day: Date) -> impl Iterator<Item = Date> {
        let eve = day.yesterday().unwrap_or(day);
        let start = match self {
            Self::Weekly { first, .. } => eve.max(*first),
            Self::Once(once) => *once,
        };
        self.among(std::iter::successors(Some(start), |day| {
            day.tomorrow().ok()
        }))
    }

    /// The days up to `day`, latest first.
    fn until(&self, day: Date) -> impl Iterator<Item = Date> {
        let start = match self {
            Self::Weekly { last, .. } => last.map_or(day, |last| day.min(last)),
            Self::Once(once) => *once,
        };
        self.among(std::iter::successors(Some(start), |day| {
            day.yesterday().ok()
        }))
    }

    fn among(&self, days: impl Iterator<Item = Date>) -> impl Iterator<Item = Date> {
        days.take(DAYS_AROUND).filter(|day| self.includes(*day))
    }

    pub fn includes(&self, day: Date) -> bool {
        match self {
            Self::Weekly {
                weekdays,
                first,
                last,
            } => {
                *first <= day
                    && last.is_none_or(|last| day <= last)
                    && weekdays.contains(&day.weekday())
            }
            Self::Once(once) => *once == day,
        }
    }
}

#[cfg(test)]
mod tests;
