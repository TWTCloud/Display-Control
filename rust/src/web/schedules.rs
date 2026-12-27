// SPDX-License-Identifier: AGPL-3.0-only

//! What each display follows, for the console: the week to draw, and its changes.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::sync::Arc;

use axum::extract::{Form, Path, Query, State, rejection::FormRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{Router, routing::get, routing::post};
use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::{Span, Timestamp};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::relay::dashboard_ui::present_url;
use crate::schedule::{Days, Refresh, Slot};
use crate::storage::displays::Display;
use crate::storage::schedules::{
    Conflict, Excerpt, Program, Reach, SavedPage, ScheduleError, Screen, SlotContent, SlotPage,
    Turn, UsualPage,
};

use super::access::{View, blocking, form_or_default};
use super::dashboard::Displays;
use super::saved_pages::{Refusal, browsers_accept, page_url, refuse};
use super::{App, WebError};

/// Later, a date is a typing mistake.
const LAST_DAY: Date = Date::constant(2099, 12, 31);

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/app/api/schedule", get(read))
        .route("/app/api/schedule/time-zone", post(change_time_zone))
        .route("/app/api/displays/{id}/{change}", post(change))
        .route("/app/api/displays/{id}/copy", get(show_copy).post(copy))
        .route("/app/api/displays/{id}/slots/{slot}", post(change_slot))
        .route("/app/api/displays/{id}/{list}/{item}/delete", post(delete))
}

#[derive(Deserialize)]
struct WeekQuery {
    /// Today, when it is not a date.
    #[serde(default)]
    from: String,
    #[serde(default = "one_day")]
    days: i64,
    /// Every display, when it is missing.
    display: Option<String>,
    /// As for the state: a periodic read must not keep a session open.
    #[serde(default)]
    background: bool,
}

fn one_day() -> i64 {
    1
}

async fn read(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(query): Query<WeekQuery>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?.answering_json();
    view.session.background = query.background;
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::FOUND, "/login");
    };
    let locale = view.locale();
    let worker = Arc::clone(&app);
    let body = blocking(move || {
        let workspace = &principal.workspace_id;
        let schedules = &worker.schedules;
        let now = Timestamp::now();
        let zone = schedules.time_zone(workspace).map_err(WebError::internal)?;
        let today = zone.to_datetime(now).date();
        let from: Date = query.from.parse().unwrap_or(today);
        let week = Week {
            now,
            days: (0..query.days.clamp(1, 7))
                .filter_map(|day| from.checked_add(Span::new().days(day)).ok())
                .collect(),
            pages: schedules.pages(workspace).map_err(WebError::internal)?,
        };
        let displays = Displays::load(&worker, workspace)?;
        let present = |url: &str| {
            present_url(url, locale, displays.relay.as_ref())
                .0
                .into_owned()
        };
        let rows = displays
            .paired()
            .filter(|display| query.display.as_ref().is_none_or(|id| *id == display.id))
            .map(|display| {
                let screen = Screen {
                    workspace: workspace.clone(),
                    id: display.id.clone(),
                };
                let program = schedules.program(&screen).map_err(WebError::internal)?;
                let program =
                    program.unwrap_or_else(|| Program::without_schedule(display, zone.clone()));
                Ok(week.describe(display, &program, present))
            })
            .collect::<Result<Vec<_>, WebError>>()?;
        Ok(json!({
            "time_zone": zone.iana_name().unwrap_or("UTC"),
            "now": minutes(zone.to_datetime(now)),
            "displays": rows,
        }))
    })
    .await?;
    view.json(&app, StatusCode::OK, body)
}

/// A display loads each page again when its turn comes.
const SECONDS_OF_A_TURN: RangeInclusive<u32> = 10..=3600;
const PAGES_OF_A_ROTATION: RangeInclusive<usize> = 2..=20;

struct Week {
    now: Timestamp,
    days: Vec<Date>,
    pages: Vec<SavedPage>,
}

