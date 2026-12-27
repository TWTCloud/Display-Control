// SPDX-License-Identifier: AGPL-3.0-only

//! Saved pages and the schedules that use them. All of it belongs to a workspace.

use std::collections::HashMap;
use std::path::PathBuf;

use jiff::Timestamp;
use jiff::civil::{Date, Time, Weekday};
use jiff::tz::TimeZone;
use rusqlite::types::Type;
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Row, TransactionBehavior, params,
};
use thiserror::Error;
use uuid::Uuid;

use crate::schedule::{Days, Overlap, Refresh, Schedule, Slot};

mod copies;
pub use copies::Excerpt;

use super::connect;
use super::displays::Display;
use super::schema::guard_workspace_update;

/// In the order they are given out. The console owns their shades.
pub const PAGE_COLORS: [&str; 7] = [
    "sage",
    "ochre",
    "violet",
    "brown",
    "olive",
    "raspberry",
    "mauve",
];
const MAX_NAME: usize = 80;
/// Computing what comes next takes the square of their number.
const MAX_SLOTS: i64 = 200;
const MAX_REFRESHES: i64 = 200;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ScheduleError {
    #[error("could not access schedule storage")]
    Database,
    #[error("unknown saved page")]
    UnknownPage,
    #[error("a saved page needs a name of 80 characters at most")]
    InvalidName,
    #[error("another saved page has this name")]
    NameTaken,
    #[error("unknown page color")]
    InvalidColor,
    /// The labels of the displays that use the page.
    #[error("the page is still used")]
    PageInUse(Vec<String>),
    #[error("unknown display")]
    UnknownDisplay,
    #[error("unknown time zone")]
    UnknownTimeZone,
    #[error("unknown slot")]
    UnknownSlot,
    #[error("the display has too many slots")]
    TooManySlots,
    #[error("the display has too many refreshes")]
    TooManyRefreshes,
    #[error("the schedule changed in the meantime")]
    Changed,
    #[error("the slot overlaps another one")]
    Conflict(Box<Conflict>),
}

/// The slot already there, and when both would be due.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub slot: Slot,
    pub page: SlotPage,
    pub overlap: Overlap,
}

impl From<rusqlite::Error> for ScheduleError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Database
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedPage {
    pub id: String,
    pub name: String,
    pub url: String,
    pub color: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotPage {
    Saved {
        id: String,
        url: String,
    },
    /// Several pages, one after the other, over and over.
    Rotation(Vec<Turn>),
    Usual,
    /// The screen is off.
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub page_id: String,
    pub url: String,
    pub seconds: u32,
}

impl SlotPage {
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Saved { id, .. } => Some(id),
            Self::Rotation(_) | Self::Usual | Self::Off => None,
        }
    }

    fn content(&self) -> SlotContent<'_> {
        match self {
            Self::Saved { id, .. } => SlotContent::Page(id),
            Self::Rotation(turns) => {
                let turns = turns.iter();
                SlotContent::Rotation(turns.map(|turn| (&*turn.page_id, turn.seconds)).collect())
            }
            Self::Usual => SlotContent::Usual,
            Self::Off => SlotContent::Off,
        }
    }
}

/// What a new slot asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum SlotContent<'a> {
    /// The identifier of a saved page.
    Page(&'a str),
    /// The identifier of each page, and how many seconds it stays.
    Rotation(Vec<(&'a str, u32)>),
    Usual,
    Off,
}

impl<'a> SlotContent<'a> {
    fn pages(&self) -> Vec<(&'a str, Option<u32>)> {
        match self {
            Self::Page(page) => vec![(page, None)],
            Self::Rotation(turns) => turns
                .iter()
                .map(|(page, turn)| (*page, Some(*turn)))
                .collect(),
            Self::Usual | Self::Off => Vec::new(),
        }
    }
}

/// Which days a change of a repeated slot is for.
#[derive(Clone, Copy, Debug)]
pub enum Reach {
    Day(Date),
    From(Date),
    Always,
}

#[derive(Clone, Copy)]
pub enum UsualPage<'a> {
    Saved(&'a str),
    /// Empty for the page the display opens once paired.
    Url(&'a str),
}

/// What someone last asked for: a page, the power, or both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualChange {
    pub url: Option<String>,
    pub power: Option<String>,
    pub at: Timestamp,
}

/// How far its schedule went in switching a display off. From `Asked` on, it
/// comes back on, even if the slot that did it is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchedOff {
    No,
    /// The answer may be lost, or the order.
    Asked,
    Done,
}

/// What a display follows, and what it was last asked to show. A display has a
/// program once it has a slot, a refresh or a saved usual page: until then, the
/// page it shows is its usual page and nothing changes it.
pub struct Program {
    pub schedule: Schedule,
    pub slot_pages: HashMap<String, SlotPage>,
    pub usual_page_id: Option<String>,
    pub usual_url: String,
    pub manual: Option<ManualChange>,
    pub switched_off: SwitchedOff,
    pub refreshed_at: Option<Timestamp>,
    pub transport: String,
    pub url: String,
    pub power: String,
}

impl Program {
    /// A display that has none: its page is its usual page.
    pub fn without_schedule(display: &Display, time_zone: TimeZone) -> Self {
        Self {
            schedule: Schedule {
                time_zone,
                slots: Vec::new(),
                refreshes: Vec::new(),
            },
            slot_pages: HashMap::new(),
            usual_page_id: None,
            usual_url: display.url.clone(),
            manual: None,
            switched_off: SwitchedOff::No,
            refreshed_at: None,
            transport: display.transport.clone(),
            url: display.url.clone(),
            power: display.power.clone(),
        }
    }

    /// Empty for the page a display opens once paired. A display that is off
    /// keeps the page it had.
    pub fn page_at(&self, now: Timestamp) -> &str {
        let manual = self.manual_at(now).and_then(|manual| manual.url.as_deref());
        manual.or(self.scheduled_page_at(now)).unwrap_or(&self.url)
    }

    /// As if nobody had changed the page. Nothing while the display is off.
    pub fn scheduled_page_at(&self, now: Timestamp) -> Option<&str> {
        match self.slot_page_at(now) {
            Some(SlotPage::Off) => None,
            Some(SlotPage::Saved { url, .. }) => Some(url),
            Some(SlotPage::Rotation(turns)) => self.turn_at(turns, now).map(|(turn, _)| &*turn.url),
            Some(SlotPage::Usual) | None => Some(&self.usual_url),
        }
    }

    /// When something else is to be shown: at the end of a turn, or when the
    /// schedule changes.
    pub fn next_change(&self, now: Timestamp) -> Option<Timestamp> {
        let chosen = self
            .manual_at(now)
            .is_some_and(|manual| manual.url.is_some());
        let turn = match self.slot_page_at(now) {
            Some(SlotPage::Rotation(turns)) if !chosen => self.turn_at(turns, now),
            _ => None,
        };
        let end = turn.map(|(_, end)| end);
        end.into_iter().chain(self.schedule.next_change(now)).min()
    }

    /// The page whose turn it is, and the end of its turn. It only depends on
    /// when the slot started: nothing has to be remembered.
    fn turn_at<'a>(&self, turns: &'a [Turn], now: Timestamp) -> Option<(&'a Turn, Timestamp)> {
        let start = self.schedule.followed_since(now)?.as_second();
        let round = turns.iter().map(|turn| i64::from(turn.seconds)).sum();
        let elapsed = now.as_second() - start;
        let mut end = now.as_second() - elapsed.checked_rem_euclid(round)?;
        turns.iter().find_map(|turn| {
            end += i64::from(turn.seconds);
            let running = now.as_second() < end;
            running.then_some((turn, Timestamp::from_second(end).ok()?))
        })
    }

    /// `on`, `off`, or nothing when the schedule leaves the power alone.
    pub fn power_at(&self, now: Timestamp) -> Option<&str> {
        self.manual_power_at(now)
            .or((self.slot_page_at(now) == Some(&SlotPage::Off)).then_some("off"))
            .or(self.sets_power(now).then_some("on"))
    }

    pub fn manual_power_at(&self, now: Timestamp) -> Option<&str> {
        self.manual_at(now)?.power.as_deref()
    }

    fn slot_page_at(&self, now: Timestamp) -> Option<&SlotPage> {
        let slot = self.schedule.slot_at(now)?;
        self.slot_pages.get(&slot.id)
    }

    fn sets_power(&self, now: Timestamp) -> bool {
        self.switched_off != SwitchedOff::No || self.will_be_off(now)
    }

    /// Whether a slot still to come, or running, switches the display off.
    fn will_be_off(&self, now: Timestamp) -> bool {
        let mut slots = self.schedule.slots.iter();
        slots.any(|slot| {
            self.slot_pages.get(&slot.id) == Some(&SlotPage::Off)
                && self.schedule.is_ahead(slot, now)
        })
    }

    pub fn manual_at(&self, now: Timestamp) -> Option<&ManualChange> {
        self.manual
            .as_ref()
            .filter(|manual| self.schedule.manual_change_holds(manual.at, now))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Screen {
    pub workspace: String,
    pub id: String,
}

#[derive(Clone)]
pub struct ScheduleStore {
    path: PathBuf,
    /// For the workspaces that did not choose theirs.
    time_zone: TimeZone,
}

const DISPLAY_ELSEWHERE: &str = "NOT EXISTS (SELECT 1 FROM displays
    WHERE id = NEW.display_id AND workspace_id = NEW.workspace_id)";
const USUAL_PAGE_ELSEWHERE: &str = "NEW.usual_page_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM saved_pages WHERE id = NEW.usual_page_id AND workspace_id = NEW.workspace_id)";
const SLOT_PAGE_ELSEWHERE: &str = "NOT EXISTS (SELECT 1 FROM saved_pages p
    JOIN schedule_slots s ON s.workspace_id = p.workspace_id
    WHERE p.id = NEW.page_id AND s.id = NEW.slot_id)";

