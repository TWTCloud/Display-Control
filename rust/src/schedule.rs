// SPDX-License-Identifier: AGPL-3.0-only

//! What a screen follows at a given instant, computed from its schedule alone.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::tz::{AmbiguousOffset, TimeZone};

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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refresh {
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
    /// The first day this slot and another of the same level are due together.
    pub fn overlap(&self, other: &Slot) -> Option<Date> {
        if matches!(self.days, Days::Once(_)) != matches!(other.days, Days::Once(_)) {
            return None;
        }
        let both = self.days.first().max(other.days.first());
        self.days
            .from(both)
            .filter_map(|day| self.on(day))
            .flat_map(|(start, end)| {
                other
                    .days
                    .from(both)
                    .filter_map(|day| other.on(day))
                    .filter(move |(other_start, other_end)| {
                        start < *other_end && *other_start < end
                    })
                    .map(move |(other_start, _)| start.max(other_start).date())
            })
            .min()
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

impl Days {
    fn first(&self) -> Date {
        match self {
            Self::Weekly { first, .. } => *first,
            Self::Once(day) => *day,
        }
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

    fn includes(&self, day: Date) -> bool {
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
