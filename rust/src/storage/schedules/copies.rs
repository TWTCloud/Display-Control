// SPDX-License-Identifier: AGPL-3.0-only

//! Copying what is planned: to other displays, or to the next week.

use std::collections::BTreeSet;

use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::{Connection, OpenFlags, params};

use super::{
    ScheduleError, ScheduleStore, Screen, SlotPage, connect, day_columns, few_enough_slots,
    insert_apart, insert_refresh, on_day, refreshes, slots, start_program,
};
use crate::schedule::{Days, Refresh, Slot};

/// Part of what is planned on a display.
#[derive(Clone)]
pub struct Excerpt {
    pub slots: Vec<(Slot, SlotPage)>,
    pub refreshes: Vec<Refresh>,
}

impl Excerpt {
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        let slots = self.slots.iter().map(|(slot, _)| slot.id.as_str());
        slots.chain(self.refreshes.iter().map(|refresh| refresh.id.as_str()))
    }
}

impl ScheduleStore {
    /// What is planned from `day` on: what a copy takes from a display, and
    /// what it replaces on another.
    pub fn program_from(&self, screen: &Screen, day: Date) -> Result<Excerpt, ScheduleError> {
        let db = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(planned_from(&db, screen, day)?)
    }

    /// From `day` on, the other displays follow what is planned on `from`. The
    /// days before stay as they were. `replaced` is what someone agreed to lose:
    /// nothing changes if it is no longer what would be. A display that cannot
    /// be switched off, which `to` says, is left without the slots that do it.
    pub fn copy_program(
        &self,
        from: &Screen,
        to: &[(Screen, bool)],
        day: Date,
        replaced: &[String],
        now: Timestamp,
    ) -> Result<(), ScheduleError> {
        let screens: Vec<_> = to.iter().map(|(screen, _)| screen.clone()).collect();
        if screens.contains(from) {
            return Err(ScheduleError::UnknownDisplay);
        }
        self.write(|db| {
            let copied = planned_from(db, from, day)?;
            for screen in &screens {
                start_program(db, screen, now)?;
            }
            self.keeping_manual_changes(db, &screens, now, |db| {
                let mut left: BTreeSet<_> = replaced.iter().map(String::as_str).collect();
                for screen in &screens {
                    let lost = planned_from(db, screen, day)?;
                    if !lost.ids().all(|id| left.remove(id)) {
                        return Err(ScheduleError::Changed);
                    }
                    end_before(db, screen, day)?;
                }
                if !left.is_empty() {
                    return Err(ScheduleError::Changed);
                }
                to.iter().try_for_each(|(screen, switches_off)| {
                    let mut copied = copied.clone();
                    if !switches_off {
                        stay_on(&mut copied);
                    }
                    let mut kept = slots(db, screen)?;
                    // The last night may still run: a single day must not hide
                    // its end, even if it repeats.
                    let last_night = day.yesterday().map(|day| nights_of(&kept, day));
                    kept.extend(last_night.unwrap_or_default());
                    add(db, screen, &copied, &kept, now)
                })
            })?;
            screens
                .iter()
                .try_for_each(|screen| few_enough_slots(db, screen, now))
        })
    }

    /// The single days of a week, seven days later, where no other single day
    /// is planned. What repeats is already there.
    pub fn next_week(
        &self,
        screen: &Screen,
        week: Date,
        now: Timestamp,
    ) -> Result<Excerpt, ScheduleError> {
        let today = self.time_zone(&screen.workspace)?.to_datetime(now).date();
        let db = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(a_week_later(&db, screen, week, today)?)
    }

    pub fn copy_to_next_week(
        &self,
        screen: &Screen,
        week: Date,
        now: Timestamp,
    ) -> Result<(), ScheduleError> {
        let today = self.time_zone(&screen.workspace)?.to_datetime(now).date();
        self.edit_slots(screen, now, |db| {
            let copied = a_week_later(db, screen, week, today)?;
            add(db, screen, &copied, &slots(db, screen)?, now)
        })
    }
}