/// `weekdays` has one bit a day from Monday, and none for a single day. Times
/// are minutes read on a clock. An end that is not after the start is on the
/// next day. A workspace without a time zone follows the controller's.
pub(super) fn migrate(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        "ALTER TABLE workspaces ADD COLUMN timezone TEXT;

        CREATE TABLE saved_pages (
            id TEXT PRIMARY KEY NOT NULL,
            workspace_id TEXT NOT NULL REFERENCES workspaces(id),
            name TEXT NOT NULL COLLATE NOCASE, url TEXT NOT NULL,
            color TEXT NOT NULL CHECK(color IN
                ('sage', 'ochre', 'violet', 'brown', 'olive', 'raspberry', 'mauve')),
            UNIQUE(workspace_id, name));

        CREATE TABLE schedule_slots (
            id TEXT PRIMARY KEY NOT NULL,
            workspace_id TEXT NOT NULL REFERENCES workspaces(id),
            display_id TEXT NOT NULL REFERENCES displays(id) ON DELETE CASCADE,
            weekdays INTEGER NOT NULL CHECK(weekdays BETWEEN 0 AND 127),
            first_day TEXT NOT NULL,
            last_day TEXT CHECK(last_day IS NULL OR (weekdays > 0 AND last_day >= first_day)),
            start_minute INTEGER NOT NULL CHECK(start_minute BETWEEN 0 AND 1439),
            end_minute INTEGER NOT NULL CHECK(end_minute BETWEEN 0 AND 1439),
            action TEXT NOT NULL CHECK(action IN ('page', 'rotation', 'off', 'usual')));

        CREATE TABLE schedule_slot_pages (
            slot_id TEXT NOT NULL REFERENCES schedule_slots(id) ON DELETE CASCADE,
            position INTEGER NOT NULL,
            page_id TEXT NOT NULL REFERENCES saved_pages(id),
            seconds INTEGER CHECK(seconds IS NULL OR seconds > 0),
            PRIMARY KEY(slot_id, position));

        CREATE TABLE schedule_refreshes (
            id TEXT PRIMARY KEY NOT NULL,
            workspace_id TEXT NOT NULL REFERENCES workspaces(id),
            display_id TEXT NOT NULL REFERENCES displays(id) ON DELETE CASCADE,
            weekdays INTEGER NOT NULL CHECK(weekdays BETWEEN 0 AND 127),
            first_day TEXT NOT NULL,
            last_day TEXT CHECK(last_day IS NULL OR (weekdays > 0 AND last_day >= first_day)),
            minute INTEGER NOT NULL CHECK(minute BETWEEN 0 AND 1439));

        CREATE TABLE display_programs (
            display_id TEXT PRIMARY KEY NOT NULL REFERENCES displays(id) ON DELETE CASCADE,
            workspace_id TEXT NOT NULL REFERENCES workspaces(id),
            usual_page_id TEXT REFERENCES saved_pages(id),
            usual_url TEXT NOT NULL DEFAULT '',
            manual_url TEXT, manual_power TEXT CHECK(manual_power IN ('on', 'off')),
            manual_at INTEGER, refreshed_at INTEGER);

        CREATE INDEX schedule_slots_display ON schedule_slots(display_id);
        CREATE INDEX schedule_slot_pages_page ON schedule_slot_pages(page_id);
        CREATE INDEX schedule_refreshes_display ON schedule_refreshes(display_id);
        CREATE INDEX display_programs_page ON display_programs(usual_page_id);

        CREATE TRIGGER schedules_on_display_delete AFTER DELETE ON displays
        BEGIN
            DELETE FROM schedule_slots WHERE display_id = OLD.id;
            DELETE FROM schedule_refreshes WHERE display_id = OLD.id;
            DELETE FROM display_programs WHERE display_id = OLD.id;
        END;
        CREATE TRIGGER schedule_slot_pages_on_delete AFTER DELETE ON schedule_slots
        BEGIN DELETE FROM schedule_slot_pages WHERE slot_id = OLD.id; END;
        CREATE TRIGGER saved_pages_on_workspace_delete AFTER DELETE ON workspaces
        BEGIN DELETE FROM saved_pages WHERE workspace_id = OLD.id; END;
        CREATE TRIGGER saved_pages_in_use_delete BEFORE DELETE ON saved_pages
            WHEN EXISTS (SELECT 1 FROM schedule_slot_pages WHERE page_id = OLD.id)
                OR EXISTS (SELECT 1 FROM display_programs WHERE usual_page_id = OLD.id)
        BEGIN SELECT RAISE(ABORT, 'the page is still used'); END;",
    )?;
    let scopes = [
        ("schedule_slots", "display_id", DISPLAY_ELSEWHERE),
        ("schedule_refreshes", "display_id", DISPLAY_ELSEWHERE),
        ("display_programs", "display_id", DISPLAY_ELSEWHERE),
        ("display_programs", "usual_page_id", USUAL_PAGE_ELSEWHERE),
        ("schedule_slot_pages", "page_id", SLOT_PAGE_ELSEWHERE),
    ];
    for (table, column, elsewhere) in scopes {
        for (name, event) in [
            ("insert", "INSERT".to_owned()),
            ("update", format!("UPDATE OF {column}")),
        ] {
            db.execute_batch(&format!(
                "CREATE TRIGGER {table}_{column}_scope_{name} BEFORE {event} ON {table}
                    WHEN {elsewhere}
                    BEGIN SELECT RAISE(ABORT, 'a schedule stays in its workspace'); END;"
            ))?;
        }
    }
    for table in [
        "saved_pages",
        "schedule_slots",
        "schedule_refreshes",
        "display_programs",
    ] {
        guard_workspace_update(db, table)?;
    }
    Ok(())
}

pub(super) fn migrate_power(db: &Connection, _now: i64) -> rusqlite::Result<()> {
    db.execute_batch(
        "ALTER TABLE display_programs ADD COLUMN switched_off TEXT
            CHECK(switched_off IN ('asked', 'done'));",
    )
}

impl ScheduleStore {
    pub fn new(path: PathBuf, time_zone: TimeZone) -> Self {
        Self { path, time_zone }
    }

