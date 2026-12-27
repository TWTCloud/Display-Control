// SPDX-License-Identifier: AGPL-3.0-only

//! The pages a workspace keeps under a name, for the console.

use std::sync::Arc;

use axum::extract::{Form, Path, State, rejection::FormRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{Router, routing::post};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::controller::agent_http::{AgentHttpError, normalize_http_url};
use crate::controller::displays::DisplayError;
use crate::reader::protocol::MAX_URL_BYTES;
use crate::storage::displays::StoreError;
use crate::storage::schedules::{SavedPage, ScheduleError};

use super::access::{View, blocking, form_or_default};
use super::dashboard::display_message;
use super::{App, WebError};

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/app/api/pages", post(add))
        .route("/app/api/pages/{id}", post(change))
        .route("/app/api/pages/{id}/delete", post(delete))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PageForm {
    csrf: String,
    name: String,
    url: String,
    color: String,
}

enum Request {
    Add,
    Change(String),
    Delete(String),
}

pub(super) enum Refusal {
    Display(DisplayError),
    Schedule(ScheduleError),
    Days,
    Past,
    TooFar,
    Hours,
    Power,
    Rotation,
}

impl From<ScheduleError> for Refusal {
    fn from(error: ScheduleError) -> Self {
        match error {
            ScheduleError::UnknownDisplay => Self::Display(StoreError::UnknownDisplay.into()),
            error => Self::Schedule(error),
        }
    }
}

impl From<StoreError> for Refusal {
    fn from(error: StoreError) -> Self {
        Self::Display(error.into())
    }
}

impl From<DisplayError> for Refusal {
    fn from(error: DisplayError) -> Self {
        Self::Display(error)
    }
}

pub(super) fn describe(app: &App, workspace: &str) -> Result<Value, WebError> {
    let pages = app.schedules.pages(workspace).map_err(WebError::internal)?;
    let rows = pages.iter().map(
        |page| json!({ "id": page.id, "name": page.name, "url": page.url, "color": page.color }),
    );
    Ok(rows.collect())
}

async fn add(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    form: Result<Form<PageForm>, FormRejection>,
) -> Result<Response, WebError> {
    submit(app, headers, Request::Add, form).await
}

async fn change(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Result<Form<PageForm>, FormRejection>,
) -> Result<Response, WebError> {
    submit(app, headers, Request::Change(id), form).await
}

async fn delete(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Result<Form<PageForm>, FormRejection>,
) -> Result<Response, WebError> {
    submit(app, headers, Request::Delete(id), form).await
}

async fn submit(
    app: Arc<App>,
    headers: HeaderMap,
    request: Request,
    form: Result<Form<PageForm>, FormRejection>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?.answering_json();
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let place = match &request {
        Request::Add => String::new(),
        Request::Change(id) | Request::Delete(id) => format!("page:{id}"),
    };
    let worker = Arc::clone(&app);
    match blocking(move || Ok(apply(&worker, &principal.workspace_id, request, form))).await? {
        Ok(Saved { message, place }) => {
            app.schedule_changed.notify_one();
            let message = view.text(message.0, message.1);
            view.json(
                &app,
                StatusCode::OK,
                json!({ "message": message, "place": place }),
            )
        }
        Err(refusal) => refuse(&app, view, &refusal, &place),
    }
}

/// The message is in French, then in English.
struct Saved {
    message: (String, String),
    place: String,
}

/// Longer, an order would not fit in what a display reads.
pub(super) fn page_url(value: &str) -> Result<String, Refusal> {
    normalize_http_url(value)
        .and_then(|url| {
            (url.len() <= MAX_URL_BYTES)
                .then_some(url)
                .ok_or(AgentHttpError::InvalidUrl)
        })
        .map_err(|error| Refusal::Display(error.into()))
}

fn apply(app: &App, workspace: &str, request: Request, form: PageForm) -> Result<Saved, Refusal> {
    let store = &app.schedules;
    let url = || page_url(&form.url);
    let saved = |id: &str, name: &str| Saved {
        message: (
            format!("« {name} » est enregistrée."),
            format!("“{name}” is saved."),
        ),
        place: format!("page:{id}"),
    };
    match request {
        Request::Add => {
            let page = store.add_page(workspace, &form.name, &url()?)?;
            Ok(saved(&page.id, &page.name))
        }
        Request::Change(id) => {
            let page = SavedPage {
                url: url()?,
                id,
                name: form.name.trim().to_owned(),
                color: form.color,
            };
            if store.page_on_a_browser(workspace, &page.id)? {
                browsers_accept(app, &page.url)?;
            }
            store.change_page(workspace, &page)?;
            Ok(saved(&page.id, &page.name))
        }
        Request::Delete(id) => {
            let name = store.delete_page(workspace, &id)?;
            Ok(Saved {
                message: (
                    format!("« {name} » est supprimée."),
                    format!("“{name}” is deleted."),
                ),
                place: String::new(),
            })
        }
    }
}

/// A browser refuses some addresses. Better to hear it now than at noon.
pub(super) fn browsers_accept(app: &App, url: &str) -> Result<(), Refusal> {
    match &app.reader {
        Some(reader) => Ok(reader.hub.check_page(url).map_err(DisplayError::from)?),
        None => Ok(()),
    }
}

pub(super) fn refuse(
    app: &App,
    view: View,
    refusal: &Refusal,
    place: &str,
) -> Result<Response, WebError> {
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let text = |french: &str, english: &str| view.text(french, english).to_owned();
    let (status, code, message) = match refusal {
        Refusal::Display(error) => {
            let (french, english) = display_message(&error.code);
            let status = StatusCode::from_u16(error.status).map_err(WebError::internal)?;
            (status, error.code.as_str(), text(french, english))
        }
        Refusal::Days => (
            invalid,
            "invalid_days",
            text(
                "Jours non acceptés. Choisissez au moins un jour compris entre les deux dates.",
                "Choose at least one day between the two dates.",
            ),
        ),
        Refusal::Past => (
            invalid,
            "past_days",
            text(
                "Dates non acceptées. Ces jours sont déjà passés.",
                "These days are already over.",
            ),
        ),
        Refusal::TooFar => (
            invalid,
            "too_far_days",
            text(
                "Date trop lointaine. Choisissez une date avant 2100.",
                "Choose a date before 2100.",
            ),
        ),
        Refusal::Hours => (
            invalid,
            "invalid_hours",
            text(
                "Heure non acceptée. Indiquez une heure, par exemple 11:30.",
                "Enter a time, such as 11:30.",
            ),
        ),
        Refusal::Rotation => (
            invalid,
            "rotation_invalid",
            text(
                "Choisissez de 2 à 20 pages, affichées chacune de 10 secondes à 1 heure.",
                "Choose 2 to 20 pages, each shown for 10 seconds to 1 hour.",
            ),
        ),
        Refusal::Power => (
            invalid,
            "power_unavailable",
            text(
                "Cet écran ne peut pas s’éteindre depuis TWT Cast. Choisissez une page.",
                "This display cannot be switched off from TWT Cast. Choose a page.",
            ),
        ),
        Refusal::Schedule(error) => match error {
            ScheduleError::Database
            | ScheduleError::UnknownDisplay
            | ScheduleError::Conflict(_) => return Err(WebError::internal(error)),
            ScheduleError::UnknownPage => (
                StatusCode::NOT_FOUND,
                "unknown_page",
                text(
                    "Page introuvable. Elle a peut-être été supprimée.",
                    "Page not found. It may have been deleted.",
                ),
            ),
            ScheduleError::UnknownSlot => (
                StatusCode::NOT_FOUND,
                "unknown_slot",
                text(
                    "Créneau introuvable. Il a peut-être été modifié ou supprimé.",
                    "Slot not found. It may have been changed or deleted.",
                ),
            ),
            ScheduleError::Changed => (
                StatusCode::CONFLICT,
                "schedule_changed",
                text(
                    "Le programme vient de changer. Relisez ce qui sera remplacé, puis recommencez.",
                    "The schedule has just changed. Check what will be replaced, then try again.",
                ),
            ),
            ScheduleError::TooManySlots => (
                StatusCode::CONFLICT,
                "too_many_slots",
                text(
                    "Trop de créneaux. Cet écran en a déjà 200 : supprimez-en avant d’en ajouter.",
                    "This display already has 200 slots. Delete some before adding more.",
                ),
            ),
            ScheduleError::TooManyRefreshes => (
                StatusCode::CONFLICT,
                "too_many_refreshes",
                text(
                    "Trop de rafraîchissements. Un écran en a 200 au plus : supprimez-en avant d’en ajouter.",
                    "A display has 200 refreshes at most. Delete some before adding more.",
                ),
            ),
            ScheduleError::UnknownTimeZone => (
                invalid,
                "unknown_time_zone",
                text(
                    "Fuseau horaire inconnu. Choisissez-en un dans la liste.",
                    "Choose a time zone from the list.",
                ),
            ),
            ScheduleError::InvalidName => (
                invalid,
                "invalid_page_name",
                text(
                    "Nom non accepté. Donnez à la page un nom de 80 caractères au plus.",
                    "Give the page a name of 80 characters at most.",
                ),
            ),
            ScheduleError::NameTaken => (
                StatusCode::CONFLICT,
                "page_name_taken",
                text(
                    "Nom déjà pris. Une autre page porte ce nom.",
                    "Another page has this name.",
                ),
            ),
            ScheduleError::InvalidColor => (
                invalid,
                "invalid_page_color",
                text(
                    "Couleur non acceptée. Choisissez une des sept couleurs.",
                    "Choose one of the seven colors.",
                ),
            ),
            ScheduleError::PageInUse(displays) => {
                let displays = displays.join(", ");
                (
                    StatusCode::CONFLICT,
                    "page_in_use",
                    view.text(
                        format!("Page utilisée. Retirez-la d’abord de : {displays}."),
                        format!("This page is in use. First remove it from: {displays}."),
                    ),
                )
            }
        },
    };
    view.json_error(app, status, code, &message, place)
}
