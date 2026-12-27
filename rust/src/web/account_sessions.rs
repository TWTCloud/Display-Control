// SPDX-License-Identifier: AGPL-3.0-only

//! The open sessions of the signed-in account, for the page of the console.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Form, State, rejection::FormRejection};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::{
    Router,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::account_ui::AccountFailure;
use crate::auth::manage::{ManageAuth, ManageError};
use crate::reader::service::browser_family;
use crate::storage::account_sessions::{Device, OpenSession};
use crate::storage::sessions::SessionStore;

use super::access::{View, blocking, check_credentials, form_or_default};
use super::{App, WebError, epoch_seconds};

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/app/api/sessions", get(list))
        .route("/app/api/sessions/close", post(close))
        .route("/app/api/sessions/close-others", post(close_others))
}

pub(super) fn device(headers: &HeaderMap) -> Device {
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let browser = match browser_family(user_agent) {
        "Unknown" => "",
        family => family,
    };
    Device {
        browser,
        system: system_family(user_agent),
    }
}

/// A phone also names the system it derives from, so the most precise name comes first.
fn system_family(user_agent: &str) -> &'static str {
    [
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("CrOS", "ChromeOS"),
        ("Windows", "Windows"),
        ("Mac OS X", "macOS"),
        ("Linux", "Linux"),
    ]
    .into_iter()
    .find_map(|(marker, system)| user_agent.contains(marker).then_some(system))
    .unwrap_or_default()
}

/// Read by `console/src/pages/sessions.tsx`.
fn describe(session: &OpenSession) -> Value {
    json!({
        "reference": session.reference,
        "browser": session.browser,
        "system": session.system,
        "idle_seconds": session.idle_seconds,
        "current": session.current,
    })
}

async fn list(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?.answering_json();
    if app.shared_password.is_some() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::FOUND, "/login");
    };
    let sid = view.session.sid().unwrap_or_default().to_owned();
    let worker = Arc::clone(&app);
    let sessions = blocking(move || {
        worker
            .sessions
            .open_sessions(
                &principal.account,
                &sid,
                worker.session_seconds,
                epoch_seconds(),
            )
            .map_err(WebError::internal)
    })
    .await?;
    let sessions: Vec<_> = sessions.iter().map(describe).collect();
    view.json(&app, StatusCode::OK, json!({ "sessions": sessions }))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CloseForm {
    csrf: String,
    /// The reference of the session, for the route that closes only one.
    session: String,
    password: String,
    code: String,
}

#[derive(Clone, Copy)]
enum Target {
    One,
    Others,
}

