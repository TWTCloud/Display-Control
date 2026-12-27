// SPDX-License-Identifier: AGPL-3.0-only

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Form, Query, State, rejection::FormRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{
    Router,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::reader::claim_ui::{
    ClaimFields, ConfirmFields, Replacement, describe_request, render_reader_claim,
    render_reader_confirm,
};
use crate::storage::displays::Display;

use super::access::{View, blocking, form_or_default};
use super::dashboard::redirect_with_feedback;
use super::session::Session;
use super::{App, WebError, epoch_seconds};

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/claim", get(claim_page))
        .route("/reader/claim", post(preview))
        .route("/reader/claim/confirm", post(confirm))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaimQuery {
    replace: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct FormFields {
    #[serde(skip_serializing)]
    csrf: String,
    code: String,
    name: String,
    replace_surface_id: String,
}

impl FormFields {
    fn for_login(mut self) -> Self {
        self.code = self.code.chars().take(32).collect();
        self.name = self.name.chars().take(100).collect();
        self.replace_surface_id = self.replace_surface_id.chars().take(100).collect();
        self
    }
}

/// The form filled in before signing in, for the console. Read by `console/src/api/etat.ts`.
pub(super) fn take_pending(session: &mut Session) -> Option<Value> {
    let form: FormFields = serde_json::from_value(session.take("web_claim")?).ok()?;
    Some(json!({ "kind": "web", "code": form.code, "name": form.name }))
}

async fn claim_page(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(query): Query<ClaimQuery>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    if app.reader.is_none() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    let workspace = view
        .principal(&app)
        .await?
        .map(|principal| principal.workspace_id);
    // The browser carries over the fragment of the player's QR code, which holds the code.
    if app.console.is_some() && workspace.is_some() {
        return view.redirect(&app, StatusCode::FOUND, "/app/");
    }
    let pending = view
        .session
        .take("web_claim")
        .and_then(|value| serde_json::from_value(value).ok());
    let form = pending.unwrap_or_else(|| FormFields {
        replace_surface_id: query.replace,
        ..FormFields::default()
    });
    render_claim(&app, view, workspace, form, StatusCode::OK, None).await
}

async fn render_claim(
    app: &Arc<App>,
    view: View,
    workspace: Option<String>,
    mut form: FormFields,
    status: StatusCode,
    failure: Option<(&str, &str)>,
) -> Result<Response, WebError> {
    if view.wants_json()
        && let Some((code, text)) = failure
    {
        return view.json_error(app, status, code, text, "");
    }
    let signed_in = workspace.is_some();
    let rows = if let Some(workspace) = workspace {
        let worker = Arc::clone(app);
        let rows = blocking(move || {
            worker
                .displays
                .store()
                .list(&workspace)
                .map_err(WebError::internal)
        })
        .await?;
        restored_web(rows)
    } else {
        Vec::new()
    };
    if signed_in
        && !form.replace_surface_id.is_empty()
        && !rows.iter().any(|row| row.id == form.replace_surface_id)
    {
        if failure.is_none() {
            return view.error(app, StatusCode::NOT_FOUND, None);
        }
        form.replace_surface_id.clear();
    }
    let choices: Vec<_> = rows
        .iter()
        .map(|row| Replacement {
            id: &row.id,
            label: &row.label,
        })
        .collect();
    view.html(app, status, |screen, session| {
        render_reader_claim(
            screen,
            ClaimFields {
                csrf: session.csrf()?,
                code: &form.code,
                name: &form.name,
                replace_surface_id: &form.replace_surface_id,
                replacements: &choices,
                failure: failure.map_or("", |(_, text)| text),
            },
        )
        .map_err(WebError::internal)
    })
}

fn restored_web(rows: Vec<Display>) -> Vec<Display> {
    rows.into_iter()
        .filter(|row| row.transport == "web" && row.restore_pending)
        .collect()
}

async fn preview(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<FormFields>, FormRejection>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    let Some(reader) = &app.reader else {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let Some(principal) = view.principal(&app).await? else {
        // The console keeps the code to itself: it must not reach the cookie.
        if !view.wants_json() {
            view.session.insert("web_claim", json!(form.for_login()));
        }
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let ip = app.request_ip(peer, &headers);
    let wait = app.limiter.retry_after(&ip, None);
    if wait > 0 {
        return view.error(&app, StatusCode::TOO_MANY_REQUESTS, Some(wait));
    }
    let hub = Arc::clone(&reader.hub);
    let code = form.code.clone();
    let facts = blocking(move || {
        hub.service
            .claimable(&code, epoch_seconds())
            .map_err(WebError::internal)
    })
    .await?;
    let Some(facts) = facts else {
        app.limiter.record_failure(&ip, None);
        let failure = view.text(
            "Code incorrect. Ce code d’écran est incorrect ou a expiré.",
            "The display code is incorrect or expired.",
        );
        return render_claim(
            &app,
            view,
            Some(principal.workspace_id),
            form,
            StatusCode::FORBIDDEN,
            Some(("invalid_enrolment_code", failure)),
        )
        .await;
    };
    let replacement = if form.replace_surface_id.is_empty() {
        None
    } else {
        let worker = Arc::clone(&app);
        let id = form.replace_surface_id.clone();
        let row =
            blocking(move || Ok(worker.displays.store().get(&principal.workspace_id, &id))).await?;
        let Ok(row) = row else {
            return view.error(&app, StatusCode::NOT_FOUND, None);
        };
        if row.transport != "web" || !row.restore_pending {
            return view.error(&app, StatusCode::NOT_FOUND, None);
        }
        Some(row.label)
    };
    if view.wants_json() {
        let facts = describe_request(view.locale(), &facts);
        return view.json(&app, StatusCode::OK, facts);
    }
    view.html(&app, StatusCode::OK, |screen, session| {
        render_reader_confirm(
            screen,
            ConfirmFields {
                csrf: session.csrf()?,
                code: &form.code,
                name: &form.name,
                replace_surface_id: &form.replace_surface_id,
                replacement_label: replacement.as_deref(),
                facts: &facts,
            },
        )
        .map_err(WebError::internal)
    })
}

async fn confirm(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<FormFields>, FormRejection>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    let Some(reader) = &app.reader else {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    };
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let ip = app.request_ip(peer, &headers);
    let wait = app.limiter.retry_after(&ip, None);
    if wait > 0 {
        return view.error(&app, StatusCode::TOO_MANY_REQUESTS, Some(wait));
    }
    let hub = Arc::clone(&reader.hub);
    let workspace = principal.workspace_id;
    let owner = workspace.clone();
    let (result, form) = blocking(move || {
        Ok((
            hub.service.claim(
                &owner,
                &form.code,
                &form.name,
                &form.replace_surface_id,
                epoch_seconds(),
            ),
            form,
        ))
    })
    .await?;
    match result {
        Ok(display) => {
            let text = view.text(
                format!("« {} » est appairé.", display.label),
                format!("“{}” is paired.", display.label),
            );
            redirect_with_feedback(
                &app,
                view,
                StatusCode::FOUND,
                &format!("display:{}", display.id),
                text,
            )
        }
        Err(error) => {
            let status =
                StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let (french, english) = match error.code() {
                "unknown_display" => (
                    "Écran introuvable. Cet écran n’est plus associé au contrôleur.",
                    "This display is no longer paired with the controller.",
                ),
                "invalid_enrolment_code" => (
                    "Code incorrect. Ce code d’écran est incorrect ou a expiré.",
                    "The display code is incorrect or expired.",
                ),
                "screen_limit_reached" => (
                    "Limite d’écrans atteinte. Vous pouvez encore remplacer un écran existant.",
                    "Display limit reached. You can still replace an existing display.",
                ),
                "subscription_lapsed" => (
                    "Abonnement terminé. Vos écrans actuels ne sont pas affectés.",
                    "Subscription ended. Your current displays are unaffected.",
                ),
                "entitlements_unavailable" => (
                    "Service momentanément indisponible. Réessayez l’ajout plus tard.",
                    "Service temporarily unavailable. Try again later.",
                ),
                _ => (
                    "Une erreur est survenue. Veuillez réessayer.",
                    "An error occurred. Try again.",
                ),
            };
            if matches!(
                status,
                StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
            ) && !matches!(
                error.code(),
                "screen_limit_reached" | "subscription_lapsed" | "entitlements_unavailable"
            ) {
                app.limiter.record_failure(&ip, None);
            }
            let failure = Some((error.code(), view.text(french, english)));
            render_claim(&app, view, Some(workspace), form, status, failure).await
        }
    }
}
