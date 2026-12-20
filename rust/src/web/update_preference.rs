// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::get;
use axum::{Json, Router};

use crate::updates::ScopedUpdatePreference;

use super::App;

pub(super) fn router() -> Router<Arc<App>> {
    Router::new().route("/v1/pairings/{ticket}/update-channel", get(preference))
}

async fn preference(
    State(app): State<Arc<App>>,
    Path(ticket): Path<String>,
    headers: HeaderMap,
) -> Result<(HeaderMap, Json<ScopedUpdatePreference>), StatusCode> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty() && value.len() <= 200)
        .ok_or(StatusCode::UNAUTHORIZED)?
        .to_owned();
    let preference = tokio::task::spawn_blocking(move || {
        app.displays
            .current_lan_update_preference(&app.secrets, &ticket, &token)
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .ok_or(StatusCode::UNAUTHORIZED)?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok((headers, Json(preference)))
}