    pub fn pages(&self, workspace: &str) -> Result<Vec<SavedPage>, ScheduleError> {
        let db = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut query = db.prepare(
            "SELECT id, name, url, color FROM saved_pages WHERE workspace_id = ? ORDER BY name",
        )?;
        let rows = query.query_map([workspace], |row| {
            Ok(SavedPage {
                id: row.get(0)?,
                name: row.get(1)?,
                url: row.get(2)?,
                color: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn page(&self, workspace: &str, id: &str) -> Result<SavedPage, ScheduleError> {
        self.pages(workspace)?
            .into_iter()
            .find(|page| page.id == id)
            .ok_or(ScheduleError::UnknownPage)
    }

    /// The new page takes the color its workspace uses the least.
    pub fn add_page(
        &self,
        workspace: &str,
        name: &str,
        url: &str,
    ) -> Result<SavedPage, ScheduleError> {
        let name = checked_name(name)?;
        self.write(|db| {
            let used = |color: &str| {
                db.query_row(
                    "SELECT count(*) FROM saved_pages WHERE workspace_id = ? AND color = ?",
                    [workspace, color],
                    |row| row.get::<_, i64>(0),
                )
            };
            let mut color = (i64::MAX, "");
            for candidate in PAGE_COLORS {
                let pages = used(candidate)?;
                if pages < color.0 {
                    color = (pages, candidate);
                }
            }
            let page = SavedPage {
                id: Uuid::new_v4().to_string(),
                name: name.to_owned(),
                url: url.to_owned(),
                color: color.1.to_owned(),
            };
            db.execute(
                "INSERT INTO saved_pages (id, workspace_id, name, url, color)
                 VALUES (?, ?, ?, ?, ?)",
                params![page.id, workspace, page.name, page.url, page.color],
            )
            .map_err(name_taken)?;
            Ok(page)
        })
    }

    pub fn change_page(&self, workspace: &str, page: &SavedPage) -> Result<(), ScheduleError> {
        let name = checked_name(&page.name)?;
        if !PAGE_COLORS.contains(&page.color.as_str()) {
            return Err(ScheduleError::InvalidColor);
        }
        self.write(|db| {
            let changed = db
                .execute(
                    "UPDATE saved_pages SET name = ?, url = ?, color = ?
                     WHERE id = ? AND workspace_id = ?",
                    params![name, page.url, page.color, page.id, workspace],
                )
                .map_err(name_taken)?;
            if changed == 0 {
                return Err(ScheduleError::UnknownPage);
            }
            Ok(())
        })
    }

    /// Whether the page is planned on a display that is a browser.
    pub fn page_on_a_browser(&self, workspace: &str, id: &str) -> Result<bool, ScheduleError> {
        let db = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let displays = displays_of_page(&db, workspace, id)?;
        Ok(displays.iter().any(|(_, transport)| transport == "web"))
    }

    /// Returns the name of the deleted page.
    pub fn delete_page(&self, workspace: &str, id: &str) -> Result<String, ScheduleError> {
        self.write(|db| {
            let displays = displays_of_page(db, workspace, id)?;
            if !displays.is_empty() {
                let labels = displays.into_iter().map(|(label, _)| label);
                return Err(ScheduleError::PageInUse(labels.collect()));
            }
            db.query_row(
                "DELETE FROM saved_pages WHERE id = ? AND workspace_id = ? RETURNING name",
                [id, workspace],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(ScheduleError::UnknownPage)
        })
    }

    /// The displays that follow a program and can receive orders.
    pub fn screens(&self) -> Result<Vec<Screen>, ScheduleError> {
        let db = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut query = db.prepare(
            "SELECT p.workspace_id, p.display_id FROM display_programs p
             JOIN displays d ON d.id = p.display_id
             WHERE d.state = 'paired' AND d.restore_pending = 0",
        )?;
        let rows = query.query_map([], |row| {
            Ok(Screen {
                workspace: row.get(0)?,
                id: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn program(&self, screen: &Screen) -> Result<Option<Program>, ScheduleError> {
        let mut db = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let snapshot = db.transaction()?;
        Ok(self.program_in(&snapshot, screen)?)
    }

    fn program_in(&self, db: &Connection, screen: &Screen) -> rusqlite::Result<Option<Program>> {
        let slots = slots(db, screen)?;
        let refreshes = refreshes(db, screen)?;
        let (slots, slot_pages) = slots
            .into_iter()
            .map(|(slot, page)| {
                let id = slot.id.clone();
                (slot, (id, page))
            })
            .unzip();
        db.query_row(
            "SELECT p.usual_page_id, COALESCE(s.url, p.usual_url) AS usual_url, p.manual_url,
                p.manual_power, p.manual_at, p.switched_off, p.refreshed_at, d.transport, d.url, d.power, w.timezone
             FROM display_programs p JOIN displays d ON d.id = p.display_id
             JOIN workspaces w ON w.id = p.workspace_id
             LEFT JOIN saved_pages s ON s.id = p.usual_page_id
             WHERE p.workspace_id = ? AND p.display_id = ?",
            [&screen.workspace, &screen.id],
            |row| {
                let time_zone: Option<String> = row.get("timezone")?;
                let (url, power) = (row.get("manual_url")?, row.get("manual_power")?);
                Ok(Program {
                    schedule: Schedule {
                        time_zone: self.known_time_zone(time_zone),
                        slots,
                        refreshes,
                    },
                    slot_pages,
                    usual_page_id: row.get("usual_page_id")?,
                    usual_url: row.get("usual_url")?,
                    manual: instant(row, "manual_at")?
                        .map(|at| ManualChange { url, power, at }),
                    switched_off: match row.get::<_, Option<String>>("switched_off")?.as_deref() {
                        None => SwitchedOff::No,
                        Some("done") => SwitchedOff::Done,
                        Some(_) => SwitchedOff::Asked,
                    },
                    refreshed_at: instant(row, "refreshed_at")?,
                    transport: row.get("transport")?,
                    url: row.get("url")?,
                    power: row.get("power")?,
                })
            },
        )
        .optional()
    }

    /// The identifier of `slot` is ignored: the stored one is returned.
    /// The slots named by `giving_way` leave the hours of the new one.
    pub fn add_slot(
        &self,
        screen: &Screen,
        slot: &Slot,
        content: SlotContent<'_>,
        giving_way: &[&str],
        now: Timestamp,
    ) -> Result<String, ScheduleError> {
        self.edit_slots(screen, now, |db| {
            place_slot(db, screen, slot, &content, giving_way)
        })
    }

    /// `slot` takes the place of the one named by `id`, on the days it reaches.
    #[expect(clippy::too_many_arguments)]
    pub fn change_slot(
        &self,
        screen: &Screen,
        id: &str,
        reach: Reach,
        slot: &Slot,
        content: SlotContent<'_>,
        giving_way: &[&str],
        now: Timestamp,
    ) -> Result<String, ScheduleError> {
        self.edit_slots(screen, now, |db| {
            let planned = slots(db, screen)?;
            let (old, page) = slot_named(db, screen, id)?;
            let mut hidden = withdraw_slot(db, screen, id, reach)?;
            if page == SlotPage::Usual && content == SlotContent::Usual {
                hidden.clear();
            }
            let days_off = days_off(&old, reach, &planned);
            let days_off = days_off.filter(|day| slot.days.includes(*day));
            hidden.extend(days_off.map(|day| on_day(slot, day)));
            let id = place_slot(db, screen, slot, &content, giving_way)?;
            for hidden in hidden {
                show_usual_page(db, screen, &hidden)?;
            }
            Ok(id)
        })
    }

    /// The usual page is shown instead of a repeated slot, and the repeated
    /// slots instead of a single day.
    pub fn delete_slot(
        &self,
        screen: &Screen,
        id: &str,
        reach: Reach,
        now: Timestamp,
    ) -> Result<(), ScheduleError> {
        self.edit_slots(screen, now, |db| {
            let (old, _) = slot_named(db, screen, id)?;
            let hidden = withdraw_slot(db, screen, id, reach)?;
            if matches!(old.days, Days::Once(_)) {
                return Ok(());
            }
            hidden
                .iter()
                .try_for_each(|hidden| show_usual_page(db, screen, hidden))
        })
    }

    pub fn add_refresh(
        &self,
        screen: &Screen,
        refresh: &Refresh,
        now: Timestamp,
    ) -> Result<String, ScheduleError> {
        self.write(|db| {
            start_program(db, screen, now)?;
            insert_refresh(db, screen, refresh, now)
        })
    }

    pub fn delete_refresh(&self, screen: &Screen, id: &str) -> Result<(), ScheduleError> {
        self.write(|db| {
            let deleted = db.execute(
                "DELETE FROM schedule_refreshes
                 WHERE id = ? AND workspace_id = ? AND display_id = ?",
                [id, &screen.workspace, &screen.id],
            )?;
            (deleted == 1)
                .then_some(())
                .ok_or(ScheduleError::UnknownSlot)
        })
    }

    pub fn set_usual_page(
        &self,
        screen: &Screen,
        page: UsualPage<'_>,
        now: Timestamp,
    ) -> Result<(), ScheduleError> {
        self.write(|db| {
            start_program(db, screen, now)?;
            let (id, url) = match page {
                UsualPage::Saved(id) => {
                    saved_page(db, &screen.workspace, id)?;
                    (Some(id), "")
                }
                UsualPage::Url(url) => (None, url),
            };
            db.execute(
                "UPDATE display_programs SET usual_page_id = ?, usual_url = ? WHERE display_id = ?",
                params![id, url, screen.id],
            )?;
            Ok(())
        })
    }

    /// The name of the time zone a workspace follows.
    pub fn time_zone(&self, workspace: &str) -> Result<TimeZone, ScheduleError> {
        let db = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let name = db
            .query_row(
                "SELECT timezone FROM workspaces WHERE id = ?",
                [workspace],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(self.known_time_zone(name))
    }

    pub fn set_time_zone(
        &self,
        workspace: &str,
        name: &str,
        now: Timestamp,
    ) -> Result<(), ScheduleError> {
        TimeZone::get(name).map_err(|_| ScheduleError::UnknownTimeZone)?;
        self.write(|db| {
            let screens = {
                let mut query =
                    db.prepare("SELECT display_id FROM display_programs WHERE workspace_id = ?")?;
                let rows = query.query_map([workspace], |row| {
                    Ok(Screen {
                        workspace: workspace.to_owned(),
                        id: row.get(0)?,
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            self.keeping_manual_changes(db, &screens, now, |db| {
                db.execute(
                    "UPDATE workspaces SET timezone = ? WHERE id = ?",
                    [name, workspace],
                )?;
                Ok(())
            })
        })
    }

    fn known_time_zone(&self, name: Option<String>) -> TimeZone {
        name.and_then(|name| TimeZone::get(&name).ok())
            .unwrap_or_else(|| self.time_zone.clone())
    }

    /// Someone chose the page a display now has. It is a manual change while
    /// something is planned, and its usual page otherwise.
    pub fn page_chosen(&self, screen: &Screen, now: Timestamp) -> Result<(), ScheduleError> {
        self.write(|db| {
            self.forget_ended_change(db, screen, now)?;
            db.execute(
                "UPDATE display_programs SET manual_at = ?,
                    manual_url = (SELECT url FROM displays d WHERE d.id = display_programs.display_id)
                 WHERE workspace_id = ? AND display_id = ?",
                params![now.as_second(), screen.workspace, screen.id],
            )?;
            self.keep_what_nothing_will_change(db, screen, now)?;
            page_loaded(db, screen, now)
        })
    }

    /// Someone switched the display on or off. It holds until the next change if
    /// the schedule sets its power, and stays as it was left otherwise. What
    /// repeats the schedule is not a change: the schedule goes on.
    pub fn power_chosen(
        &self,
        screen: &Screen,
        power: &str,
        now: Timestamp,
    ) -> Result<(), ScheduleError> {
        self.write(|db| {
            self.forget_ended_change(db, screen, now)?;
            let Some(program) = self.program_in(db, screen)? else {
                return Ok(());
            };
            let planned_off = program.slot_page_at(now) == Some(&SlotPage::Off);
            if power == "off" && planned_off {
                forget_manual_change(db, screen)?;
                return set_switched_off(db, screen, SwitchedOff::Done);
            }
            set_switched_off(db, screen, SwitchedOff::No)?;
            if program.will_be_off(now) && (power == "off" || planned_off) {
                set_manual_power(db, screen, power, now)?;
            } else {
                forget_manual_power(db, screen)?;
            }
            Ok(())
        })
    }

    pub fn set_switched_off(
        &self,
        screen: &Screen,
        switched_off: SwitchedOff,
    ) -> Result<(), ScheduleError> {
        self.write(|db| set_switched_off(db, screen, switched_off))
    }

    fn forget_ended_change(
        &self,
        db: &Connection,
        screen: &Screen,
        now: Timestamp,
    ) -> Result<(), ScheduleError> {
        let program = self.program_in(db, screen)?;
        if program.is_some_and(|program| program.manual_at(now).is_none()) {
            forget_manual_change(db, screen)?;
        }
        Ok(())
    }

    /// The link of a shared resource was replaced by the one the display now
    /// has: the previous one does not open any more.
    pub fn link_replaced(&self, screen: &Screen) -> Result<(), ScheduleError> {
        self.write(|db| {
            db.execute(
                "UPDATE display_programs SET usual_url = d.url FROM displays d
                 WHERE d.id = display_programs.display_id
                    AND display_programs.workspace_id = ? AND d.id = ?
                    AND instr(d.url, '#') > 0
                    AND substr(d.url, 1, instr(d.url, '#'))
                        = substr(usual_url, 1, instr(usual_url, '#'))",
                [&screen.workspace, &screen.id],
            )?;
            Ok(())
        })
    }

    /// A manual change with no end is the usual page: a slot added much later
    /// must not bring an older one back.
    fn keep_what_nothing_will_change(
        &self,
        db: &Connection,
        screen: &Screen,
        now: Timestamp,
    ) -> Result<(), ScheduleError> {
        let program = self.program_in(db, screen)?;
        if program.is_some_and(|program| program.schedule.next_change(now).is_none()) {
            db.execute(
                "UPDATE display_programs SET usual_page_id = NULL, usual_url = manual_url,
                    manual_url = NULL,
                    manual_at = CASE WHEN manual_power IS NULL THEN NULL ELSE manual_at END
                 WHERE workspace_id = ? AND display_id = ? AND manual_url IS NOT NULL",
                [&screen.workspace, &screen.id],
            )?;
        }
        Ok(())
    }

    pub fn resume_program(&self, screen: &Screen) -> Result<(), ScheduleError> {
        self.write(|db| Ok(forget_manual_change(db, screen)?))
    }

    pub fn page_loaded(&self, screen: &Screen, now: Timestamp) -> Result<(), ScheduleError> {
        self.write(|db| page_loaded(db, screen, now))
    }

    fn edit_slots<T>(
        &self,
        screen: &Screen,
        now: Timestamp,
        work: impl FnOnce(&Connection) -> Result<T, ScheduleError>,
    ) -> Result<T, ScheduleError> {
        self.write(|db| {
            start_program(db, screen, now)?;
            let result =
                self.keeping_manual_changes(db, std::slice::from_ref(screen), now, work)?;
            few_enough_slots(db, screen, now)?;
            Ok(result)
        })
    }

    /// The end of a manual change is computed from the schedule. A new schedule
    /// must neither bring back one that was over, nor end one that holds because
    /// of hours already past. It ends if another page is now planned.
    fn keeping_manual_changes<T>(
        &self,
        db: &Connection,
        screens: &[Screen],
        now: Timestamp,
        work: impl FnOnce(&Connection) -> Result<T, ScheduleError>,
    ) -> Result<T, ScheduleError> {
        let states = || -> rusqlite::Result<Vec<_>> {
            let state = |screen| {
                let program = self.program_in(db, screen)?;
                Ok(program.map(|program| {
                    let page = program.slot_page_at(now).cloned();
                    let held = program.manual_at(now).is_some();
                    (page, held, program.sets_power(now), program.power)
                }))
            };
            screens.iter().map(state).collect()
        };
        let before = states()?;
        let result = work(db)?;
        for ((screen, before), after) in screens.iter().zip(before).zip(states()?) {
            let (Some(before), Some(after)) = (before, after) else {
                continue;
            };
            let (page, held, did_set_power, _) = before;
            let (new_page, _, sets_power, power) = after;
            if held && page == new_page {
                db.execute(
                    "UPDATE display_programs SET manual_at = ? WHERE display_id = ?",
                    params![now.as_second(), screen.id],
                )?;
                self.keep_what_nothing_will_change(db, screen, now)?;
            } else {
                forget_manual_change(db, screen)?;
            }
            if !sets_power {
                forget_manual_power(db, screen)?;
            } else if !did_set_power && power == "off" && new_page != Some(SlotPage::Off) {
                // It was left off: that too holds until the next change.
                set_manual_power(db, screen, "off", now)?;
            }
        }
        Ok(result)
    }

    fn write<T>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T, ScheduleError>,
    ) -> Result<T, ScheduleError> {
        let mut db = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = work(&transaction)?;
        transaction.commit()?;
        Ok(result)
    }
}

/// The name of each display the page is planned on, and how it is reached.
fn displays_of_page(
    db: &Connection,
    workspace: &str,
    id: &str,
) -> rusqlite::Result<Vec<(String, String)>> {
    let mut query = db.prepare(
        "SELECT label, transport FROM displays WHERE workspace_id = ?1 AND id IN (
            SELECT display_id FROM display_programs WHERE usual_page_id = ?2
            UNION
            SELECT s.display_id FROM schedule_slots s
            JOIN schedule_slot_pages p ON p.slot_id = s.id WHERE p.page_id = ?2)
         ORDER BY label",
    )?;
    let rows = query.query_map([workspace, id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

/// The page a display shows becomes its usual page.
fn start_program(db: &Connection, screen: &Screen, now: Timestamp) -> Result<(), ScheduleError> {
    let known: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM displays
         WHERE workspace_id = ? AND id = ? AND state = 'paired')",
        [&screen.workspace, &screen.id],
        |row| row.get(0),
    )?;
    if !known {
        return Err(ScheduleError::UnknownDisplay);
    }
    db.execute(
        "INSERT OR IGNORE INTO display_programs (display_id, workspace_id, usual_url, refreshed_at)
         SELECT id, workspace_id, url, ? FROM displays WHERE id = ?",
        params![now.as_second(), screen.id],
    )?;
    Ok(())
}

fn few_enough_slots(db: &Connection, screen: &Screen, now: Timestamp) -> Result<(), ScheduleError> {
    (running(db, "schedule_slots", screen, now)? <= MAX_SLOTS)
        .then_some(())
        .ok_or(ScheduleError::TooManySlots)
}

/// How many rows of the table are not over.
fn running(db: &Connection, table: &str, screen: &Screen, now: Timestamp) -> rusqlite::Result<i64> {
    db.query_row(
        &format!(
            "SELECT count(*) FROM {table} WHERE display_id = ?
             AND (weekdays > 0 AND last_day IS NULL OR COALESCE(last_day, first_day) >= ?)"
        ),
        params![screen.id, oldest_running_day(now)],
        |row| row.get(0),
    )
}

/// Returns the identifier of the stored slot.
fn place_slot(
    db: &Connection,
    screen: &Screen,
    slot: &Slot,
    content: &SlotContent<'_>,
    giving_way: &[&str],
) -> Result<String, ScheduleError> {
    for (page, _) in content.pages() {
        saved_page(db, &screen.workspace, page)?;
    }
    for id in giving_way {
        let (old, page) = slot_named(db, screen, id)?;
        db.execute("DELETE FROM schedule_slots WHERE id = ?", [id])?;
        for part in old.beside(slot) {
            insert_slot(db, screen, &part, &page.content())?;
        }
    }
    for (other, page) in slots(db, screen)? {
        if let Some(overlap) = slot.overlap(&other) {
            return Err(ScheduleError::Conflict(Box::new(Conflict {
                slot: other,
                page,
                overlap,
            })));
        }
    }
    Ok(insert_slot(db, screen, slot, content)?)
}

/// Returns the hours of a single day at which the repeated slots, still there,
/// must stay hidden.
fn withdraw_slot(
    db: &Connection,
    screen: &Screen,
    id: &str,
    reach: Reach,
) -> Result<Vec<Slot>, ScheduleError> {
    let (slot, page) = slot_named(db, screen, id)?;
    let mut hidden = Vec::new();
    let kept = match (reach, &slot.days) {
        (_, Days::Once(_)) if page == SlotPage::Usual => {
            hidden.push(slot);
            None
        }
        (_, Days::Once(day)) => {
            hidden = withdraw_usual_page_around(db, screen, &slot, *day)?;
            None
        }
        (Reach::Always, _) => None,
        (Reach::From(day), days) => days.before(day),
        (Reach::Day(day), days) if days.includes(day) => return Ok(vec![on_day(&slot, day)]),
        (Reach::Day(_), _) => return Err(ScheduleError::UnknownSlot),
    };
    match kept {
        Some(days) => db.execute(
            "UPDATE schedule_slots SET last_day = ? WHERE id = ?",
            params![day_columns(&days).2, id],
        )?,
        None => db.execute("DELETE FROM schedule_slots WHERE id = ?", [id])?,
    };
    Ok(hidden)
}

/// A repeated slot changed for a day left some of its hours to the usual page.
/// These go with `slot`, which took the others. Returns all of its hours.
fn withdraw_usual_page_around(
    db: &Connection,
    screen: &Screen,
    slot: &Slot,
    day: Date,
) -> Result<Vec<Slot>, ScheduleError> {
    let planned = slots(db, screen)?;
    let repeated = planned.iter().map(|(other, _)| other);
    let hidden: Vec<_> = repeated
        .filter(|other| matches!(other.days, Days::Weekly { .. }) && other.days.includes(day))
        .map(|other| on_day(other, day))
        .filter(|run| run.overlap(slot).is_some() && is_given_up(run, &planned))
        .collect();
    for (other, page) in &planned {
        let around = matches!(other.days, Days::Once(_))
            && *page == SlotPage::Usual
            && hidden.iter().any(|run| other.beside(run).is_empty());
        if around {
            db.execute("DELETE FROM schedule_slots WHERE id = ?", [&other.id])?;
        }
    }
    Ok(hidden)
}

/// The days on which someone gave up a repeated slot: they stay without it.
fn days_off(slot: &Slot, reach: Reach, planned: &[(Slot, SlotPage)]) -> impl Iterator<Item = Date> {
    let mut days: Vec<_> = planned
        .iter()
        .filter_map(|(other, page)| match (reach, &other.days, page) {
            (Reach::Always, Days::Once(day), SlotPage::Usual) => Some(*day),
            (Reach::From(first), Days::Once(day), SlotPage::Usual) => {
                (*day >= first).then_some(*day)
            }
            _ => None,
        })
        .filter(|day| matches!(slot.days, Days::Weekly { .. }) && slot.days.includes(*day))
        .filter(|day| is_given_up(&on_day(slot, *day), planned))
        .collect();
    days.sort();
    days.dedup();
    days.into_iter()
}

/// Whether single days hide the whole of `run`, the usual page among them.
fn is_given_up(run: &Slot, planned: &[(Slot, SlotPage)]) -> bool {
    let usual =
        |(slot, page): &(Slot, SlotPage)| *page == SlotPage::Usual && run.overlap(slot).is_some();
    planned.iter().any(usual) && run.apart(planned.iter().map(|(slot, _)| slot)).is_empty()
}

fn on_day(slot: &Slot, day: Date) -> Slot {
    Slot {
        days: Days::Once(day),
        ..slot.clone()
    }
}

/// Where nothing else is planned for that single day.
fn show_usual_page(db: &Connection, screen: &Screen, hidden: &Slot) -> Result<(), ScheduleError> {
    let planned = slots(db, screen)?;
    Ok(insert_apart(
        db,
        screen,
        hidden,
        &SlotContent::Usual,
        &planned,
    )?)
}

/// Only where none of the others is planned.
fn insert_apart(
    db: &Connection,
    screen: &Screen,
    slot: &Slot,
    content: &SlotContent<'_>,
    others: &[(Slot, SlotPage)],
) -> rusqlite::Result<()> {
    for part in slot.apart(others.iter().map(|(other, _)| other)) {
        insert_slot(db, screen, &part, content)?;
    }
    Ok(())
}

fn slot_named(
    db: &Connection,
    screen: &Screen,
    id: &str,
) -> Result<(Slot, SlotPage), ScheduleError> {
    slots(db, screen)?
        .into_iter()
        .find(|(slot, _)| slot.id == id)
        .ok_or(ScheduleError::UnknownSlot)
}

/// Returns the identifier of the stored slot.
fn insert_slot(
    db: &Connection,
    screen: &Screen,
    slot: &Slot,
    content: &SlotContent<'_>,
) -> rusqlite::Result<String> {
    let id = Uuid::new_v4().to_string();
    let (weekdays, first, last) = day_columns(&slot.days);
    db.execute(
        "INSERT INTO schedule_slots (id, workspace_id, display_id, weekdays, first_day,
            last_day, start_minute, end_minute, action)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            id,
            screen.workspace,
            screen.id,
            weekdays,
            first,
            last,
            minute(slot.start),
            minute(slot.end),
            match content {
                SlotContent::Page(_) => "page",
                SlotContent::Rotation(_) => "rotation",
                SlotContent::Usual => "usual",
                SlotContent::Off => "off",
            },
        ],
    )?;
    for (position, (page, seconds)) in (0_i64..).zip(content.pages()) {
        db.execute(
            "INSERT INTO schedule_slot_pages (slot_id, position, page_id, seconds)
             VALUES (?, ?, ?, ?)",
            params![id, position, page, seconds],
        )?;
    }
    Ok(id)
}

fn insert_refresh(
    db: &Connection,
    screen: &Screen,
    refresh: &Refresh,
    now: Timestamp,
) -> Result<String, ScheduleError> {
    let id = Uuid::new_v4().to_string();
    let (weekdays, first, last) = day_columns(&refresh.days);
    db.execute(
        "INSERT INTO schedule_refreshes
            (id, workspace_id, display_id, weekdays, first_day, last_day, minute)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![
            id,
            screen.workspace,
            screen.id,
            weekdays,
            first,
            last,
            minute(refresh.time),
        ],
    )?;
    if running(db, "schedule_refreshes", screen, now)? > MAX_REFRESHES {
        return Err(ScheduleError::TooManyRefreshes);
    }
    // A refresh that was due before it existed is not a missed one.
    page_loaded(db, screen, now)?;
    Ok(id)
}

fn saved_page(db: &Connection, workspace: &str, id: &str) -> Result<(), ScheduleError> {
    let known: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM saved_pages WHERE workspace_id = ? AND id = ?)",
        [workspace, id],
        |row| row.get(0),
    )?;
    known.then_some(()).ok_or(ScheduleError::UnknownPage)
}

fn forget_manual_change(db: &Connection, screen: &Screen) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE display_programs SET manual_url = NULL, manual_power = NULL, manual_at = NULL
         WHERE workspace_id = ? AND display_id = ?",
        [&screen.workspace, &screen.id],
    )?;
    Ok(())
}

fn set_manual_power(
    db: &Connection,
    screen: &Screen,
    power: &str,
    now: Timestamp,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE display_programs SET manual_power = ?, manual_at = ?
         WHERE workspace_id = ? AND display_id = ?",
        params![power, now.as_second(), screen.workspace, screen.id],
    )?;
    Ok(())
}

/// The schedule leaves the power alone: what was last asked for has no end.
fn forget_manual_power(db: &Connection, screen: &Screen) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE display_programs SET manual_power = NULL,
            manual_at = CASE WHEN manual_url IS NULL THEN NULL ELSE manual_at END
         WHERE workspace_id = ? AND display_id = ?",
        [&screen.workspace, &screen.id],
    )?;
    Ok(())
}

fn set_switched_off(
    db: &Connection,
    screen: &Screen,
    switched_off: SwitchedOff,
) -> Result<(), ScheduleError> {
    let stored = match switched_off {
        SwitchedOff::No => None,
        SwitchedOff::Asked => Some("asked"),
        SwitchedOff::Done => Some("done"),
    };
    db.execute(
        "UPDATE display_programs SET switched_off = ? WHERE workspace_id = ? AND display_id = ?",
        params![stored, screen.workspace, screen.id],
    )?;
    Ok(())
}

/// A slot that started then may still run, whatever the time zone.
fn oldest_running_day(now: Timestamp) -> String {
    let today = TimeZone::UTC.to_datetime(now).date();
    today
        .checked_sub(jiff::Span::new().days(2))
        .unwrap_or(today)
        .to_string()
}

fn page_loaded(db: &Connection, screen: &Screen, now: Timestamp) -> Result<(), ScheduleError> {
    db.execute(
        "UPDATE display_programs SET refreshed_at = ? WHERE workspace_id = ? AND display_id = ?",
        params![now.as_second(), screen.workspace, screen.id],
    )?;
    Ok(())
}

fn refreshes(db: &Connection, screen: &Screen) -> rusqlite::Result<Vec<Refresh>> {
    let mut query = db.prepare(
        "SELECT weekdays, first_day, last_day, minute, id FROM schedule_refreshes
         WHERE workspace_id = ? AND display_id = ? ORDER BY minute, first_day",
    )?;
    let rows = query.query_map([&screen.workspace, &screen.id], |row| {
        Ok(Refresh {
            id: row.get(4)?,
            days: days(row, 0)?,
            time: clock(row, 3)?,
        })
    })?;
    rows.collect()
}

fn slots(db: &Connection, screen: &Screen) -> rusqlite::Result<Vec<(Slot, SlotPage)>> {
    let mut query = db.prepare(
        "SELECT weekdays, first_day, last_day, start_minute, end_minute, id, action
         FROM schedule_slots WHERE workspace_id = ? AND display_id = ?
         ORDER BY first_day, start_minute",
    )?;
    let mut pages = db.prepare(
        "SELECT p.id, p.url, c.seconds FROM schedule_slot_pages c
         JOIN saved_pages p ON p.id = c.page_id WHERE c.slot_id = ? ORDER BY c.position",
    )?;
    let rows = query.query_map([&screen.workspace, &screen.id], |row| {
        let slot = Slot {
            id: row.get(5)?,
            days: days(row, 0)?,
            start: clock(row, 3)?,
            end: clock(row, 4)?,
        };
        let page = match row.get_ref(6)?.as_str()? {
            "page" => pages.query_row([&slot.id], |page| {
                let (id, url) = (page.get(0)?, page.get(1)?);
                Ok(SlotPage::Saved { id, url })
            })?,
            "rotation" => {
                let turns = pages.query_map([&slot.id], |page| {
                    Ok(Turn {
                        page_id: page.get(0)?,
                        url: page.get(1)?,
                        seconds: page.get(2)?,
                    })
                })?;
                SlotPage::Rotation(turns.collect::<rusqlite::Result<_>>()?)
            }
            "off" => SlotPage::Off,
            _ => SlotPage::Usual,
        };
        Ok((slot, page))
    })?;
    rows.collect()
}

const WEEK: [Weekday; 7] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
    Weekday::Saturday,
    Weekday::Sunday,
];

/// Reads `weekdays`, `first_day` and `last_day`, in this order.
fn days(row: &Row<'_>, column: usize) -> rusqlite::Result<Days> {
    let weekdays: u8 = row.get(column)?;
    let first = date(row, column + 1)?.ok_or(rusqlite::Error::InvalidQuery)?;
    if weekdays == 0 {
        return Ok(Days::Once(first));
    }
    Ok(Days::Weekly {
        weekdays: (0..7)
            .filter(|day| weekdays & (1 << day) != 0)
            .map(|day| WEEK[day])
            .collect(),
        first,
        last: date(row, column + 2)?,
    })
}

fn day_columns(days: &Days) -> (u8, String, Option<String>) {
    match days {
        Days::Once(day) => (0, day.to_string(), None),
        Days::Weekly {
            weekdays,
            first,
            last,
        } => (
            weekdays
                .iter()
                .fold(0, |days, day| days | 1 << day.to_monday_zero_offset()),
            first.to_string(),
            last.map(|day| day.to_string()),
        ),
    }
}

fn date(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<Date>> {
    let value: Option<String> = row.get(column)?;
    value
        .map(|value| value.parse().map_err(|error| unreadable(column, error)))
        .transpose()
}

fn clock(row: &Row<'_>, column: usize) -> rusqlite::Result<Time> {
    let minutes: i8 = (row.get::<_, i16>(column)? % 60) as i8;
    let hours = (row.get::<_, i16>(column)? / 60) as i8;
    Time::new(hours, minutes, 0, 0).map_err(|error| unreadable(column, error))
}

fn minute(time: Time) -> i16 {
    i16::from(time.hour()) * 60 + i16::from(time.minute())
}

fn instant(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<Timestamp>> {
    let seconds: Option<i64> = row.get(column)?;
    seconds
        .map(|seconds| Timestamp::from_second(seconds).map_err(|error| unreadable(0, error)))
        .transpose()
}

fn unreadable(column: usize, error: jiff::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error))
}

fn checked_name(name: &str) -> Result<&str, ScheduleError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(ScheduleError::InvalidName);
    }
    Ok(name)
}

fn name_taken(error: rusqlite::Error) -> ScheduleError {
    match error.sqlite_error_code() {
        Some(ErrorCode::ConstraintViolation) => ScheduleError::NameTaken,
        _ => ScheduleError::Database,
    }
}

#[cfg(test)]
mod tests {
    use tempfile::{TempDir, tempdir};

    use super::super::{DATABASE_NAME, schema};
    use super::*;

    const LUNCH: &str = "https://menu.example.test/lunch";

    struct Fixture {
        store: ScheduleStore,
        db: Connection,
        _directory: TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempdir().unwrap();
            let path = directory.path().join(DATABASE_NAME);
            schema::migrate(&path, 100).unwrap();
            let db = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
            db.execute_batch(
                "INSERT INTO workspaces (id, created_at) VALUES ('here', 1), ('elsewhere', 1);
                 INSERT INTO displays
                    (id, agent_url, agent_fingerprint, display_id, label, ticket, state, workspace_id)
                 VALUES ('hall', '', '', 'HDMI-1', 'Hall', 'ticket-hall', 'paired', 'here'),
                        ('bar', '', '', 'HDMI-2', 'Bar', 'ticket-bar', 'paired', 'here');",
            )
            .unwrap();
            Self {
                store: ScheduleStore::new(path, TimeZone::get("Europe/Paris").unwrap()),
                db,
                _directory: directory,
            }
        }

        fn page(&self, name: &str) -> SavedPage {
            self.store.add_page("here", name, LUNCH).unwrap()
        }

        fn show(&self, display: &str, page: &SavedPage) {
            self.db
                .execute(
                    "INSERT INTO display_programs (display_id, workspace_id, usual_page_id)
                     VALUES (?, 'here', ?)",
                    [display, &page.id],
                )
                .unwrap();
        }

        fn schedule(&self, display: &str, page: &SavedPage) {
            let slot = Uuid::new_v4().to_string();
            self.db
                .execute(
                    "INSERT INTO schedule_slots (id, workspace_id, display_id, weekdays, first_day,
                        start_minute, end_minute, action)
                     VALUES (?, 'here', ?, 31, '2027-01-04', 690, 870, 'page')",
                    [&slot, display],
                )
                .unwrap();
            self.db
                .execute(
                    "INSERT INTO schedule_slot_pages (slot_id, position, page_id) VALUES (?, 0, ?)",
                    [&slot, &page.id],
                )
                .unwrap();
        }

        fn rows(&self, table: &str) -> i64 {
            self.db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap()
        }
    }

    #[test]
    fn a_new_page_takes_the_least_used_color() {
        let fixture = Fixture::new();
        fixture.store.add_page("elsewhere", "Other", LUNCH).unwrap();
        let pages: Vec<_> = (0..8).map(|n| fixture.page(&format!("Page {n}"))).collect();
        let colors: Vec<_> = pages.iter().map(|page| page.color.as_str()).collect();
        assert_eq!(colors[..7], PAGE_COLORS);
        assert_eq!(colors[7], "sage");

        fixture.store.delete_page("here", &pages[3].id).unwrap();
        assert_eq!(fixture.page("Page 9").color, "brown");
    }

    #[test]
    fn a_page_is_found_by_a_name_its_workspace_uses_once() {
        let fixture = Fixture::new();
        let lunch = fixture.page("  Lunch ");
        assert_eq!(lunch.name, "Lunch");
        let store = &fixture.store;
        assert_eq!(
            store.add_page("here", "lunch", LUNCH),
            Err(ScheduleError::NameTaken)
        );
        for name in ["", "  ", &"x".repeat(81)] {
            assert_eq!(
                store.add_page("here", name, LUNCH),
                Err(ScheduleError::InvalidName)
            );
        }
        store.add_page("elsewhere", "Lunch", LUNCH).unwrap();
        fixture.page("Evening");
        let names: Vec<_> = store.pages("here").unwrap();
        let names: Vec<_> = names.iter().map(|page| page.name.as_str()).collect();
        assert_eq!(names, ["Evening", "Lunch"]);
    }

    #[test]
    fn a_page_changes_only_in_its_workspace_and_with_a_known_color() {
        let fixture = Fixture::new();
        let store = &fixture.store;
        let lunch = fixture.page("Lunch");
        fixture.page("Evening");
        let changed = SavedPage {
            name: "LUNCH".into(),
            url: "https://menu.example.test/new".into(),
            color: "mauve".into(),
            ..lunch.clone()
        };
        store.change_page("here", &changed).unwrap();
        assert!(store.pages("here").unwrap().contains(&changed));

        for (workspace, page, error) in [
            ("elsewhere", lunch.clone(), ScheduleError::UnknownPage),
            (
                "here",
                SavedPage {
                    color: "blue".into(),
                    ..lunch.clone()
                },
                ScheduleError::InvalidColor,
            ),
            (
                "here",
                SavedPage {
                    name: "evening".into(),
                    ..lunch.clone()
                },
                ScheduleError::NameTaken,
            ),
        ] {
            assert_eq!(store.change_page(workspace, &page), Err(error));
        }
        assert!(store.pages("here").unwrap().contains(&changed));
    }

    #[test]
    fn a_page_in_use_is_kept_and_says_where() {
        let fixture = Fixture::new();
        let store = &fixture.store;
        let lunch = fixture.page("Lunch");
        fixture.show("hall", &lunch);
        fixture.schedule("hall", &lunch);
        fixture.schedule("bar", &lunch);
        assert_eq!(
            store.delete_page("here", &lunch.id),
            Err(ScheduleError::PageInUse(vec!["Bar".into(), "Hall".into()]))
        );
        let unused = fixture.page("Unused");
        assert_eq!(
            store.delete_page("elsewhere", &unused.id),
            Err(ScheduleError::UnknownPage)
        );
        assert_eq!(store.delete_page("here", &unused.id).unwrap(), "Unused");
        assert_eq!(store.pages("here").unwrap(), [lunch]);
    }

    #[test]
    fn a_deleted_display_takes_its_schedule_and_a_deleted_workspace_its_pages() {
        let fixture = Fixture::new();
        let lunch = fixture.page("Lunch");
        for display in ["hall", "bar"] {
            fixture.show(display, &lunch);
            fixture.schedule(display, &lunch);
            fixture
                .db
                .execute(
                    "INSERT INTO schedule_refreshes
                        (id, workspace_id, display_id, weekdays, first_day, minute)
                     VALUES (?1, 'here', ?1, 127, '2027-01-04', 480)",
                    [display],
                )
                .unwrap();
        }
        let tables = [
            "schedule_slots",
            "schedule_slot_pages",
            "schedule_refreshes",
            "display_programs",
        ];
        fixture
            .db
            .execute("DELETE FROM displays WHERE id = 'hall'", [])
            .unwrap();
        assert_eq!(tables.map(|table| fixture.rows(table)), [1; 4]);
        fixture
            .db
            .execute("DELETE FROM displays WHERE id = 'bar'", [])
            .unwrap();
        assert_eq!(tables.map(|table| fixture.rows(table)), [0; 4]);

        fixture.store.add_page("elsewhere", "Other", LUNCH).unwrap();
        fixture
            .db
            .execute("DELETE FROM workspaces WHERE id = 'here'", [])
            .unwrap();
        assert_eq!(fixture.rows("saved_pages"), 1);
    }

    const EVENING: &str = "https://menu.example.test/evening";
    const EVERY_DAY: [Weekday; 7] = WEEK;

    fn hall() -> Screen {
        Screen {
            workspace: "here".into(),
            id: "hall".into(),
        }
    }

    /// A time read on a clock in Paris.
    fn local(value: &str) -> Timestamp {
        let time: jiff::civil::DateTime = value.parse().unwrap();
        time.in_tz("Europe/Paris").unwrap().timestamp()
    }

    fn slot(days: Days, start: &str, end: &str) -> Slot {
        Slot {
            id: String::new(),
            days,
            start: start.parse().unwrap(),
            end: end.parse().unwrap(),
        }
    }

    fn weekly(weekdays: &[Weekday]) -> Days {
        Days::Weekly {
            weekdays: weekdays.to_vec(),
            first: Date::constant(2027, 1, 1),
            last: None,
        }
    }

    impl Fixture {
        fn shows(&self, url: &str) {
            self.db
                .execute("UPDATE displays SET url = ? WHERE id = 'hall'", [url])
                .unwrap();
        }

        fn choose(&self, url: &str, at: &str) {
            self.shows(url);
            self.store.page_chosen(&hall(), local(at)).unwrap();
        }

        fn page_at(&self, at: &str) -> String {
            let program = self.store.program(&hall()).unwrap().unwrap();
            program.page_at(local(at)).to_owned()
        }

        fn add(
            &self,
            days: Days,
            hours: (&str, &str),
            page: Option<&SavedPage>,
            at: &str,
        ) -> String {
            let page = page.map_or(SlotContent::Usual, |page| SlotContent::Page(&page.id));
            self.store
                .add_slot(&hall(), &slot(days, hours.0, hours.1), page, &[], local(at))
                .unwrap()
        }
    }

    #[test]
    fn a_display_shows_the_pages_of_its_slots_then_its_usual_page_again() {
        let fixture = Fixture::new();
        fixture.shows("https://menu.example.test/usual");
        assert!(fixture.store.program(&hall()).unwrap().is_none());
        assert_eq!(fixture.store.screens().unwrap(), []);

        let lunch = fixture.page("Lunch");
        let days = [Weekday::Monday, Weekday::Sunday];
        fixture.add(
            weekly(&days),
            ("11:30", "14:30"),
            Some(&lunch),
            "2027-01-04T08:00",
        );
        let holiday = Days::Once(Date::constant(2027, 1, 10));
        fixture.add(holiday, ("12:00", "13:00"), None, "2027-01-04T08:00");
        assert_eq!(fixture.store.screens().unwrap(), [hall()]);

        let usual = "https://menu.example.test/usual";
        for (at, page) in [
            ("2027-01-04T11:29", usual),
            ("2027-01-04T11:30", LUNCH),
            ("2027-01-04T14:30", usual),
            ("2027-01-05T12:30", usual),
            ("2027-01-10T11:45", LUNCH),
            ("2027-01-10T12:30", usual),
            ("2027-01-10T13:00", LUNCH),
        ] {
            assert_eq!(fixture.page_at(at), page, "{at}");
        }

        let moved = SavedPage {
            url: EVENING.into(),
            ..lunch
        };
        fixture.store.change_page("here", &moved).unwrap();
        assert_eq!(fixture.page_at("2027-01-04T12:00"), EVENING);

        fixture
            .db
            .execute(
                "UPDATE workspaces SET timezone = 'America/Martinique' WHERE id = 'here'",
                [],
            )
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-04T12:00"), usual);
        assert_eq!(fixture.page_at("2027-01-04T17:00"), EVENING);
    }

    #[test]
    fn a_slot_is_refused_over_another_of_the_same_level_or_for_someone_else() {
        let fixture = Fixture::new();
        let lunch = fixture.page("Lunch");
        let now = local("2027-01-04T08:00");
        let first = fixture.add(
            weekly(&[Weekday::Sunday]),
            ("18:30", "02:00"),
            Some(&lunch),
            "2027-01-04T08:00",
        );
        let add = |screen: &Screen, slot: &Slot, page: &str| {
            fixture
                .store
                .add_slot(screen, slot, SlotContent::Page(page), &[], now)
        };
        let night = slot(weekly(&[Weekday::Monday]), "01:00", "03:00");
        let Err(ScheduleError::Conflict(conflict)) = add(&hall(), &night, &lunch.id) else {
            panic!("both slots are due on Monday at 1:00");
        };
        assert_eq!(conflict.slot.id, first);
        assert_eq!(conflict.page.id(), Some(lunch.id.as_str()));
        assert_eq!(conflict.overlap.start, "2027-01-04T01:00".parse().unwrap());
        let after = slot(weekly(&[Weekday::Monday]), "02:00", "03:00");
        add(&hall(), &after, &lunch.id).unwrap();
        let bar = Screen {
            id: "bar".into(),
            ..hall()
        };
        add(&bar, &night, &lunch.id).unwrap();

        let elsewhere = fixture.store.add_page("elsewhere", "Other", LUNCH).unwrap();
        let noon = slot(weekly(&[Weekday::Tuesday]), "11:30", "14:30");
        assert_eq!(
            add(&hall(), &noon, &elsewhere.id),
            Err(ScheduleError::UnknownPage)
        );
        for (workspace, id) in [("elsewhere", "hall"), ("here", "nowhere")] {
            let stranger = Screen {
                workspace: workspace.into(),
                id: id.into(),
            };
            assert_eq!(
                add(&stranger, &noon, &elsewhere.id),
                Err(ScheduleError::UnknownDisplay)
            );
            assert_eq!(
                fixture
                    .store
                    .delete_slot(&stranger, "any", Reach::Always, now),
                Err(ScheduleError::UnknownDisplay)
            );
        }
        assert_eq!(fixture.rows("schedule_slots"), 3);
        assert_eq!(fixture.rows("display_programs"), 2);
    }

    #[test]
    fn a_display_has_two_hundred_slots_at_most_without_the_past_ones() {
        let fixture = Fixture::new();
        let day = |number: i32| {
            Date::constant(2026, 1, 1)
                .checked_add(jiff::Span::new().days(number))
                .unwrap()
        };
        fixture.add(
            Days::Once(day(0)),
            ("12:00", "13:00"),
            None,
            "2026-01-01T08:00",
        );
        for number in 0..200 {
            fixture.add(
                Days::Once(day(365 + number)),
                ("12:00", "13:00"),
                None,
                "2027-01-01T08:00",
            );
        }
        let more = slot(Days::Once(day(900)), "12:00", "13:00");
        assert_eq!(
            fixture.store.add_slot(
                &hall(),
                &more,
                SlotContent::Usual,
                &[],
                local("2027-01-01T08:00")
            ),
            Err(ScheduleError::TooManySlots)
        );
    }

    #[test]
    fn a_display_has_two_hundred_refreshes_at_most_without_the_past_ones() {
        let fixture = Fixture::new();
        let store = &fixture.store;
        let now = local("2027-01-04T08:00");
        let add = |day: Date, minutes: i32| {
            let refresh = Refresh {
                id: String::new(),
                days: Days::Once(day),
                time: Time::midnight().wrapping_add(jiff::Span::new().minutes(minutes)),
            };
            store.add_refresh(&hall(), &refresh, now).map(|_| ())
        };
        add(Date::constant(2026, 12, 1), 0).unwrap();
        let friday = Date::constant(2027, 1, 8);
        (0..150).for_each(|minutes| add(friday, minutes).unwrap());

        let week = Date::constant(2027, 1, 4);
        assert_eq!(
            store.copy_to_next_week(&hall(), week, now),
            Err(ScheduleError::TooManyRefreshes)
        );
        assert_eq!(fixture.rows("schedule_refreshes"), 151);
        (150..200).for_each(|minutes| add(friday, minutes).unwrap());
        assert_eq!(add(friday, 200), Err(ScheduleError::TooManyRefreshes));
        assert_eq!(fixture.rows("schedule_refreshes"), 201);
    }

    #[test]
    fn a_chosen_page_is_a_manual_change_only_while_something_is_planned() {
        let fixture = Fixture::new();
        fixture.choose(LUNCH, "2027-01-04T08:00");
        assert_eq!(fixture.rows("display_programs"), 0);

        let mut refresh = Refresh {
            id: String::new(),
            days: weekly(&EVERY_DAY),
            time: "07:00".parse().unwrap(),
        };
        refresh.id = fixture
            .store
            .add_refresh(&hall(), &refresh, local("2027-01-04T08:00"))
            .unwrap();
        fixture.choose(EVENING, "2027-01-04T09:00");
        let program = fixture.store.program(&hall()).unwrap().unwrap();
        assert_eq!(program.manual, None);
        assert_eq!(program.usual_url, EVENING);
        assert_eq!(program.refreshed_at, Some(local("2027-01-04T09:00")));
        assert_eq!(program.schedule.refreshes, [refresh.clone()]);
        let bar = Screen {
            id: "bar".into(),
            ..hall()
        };
        assert_eq!(
            fixture.store.delete_refresh(&bar, &refresh.id),
            Err(ScheduleError::UnknownSlot)
        );
        fixture.store.delete_refresh(&hall(), &refresh.id).unwrap();
        assert_eq!(fixture.rows("schedule_refreshes"), 0);

        let lunch = fixture.page("Lunch");
        let slot = fixture.add(
            weekly(&EVERY_DAY),
            ("11:30", "14:30"),
            Some(&lunch),
            "2027-01-04T09:00",
        );
        let other = "https://menu.example.test/other";
        fixture.choose(other, "2027-01-04T12:00");
        assert_eq!(fixture.page_at("2027-01-04T14:29"), other);
        assert_eq!(fixture.page_at("2027-01-04T14:30"), EVENING);

        // Without slots left, the next chosen page is the usual one.
        fixture.choose(other, "2027-01-04T15:00");
        fixture
            .store
            .delete_slot(&hall(), &slot, Reach::Always, local("2027-01-04T16:00"))
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-05T12:00"), other);
        fixture.choose(LUNCH, "2027-01-05T13:00");
        assert_eq!(fixture.page_at("2027-01-05T13:00"), LUNCH);
        let program = fixture.store.program(&hall()).unwrap().unwrap();
        assert_eq!((program.manual, program.usual_url), (None, LUNCH.into()));

        fixture.choose(EVENING, "2027-01-05T14:00");
        fixture.store.resume_program(&hall()).unwrap();
        assert_eq!(fixture.page_at("2027-01-05T14:00"), EVENING);
    }

    #[test]
    fn a_page_chosen_when_nothing_is_planned_any_more_is_the_usual_one() {
        let fixture = Fixture::new();
        fixture.shows(LUNCH);
        let party = fixture.page("Party");
        let once = |day: &str| Days::Once(day.parse().unwrap());
        let evening = ("19:00", "23:00");
        fixture.add(
            once("2027-01-10"),
            evening,
            Some(&party),
            "2027-01-05T08:00",
        );
        fixture.choose(EVENING, "2027-02-01T09:00");
        let june = fixture.add(
            once("2027-06-10"),
            evening,
            Some(&party),
            "2027-05-01T08:00",
        );
        assert_eq!(fixture.page_at("2027-06-10T20:00"), party.url);
        assert_eq!(fixture.page_at("2027-06-10T23:00"), EVENING);

        // The page someone chose holds, then its last slot is deleted.
        fixture.choose(LUNCH, "2027-06-01T09:00");
        assert_eq!(fixture.page_at("2027-06-10T23:00"), EVENING);
        fixture
            .store
            .delete_slot(&hall(), &june, Reach::Always, local("2027-06-02T09:00"))
            .unwrap();
        fixture.add(
            once("2027-07-10"),
            evening,
            Some(&party),
            "2027-07-01T08:00",
        );
        assert_eq!(fixture.page_at("2027-07-10T20:00"), party.url);
        assert_eq!(fixture.page_at("2027-07-10T23:00"), LUNCH);
    }

    #[test]
    fn only_paired_displays_with_a_program_are_followed() {
        let fixture = Fixture::new();
        assert_eq!(fixture.store.screens(), Ok(Vec::new()));
        let lunch = fixture.page("Lunch");
        fixture.add(
            weekly(&EVERY_DAY),
            ("11:30", "14:30"),
            Some(&lunch),
            "2027-01-04T08:00",
        );
        assert_eq!(fixture.store.screens(), Ok(vec![hall()]));
        for (away, back) in [
            ("state = 'pending'", "state = 'paired'"),
            ("restore_pending = 1", "restore_pending = 0"),
        ] {
            let set = |change: &str| {
                let sql = format!("UPDATE displays SET {change} WHERE id = 'hall'");
                fixture.db.execute(&sql, []).unwrap();
            };
            set(away);
            assert_eq!(fixture.store.screens(), Ok(Vec::new()), "{away}");
            set(back);
        }
    }

    #[test]
    fn a_new_schedule_neither_brings_back_nor_cuts_short_a_manual_change() {
        let with_a_manual_change = || {
            let fixture = Fixture::new();
            let lunch = fixture.page("Lunch");
            let noon = fixture.add(
                weekly(&EVERY_DAY),
                ("11:30", "14:30"),
                Some(&lunch),
                "2027-01-04T08:00",
            );
            fixture.add(
                weekly(&EVERY_DAY),
                ("18:30", "23:00"),
                None,
                "2027-01-04T08:00",
            );
            fixture.choose(EVENING, "2027-01-04T10:00");
            (fixture, lunch, noon)
        };

        // It was over at 11:30: deleting that slot must not bring it back.
        let (fixture, _, noon) = with_a_manual_change();
        fixture
            .store
            .delete_slot(&hall(), &noon, Reach::Always, local("2027-01-04T12:00"))
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-04T12:00"), "");

        // It still holds: a slot added in hours that are over must not end it.
        let (fixture, lunch, _) = with_a_manual_change();
        fixture.add(
            weekly(&EVERY_DAY),
            ("10:15", "10:45"),
            Some(&lunch),
            "2027-01-04T11:00",
        );
        assert_eq!(fixture.page_at("2027-01-04T11:29"), EVENING);
        assert_eq!(fixture.page_at("2027-01-04T11:30"), LUNCH);

        // A slot added for now starts now.
        let (fixture, lunch, _) = with_a_manual_change();
        fixture.add(
            weekly(&EVERY_DAY),
            ("10:15", "11:15"),
            Some(&lunch),
            "2027-01-04T11:00",
        );
        assert_eq!(fixture.page_at("2027-01-04T11:00"), LUNCH);
        assert_eq!(fixture.page_at("2027-01-04T11:15"), "");
    }

    #[test]
    fn a_slot_can_make_room_for_the_new_one() {
        let fixture = Fixture::new();
        let lunch = fixture.page("Lunch");
        let snack = fixture.store.add_page("here", "Snack", EVENING).unwrap();
        let now = "2027-01-04T08:00";
        let old = fixture.add(weekly(&EVERY_DAY), ("11:30", "14:30"), Some(&lunch), now);
        fixture.add(weekly(&EVERY_DAY), ("16:00", "18:00"), Some(&lunch), now);
        let add = |hours: (&str, &str), giving_way: &str| {
            let slot = slot(weekly(&[Weekday::Wednesday]), hours.0, hours.1);
            let page = SlotContent::Page(&snack.id);
            let store = &fixture.store;
            store.add_slot(&hall(), &slot, page, &[giving_way], local(now))
        };

        // It meets another slot too: nothing changes.
        assert!(matches!(
            add(("14:00", "17:30"), &old),
            Err(ScheduleError::Conflict(conflict)) if conflict.slot.start == Time::constant(16, 0, 0, 0)
        ));
        assert_eq!(fixture.rows("schedule_slots"), 2);
        assert_eq!(
            add(("14:00", "15:30"), "unknown"),
            Err(ScheduleError::UnknownSlot)
        );

        add(("14:00", "15:30"), &old).unwrap();
        for (at, page) in [
            ("2027-01-05T14:00", LUNCH),
            ("2027-01-06T13:59", LUNCH),
            ("2027-01-06T14:00", EVENING),
            ("2027-01-06T15:30", ""),
            ("2027-01-07T14:29", LUNCH),
        ] {
            assert_eq!(fixture.page_at(at), page, "{at}");
        }
        assert_eq!(fixture.rows("schedule_slots"), 4);
        assert_eq!(fixture.rows("schedule_slot_pages"), 4);
    }

    /// Lunch from 11:30 to 14:30 every day, from 1 January 2027.
    fn with_lunch_every_day() -> (Fixture, SavedPage, SavedPage, String) {
        let fixture = Fixture::new();
        let lunch = fixture.page("Lunch");
        let brunch = fixture.store.add_page("here", "Brunch", EVENING).unwrap();
        let days = weekly(&EVERY_DAY);
        let old = fixture.add(days, ("11:30", "14:30"), Some(&lunch), "2027-01-04T08:00");
        (fixture, lunch, brunch, old)
    }

    #[test]
    fn a_repeated_slot_changes_for_a_single_day() {
        let (fixture, _, brunch, old) = with_lunch_every_day();
        let now = local("2027-01-04T08:00");
        let wednesday = Date::constant(2027, 1, 6);
        fixture.add(
            Days::Once(wednesday),
            ("14:00", "14:15"),
            Some(&brunch),
            "2027-01-04T08:00",
        );
        let change = |day: Date, hours: (&str, &str)| {
            let slot = slot(Days::Once(day), hours.0, hours.1);
            let page = SlotContent::Page(&brunch.id);
            fixture
                .store
                .change_slot(&hall(), &old, Reach::Day(day), &slot, page, &[], now)
        };
        change(wednesday, ("12:00", "13:00")).unwrap();
        for (at, page) in [
            ("2027-01-05T11:30", LUNCH),
            // Its other hours are not left to the weekly slot.
            ("2027-01-06T11:30", ""),
            ("2027-01-06T12:00", EVENING),
            ("2027-01-06T13:00", ""),
            ("2027-01-06T14:00", EVENING),
            ("2027-01-06T14:15", ""),
            ("2027-01-07T11:30", LUNCH),
            ("2027-01-13T11:30", LUNCH),
        ] {
            assert_eq!(fixture.page_at(at), page, "{at}");
        }

        // It does not run on 31 December, before its first day.
        assert_eq!(
            change(Date::constant(2026, 12, 31), ("12:00", "13:00")),
            Err(ScheduleError::UnknownSlot)
        );
        // Another single day is met: nothing changes.
        let rows = fixture.rows("schedule_slots");
        assert!(matches!(
            change(wednesday, ("12:30", "13:30")),
            Err(ScheduleError::Conflict(_))
        ));
        assert_eq!(fixture.rows("schedule_slots"), rows);
    }

    #[test]
    fn a_repeated_slot_changes_from_a_day_on_or_every_week() {
        let change = |reach: Reach, first: &str| {
            let (fixture, _, brunch, old) = with_lunch_every_day();
            let days = Days::Weekly {
                weekdays: EVERY_DAY.to_vec(),
                first: first.parse().unwrap(),
                last: None,
            };
            let slot = slot(days, "12:00", "15:00");
            let now = local("2027-01-04T08:00");
            let page = SlotContent::Page(&brunch.id);
            fixture
                .store
                .change_slot(&hall(), &old, reach, &slot, page, &[], now)
                .unwrap();
            fixture
        };
        let wednesday = Date::constant(2027, 1, 6);
        let fixture = change(Reach::From(wednesday), "2027-01-06");
        for (at, page) in [
            ("2027-01-05T11:30", LUNCH),
            ("2027-01-05T14:30", ""),
            ("2027-01-06T11:30", ""),
            ("2027-01-06T14:30", EVENING),
            ("2027-02-01T14:30", EVENING),
        ] {
            assert_eq!(fixture.page_at(at), page, "{at}");
        }
        assert_eq!(fixture.rows("schedule_slots"), 2);

        // Nothing is left of it before its first day.
        let fixture = change(Reach::From(Date::constant(2027, 1, 1)), "2027-01-01");
        assert_eq!(fixture.rows("schedule_slots"), 1);

        let fixture = change(Reach::Always, "2027-01-01");
        assert_eq!(fixture.page_at("2027-01-04T11:30"), "");
        assert_eq!(fixture.page_at("2027-01-04T14:30"), EVENING);
        assert_eq!(fixture.rows("schedule_slots"), 1);
    }

    #[test]
    fn a_repeated_slot_is_removed_for_a_day_from_a_day_on_or_for_good() {
        let (fixture, _, _, old) = with_lunch_every_day();
        let now = local("2027-01-04T08:00");
        let delete = |id: &str, reach| fixture.store.delete_slot(&hall(), id, reach, now);
        delete(&old, Reach::Day(Date::constant(2027, 1, 6))).unwrap();
        assert_eq!(fixture.page_at("2027-01-05T12:00"), LUNCH);
        assert_eq!(fixture.page_at("2027-01-06T12:00"), "");
        assert_eq!(fixture.page_at("2027-01-07T12:00"), LUNCH);

        delete(&old, Reach::From(Date::constant(2027, 1, 8))).unwrap();
        assert_eq!(fixture.page_at("2027-01-07T12:00"), LUNCH);
        assert_eq!(fixture.page_at("2027-01-08T12:00"), "");
        assert_eq!(fixture.rows("schedule_slots"), 2);

        delete(&old, Reach::Always).unwrap();
        assert_eq!(fixture.page_at("2027-01-07T12:00"), "");
        assert_eq!(fixture.rows("schedule_slots"), 1);
        assert_eq!(delete(&old, Reach::Always), Err(ScheduleError::UnknownSlot));
    }

    #[test]
    fn a_single_day_is_changed_and_removed_whatever_the_reach() {
        let (fixture, _, brunch, _) = with_lunch_every_day();
        let day = Date::constant(2027, 1, 6);
        let at = "2027-01-04T08:00";
        let old = fixture.add(Days::Once(day), ("12:00", "13:00"), Some(&brunch), at);
        let moved = slot(Days::Once(Date::constant(2027, 1, 7)), "12:30", "13:00");
        let page = SlotContent::Page(&brunch.id);
        let old = fixture
            .store
            .change_slot(&hall(), &old, Reach::Day(day), &moved, page, &[], local(at))
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-06T12:00"), LUNCH);
        assert_eq!(fixture.page_at("2027-01-07T12:30"), EVENING);
        fixture
            .store
            .delete_slot(&hall(), &old, Reach::From(day), local(at))
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-07T12:30"), LUNCH);
        assert_eq!(fixture.rows("schedule_slots"), 1);
    }

    fn bar() -> Screen {
        Screen {
            id: "bar".into(),
            ..hall()
        }
    }

    fn page_on(fixture: &Fixture, screen: &Screen, at: &str) -> String {
        let program = fixture.store.program(screen).unwrap().unwrap();
        program.page_at(local(at)).to_owned()
    }

    #[test]
    fn a_display_can_follow_the_schedule_of_another_from_a_week_on() {
        let (fixture, lunch, brunch, _) = with_lunch_every_day();
        let store = &fixture.store;
        let at = "2027-01-04T08:00";
        let friday = Days::Once(Date::constant(2027, 1, 15));
        fixture.add(friday, ("18:00", "20:00"), Some(&brunch), at);
        // It is over before the copy starts.
        let tuesday = Days::Once(Date::constant(2027, 1, 5));
        fixture.add(tuesday, ("18:00", "20:00"), Some(&brunch), at);
        let refresh = Refresh {
            id: String::new(),
            days: weekly(&EVERY_DAY),
            time: Time::constant(9, 0, 0, 0),
        };
        store.add_refresh(&hall(), &refresh, local(at)).unwrap();
        let add = |days: Days, hours: (&str, &str)| {
            let slot = slot(days, hours.0, hours.1);
            let page = SlotContent::Page(&brunch.id);
            store.add_slot(&bar(), &slot, page, &[], local(at)).unwrap()
        };
        // Every night until 2:00, and a single day of the week copied.
        let night = add(weekly(&EVERY_DAY), ("22:00", "02:00"));
        let monday = add(Days::Once(Date::constant(2027, 1, 11)), ("15:00", "16:00"));
        store.add_refresh(&bar(), &refresh, local(at)).unwrap();

        let week = Date::constant(2027, 1, 11);
        let now = local("2027-01-06T08:00");
        let copied = store.program_from(&hall(), week).unwrap();
        assert_eq!((copied.slots.len(), copied.refreshes.len()), (2, 1));
        let replaced = store.program_from(&bar(), week).unwrap();
        let mut ids: Vec<_> = replaced.ids().map(str::to_owned).collect();
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&night) && ids.contains(&monday));

        // The list someone read is no longer what would be replaced.
        let missing = ids.pop().unwrap();
        assert_eq!(
            store.copy_program(&hall(), &[(bar(), true)], week, &ids, now),
            Err(ScheduleError::Changed)
        );
        ids.push(missing);
        store
            .copy_program(&hall(), &[(bar(), true)], week, &ids, now)
            .unwrap();
        for (at, page) in [
            // The week before is still there, down to its last night.
            ("2027-01-10T12:00", ""),
            ("2027-01-10T23:00", EVENING),
            ("2027-01-11T01:59", EVENING),
            ("2027-01-11T02:00", ""),
            ("2027-01-11T12:00", LUNCH),
            ("2027-01-11T15:00", ""),
            ("2027-01-11T23:00", ""),
            ("2027-01-15T18:00", EVENING),
            ("2027-03-01T12:00", LUNCH),
        ] {
            assert_eq!(page_on(&fixture, &bar(), at), page, "{at}");
        }
        let program = store.program(&bar()).unwrap().unwrap();
        let last_days: Vec<_> = program
            .schedule
            .refreshes
            .iter()
            .map(|refresh| refresh.days.period())
            .collect();
        assert_eq!(
            last_days,
            [
                (
                    Date::constant(2027, 1, 1),
                    Some(Date::constant(2027, 1, 10))
                ),
                (week, None),
            ]
        );
        // The first display keeps its own schedule.
        assert_eq!(fixture.page_at("2027-01-11T12:00"), LUNCH);
        assert_eq!(lunch.url, LUNCH);
    }

