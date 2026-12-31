// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::ui::{Locale, Screen};
use crate::updates::UpdatePreference;

use super::lan::LanAction;
use super::state::{AgentError, AgentState, Power};
use super::ui;

#[derive(Clone)]
struct AgentHttp {
    state: Arc<AgentState>,
    timezone: Arc<str>,
    low_power: bool,
}

impl AgentHttp {
    fn screen<'a>(&'a self, headers: &HeaderMap) -> Screen<'a> {
        let locale = headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|value| value.to_str().ok())
            .map_or(Locale::French, Locale::from_accept_language);
        Screen {
            locale,
            nonce: "",
            timezone: &self.timezone,
            version: None,
            low_power: self.low_power,
        }
    }
}

pub(super) fn lan(state: Arc<AgentState>, timezone: String, low_power: bool) -> Router {
    Router::new()
        .route("/", get(pairing_link))
        .route("/view", get(preview))
        .route("/preview", get(preview))
        .route("/v1/health", get(health))
        .route("/v1/displays", get(displays))
        .route("/v1/displays/{output}", get(display))
        .route(
            "/v1/displays/{output}/update-channel",
            get(update_channel).put(set_update_channel),
        )
        .route("/v1/displays/{output}/{action}", put(durable).post(refresh))
        .route("/v1/pairings", post(pair))
        .route("/v1/pairings/{output}", delete(revoke))
        .route("/v1/commands/{id}", get(command))
        .layer(middleware::from_fn(prevent_caching))
        .with_state(AgentHttp {
            state,
            timezone: timezone.into(),
            low_power,
        })
}

// Pairing receipts contain a credential and display status contains the current URL.
async fn prevent_caching(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub(super) fn metrics(state: Arc<AgentState>) -> Router {
    Router::new()
        .route("/metrics", get(metrics_page))
        .with_state(state)
}

impl IntoResponse for AgentError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(json!({"error":self.code()}))).into_response()
    }
}

async fn blocking<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, AgentError> + Send + 'static,
) -> Result<T, AgentError> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|_| AgentError::new("agent_unavailable", 503))?
}

fn authorization(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn update_channel_authorization(headers: &HeaderMap) -> Option<String> {
    let values = headers.get_all(header::AUTHORIZATION);
    let mut values = values.iter();
    let authorization = values.next()?.to_str().ok()?;
    values.next().is_none().then(|| authorization.to_owned())
}

fn payload(headers: &HeaderMap, body: &Bytes) -> Value {
    let json_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("application/json")
                || (value.starts_with("application/") && value.ends_with("+json"))
        });
    if json_type {
        serde_json::from_slice::<Value>(body)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    }
}

async fn health(State(app): State<AgentHttp>) -> Json<Value> {
    Json(json!({"ok":true,"api_version":1,"agent_id":app.state.agent_id()}))
}

async fn displays(
    State(app): State<AgentHttp>,
    headers: HeaderMap,
) -> Result<Response, AgentError> {
    let auth = authorization(&headers);
    let statuses = blocking(move || app.state.lan_displays(auth.as_deref())).await?;
    let body = statuses
        .into_iter()
        .map(|(output, status)| (output, json!(status)))
        .collect();
    Ok(Json(Value::Object(body)).into_response())
}