impl Week {
    fn describe(
        &self,
        display: &Display,
        program: &Program,
        present: impl Fn(&str) -> String,
    ) -> Value {
        let schedule = &program.schedule;
        let clock = |instant| minutes(schedule.time_zone.to_datetime(instant));
        // The page is named when it is a saved one. A shared resource never shows its address.
        let page = |url: &str| {
            let saved = self.pages.iter().find(|page| page.url == url);
            json!({ "id": saved.map(|page| &page.id), "url": present(url) })
        };
        let content = |slot: &Slot| program.slot_pages.get(&slot.id).unwrap_or(&SlotPage::Usual);
        let slot = |slot: &Slot| describe_slot(slot, content(slot));
        let scheduled = |instant| match schedule.slot_at(instant).map(content) {
            Some(SlotPage::Off) => json!({ "id": null, "url": "", "off": true }),
            // The page of the moment would be over before the console reads it again.
            Some(SlotPage::Rotation(turns)) => {
                json!({ "id": null, "url": "", "turns": turns.len() })
            }
            Some(SlotPage::Saved { url, .. }) => page(url),
            Some(SlotPage::Usual) | None => page(&program.usual_url),
        };
        let midnight = |day: Date| {
            let midnight = day.to_datetime(Time::midnight());
            let zone = &schedule.time_zone;
            zone.to_timestamp(midnight).unwrap_or(self.now)
        };
        let from = self.days.first().copied().map_or(self.now, midnight);
        let to = self.days.last().and_then(|day| day.tomorrow().ok());
        let to = to.map_or(from, midnight);

        let manual = program.manual_at(self.now);
        let chosen = manual.is_some_and(|manual| manual.url.is_some());
        let current = schedule.slot_at(self.now);
        let power = program.power_at(self.now);
        // Someone switched it off, and no slot will switch it on again.
        let left_off = power.is_none() && program.power == "off";
        let until = match manual {
            _ if left_off => None,
            Some(manual) => schedule.next_change(manual.at),
            None => schedule.next_change(self.now),
        };
        json!({
            "id": display.id,
            "switches_off": display.switches_off(),
            "usual": page(&program.usual_url),
            "now": {
                "page": match current.map(content) {
                    Some(SlotPage::Rotation(_)) if !chosen => scheduled(self.now),
                    _ => page(program.page_at(self.now)),
                },
                "off": left_off || power == Some("off"),
                "source": match (manual, current) {
                    _ if left_off => "manual",
                    (Some(_), _) => "manual",
                    (None, Some(_)) => "slot",
                    (None, None) => "usual",
                },
                "slot": current.map(|slot| &slot.id),
                "until": until.map(clock),
                "then": until.map(scheduled),
            },
            "slots": schedule.slots.iter().map(slot).collect::<Vec<_>>(),
            "runs": schedule
                .followed(from, to)
                .into_iter()
                .map(|(slot, start, end)| {
                    json!({ "slot": slot.id, "start": clock(start), "end": clock(end) })
                })
                .collect::<Vec<_>>(),
            "refreshes": schedule
                .refreshes
                .iter()
                .map(|refresh| self.describe_refresh(refresh))
                .collect::<Vec<_>>(),
        })
    }

    fn describe_refresh(&self, refresh: &Refresh) -> Value {
        let mut body = describe_refresh(refresh);
        body["at"] = self
            .days
            .iter()
            .filter(|day| refresh.days.includes(**day))
            .map(|day| minutes(day.to_datetime(refresh.time)))
            .collect();
        body
    }
}

fn describe_refresh(refresh: &Refresh) -> Value {
    let mut body = describe_days(&refresh.days);
    body["id"] = json!(refresh.id);
    body["time"] = json!(hour(refresh.time));
    body
}

fn describe_slot(slot: &Slot, page: &SlotPage) -> Value {
    let mut body = describe_days(&slot.days);
    body["id"] = json!(slot.id);
    body["page"] = json!(page.id());
    body["off"] = json!(*page == SlotPage::Off);
    let turns: &[Turn] = match page {
        SlotPage::Rotation(turns) => turns,
        _ => &[],
    };
    body["pages"] = turns
        .iter()
        .map(|turn| json!({ "page": turn.page_id, "seconds": turn.seconds }))
        .collect();
    body["start"] = json!(hour(slot.start));
    body["end"] = json!(hour(slot.end));
    body
}

/// `weekdays` counts from 1 on Monday. It is empty for a single day, `first`.
fn describe_days(days: &Days) -> Value {
    let (first, last) = days.period();
    let weekdays: &[Weekday] = match days {
        Days::Weekly { weekdays, .. } => weekdays,
        Days::Once(_) => &[],
    };
    let weekdays: Vec<_> = weekdays
        .iter()
        .map(|day| day.to_monday_one_offset())
        .collect();
    json!({
        "weekdays": weekdays,
        "first": first.to_string(),
        "last": last.map(|day| day.to_string()),
    })
}