    #[test]
    fn several_pages_take_turns_from_the_start_of_their_slot() {
        let fixture = Fixture::new();
        let lunch = fixture.page("Lunch");
        let brunch = fixture.store.add_page("here", "Brunch", EVENING).unwrap();
        let turns = vec![(lunch.id.as_str(), 30), (brunch.id.as_str(), 15)];
        let noon = slot(weekly(&EVERY_DAY), "11:30", "14:30");
        let now = local("2027-01-04T08:00");
        let content = SlotContent::Rotation(turns);
        fixture
            .store
            .add_slot(&hall(), &noon, content, &[], now)
            .unwrap();
        let program = fixture.store.program(&hall()).unwrap().unwrap();
        for (at, page, next) in [
            ("08:00", "", "11:30:00"),
            ("11:30:00", LUNCH, "11:30:30"),
            ("11:30:29", LUNCH, "11:30:30"),
            ("11:30:30", EVENING, "11:30:45"),
            ("11:30:45", LUNCH, "11:31:15"),
            ("13:00:31", EVENING, "13:00:45"),
            // The slot ends in the middle of a turn.
            ("14:29:50", EVENING, "14:30:00"),
            ("14:30:00", "", "11:30:00"),
        ] {
            let at = local(&format!("2027-01-06T{at}"));
            assert_eq!(program.page_at(at), page, "{at}");
            let next = next.parse::<Time>().unwrap();
            let time_zone = &program.schedule.time_zone;
            let change = program.next_change(at).unwrap();
            assert_eq!(time_zone.to_datetime(change).time(), next, "{at}");
        }
    }