async fn display(
    State(app): State<AgentHttp>,
    Path(output): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AgentError> {
    let auth = authorization(&headers);
    let status = blocking(move || app.state.lan_display(&output, auth.as_deref())).await?;
    Ok(Json(status).into_response())
}

async fn update_channel(
    State(app): State<AgentHttp>,
    Path(output): Path<String>,
    headers: HeaderMap,
) -> Result<Json<UpdatePreference>, AgentError> {
    let auth = update_channel_authorization(&headers);
    blocking(move || app.state.lan_update_preference(&output, auth.as_deref()))
        .await
        .map(Json)
}

async fn set_update_channel(
    State(app): State<AgentHttp>,
    Path(output): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<UpdatePreference>, AgentError> {
    let auth = update_channel_authorization(&headers);
    let body = payload(&headers, &body);
    blocking(move || {
        app.state
            .lan_set_update_preference(&output, body, auth.as_deref())
    })
    .await
    .map(Json)
}

async fn pair(
    State(app): State<AgentHttp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AgentError> {
    let body = payload(&headers, &body);
    let receipt = blocking(move || app.state.lan_pair(&body, peer.ip())).await?;
    Ok((StatusCode::CREATED, Json(receipt)).into_response())
}

async fn revoke(
    State(app): State<AgentHttp>,
    Path(output): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, AgentError> {
    let auth = authorization(&headers);
    blocking(move || app.state.lan_revoke(&output, auth.as_deref())).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn durable(
    State(app): State<AgentHttp>,
    Path((output, action)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AgentError> {
    let action = match action.as_str() {
        "url" => LanAction::Url,
        "power" => LanAction::Power,
        _ => return Err(AgentError::new("unknown_action", 404)),
    };
    send_command(app, output, action, headers, body).await
}

async fn refresh(
    State(app): State<AgentHttp>,
    Path((output, action)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AgentError> {
    if action != "refresh" {
        return Ok(StatusCode::METHOD_NOT_ALLOWED.into_response());
    }
    send_command(app, output, LanAction::Refresh, headers, body).await
}

async fn send_command(
    app: AgentHttp,
    output: String,
    action: LanAction,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AgentError> {
    let auth = authorization(&headers);
    let body = payload(&headers, &body);
    let receipt = blocking(move || {
        app.state
            .lan_command(&output, action, &body, auth.as_deref())
    })
    .await?;
    Ok(Json(receipt).into_response())
}

async fn command(
    State(app): State<AgentHttp>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AgentError> {
    let auth = authorization(&headers);
    let receipt = blocking(move || app.state.lan_command_result(&id, auth.as_deref())).await?;
    Ok(Json(receipt).into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PairingQuery {
    display: String,
    pair: String,
}

async fn preview(
    State(app): State<AgentHttp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<PairingQuery>,
) -> Result<Response, AgentError> {
    if !peer.ip().is_loopback() {
        return Ok((
            StatusCode::FORBIDDEN,
            "Disponible seulement sur la machine de l'écran.",
        )
            .into_response());
    }
    let state = Arc::clone(&app.state);
    match blocking(move || {
        state.preview_pairing(
            Some(&query.display)
                .filter(|name| !name.is_empty())
                .map(String::as_str),
        )
    })
    .await
    {
        Ok(snapshot) => Ok(Html(ui::pairing(app.screen(&headers), &snapshot)?).into_response()),
        Err(error) if error.code() == "display_required" => Ok((
            StatusCode::BAD_REQUEST,
            "Précisez la sortie à prévisualiser avec ?display=…",
        )
            .into_response()),
        Err(error) if error.status() == 404 => {
            Ok((StatusCode::NOT_FOUND, "Écran introuvable ou déjà appairé.").into_response())
        }
        Err(error) => Err(error),
    }
}

async fn pairing_link(
    State(app): State<AgentHttp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<PairingQuery>,
) -> Result<Response, AgentError> {
    let state = Arc::clone(&app.state);
    match blocking(move || state.qr_pairing(&query.display, &query.pair, peer.ip())).await {
        Ok(snapshot) => {
            let mut response = Html(ui::link(app.screen(&headers), &snapshot)?).into_response();
            response.headers_mut().insert(
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            );
            Ok(response)
        }
        Err(error) if error.status() == 404 => {
            Ok((StatusCode::NOT_FOUND, "Écran introuvable ou déjà appairé.").into_response())
        }
        Err(error) if error.status() == 410 => Ok((
            StatusCode::GONE,
            "Code expiré : rescanner le QR code affiché sur l'écran.",
        )
            .into_response()),
        Err(error) if error.status() == 429 => Ok((
            StatusCode::TOO_MANY_REQUESTS,
            "Trop d'essais : patienter avant de rescanner le QR code.",
        )
            .into_response()),
        Err(error) => Err(error),
    }
}

async fn metrics_page(State(state): State<Arc<AgentState>>) -> Result<Response, AgentError> {
    let statuses = blocking(move || state.statuses()).await?;
    let mut body = String::from("# TYPE display_agent_up gauge\ndisplay_agent_up 1\n");
    for (name, status) in statuses {
        let label = name
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        let connected = u8::from(status.connected);
        let on = u8::from(status.power == Power::On);
        let online = u8::from(status.server_online);
        let _ = write!(
            body,
            "display_connected{{display=\"{label}\"}} {connected}\ndisplay_power_on{{display=\"{label}\"}} {on}\ndisplay_server_online{{display=\"{label}\"}} {online}\n"
        );
    }
    Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(body))
        .map_err(|_| AgentError::new("agent_unavailable", 503))
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use tower::ServiceExt;

    use super::*;
    use crate::agent::state::{AgentAddresses, DisplayEffect, DisplayEffects, EffectError};

    struct NoEffects;

    impl DisplayEffects for NoEffects {
        fn apply(&self, _output: &str, _effect: DisplayEffect) -> Result<(), EffectError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn pairing_and_display_responses_are_not_stored() {
        const OUTPUT: &str = "HDMI-1";
        let directory = tempfile::tempdir().unwrap();
        let state = Arc::new(
            AgentState::open(
                directory.path(),
                &[OUTPUT.to_owned()],
                AgentAddresses::default(),
                Arc::new(NoEffects),
            )
            .unwrap(),
        );
        let code = state.pairing_snapshot(OUTPUT).unwrap().code;
        let app = lan(state, "UTC".to_owned(), false);
        let pair = Request::post("/v1/pairings")
            .extension(ConnectInfo("127.0.0.1:8080".parse::<SocketAddr>().unwrap()))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "display_id": OUTPUT,
                    "code": code,
                    "server_url": "https://controller.example.invalid",
                    "server_fingerprint": "b".repeat(64),
                    "success_url": "https://controller.example.invalid/pairing/success/synthetic",
                })
                .to_string(),
            ))
            .unwrap();
        let receipt = app.clone().oneshot(pair).await.unwrap();
        assert_eq!(receipt.status(), StatusCode::CREATED);
        assert_eq!(receipt.headers()[header::CACHE_CONTROL], "no-store");
        let body = to_bytes(receipt.into_body(), 1024).await.unwrap();
        let receipt: Value = serde_json::from_slice(&body).unwrap();
        let token = receipt["token"].as_str().unwrap();

        let display = Request::get(format!("/v1/displays/{OUTPUT}"))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let status = app.oneshot(display).await.unwrap();
        assert_eq!(status.status(), StatusCode::OK);
        assert_eq!(status.headers()[header::CACHE_CONTROL], "no-store");
    }
}
