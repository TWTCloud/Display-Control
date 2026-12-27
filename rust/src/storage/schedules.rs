// SPDX-License-Identifier: AGPL-3.0-only

//! Saved pages and the schedules that use them. All of it belongs to a workspace.

use std::path::PathBuf;

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};
use thiserror::Error;
use uuid::Uuid;

use super::connect;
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

#[derive(Clone)]
pub struct ScheduleStore {
    path: PathBuf,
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

impl ScheduleStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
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

    /// Returns the name of the deleted page.
    pub fn delete_page(&self, workspace: &str, id: &str) -> Result<String, ScheduleError> {
        self.write(|db| {
            let displays = {
                let mut query = db.prepare(
                    "SELECT label FROM displays WHERE workspace_id = ?1 AND id IN (
                        SELECT display_id FROM display_programs WHERE usual_page_id = ?2
                        UNION
                        SELECT s.display_id FROM schedule_slots s
                        JOIN schedule_slot_pages p ON p.slot_id = s.id WHERE p.page_id = ?2)
                     ORDER BY label",
                )?;
                let rows = query.query_map([workspace, id], |row| row.get(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            if !displays.is_empty() {
                return Err(ScheduleError::PageInUse(displays));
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
                 VALUES ('hall', '', '', 'hall', 'Hall', 'ticket-hall', 'paired', 'here'),
                        ('bar', '', '', 'bar', 'Bar', 'ticket-bar', 'paired', 'here');",
            )
            .unwrap();
            Self {
                store: ScheduleStore::new(path),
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
}