    #[test]
    fn a_rotation_keeps_its_pages_wherever_it_goes() {
        let fixture = Fixture::new();
        let store = &fixture.store;
        let lunch = fixture.page("Lunch");
        let brunch = store.add_page("here", "Brunch", EVENING).unwrap();
        let now = local("2027-01-04T08:00");
        let noon = slot(weekly(&EVERY_DAY), "11:30", "14:30");
        let turns = |other| SlotContent::Rotation(vec![(lunch.id.as_str(), 30), (other, 15)]);
        let unknown = store.add_slot(&hall(), &noon, turns("unknown"), &[], now);
        assert_eq!(unknown, Err(ScheduleError::UnknownPage));
        let old = store
            .add_slot(&hall(), &noon, turns(&brunch.id), &[], now)
            .unwrap();
        // Both pages are used, and stay known by the parts of a slot and its copies.
        for page in [&lunch, &brunch] {
            let deleted = store.delete_page("here", &page.id);
            assert!(matches!(deleted, Err(ScheduleError::PageInUse(_))));
        }
        let snack = slot(weekly(&[Weekday::Wednesday]), "12:00", "13:00");
        store
            .add_slot(&hall(), &snack, SlotContent::Usual, &[&old], now)
            .unwrap();
        let monday = Date::constant(2027, 1, 4);
        store
            .copy_program(&hall(), &[(bar(), true)], monday, &[], now)
            .unwrap();
        for screen in [hall(), bar()] {
            for (at, page) in [
                ("2027-01-06T11:30:35", EVENING),
                ("2027-01-06T12:30:35", ""),
                ("2027-01-06T13:00:35", EVENING),
                ("2027-01-07T13:00:05", LUNCH),
            ] {
                assert_eq!(page_on(&fixture, &screen, at), page, "{screen:?} {at}");
            }
        }
    }