fn hour(time: Time) -> String {
    time.strftime("%H:%M").to_string()
}

fn minutes(time: DateTime) -> String {
    time.strftime("%Y-%m-%dT%H:%M").to_string()
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ScheduleForm {
    csrf: String,
    /// `off` to switch the display off, `rotation` to show `pages` one after
    /// the other. Empty to show `page`.
    action: String,
    /// `id:30,id:15` for pages that stay 30 then 15 seconds.
    pages: String,
    /// A saved page. Empty for the usual page.
    page: String,
    url: String,
    /// `1,3` for Monday and Wednesday, empty for a single day.
    weekdays: String,
    first: String,
    last: String,
    start: String,
    end: String,
    time: String,
    /// The slots that leave their hours to the new one, separated by commas.
    giving_way: String,
    /// `day`, `following` or `always`, counted from `first`.
    reach: String,
    time_zone: String,
    /// The displays that receive a copy. Empty for the next week.
    displays: String,
    /// The slots and refreshes that the copy was said to replace.
    replaced: String,
}

fn listed(values: &str) -> Vec<&str> {
    values
        .split(',')
        .filter(|value| !value.is_empty())
        .collect()
}

impl ScheduleForm {
    fn reach(&self, today: Date) -> Result<Reach, Refusal> {
        let from = || match date(&self.first)? {
            day if day < today => Err(Refusal::Past),
            day => Ok(day),
        };
        match self.reach.as_str() {
            "day" => from().map(Reach::Day),
            "following" => from().map(Reach::From),
            "" | "always" => Ok(Reach::Always),
            _ => Err(Refusal::Days),
        }
    }

    fn slot(&self, today: Date) -> Result<Slot, Refusal> {
        Ok(Slot {
            id: String::new(),
            days: self.days(today)?,
            start: time(&self.start)?,
            end: time(&self.end)?,
        })
    }

    fn days(&self, today: Date) -> Result<Days, Refusal> {
        let first = date(&self.first)?;
        let days = if self.weekdays.is_empty() {
            Days::Once(first)
        } else {
            let weekday = |day: &str| {
                let day = day.parse().map_err(|_| Refusal::Days)?;
                Weekday::from_monday_one_offset(day).map_err(|_| Refusal::Days)
            };
            let mut weekdays = self
                .weekdays
                .split(',')
                .map(weekday)
                .collect::<Result<Vec<_>, _>>()?;
            weekdays.sort_by_key(|day| day.to_monday_one_offset());
            weekdays.dedup();
            let last = (!self.last.is_empty())
                .then(|| date(&self.last))
                .transpose()?;
            Days::Weekly {
                weekdays,
                first,
                last,
            }
        };
        if !days.happen() {
            return Err(Refusal::Days);
        }
        if days.period().1.is_some_and(|last| last < today) {
            return Err(Refusal::Past);
        }
        Ok(days)
    }

    fn content(&self, display: &Display) -> Result<SlotContent<'_>, Refusal> {
        match (self.action.as_str(), self.page()) {
            ("off", _) if display.switches_off() => Ok(SlotContent::Off),
            ("off", _) => Err(Refusal::Power),
            ("rotation", _) => Ok(SlotContent::Rotation(self.turns()?)),
            (_, Some(page)) => Ok(SlotContent::Page(page)),
            (_, None) => Ok(SlotContent::Usual),
        }
    }

    fn turns(&self) -> Result<Vec<(&str, u32)>, Refusal> {
        let turns = listed(&self.pages)
            .into_iter()
            .map(turn)
            .collect::<Option<Vec<_>>>();
        turns
            .filter(|turns| PAGES_OF_A_ROTATION.contains(&turns.len()))
            .ok_or(Refusal::Rotation)
    }

    fn page(&self) -> Option<&str> {
        (!self.page.is_empty()).then_some(self.page.as_str())
    }
}

fn date(value: &str) -> Result<Date, Refusal> {
    match value.parse() {
        Ok(day) if day > LAST_DAY => Err(Refusal::TooFar),
        day => day.map_err(|_| Refusal::Days),
    }
}

