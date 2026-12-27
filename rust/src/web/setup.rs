// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Form, Query, State, rejection::FormRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::Value;
use subtle::ConstantTimeEq;

use crate::auth::ui::{self, SetupFields};
use crate::storage::accounts::{normalize_email, password_problem, valid_email};

use super::access::{View, check_credentials, form_or_default};
use super::{App, WebError, epoch_seconds, runtime};

const SETUP_ACCOUNT: &str = "setup";

pub(super) fn code(app: &App) -> Result<Option<String>, WebError> {
    Ok(app.setup_code.lock().map_err(WebError::internal)?.clone())
}

pub(super) async fn page(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    if app.signup_enabled {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/signup");
    }
    let Some(code) = code(&app)? else {
        return if app.onboarding {
            view.redirect(&app, StatusCode::SEE_OTHER, "/login")
        } else {
            view.error(&app, StatusCode::NOT_FOUND, None)
        };
    };
    let local = app.is_local(peer, &headers);
    if local && !query.contains_key("manual") {
        let url = if app.public_url.is_empty() {
            &app.local_url
        } else {
            &app.public_url
        };
        let address = format!("{url}/setup");
        let qr = if app.public_url.is_empty() {
            None
        } else {
            Some(
                ui::qr_data_uri(&format!("{address}#code={code}"), 10)
                    .map_err(WebError::internal)?,
            )
        };
        return view.html(&app, StatusCode::OK, |screen, _| {
            ui::render_setup_screen(screen, &address, &code, qr.as_deref())
                .map_err(WebError::internal)
        });
    }
    form_page(
        &app,
        view,
        StatusCode::OK,
        "",
        "",
        local.then_some(code.as_str()),
    )
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct SetupForm {
    csrf: String,
    setup_code: String,
    email: String,
    password: String,
    confirmation: String,
}

enum SetupOutcome {
    Closed,
    BadCode,
    InvalidEmail,
    PasswordProblem(&'static str),
    Blocked(u64),
    Created,
}

pub(super) async fn submit(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<SetupForm>, FormRejection>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    if app.signup_enabled {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/signup");
    }
    let Some(code) = code(&app)? else {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let ip = app.request_ip(peer, &headers);
    let email = form.email.clone();
    let worker = Arc::clone(&app);
    let outcome = check_credentials(&app, move || install_account(&worker, &ip, form)).await?;
    let local_code = app.is_local(peer, &headers).then_some(code.as_str());
    match outcome {
        SetupOutcome::Closed => view.error(&app, StatusCode::NOT_FOUND, None),
        SetupOutcome::Blocked(wait) => view.error(&app, StatusCode::TOO_MANY_REQUESTS, Some(wait)),
        SetupOutcome::BadCode => {
            let failure = view.text("Code d’installation incorrect.", "Incorrect setup code.");
            form_page(
                &app,
                view,
                StatusCode::UNAUTHORIZED,
                failure,
                &email,
                local_code,
            )
        }
        SetupOutcome::InvalidEmail => {
            let failure = view.text("Adresse e-mail invalide.", "Invalid email address.");
            form_page(
                &app,
                view,
                StatusCode::BAD_REQUEST,
                failure,
                &normalize_email(&email),
                local_code,
            )
        }
        SetupOutcome::PasswordProblem(problem) => {
            let failure = password_problem_text(&view, problem);
            form_page(
                &app,
                view,
                StatusCode::BAD_REQUEST,
                failure,
                &normalize_email(&email),
                local_code,
            )
        }
        SetupOutcome::Created => {
            view.session.fresh();
            view.session.insert("account_created", Value::Bool(true));
            view.redirect(&app, StatusCode::FOUND, "/login")
        }
    }
}

pub(super) fn password_problem_text<'a>(view: &View, french: &'a str) -> &'a str {
    let english = if french == "Le mot de passe doit comporter au moins 12 caractères." {
        "The password must contain at least 12 characters."
    } else {
        "The passwords do not match."
    };
    view.text(french, english)
}

fn install_account(app: &App, ip: &str, form: SetupForm) -> Result<SetupOutcome, WebError> {
    let mut code = app.setup_code.lock().map_err(WebError::internal)?;
    let Some(expected) = code.as_ref() else {
        return Ok(SetupOutcome::Closed);
    };
    let wait = app.limiter.retry_after(ip, Some(SETUP_ACCOUNT));
    if wait > 0 {
        return Ok(SetupOutcome::Blocked(wait));
    }
    if !bool::from(
        form.setup_code
            .trim()
            .to_ascii_lowercase()
            .as_bytes()
            .ct_eq(expected.as_bytes()),
    ) {
        app.limiter.record_failure(ip, Some(SETUP_ACCOUNT));
        return Ok(SetupOutcome::BadCode);
    }
    let email = normalize_email(&form.email);
    if !valid_email(&email) {
        return Ok(SetupOutcome::InvalidEmail);
    }
    if let Some(problem) = password_problem(&form.password, &form.confirmation) {
        return Ok(SetupOutcome::PasswordProblem(problem));
    }
    let created = app
        .accounts
        .create_first_user(&email, &form.password, epoch_seconds())
        .map_err(WebError::internal)?;
    *code = None;
    runtime::clear_setup_code_file(&app.directory).map_err(WebError::internal)?;
    if created.is_none() {
        return Ok(SetupOutcome::Closed);
    }
    app.limiter.record_success(SETUP_ACCOUNT, ip);
    Ok(SetupOutcome::Created)
}

fn form_page(
    app: &App,
    view: View,
    status: StatusCode,
    failure: &str,
    email: &str,
    local_code: Option<&str>,
) -> Result<Response, WebError> {
    view.html(app, status, |screen, session| {
        ui::render_setup(
            screen,
            SetupFields {
                csrf: session.csrf()?,
                email,
                local_code,
                failure,
            },
        )
        .map_err(WebError::internal)
    })
}
