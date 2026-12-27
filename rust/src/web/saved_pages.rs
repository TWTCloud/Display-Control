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
use crate::storage::schedules::{SavedPage, ScheduleError, ScheduleStore};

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

enum Refusal {
    Address(DisplayError),
    Page(ScheduleError),
}

impl From<ScheduleError> for Refusal {
    fn from(error: ScheduleError) -> Self {
        Self::Page(error)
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
    let store = app.schedules.clone();
    match blocking(move || Ok(apply(&store, &principal.workspace_id, request, form))).await? {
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

fn apply(
    store: &ScheduleStore,
    workspace: &str,
    request: Request,
    form: PageForm,
) -> Result<Saved, Refusal> {
    // Longer, an order would not fit in what a display reads.
    let url = || {
        normalize_http_url(&form.url)
            .and_then(|url| {
                (url.len() <= MAX_URL_BYTES)
                    .then_some(url)
                    .ok_or(AgentHttpError::InvalidUrl)
            })
            .map_err(|error| Refusal::Address(error.into()))
    };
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

fn refuse(app: &App, view: View, refusal: &Refusal, place: &str) -> Result<Response, WebError> {
    let error = match refusal {
        Refusal::Address(error) => {
            let (french, english) = display_message(&error.code);
            let message = view.text(french, english);
            let status = StatusCode::from_u16(error.status).map_err(WebError::internal)?;
            return view.json_error(app, status, &error.code, message, place);
        }
        Refusal::Page(error) => error,
    };
    let (status, code, french, english) = match error {
        ScheduleError::Database
        | ScheduleError::UnknownDisplay
        | ScheduleError::UnknownSlot
        | ScheduleError::TooManySlots
        | ScheduleError::Overlap { .. } => return Err(WebError::internal(error)),
        ScheduleError::UnknownPage => (
            StatusCode::NOT_FOUND,
            "unknown_page",
            "Page introuvable. Elle a peut-être été supprimée.".to_owned(),
            "Page not found. It may have been deleted.".to_owned(),
        ),
        ScheduleError::InvalidName => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_page_name",
            "Nom non accepté. Donnez à la page un nom de 80 caractères au plus.".to_owned(),
            "Give the page a name of 80 characters at most.".to_owned(),
        ),
        ScheduleError::NameTaken => (
            StatusCode::CONFLICT,
            "page_name_taken",
            "Nom déjà pris. Une autre page porte ce nom.".to_owned(),
            "Another page has this name.".to_owned(),
        ),
        ScheduleError::InvalidColor => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_page_color",
            "Couleur non acceptée. Choisissez une des sept couleurs.".to_owned(),
            "Choose one of the seven colors.".to_owned(),
        ),
        ScheduleError::PageInUse(displays) => {
            let displays = displays.join(", ");
            (
                StatusCode::CONFLICT,
                "page_in_use",
                format!("Page utilisée. Retirez-la d’abord de : {displays}."),
                format!("This page is in use. First remove it from: {displays}."),
            )
        }
    };
    let message = view.text(french, english);
    view.json_error(app, status, code, &message, place)
}