/// Reads `id:30`.
fn turn(value: &str) -> Option<(&str, u32)> {
    let (page, seconds) = value.split_once(':')?;
    let seconds = seconds.parse().ok()?;
    SECONDS_OF_A_TURN
        .contains(&seconds)
        .then_some((page, seconds))
}

fn time(value: &str) -> Result<Time, Refusal> {
    value.parse().map_err(|_| Refusal::Hours)
}

async fn change_time_zone(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    form: Result<Form<ScheduleForm>, FormRejection>,
) -> Result<Response, WebError> {
    submit(app, headers, form, String::new(), |app, workspace, form| {
        app.schedules
            .set_time_zone(workspace, &form.time_zone, Timestamp::now())?;
        Ok((
            "Le fuseau horaire est enregistré.".to_owned(),
            "The time zone is saved.".to_owned(),
        ))
    })
    .await
}

async fn change(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path((id, change)): Path<(String, String)>,
    form: Result<Form<ScheduleForm>, FormRejection>,
) -> Result<Response, WebError> {
    let apply = match change.as_str() {
        "slots" => add_slot,
        "refreshes" => add_refresh,
        "usual-page" => set_usual_page,
        "resume" => resume,
        _ => return View::new(&app, &headers)?.error(&app, StatusCode::NOT_FOUND, None),
    };
    let place = format!("display:{id}");
    submit(app, headers, form, place, move |app, workspace, form| {
        let display = app.displays.store().get(workspace, &id)?;
        apply(app, &display, form)
    })
    .await
}

async fn copy(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Result<Form<ScheduleForm>, FormRejection>,
) -> Result<Response, WebError> {
    let place = format!("display:{id}");
    submit(app, headers, form, place, move |app, workspace, form| {
        let display = app.displays.store().get(workspace, &id)?;
        copy_program(app, &display, form)
    })
    .await
}

async fn delete(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path((id, list, item)): Path<(String, String, String)>,
    form: Result<Form<ScheduleForm>, FormRejection>,
) -> Result<Response, WebError> {
    let slots = match list.as_str() {
        "slots" => true,
        "refreshes" => false,
        _ => return View::new(&app, &headers)?.error(&app, StatusCode::NOT_FOUND, None),
    };
    let place = format!("display:{id}");
    submit(app, headers, form, place, move |app, workspace, form| {
        let display = app.displays.store().get(workspace, &id)?;
        let screen = screen(&display);
        let label = &display.label;
        if slots {
            let (now, today) = today(app, workspace)?;
            app.schedules
                .delete_slot(&screen, &item, form.reach(today)?, now)?;
            return Ok((
                format!("Le créneau de « {label} » est supprimé."),
                format!("The slot of “{label}” is deleted."),
            ));
        }
        app.schedules.delete_refresh(&screen, &item)?;
        Ok((
            format!("Le rafraîchissement de « {label} » est supprimé."),
            format!("The refresh of “{label}” is deleted."),
        ))
    })
    .await
}

async fn change_slot(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path((id, slot)): Path<(String, String)>,
    form: Result<Form<ScheduleForm>, FormRejection>,
) -> Result<Response, WebError> {
    let place = format!("display:{id}");
    submit(app, headers, form, place, move |app, workspace, form| {
        let display = app.displays.store().get(workspace, &id)?;
        let (now, today) = today(app, workspace)?;
        page_showable(app, &display, form)?;
        app.schedules.change_slot(
            &screen(&display),
            &slot,
            form.reach(today)?,
            &form.slot(today)?,
            form.content(&display)?,
            &listed(&form.giving_way),
            now,
        )?;
        let label = &display.label;
        Ok((
            format!("Le créneau de « {label} » est modifié."),
            format!("The slot of “{label}” is changed."),
        ))
    })
    .await
}

/// In French, then in English.
type Message = (String, String);

async fn submit(
    app: Arc<App>,
    headers: HeaderMap,
    form: Result<Form<ScheduleForm>, FormRejection>,
    place: String,
    apply: impl FnOnce(&App, &str, &ScheduleForm) -> Result<Message, Refusal> + Send + 'static,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?.answering_json();
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let worker = Arc::clone(&app);
    match blocking(move || Ok(apply(&worker, &principal.workspace_id, &form))).await? {
        Ok((french, english)) => {
            app.schedule_changed.notify_one();
            let message = view.text(french, english);
            view.json(
                &app,
                StatusCode::OK,
                json!({ "message": message, "place": place }),
            )
        }
        Err(Refusal::Schedule(ScheduleError::Conflict(conflict))) => {
            conflicting(&app, view, &conflict, &place)
        }
        Err(refusal) => refuse(&app, view, &refusal, &place),
    }
}