    #[test]
    fn a_copied_single_day_lets_the_night_before_end() {
        let (fixture, _, brunch, _) = with_lunch_every_day();
        let store = &fixture.store;
        let now = local("2027-01-06T08:00");
        let monday = Date::constant(2027, 1, 11);
        let night = slot(weekly(&EVERY_DAY), "22:00", "02:00");
        store
            .add_slot(&bar(), &night, SlotContent::Page(&brunch.id), &[], now)
            .unwrap();
        let early = slot(Days::Once(monday), "00:00", "03:00");
        store
            .add_slot(&hall(), &early, SlotContent::Usual, &[], now)
            .unwrap();

        let replaced = store.program_from(&bar(), monday).unwrap();
        let replaced: Vec<_> = replaced.ids().map(str::to_owned).collect();
        store
            .copy_program(&hall(), &[(bar(), true)], monday, &replaced, now)
            .unwrap();
        assert_eq!(page_on(&fixture, &bar(), "2027-01-11T01:00"), EVENING);
        assert_eq!(page_on(&fixture, &bar(), "2027-01-11T02:30"), "");
    }

    #[test]
    fn a_closed_day_stays_one_on_a_display_that_cannot_be_switched_off() {
        let (fixture, ..) = with_lunch_every_day();
        let store = &fixture.store;
        let now = local("2027-01-06T08:00");
        let monday = Date::constant(2027, 1, 11);
        let closed = slot(Days::Once(monday), "08:00", "20:00");
        let night = slot(weekly(&EVERY_DAY), "22:00", "02:00");
        for slot in [&closed, &night] {
            store
                .add_slot(&hall(), slot, SlotContent::Off, &[], now)
                .unwrap();
        }
        store
            .copy_program(&hall(), &[(bar(), false)], monday, &[], now)
            .unwrap();
        for (at, page) in [
            ("2027-01-11T12:00", ""),
            ("2027-01-11T23:00", ""),
            ("2027-01-12T12:00", LUNCH),
        ] {
            assert_eq!(page_on(&fixture, &bar(), at), page, "{at}");
        }
        let program = store.program(&bar()).unwrap().unwrap();
        assert_eq!(program.power_at(now), None);
        assert_eq!(program.schedule.slots.len(), 2);
    }