/// The usual page is shown instead of switching the display off. On a single
/// day, it still goes before what repeats.
fn stay_on(copied: &mut Excerpt) {
    let single_or_shown =
        |slot: &Slot, page: &SlotPage| *page != SlotPage::Off || matches!(slot.days, Days::Once(_));
    copied
        .slots
        .retain(|(slot, page)| single_or_shown(slot, page));
    for (_, page) in &mut copied.slots {
        if *page == SlotPage::Off {
            *page = SlotPage::Usual;
        }
    }
}

fn nights_of(planned: &[(Slot, SlotPage)], day: Date) -> Vec<(Slot, SlotPage)> {
    let that_day = planned.iter().filter(|(slot, _)| slot.days.includes(day));
    that_day
        .map(|(slot, page)| (on_day(slot, day), page.clone()))
        .collect()
}

fn planned_from(db: &Connection, screen: &Screen, day: Date) -> rusqlite::Result<Excerpt> {
    let slots = slots(db, screen)?.into_iter().filter_map(|(slot, page)| {
        let days = slot.days.since(day)?;
        Some((Slot { days, ..slot }, page))
    });
    let refreshes = refreshes(db, screen)?.into_iter().filter_map(|refresh| {
        let days = refresh.days.since(day)?;
        Some(Refresh { days, ..refresh })
    });
    Ok(Excerpt {
        slots: slots.collect(),
        refreshes: refreshes.collect(),
    })
}

fn end_before(db: &Connection, screen: &Screen, day: Date) -> rusqlite::Result<()> {
    let slots = slots(db, screen)?.into_iter();
    let slots = slots.map(|(slot, _)| ("schedule_slots", slot.id, slot.days));
    let refreshes = refreshes(db, screen)?.into_iter();
    let refreshes = refreshes.map(|refresh| ("schedule_refreshes", refresh.id, refresh.days));
    for (table, id, days) in slots.chain(refreshes) {
        match days.before(day) {
            Some(days) => db.execute(
                &format!("UPDATE {table} SET last_day = ? WHERE id = ?"),
                params![day_columns(&days).2, id],
            )?,
            None => db.execute(&format!("DELETE FROM {table} WHERE id = ?"), [id])?,
        };
    }
    Ok(())
}

fn add(
    db: &Connection,
    screen: &Screen,
    copied: &Excerpt,
    kept: &[(Slot, SlotPage)],
    now: Timestamp,
) -> Result<(), ScheduleError> {
    for (slot, page) in &copied.slots {
        insert_apart(db, screen, slot, &page.content(), kept)?;
    }
    for refresh in &copied.refreshes {
        insert_refresh(db, screen, refresh, now)?;
    }
    Ok(())
}

fn a_week_later(
    db: &Connection,
    screen: &Screen,
    week: Date,
    today: Date,
) -> rusqlite::Result<Excerpt> {
    let later = |days: &Days| match days {
        Days::Once(day) if (0..7).contains(&(*day - week).get_days()) => day
            .checked_add(jiff::Span::new().days(7))
            .ok()
            .filter(|day| *day >= today)
            .map(Days::Once),
        _ => None,
    };
    let planned = slots(db, screen)?;
    let mut moved = Vec::new();
    for (slot, page) in &planned {
        let Some(days) = later(&slot.days) else {
            continue;
        };
        let slot = Slot {
            days,
            ..slot.clone()
        };
        let parts = slot.apart(planned.iter().map(|(other, _)| other));
        moved.extend(parts.into_iter().map(|part| (part, page.clone())));
    }
    moved.sort_by_key(|(slot, _)| (slot.days.period().0, slot.start));
    let refreshes = refreshes(db, screen)?;
    let again = refreshes.iter().filter_map(|refresh| {
        let days = later(&refresh.days)?;
        let known = |other: &Refresh| other.days == days && other.time == refresh.time;
        (!refreshes.iter().any(known)).then(|| Refresh {
            days: days.clone(),
            ..refresh.clone()
        })
    });
    Ok(Excerpt {
        slots: moved,
        refreshes: again.collect(),
    })
}
