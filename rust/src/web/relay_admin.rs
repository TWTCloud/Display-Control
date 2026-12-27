// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use axum::extract::{Form, Path, State, rejection::FormRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{Router, routing::post};
use jiff::Timestamp;
use serde::Deserialize;

use crate::relay::dashboard_ui::{clean_display_text, navigable};
use crate::relay::service::ServiceError;
use crate::storage::schedules::Screen;

use super::access::{View, blocking, form_or_default};
use super::dashboard::{redirect_with_feedback, relay_feedback_page};
use super::{App, WebError, epoch_seconds};

pub(super) fn router() -> Router<Arc<App>> {
    Router::new().route("/relay/{resource}/{action}", post(change))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AdminForm {
    csrf: String,
    digest: String,
    screen_id: String,
}

#[derive(Clone, Copy)]
enum Action {
    Enable,
    Disable,
    Assign,
    Unassign,
}

impl Action {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "enable" => Some(Self::Enable),
            "disable" => Some(Self::Disable),
            "assign" => Some(Self::Assign),
            "unassign" => Some(Self::Unassign),
            _ => None,
        }
    }
}

async fn change(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path((resource, action)): Path<(String, String)>,
    form: Result<Form<AdminForm>, FormRejection>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    let Some(action) = Action::parse(&action) else {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    };
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let workspace = principal.workspace_id;
    let scope = workspace.clone();
    let place = format!("relay:{resource}");
    let worker = Arc::clone(&app);
    let result = blocking(move || Ok(apply(&worker, &scope, &resource, action, &form))).await?;
    match result {
        Ok((label, screen, queued)) => {
            let mut text = match action {
                Action::Enable => view.text(
                    format!("La ressource « {label} » est activée."),
                    format!("Resource “{label}” is enabled."),
                ),
                Action::Disable => view.text(
                    format!("La ressource « {label} » est désactivée."),
                    format!("Resource “{label}” is disabled."),
                ),
                Action::Assign => view.text(
                    format!("La ressource « {label} » est envoyée à « {screen} »."),
                    format!("Resource “{label}” was sent to “{screen}”."),
                ),
                Action::Unassign => view.text(
                    format!("La ressource « {label} » n’est plus accessible depuis « {screen} »."),
                    format!("Resource “{label}” is no longer available from “{screen}”."),
                ),
            };
            if queued {
                text.push_str(view.text(
                    " Cet écran est hors ligne : la commande sera appliquée à son retour.",
                    " The display is offline and will apply the command when it returns.",
                ));
            }
            redirect_with_feedback(&app, view, StatusCode::SEE_OTHER, &place, text)
        }
        Err(error) => {
            let (french, english) = message(error.code);
            let text = view.text(french, english).to_owned();
            relay_feedback_page(&app, view, workspace, place, error, text).await
        }
    }
}

fn apply(
    app: &App,
    workspace: &str,
    key: &str,
    action: Action,
    form: &AdminForm,
) -> Result<(String, String, bool), ServiceError> {
    let relay = app.relay.as_ref().ok_or(ServiceError {
        code: "relay_unavailable",
        status: 503,
    })?;
    let service = &relay.service;
    let resource = service.resource(workspace, key)?;
    let label = clean_display_text(resource.definition["label"].as_str().unwrap_or_default());
    let now = epoch_seconds();
    let mut queued = false;
    let screen = match action {
        Action::Enable => {
            service.enable(workspace, key, &form.digest, now)?;
            String::new()
        }
        Action::Disable => {
            service.disable(workspace, key, now)?;
            String::new()
        }
        Action::Assign | Action::Unassign => {
            let screen = app
                .displays
                .store()
                .get(workspace, &form.screen_id)
                .ok()
                .filter(|screen| screen.transport == "remote")
                .ok_or(ServiceError {
                    code: "relay_remote_required",
                    status: 400,
                })?;
            if matches!(action, Action::Assign) {
                if !navigable(&screen) {
                    return Err(ServiceError {
                        code: "relay_navigation_required",
                        status: 400,
                    });
                }
                let target = Screen {
                    workspace: workspace.to_owned(),
                    id: screen.id.clone(),
                };
                let given_at = Timestamp::now();
                let _turn = app.turns.take_blocking(&screen.id);
                service.assign_navigation(workspace, key, &screen.id, relay.domain(), now)?;
                queued = !app
                    .remote
                    .push_committed(workspace, &screen.id)
                    .unwrap_or(false);
                app.schedules
                    .page_chosen(&target, given_at)
                    .and_then(|()| app.schedules.link_replaced(&target))
                    .map_err(|_| ServiceError {
                        code: "schedule_not_recorded",
                        status: 500,
                    })?;
            } else {
                service.unassign(workspace, key, &screen.id)?;
            }
            clean_display_text(&screen.label)
        }
    };
    Ok((label, screen, queued))
}

fn message(code: &str) -> (&'static str, &'static str) {
    match code {
        "relay_unavailable" => (
            "Relais indisponible. Le partage de ressources n’est pas configuré actuellement.",
            "Resource sharing is currently unavailable.",
        ),
        "relay_resource_unknown" => (
            "Ressource introuvable. Cette ressource n’est plus disponible.",
            "This resource is no longer available.",
        ),
        "relay_definition_changed" => (
            "Ressource modifiée. Rechargez la page et vérifiez les informations avant de l’activer.",
            "The resource definition changed. Reload the page and review the details before enabling it.",
        ),
        "relay_resource_disabled" => (
            "Ressource inactive. Vérifiez puis activez cette ressource avant de l’afficher sur un écran.",
            "Review and enable this resource before showing it on a display.",
        ),
        "relay_remote_required" => (
            "Écran incompatible. Choisissez un écran distant pour afficher cette ressource.",
            "Choose a remote display for this resource.",
        ),
        "relay_navigation_required" => (
            "Écran incompatible. Cet écran ne permet pas de changer la page affichée.",
            "This display cannot navigate to another page.",
        ),
        "relay_navigation_failed" => (
            "Affichage indisponible. La commande n’a pas pu être envoyée. L’accès demandé a été retiré.",
            "The display command failed and the new access was revoked.",
        ),
        _ => (
            "Une erreur est survenue. Veuillez réessayer.",
            "An error occurred. Try again.",
        ),
    }
}