    #[test]
    fn a_copy_to_several_displays_is_whole_or_nothing() {
        let (fixture, ..) = with_lunch_every_day();
        let nowhere = Screen {
            id: "nowhere".into(),
            ..hall()
        };
        let week = Date::constant(2027, 1, 11);
        let now = local("2027-01-06T08:00");
        let copy = |to: &[Screen]| {
            let to: Vec<_> = to.iter().map(|screen| (screen.clone(), true)).collect();
            fixture.store.copy_program(&hall(), &to, week, &[], now)
        };
        assert_eq!(copy(&[bar(), nowhere]), Err(ScheduleError::UnknownDisplay));
        assert!(fixture.store.program(&bar()).unwrap().is_none());
        // A display does not replace its own schedule.
        assert_eq!(copy(&[hall()]), Err(ScheduleError::UnknownDisplay));
        copy(&[bar()]).unwrap();
        assert_eq!(page_on(&fixture, &bar(), "2027-01-11T12:00"), LUNCH);
    }

    #[test]
    fn only_the_single_days_of_a_week_are_copied_to_the_next_one() {
        let (fixture, _, brunch, _) = with_lunch_every_day();
        let store = &fixture.store;
        let at = "2027-01-04T08:00";
        let once = |day: i8| Days::Once(Date::constant(2027, 1, day));
        fixture.add(once(8), ("18:00", "02:00"), Some(&brunch), at);
        fixture.add(once(10), ("12:00", "16:00"), Some(&brunch), at);
        fixture.add(once(11), ("18:00", "20:00"), Some(&brunch), at);
        // Already planned a week later: it stays as it is.
        fixture.add(once(15), ("19:00", "20:00"), None, at);
        let refresh = Refresh {
            id: String::new(),
            days: once(8),
            time: Time::constant(17, 0, 0, 0),
        };
        store.add_refresh(&hall(), &refresh, local(at)).unwrap();

        let week = Date::constant(2027, 1, 4);
        let next = store.next_week(&hall(), week, local(at)).unwrap();
        let parts: Vec<_> = next
            .slots
            .iter()
            .map(|(slot, _)| {
                (
                    slot.days.period().0.day(),
                    slot.start.hour(),
                    slot.end.hour(),
                )
            })
            .collect();
        assert_eq!(parts, [(15, 18, 19), (15, 20, 2), (17, 12, 16)]);
        assert_eq!(next.refreshes.len(), 1);

        store.copy_to_next_week(&hall(), week, local(at)).unwrap();
        for (at, page) in [
            ("2027-01-15T18:00", EVENING),
            ("2027-01-15T19:00", ""),
            ("2027-01-16T01:59", EVENING),
            ("2027-01-17T12:00", EVENING),
            ("2027-01-18T18:00", ""),
        ] {
            assert_eq!(fixture.page_at(at), page, "{at}");
        }
        assert_eq!(fixture.rows("schedule_refreshes"), 2);
        // A second copy adds nothing.
        let next = store.next_week(&hall(), week, local(at)).unwrap();
        assert_eq!(next.ids().count(), 0);

        // What is already over a week later is not copied.
        let late = local("2027-01-16T08:00");
        fixture.add(once(5), ("18:00", "20:00"), Some(&brunch), at);
        let next = store.next_week(&hall(), week, late).unwrap();
        assert_eq!(next.slots.len(), 0);
    }