/// Enough to show both slots and to propose what each could keep.
fn conflicting(
    app: &App,
    view: View,
    conflict: &Conflict,
    place: &str,
) -> Result<Response, WebError> {
    let overlap = &conflict.overlap;
    let message = view.text(
        "Un autre créneau est déjà prévu à ce moment-là.",
        "Another slot is already planned at that time.",
    );
    let body = json!({
        "error": "slot_conflict",
        "message": message,
        "place": place,
        "conflict": {
            "slot": describe_slot(&conflict.slot, &conflict.page),
            "start": minutes(overlap.start),
            "end": minutes(overlap.end),
            "move_to": overlap.move_to.map(|(start, end)| [hour(start), hour(end)]),
            "before": overlap.before,
            "after": overlap.after,
        },
    });
    view.json(app, StatusCode::CONFLICT, body)
}

fn screen(display: &Display) -> Screen {
    Screen {
        workspace: display.workspace_id.clone(),
        id: display.id.clone(),
    }
}

fn add_slot(app: &App, display: &Display, form: &ScheduleForm) -> Result<Message, Refusal> {
    let (now, today) = today(app, &display.workspace_id)?;
    let slot = form.slot(today)?;
    page_showable(app, display, form)?;
    app.schedules.add_slot(
        &screen(display),
        &slot,
        form.content(display)?,
        &listed(&form.giving_way),
        now,
    )?;
    let label = &display.label;
    Ok((
        format!("Le créneau est ajouté sur « {label} »."),
        format!("The slot is added to “{label}”."),
    ))
}

fn add_refresh(app: &App, display: &Display, form: &ScheduleForm) -> Result<Message, Refusal> {
    let (now, today) = today(app, &display.workspace_id)?;
    let refresh = Refresh {
        id: String::new(),
        days: form.days(today)?,
        time: time(&form.time)?,
    };
    app.schedules.add_refresh(&screen(display), &refresh, now)?;
    let label = &display.label;
    Ok((
        format!("Le rafraîchissement est ajouté sur « {label} »."),
        format!("The refresh is added to “{label}”."),
    ))
}

fn set_usual_page(app: &App, display: &Display, form: &ScheduleForm) -> Result<Message, Refusal> {
    let url;
    let page = if let Some(id) = form.page() {
        let page = app.schedules.page(&display.workspace_id, id)?;
        showable(app, display, &page.url)?;
        UsualPage::Saved(id)
    } else if form.url.trim().is_empty() {
        UsualPage::Url("")
    } else {
        url = page_url(&form.url)?;
        showable(app, display, &url)?;
        UsualPage::Url(&url)
    };
    app.schedules
        .set_usual_page(&screen(display), page, Timestamp::now())?;
    let label = &display.label;
    Ok((
        format!("La page habituelle de « {label} » est enregistrée."),
        format!("The usual page of “{label}” is saved."),
    ))
}

#[derive(Deserialize)]
struct CopyQuery {
    #[serde(default)]
    from: String,
}

/// The Monday of a week, and the first of its days that is not over.
fn week_of(day: Date, today: Date) -> (Date, Date) {
    let days = day.weekday().to_monday_zero_offset();
    let monday = day.saturating_sub(Span::new().days(days));
    (monday, monday.max(today))
}

/// What copying a week would add, and what it would replace on each display.
async fn show_copy(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<CopyQuery>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?.answering_json();
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::FOUND, "/login");
    };
    let worker = Arc::clone(&app);
    let read = move || -> Result<Value, Refusal> {
        let (app, workspace) = (&*worker, &principal.workspace_id);
        let source = app.displays.store().get(workspace, &id)?;
        let (now, today) = today(app, workspace)?;
        let day = query.from.parse().unwrap_or(today);
        let (monday, first) = week_of(day, today);
        let program = app.schedules.program_from(&screen(&source), first)?;
        let next_week = app.schedules.next_week(&screen(&source), monday, now)?;
        let displays = app.displays.store().list(workspace)?;
        let targets = displays
            .iter()
            .filter(|display| display.state == "paired" && display.id != source.id)
            .map(|display| {
                let replaced = app.schedules.program_from(&screen(display), first)?;
                Ok(json!({
                    "id": display.id,
                    "replaced": describe_excerpt(&replaced),
                    "showable": program_showable(app, display, &program).is_ok(),
                }))
            })
            .collect::<Result<Vec<_>, Refusal>>()?;
        Ok(json!({
            "first": first.to_string(),
            "program": describe_excerpt(&program),
            "next_week": describe_excerpt(&next_week),
            "displays": targets,
        }))
    };
    match blocking(move || Ok(read())).await? {
        Ok(body) => view.json(&app, StatusCode::OK, body),
        Err(refusal) => refuse(&app, view, &refusal, ""),
    }
}