enum Outcome {
    Closed,
    /// It has ended since the list was read, or it is the session in use.
    NotOpen,
    Blocked(u64),
    Refused(StatusCode, AccountFailure<'static>),
}

async fn close(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<CloseForm>, FormRejection>,
) -> Result<Response, WebError> {
    submit(app, peer, headers, Target::One, form).await
}

async fn close_others(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<CloseForm>, FormRejection>,
) -> Result<Response, WebError> {
    submit(app, peer, headers, Target::Others, form).await
}

/// Same checks, in the same order, as the other changes of the account.
async fn submit(
    app: Arc<App>,
    peer: SocketAddr,
    headers: HeaderMap,
    target: Target,
    form: Result<Form<CloseForm>, FormRejection>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?.answering_json();
    if app.shared_password.is_some() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let sid = view.session.sid().unwrap_or_default().to_owned();
    let external = app
        .federation
        .external_session(&sid)
        .await
        .map_err(WebError::internal)?;
    let local_proof = app.federation.local_enabled() && !form.password.is_empty();
    let use_confirmation = external.is_some() && !local_proof;
    let outcome = if (use_confirmation && !external.is_some_and(|session| session.confirmed))
        || (!app.federation.local_enabled() && !use_confirmation)
    {
        Outcome::Refused(StatusCode::FORBIDDEN, AccountFailure::IdentityProof)
    } else {
        let ip = app.request_ip(peer, &headers);
        let worker = Arc::clone(&app);
        check_credentials(&app, move || {
            apply(
                &worker,
                &principal.account,
                &sid,
                &ip,
                use_confirmation,
                target,
                &form,
            )
        })
        .await?
    };
    match outcome {
        Outcome::Closed => {
            let message = match target {
                Target::One => view.text("La session est fermée.", "The session is closed."),
                Target::Others => view.text(
                    "Les autres sessions sont fermées.",
                    "The other sessions are closed.",
                ),
            };
            let body = json!({ "message": message, "place": "" });
            view.json(&app, StatusCode::OK, body)
        }
        Outcome::NotOpen => {
            let message = view.text(
                "Cette session n’est plus ouverte.",
                "This session is no longer open.",
            );
            view.json_error(&app, StatusCode::NOT_FOUND, "session_closed", message, "")
        }
        Outcome::Blocked(wait) => view.error(&app, StatusCode::TOO_MANY_REQUESTS, Some(wait)),
        Outcome::Refused(status, failure) => {
            let text = failure.text(view.locale());
            view.json_error(&app, status, failure.code(), text, "")
        }
    }
}

fn apply(
    app: &App,
    account: &str,
    sid: &str,
    ip: &str,
    use_confirmation: bool,
    target: Target,
    form: &CloseForm,
) -> Result<Outcome, WebError> {
    let Some(user) = app.accounts.user(account).map_err(WebError::internal)? else {
        return Ok(Outcome::NotOpen);
    };
    let now = epoch_seconds();
    // Before the proof: a code or a confirmation is not spent on a session that has ended.
    let digest = match target {
        Target::Others => None,
        Target::One => {
            let found = app
                .sessions
                .other_session(account, sid, &form.session, now)
                .map_err(WebError::internal)?;
            if found.is_none() {
                return Ok(Outcome::NotOpen);
            }
            found
        }
    };
    let key = app.secrets.account_key(&user.email);
    let wait = app.limiter.retry_after(ip, Some(&key));
    if wait > 0 {
        eprintln!("auth event=login_blocked ip={ip} user={key}");
        return Ok(Outcome::Blocked(wait));
    }
    if !use_confirmation {
        let proven = ManageAuth::new(&app.accounts, &app.sessions, &app.secrets, &app.disclosures)
            .verify_link_proof(account, &form.password, &form.code, now)
            .map_err(WebError::internal)?;
        if !proven {
            app.limiter.record_failure(ip, Some(&key));
            eprintln!("auth event=session_close_failed ip={ip} user={key}");
            return Ok(Outcome::Refused(
                StatusCode::UNAUTHORIZED,
                AccountFailure::TotpCredentials,
            ));
        }
    }
    let closed = app
        .sessions
        .with_write_transaction(|tx| -> Result<bool, ManageError> {
            if use_confirmation && !ManageAuth::take_confirmation(tx, account, sid)? {
                return Ok(false);
            }
            match &digest {
                Some(digest) => SessionStore::end_session_by_hash_in(tx, digest)?,
                None => SessionStore::end_other_sessions_in(tx, account, sid)?,
            }
            Ok(true)
        })
        .map_err(WebError::internal)?;
    if !closed {
        return Ok(Outcome::Refused(
            StatusCode::FORBIDDEN,
            AccountFailure::IdentityProof,
        ));
    }
    app.limiter.record_success(&key, ip);
    let event = match target {
        Target::One => "session_closed",
        Target::Others => "other_sessions_closed",
    };
    eprintln!("auth event={event} ip={ip} user={key}");
    Ok(Outcome::Closed)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn a_browser_is_named_after_what_it_announces() {
        for (user_agent, browser, system) in [
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
                "Firefox",
                "Linux",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0",
                "Edge",
                "Windows",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Mobile/15E148 Safari/604.1",
                "Safari",
                "iPhone",
            ),
            (
                "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36",
                "Chrome",
                "Android",
            ),
            ("curl/8.7.1", "", ""),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::USER_AGENT, HeaderValue::from_static(user_agent));
            let device = device(&headers);
            assert_eq!((device.browser, device.system), (browser, system));
        }
        assert_eq!(device(&HeaderMap::new()).browser, "");
    }
}