    #[test]
    fn a_day_already_changed_can_be_changed_again_or_given_back() {
        let at = "2027-01-04T08:00";
        let day = Date::constant(2027, 1, 6);
        let wednesday = |hours: (&str, &str)| slot(Days::Once(day), hours.0, hours.1);
        for (hours, expected) in [
            (
                ("12:00", "12:30"),
                [("12:15", EVENING), ("12:45", ""), ("14:00", "")],
            ),
            (
                ("12:00", "14:00"),
                [("11:45", ""), ("13:30", EVENING), ("14:15", "")],
            ),
        ] {
            let (fixture, _, brunch, lunch) = with_lunch_every_day();
            let store = &fixture.store;
            let change = |id: &str, hours| {
                let (slot, page) = (wednesday(hours), SlotContent::Page(&brunch.id));
                let reach = Reach::Day(day);
                store
                    .change_slot(&hall(), id, reach, &slot, page, &[], local(at))
                    .unwrap()
            };
            let changed = change(&lunch, ("12:00", "13:00"));
            let changed = change(&changed, hours);
            for (hour, page) in expected {
                assert_eq!(
                    fixture.page_at(&format!("2027-01-06T{hour}")),
                    page,
                    "{hour}"
                );
            }
            // The weekly schedule takes over again, as the console says.
            store
                .delete_slot(&hall(), &changed, Reach::Always, local(at))
                .unwrap();
            assert_eq!(fixture.rows("schedule_slots"), 1);
            assert_eq!(fixture.page_at("2027-01-06T11:45"), LUNCH);
        }

        // Lunch is over for that day, whatever takes some of its hours.
        let (fixture, _, brunch, lunch) = with_lunch_every_day();
        let store = &fixture.store;
        store
            .delete_slot(&hall(), &lunch, Reach::Day(day), local(at))
            .unwrap();
        let program = store.program(&hall()).unwrap().unwrap();
        let mut slots = program.schedule.slots.iter();
        let closed = slots.find(|slot| slot.days == Days::Once(day)).unwrap();
        let (slot, page) = (wednesday(("12:00", "13:00")), SlotContent::Page(&brunch.id));
        store
            .change_slot(
                &hall(),
                &closed.id,
                Reach::Always,
                &slot,
                page,
                &[],
                local(at),
            )
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-06T12:30"), EVENING);
        assert_eq!(fixture.page_at("2027-01-06T13:30"), "");
    }

    #[test]
    fn a_day_without_a_repeated_slot_stays_so_when_its_hours_change() {
        let at = "2027-01-04T08:00";
        let monday = Date::constant(2027, 1, 4);
        let from_monday = Days::Weekly {
            weekdays: EVERY_DAY.to_vec(),
            first: monday,
            last: None,
        };
        for (reach, days) in [
            (Reach::Always, weekly(&EVERY_DAY)),
            (Reach::From(monday), from_monday),
        ] {
            let (fixture, lunch, _, id) = with_lunch_every_day();
            let store = &fixture.store;
            let day = Date::constant(2027, 1, 6);
            store
                .delete_slot(&hall(), &id, Reach::Day(day), local(at))
                .unwrap();
            let longer = slot(days, "11:00", "15:00");
            let page = SlotContent::Page(&lunch.id);
            store
                .change_slot(&hall(), &id, reach, &longer, page, &[], local(at))
                .unwrap();
            for (at, page) in [
                ("2027-01-05T11:15", LUNCH),
                ("2027-01-06T11:15", ""),
                ("2027-01-06T12:00", ""),
                ("2027-01-06T14:45", ""),
                ("2027-01-07T14:45", LUNCH),
            ] {
                assert_eq!(fixture.page_at(at), page, "{reach:?} {at}");
            }
        }
    }

    #[test]
    fn a_manual_change_holds_when_the_start_already_past_is_changed() {
        let (fixture, lunch, _, id) = with_lunch_every_day();
        let store = &fixture.store;
        fixture.choose(EVENING, "2027-01-06T12:00");
        let longer = slot(weekly(&EVERY_DAY), "11:00", "14:30");
        let (page, now) = (SlotContent::Page(&lunch.id), local("2027-01-06T12:30"));
        store
            .change_slot(&hall(), &id, Reach::Always, &longer, page, &[], now)
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-06T14:29"), EVENING);
        assert_eq!(fixture.page_at("2027-01-06T14:30"), "");
    }

    #[test]
    fn a_manual_change_holds_when_its_slot_is_only_shortened() {
        let fixture = Fixture::new();
        let lunch = fixture.page("Lunch");
        let old = fixture.add(
            weekly(&EVERY_DAY),
            ("11:30", "14:30"),
            Some(&lunch),
            "2027-01-04T08:00",
        );
        fixture.choose(EVENING, "2027-01-04T12:00");
        let snack = slot(weekly(&[Weekday::Monday]), "14:00", "15:00");
        fixture
            .store
            .add_slot(
                &hall(),
                &snack,
                SlotContent::Usual,
                &[&old],
                local("2027-01-04T13:00"),
            )
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-04T13:59"), EVENING);
        assert_eq!(fixture.page_at("2027-01-04T14:00"), "");
    }

    #[test]
    fn the_usual_page_is_a_saved_page_or_an_address() {
        let fixture = Fixture::new();
        let lunch = fixture.page("Lunch");
        let store = &fixture.store;
        let now = local("2027-01-04T08:00");
        store
            .set_usual_page(&hall(), UsualPage::Saved(&lunch.id), now)
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-04T08:00"), LUNCH);
        assert!(matches!(
            store.delete_page("here", &lunch.id),
            Err(ScheduleError::PageInUse(_))
        ));
        store
            .set_usual_page(&hall(), UsualPage::Url(EVENING), now)
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-04T08:00"), EVENING);

        let elsewhere = store.add_page("elsewhere", "Other", LUNCH).unwrap();
        assert_eq!(
            store.set_usual_page(&hall(), UsualPage::Saved(&elsewhere.id), now),
            Err(ScheduleError::UnknownPage)
        );

        // A manual change goes first while there are slots to end it.
        let slot = fixture.add(
            weekly(&EVERY_DAY),
            ("11:30", "14:30"),
            Some(&lunch),
            "2027-01-04T08:00",
        );
        let other = "https://menu.example.test/other";
        fixture.choose(other, "2027-01-04T09:00");
        store
            .set_usual_page(&hall(), UsualPage::Url(LUNCH), local("2027-01-04T10:00"))
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-04T10:00"), other);
        store
            .delete_slot(&hall(), &slot, Reach::Always, local("2027-01-04T10:00"))
            .unwrap();
        store
            .set_usual_page(&hall(), UsualPage::Url(EVENING), local("2027-01-04T10:00"))
            .unwrap();
        assert_eq!(fixture.page_at("2027-01-04T10:00"), EVENING);
    }

    #[test]
    fn a_workspace_chooses_its_time_zone_and_keeps_its_manual_changes() {
        let fixture = Fixture::new();
        let store = &fixture.store;
        let zone = |workspace: &str| {
            let zone = store.time_zone(workspace).unwrap();
            zone.iana_name().unwrap().to_owned()
        };
        assert_eq!(zone("here"), "Europe/Paris");
        let lunch = fixture.page("Lunch");
        fixture.add(
            weekly(&EVERY_DAY),
            ("11:30", "14:30"),
            Some(&lunch),
            "2027-01-04T08:00",
        );
        fixture.choose(EVENING, "2027-01-04T10:00");
        // It is over in Paris, and must not hold in Martinique.
        let now = local("2027-01-04T15:00");
        assert_eq!(
            store.set_time_zone("here", "Europe/Nowhere", now),
            Err(ScheduleError::UnknownTimeZone)
        );
        store
            .set_time_zone("here", "America/Martinique", now)
            .unwrap();
        assert_eq!(zone("here"), "America/Martinique");
        assert_eq!(zone("elsewhere"), "Europe/Paris");
        assert_eq!(fixture.page_at("2027-01-04T15:00"), "");
        assert_eq!(fixture.page_at("2027-01-04T17:00"), LUNCH);
    }
}