fn describe_excerpt(excerpt: &Excerpt) -> Value {
    let slots = excerpt.slots.iter();
    let slots: Vec<_> = slots
        .map(|(slot, page)| describe_slot(slot, page))
        .collect();
    let refreshes: Vec<_> = excerpt.refreshes.iter().map(describe_refresh).collect();
    json!({ "slots": slots, "refreshes": refreshes })
}

fn copy_program(app: &App, source: &Display, form: &ScheduleForm) -> Result<Message, Refusal> {
    let (now, today) = today(app, &source.workspace_id)?;
    let day = date(&form.first)?;
    let (monday, first) = week_of(day, today);
    let label = &source.label;
    let targets = listed(&form.displays);
    if targets.is_empty() {
        app.schedules
            .copy_to_next_week(&screen(source), monday, now)?;
        return Ok((
            format!(
                "Les créneaux d’un seul jour de « {label} » sont copiés vers la semaine suivante."
            ),
            format!("The single days of “{label}” are copied to the next week."),
        ));
    }
    if targets.iter().collect::<BTreeSet<_>>().len() < targets.len() {
        return Err(ScheduleError::UnknownDisplay.into());
    }
    let program = app.schedules.program_from(&screen(source), first)?;
    let mut screens = Vec::new();
    let mut labels = Vec::new();
    for id in targets {
        let display = app.displays.store().get(&source.workspace_id, id)?;
        program_showable(app, &display, &program)?;
        screens.push((screen(&display), display.switches_off()));
        labels.push(display.label);
    }
    let replaced: Vec<_> = listed(&form.replaced)
        .into_iter()
        .map(str::to_owned)
        .collect();
    app.schedules
        .copy_program(&screen(source), &screens, first, &replaced, now)?;
    Ok((
        format!(
            "Le programme de « {label} » est copié sur « {} ».",
            labels.join(" », « ")
        ),
        format!(
            "The schedule of “{label}” is copied to “{}”.",
            labels.join("”, “")
        ),
    ))
}

fn program_showable(app: &App, display: &Display, program: &Excerpt) -> Result<(), Refusal> {
    program.slots.iter().try_for_each(|(_, page)| match page {
        SlotPage::Saved { url, .. } => showable(app, display, url),
        SlotPage::Rotation(turns) => turns
            .iter()
            .try_for_each(|turn| showable(app, display, &turn.url)),
        SlotPage::Usual | SlotPage::Off => Ok(()),
    })
}

fn resume(app: &App, display: &Display, _form: &ScheduleForm) -> Result<Message, Refusal> {
    app.schedules.resume_program(&screen(display))?;
    let label = &display.label;
    Ok((
        format!("« {label} » suit de nouveau son programme."),
        format!("“{label}” follows its schedule again."),
    ))
}

/// Now, and the day it is in the time zone of the workspace.
fn today(app: &App, workspace: &str) -> Result<(Timestamp, Date), Refusal> {
    let now = Timestamp::now();
    let zone = app.schedules.time_zone(workspace)?;
    Ok((now, zone.to_datetime(now).date()))
}

fn page_showable(app: &App, display: &Display, form: &ScheduleForm) -> Result<(), Refusal> {
    let turns = match form.action.as_str() {
        "rotation" => form.turns()?,
        _ => Vec::new(),
    };
    let pages = turns.into_iter().map(|(page, _)| page);
    pages.chain(form.page()).try_for_each(|id| {
        let page = app.schedules.page(&display.workspace_id, id)?;
        showable(app, display, &page.url)
    })
}

fn showable(app: &App, display: &Display, url: &str) -> Result<(), Refusal> {
    if display.transport == "web" {
        browsers_accept(app, url)?;
    }
    Ok(())
}
