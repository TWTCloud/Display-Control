// SPDX-License-Identifier: AGPL-3.0-only

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{
    ConnectInfo, Form, State, WebSocketUpgrade, rejection::FormRejection,
    ws::rejection::WebSocketUpgradeRejection,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header, uri::Authority};
use axum::response::{IntoResponse, Response};
use axum::{
    Json, Router,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::reader::protocol as v2;
use crate::remote::{
    enrolment_ui::{describe_pending, render_remote_confirm, render_remote_token},
    hub::Version,
    protocol,
    store::StoreError,
};

use super::access::{View, blocking, form_or_default};
use super::{App, WebError, epoch_seconds, remote_socket};

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route(protocol::WS_PATH, get(upgrade_v1))
        .route("/remote/tokens", post(enrolment_token))
        .route("/remote/claim", post(claim))
        .route("/remote/claim/confirm", post(claim))
}

async fn upgrade_v1(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    upgrade_agent(&app, peer, &headers, upgrade, Version::One)
}

pub(super) fn upgrade_agent(
    app: &App,
    peer: SocketAddr,
    headers: &HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    version: Version,
) -> Response {
    let ip = app.request_ip(peer, headers);
    let retry = app.limiter.retry_after(&ip, None);
    if retry > 0 {
        let mut response = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error":"too_many_attempts"})),
        )
            .into_response();
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(retry));
        return response;
    }
    if version == Version::Two && app.reader.is_none() && !known_host(app, headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(upgrade) = upgrade else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let maximum = match version {
        Version::One => protocol::MAX_FRAME_BYTES,
        Version::Two => v2::MAX_FRAME_BYTES,
    };
    let hub = Arc::clone(&app.remote);
    let limiter = Arc::clone(&app.limiter);
    upgrade
        .max_frame_size(maximum)
        .max_message_size(maximum)
        .on_upgrade(move |socket| remote_socket::serve(socket, hub, limiter, ip, version))
}

fn known_host(app: &App, headers: &HeaderMap) -> bool {
    let authority = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(|host| host.parse::<Authority>().ok());
    let Some(authority) = authority else {
        return false;
    };
    let host = authority
        .host()
        .trim_matches(['[', ']'])
        .trim_end_matches('.');
    [&app.public_url, &app.local_url]
        .into_iter()
        .filter_map(|origin| Url::parse(origin).ok())
        .any(|url| {
            url.host_str().is_some_and(|known| {
                known
                    .trim_matches(['[', ']'])
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case(host)
            })
        })
        || app
            .local_addresses
            .iter()
            .any(|address| address.to_string().eq_ignore_ascii_case(host))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AdminForm {
    csrf: String,
    code: String,
}

async fn enrolment_token(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    form: Result<Form<AdminForm>, FormRejection>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    if !view.session.csrf_valid(&form_or_default(form)?.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let workspace = principal.workspace_id;
    let scope = workspace.clone();
    let hub = Arc::clone(&app.remote);
    match blocking(move || Ok(hub.store.create_enrolment_token(&scope, epoch_seconds()))).await? {
        Ok(token) if view.wants_json() => {
            view.json(&app, StatusCode::OK, json!({ "token": token }))
        }
        Ok(token) => view.html(&app, StatusCode::OK, |screen, _| {
            render_remote_token(
                screen,
                &app.remote.public_url,
                &token,
                app.public_url.is_empty(),
            )
            .map_err(WebError::internal)
        }),
        Err(error) => {
            super::dashboard::remote_feedback_page(&app, view, workspace, String::new(), error)
                .await
        }
    }
}

async fn claim(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    uri: Uri,
    headers: HeaderMap,
    form: Result<Form<AdminForm>, FormRejection>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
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

    let workspace = principal.workspace_id;
    let code = protocol::normalize_code(&form.code);
    let now = epoch_seconds();
    let error = if uri.path() == "/remote/claim/confirm" {
        let scope = workspace.clone();
        let claim_code = code.clone();
        let hub = Arc::clone(&app.remote);
        match blocking(move || Ok(hub.claim(&scope, &claim_code, now))).await? {
            Ok(row) => {
                let text = view.text(
                    format!("« {} » est appairé.", row.label),
                    format!("“{}” is paired.", row.label),
                );
                return super::dashboard::redirect_with_feedback(
                    &app,
                    view,
                    StatusCode::FOUND,
                    &format!("display:{}", row.id),
                    text,
                );
            }
            Err(error) => error,
        }
    } else if let Some(pending) = app.remote.claimable(&workspace, &code, now) {
        if view.wants_json() {
            let facts = describe_pending(view.locale(), &pending, now);
            return view.json(&app, StatusCode::OK, facts);
        }
        return view.html(&app, StatusCode::OK, |screen, session| {
            render_remote_confirm(screen, session.csrf()?, &code, &pending, now)
                .map_err(WebError::internal)
        });
    } else {
        StoreError::new("invalid_enrolment_code", 403)
    };
    if matches!(error.status, 403 | 429)
        && !matches!(
            error.code,
            "screen_limit_reached" | "subscription_lapsed" | "entitlements_unavailable"
        )
    {
        app.limiter.record_failure(&ip, None);
    }
    super::dashboard::remote_feedback_page(&app, view, workspace, form.code, error).await
}
