// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Form, Path, Query, State, rejection::FormRejection};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::{
    Router,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::ui::Locale;
use crate::controller::dashboard_ui::{
    DashboardFields, DiscoveredCard, DisplayCard, Feedback, PairForm, PairingStatus, QuotaTexts,
    RemoteControls, Transport, WebControls, describe_display, render_dashboard, render_status,
};
use crate::controller::displays::{DisplayError, PairInput};
use crate::entitlements::Snapshot;
use crate::reader::hub::{Observation, UserAction};
use crate::relay::dashboard_ui::RelaySection;
use crate::relay::service::ServiceError;
use crate::remote::{
    enrolment_ui::RemoteForm, protocol as remote_protocol, store::StoreError as RemoteError,
};
use crate::storage::displays::{Display, UpdateChannel};
use crate::surfaces::SurfaceError;

use super::access::{View, blocking, form_or_default};
use super::session::Session;
use super::{App, WebError, epoch_seconds};

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/", get(index))
        .route("/pairing/success/{ticket}", get(pairing_status))
        .route("/pair", post(pair))
        .route("/pair/discovered", post(pair_discovered))
        .route("/displays/{id}/{action}", post(display_action))
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Prefill {
    agent_url: String,
    agent_fingerprint: String,
    display_id: String,
    code: String,
    /// Typed in the form only: a QR code never carries it.
    #[serde(skip_serializing)]
    label: String,
}

impl Prefill {
    fn from_query(query: &HashMap<String, String>) -> Option<Self> {
        let code = query.get("pair")?;
        let agent_url = query.get("agent_url")?;
        let fingerprint = query.get("agent_fingerprint")?;
        let display_id = query.get("display_id")?;
        if code.len() != 6
            || !code.bytes().all(|byte| byte.is_ascii_digit())
            || agent_url.len() > 200
            || !agent_url.starts_with("https://")
            || fingerprint.len() != 64
            || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit())
            || !(1..=100).contains(&display_id.chars().count())
        {
            return None;
        }
        Some(Self {
            agent_url: agent_url.clone(),
            agent_fingerprint: fingerprint.clone(),
            display_id: display_id.clone(),
            code: code.clone(),
            label: String::new(),
        })
    }

    fn form(&self, prefilled: bool) -> PairForm<'_> {
        PairForm {
            agent_url: &self.agent_url,
            agent_fingerprint: &self.agent_fingerprint,
            display_id: &self.display_id,
            code: &self.code,
            label: &self.label,
            prefilled,
        }
    }
}

/// What a QR code left in the session, taken by the page that shows it.
pub(super) struct Arrival {
    pair: Option<Prefill>,
    claim: Option<String>,
}

impl Arrival {
    pub(super) fn take(session: &mut Session) -> Self {
        Self {
            pair: session
                .take("pair_prefill")
                .and_then(|value| serde_json::from_value(value).ok()),
            claim: session
                .take("claim_prefill")
                .and_then(|value| serde_json::from_value(value).ok()),
        }
    }

    /// For the console, with the same precedence as the dashboard: the remote code first.
    /// Read by `console/src/api/etat.ts`.
    pub(super) fn describe(self, lan: bool) -> Value {
        if let Some(code) = self.claim {
            return json!({ "kind": "remote", "code": code });
        }
        self.pair.filter(|_| lan).map_or(Value::Null, |pair| {
            json!({
                "kind": "lan",
                "agent_url": pair.agent_url,
                "agent_fingerprint": pair.agent_fingerprint,
                "display_id": pair.display_id,
                "code": pair.code,
            })
        })
    }
}

pub(super) struct Notice {
    place: String,
    pub(super) text: String,
    /// Set when the message reports an error.
    code: Option<String>,
}

impl Notice {
    /// The message left in the session by the last form.
    pub(super) fn take(session: &mut Session) -> Option<Self> {
        session.take("feedback").and_then(Self::from_cookie)
    }

    fn from_cookie(value: Value) -> Option<Self> {
        let items = value.get(" t").unwrap_or(&value).as_array()?;
        let [place, text] = items.as_slice() else {
            return None;
        };
        Some(Self {
            place: place.as_str()?.to_owned(),
            text: text.as_str()?.to_owned(),
            code: None,
        })
    }
}

async fn index(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, WebError> {
    if let Some(reader) = &app.reader
        && reader.is_reader(&headers)
    {
        return reader.shell();
    }
    let mut view = View::new(&app, &headers)?;
    if [
        "pair",
        "agent_url",
        "agent_fingerprint",
        "display_id",
        "claim",
    ]
    .into_iter()
    .any(|key| query.contains_key(key))
    {
        let mut scanned = false;
        if let Some(prefill) = Prefill::from_query(&query) {
            view.session.insert("pair_prefill", json!(prefill));
            scanned = true;
        }
        if let Some(code) = query
            .get("claim")
            .map(|code| remote_protocol::normalize_code(code))
            && code.len() == remote_protocol::CODE_LENGTH
            && code
                .chars()
                .all(|character| remote_protocol::CODE_ALPHABET.contains(character))
        {
            view.session.insert("claim_prefill", json!(code));
            scanned = true;
        }
        // While the console is enabled, a QR code opens it.
        if scanned && app.console.is_some() {
            view.session.insert("console_return", json!(true));
        }
        return view.redirect(&app, StatusCode::SEE_OTHER, "/");
    }
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::FOUND, "/login");
    };
    // Signing in always leads here: send back to the console who was asking for it.
    if app.console.is_some() && view.session.take("console_return").is_some() {
        return view.redirect(&app, StatusCode::FOUND, "/app/");
    }
    let notice = Notice::take(&mut view.session);
    let Arrival {
        pair: prefill,
        claim: remote_code,
    } = Arrival::take(&mut view.session);
    let prefilling = prefill.is_some();
    dashboard(
        &app,
        view,
        principal.workspace_id,
        PageState {
            notice,
            prefill: prefill.unwrap_or_default(),
            prefilling,
            remote_prefilling: remote_code.is_some(),
            remote_code: remote_code.unwrap_or_default(),
            ..PageState::default()
        },
    )
    .await
}

async fn pairing_status(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(ticket): Path<String>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    let worker = Arc::clone(&app);
    let pair = blocking(move || {
        worker
            .displays
            .store()
            .view_ticket(&ticket)
            .map_err(WebError::internal)
    })
    .await?;
    let (state, status, identity) = match pair.as_ref() {
        Some(pair) if pair.paired => (PairingStatus::Paired, StatusCode::OK, pair.label.as_str()),
        Some(pair) => (PairingStatus::Pending, StatusCode::OK, pair.label.as_str()),
        None => (PairingStatus::Unknown, StatusCode::NOT_FOUND, ""),
    };
    view.html(&app, status, |screen, _| {
        render_status(screen, state, identity).map_err(WebError::internal)
    })
}

#[derive(Default)]
struct PageState {
    notice: Option<Notice>,
    prefill: Prefill,
    prefilling: bool,
    remote_code: String,
    remote_prefilling: bool,
    discovered_code: Option<(String, String)>,
    display_url: Option<(String, String)>,
    status: StatusCode,
    retry_after: Option<u64>,
}

/// The displays of a workspace and their limit, for the dashboard and for the console.
pub(super) struct Displays {
    rows: Vec<(Display, Option<Observation>, Option<String>)>,
    pub(super) lan: bool,
    pub(super) relay: Option<RelaySection>,
    quota: Option<Snapshot>,
    quota_unavailable: bool,
    now: i64,
}

impl Displays {
    pub(super) fn load(app: &App, workspace: &str) -> Result<Self, WebError> {
        let now = epoch_seconds();
        let rows = app
            .displays
            .store()
            .list(workspace)
            .map_err(WebError::internal)?;
        let lan = app
            .accounts
            .lan_access(workspace)
            .map_err(WebError::internal)?;
        let relay = app
            .relay
            .as_ref()
            .map(|relay| relay.service.dashboard(workspace, &rows))
            .transpose()
            .map_err(WebError::internal)?;
        let quota = app.remote.store.quota(workspace, now);
        let mut observed_rows = Vec::with_capacity(rows.len());
        for row in rows {
            let observation = if row.transport == "web"
                && let Some(reader) = &app.reader
            {
                match reader.hub.observation(workspace, &row.id, now) {
                    Ok(observation) => Some(observation),
                    Err(error) if error.code == "unknown_display" => continue,
                    Err(error) => return Err(WebError::internal(error)),
                }
            } else {
                None
            };
            let refresh_status = if row.transport == "remote" {
                match app.remote.store.last_refresh_at(workspace, &row.id, now) {
                    Ok(result) => result.map(|refresh| refresh.status),
                    Err(error) if error.code == "unknown_display" => continue,
                    Err(error) => return Err(WebError::internal(error)),
                }
            } else {
                None
            };
            observed_rows.push((row, observation, refresh_status));
        }
        Ok(Self {
            rows: observed_rows,
            lan,
            relay,
            quota_unavailable: quota.is_err(),
            quota: quota.ok().flatten(),
            now,
        })
    }

    fn limit_reached(&self) -> bool {
        self.quota
            .is_some_and(|quota| quota.limit.is_some_and(|limit| quota.used >= limit))
    }

    /// `display_url` is the refused address to show again in the form of one display.
    fn cards<'a>(
        &'a self,
        app: &App,
        display_url: Option<&'a (String, String)>,
    ) -> Vec<DisplayCard<'a>> {
        self.rows
            .iter()
            .filter_map(|(row, observation, refresh_status)| {
                let transport = match row.transport.as_str() {
                    "lan" => Transport::Lan,
                    "remote" => Transport::Remote,
                    "web" => Transport::Web,
                    _ => return None,
                };
                let remote = (transport == Transport::Remote).then(|| {
                    let capabilities = row
                        .capabilities
                        .as_deref()
                        .and_then(|value| serde_json::from_str::<Vec<String>>(value).ok())
                        .unwrap_or_default();
                    let supports = |capability: &str| {
                        row.protocol_major != Some(2)
                            || capabilities.iter().any(|name| name == capability)
                    };
                    RemoteControls {
                        online: app.remote.online(&row.id),
                        waiting: row.revision > row.applied_revision,
                        navigate: supports("content.navigate"),
                        refresh: supports("content.reload"),
                        power: supports(if row.power == "on" {
                            "display.power.off"
                        } else {
                            "display.power.on"
                        }),
                        refresh_status: refresh_status.as_deref(),
                    }
                });
                Some(DisplayCard {
                    id: &row.id,
                    display_id: &row.display_id,
                    label: &row.label,
                    agent_url: &row.agent_url,
                    url: &row.url,
                    power: &row.power,
                    transport,
                    offline_for: remote
                        .map(|_| self.now.saturating_sub(row.last_seen.unwrap_or_default())),
                    render_status: if transport == Transport::Web {
                        observation
                            .as_ref()
                            .map(|state| state.render_status.as_str())
                    } else if transport == Transport::Remote && row.protocol_major == Some(2) {
                        Some(row.render_status.as_str())
                    } else {
                        None
                    },
                    restore_pending: row.restore_pending,
                    update_channel: (transport != Transport::Web && row.state == "paired")
                        .then_some(row.update_channel),
                    remote,
                    web: observation.as_ref().map(|state| {
                        let supports = |capability: &str| {
                            row.protocol_major != Some(2)
                                || state
                                    .capabilities
                                    .iter()
                                    .any(|supported| supported.as_str() == capability)
                        };
                        WebControls {
                            online: state.presence == "online",
                            navigate: supports("content.navigate"),
                            refresh: supports("content.reload"),
                        }
                    }),
                    input_url: display_url
                        .filter(|(id, _)| id == &row.id)
                        .map(|(_, url)| url.as_str()),
                })
            })
            .collect()
    }

    /// Read by `console/src/api/etat.ts`.
    pub(super) fn describe(&self, app: &App, locale: Locale) -> (Value, Value) {
        let displays = self
            .cards(app, None)
            .iter()
            .map(|card| describe_display(card, locale, self.relay.as_ref()))
            .collect();
        let quota = QuotaTexts::new(
            locale,
            self.quota,
            self.quota_unavailable,
            self.limit_reached(),
        );
        let notices: Vec<_> = [quota.period_notice, quota.limit_notice]
            .into_iter()
            .flatten()
            .collect();
        (
            displays,
            json!({ "caption": quota.caption, "notices": notices }),
        )
    }
}

async fn dashboard(
    app: &Arc<App>,
    view: View,
    workspace: String,
    state: PageState,
) -> Result<Response, WebError> {
    if view.wants_json()
        && let Some(Notice {
            place,
            text,
            code: Some(code),
        }) = &state.notice
    {
        let response = view.json_error(app, state.status, code, text, place)?;
        return Ok(with_retry_after(response, state.retry_after));
    }
    let worker = Arc::clone(app);
    let displays = blocking(move || Displays::load(&worker, &workspace)).await?;
    let discovered = app
        .discovery
        .as_ref()
        .filter(|_| displays.lan)
        .map(|service| service.snapshot());
    let discovered_cards: Option<Vec<_>> = discovered.as_ref().map(|found| {
        found
            .iter()
            .map(|display| DiscoveredCard {
                key: &display.key,
                host_name: &display.host_name,
                display_id: &display.display_id,
                paired: display.paired,
                code: state
                    .discovered_code
                    .as_ref()
                    .filter(|(key, _)| key == &display.key)
                    .map_or("", |(_, code)| code.as_str()),
            })
            .collect()
    });
    let cards = displays.cards(app, state.display_url.as_ref());
    let feedback = state.notice.as_ref().map(|notice| Feedback {
        place: &notice.place,
        text: &notice.text,
        error: notice.code.is_some(),
    });
    let response = view.html(app, state.status, |screen, session| {
        render_dashboard(
            screen,
            DashboardFields {
                csrf: session.csrf()?,
                show_account: app.shared_password.is_none(),
                show_console: app.console.is_some(),
                controller_url: &app.local_url,
                fingerprint: &app.local_fingerprint,
                reader_enabled: app.reader.is_some(),
                relay: displays.relay.as_ref(),
                pairing: displays.lan.then(|| state.prefill.form(state.prefilling)),
                remote: RemoteForm {
                    code: &state.remote_code,
                    prefilled: state.remote_prefilling,
                    limit_reached: displays.limit_reached(),
                },
                quota: displays.quota,
                quota_unavailable: displays.quota_unavailable,
                discovery: discovered_cards.as_deref(),
                displays: &cards,
                feedback,
            },
        )
        .map_err(WebError::internal)
    })?;
    Ok(with_retry_after(response, state.retry_after))
}

fn with_retry_after(mut response: Response, wait: Option<u64>) -> Response {
    if let Some(wait) = wait {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, wait.into());
    }
    response
}

pub(super) async fn relay_feedback_page(
    app: &Arc<App>,
    view: View,
    workspace: String,
    place: String,
    error: ServiceError,
    text: String,
) -> Result<Response, WebError> {
    dashboard(
        app,
        view,
        workspace,
        PageState {
            notice: Some(Notice {
                place,
                text,
                code: Some(error.code.to_owned()),
            }),
            status: StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            ..PageState::default()
        },
    )
    .await
}

pub(super) async fn remote_feedback_page(
    app: &Arc<App>,
    view: View,
    workspace: String,
    code: String,
    error: RemoteError,
) -> Result<Response, WebError> {
    let state = PageState {
        remote_code: code,
        ..PageState::default()
    };
    feedback_page(
        app,
        view,
        workspace,
        state,
        "remote".into(),
        remote_display_error(error),
    )
    .await
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PairSubmission {
    csrf: String,
    #[serde(flatten)]
    details: Prefill,
    service: String,
}

async fn pair(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<PairSubmission>, FormRejection>,
) -> Result<Response, WebError> {
    submit_pair(app, peer, headers, form, false).await
}

async fn pair_discovered(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<PairSubmission>, FormRejection>,
) -> Result<Response, WebError> {
    submit_pair(app, peer, headers, form, true).await
}

async fn submit_pair(
    app: Arc<App>,
    peer: SocketAddr,
    headers: HeaderMap,
    form: Result<Form<PairSubmission>, FormRejection>,
    use_discovery: bool,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let mut submission = form_or_default(form)?;
    if !view.session.csrf_valid(&submission.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let workspace = principal.workspace_id;
    let worker = Arc::clone(&app);
    let authorization_scope = workspace.clone();
    let lan = blocking(move || {
        worker
            .accounts
            .lan_access(&authorization_scope)
            .map_err(WebError::internal)
    })
    .await?;
    let place = if use_discovery {
        format!("discovered:{}", submission.service)
    } else {
        "pair".to_owned()
    };
    let mut state = PageState::default();
    if !lan {
        return feedback_page(
            &app,
            view,
            workspace,
            state,
            place,
            DisplayError {
                code: "lan_pairing_unavailable".into(),
                status: 403,
            },
        )
        .await;
    }
    if use_discovery {
        let Some(discovery) = &app.discovery else {
            return feedback_page(
                &app,
                view,
                workspace,
                state,
                place,
                DisplayError {
                    code: "discovery_unavailable".into(),
                    status: 503,
                },
            )
            .await;
        };
        let Some(display) = discovery.get(&submission.service) else {
            return feedback_page(
                &app,
                view,
                workspace,
                state,
                place,
                DisplayError {
                    code: "discovered_display_expired".into(),
                    status: 409,
                },
            )
            .await;
        };
        if display.paired {
            return feedback_page(
                &app,
                view,
                workspace,
                state,
                place,
                DisplayError {
                    code: "already_paired".into(),
                    status: 409,
                },
            )
            .await;
        }
        submission.details.label = display.label();
        submission.details.agent_url = display.agent_url;
        submission.details.agent_fingerprint = display.fingerprint;
        submission.details.display_id = display.display_id;
        state.discovered_code = Some((submission.service.clone(), submission.details.code.clone()));
    }
    let ip = app.request_ip(peer, &headers);
    let wait = app.limiter.retry_after(&ip, None);
    if wait > 0 {
        let text = format!(
            "{}{wait} s.",
            view.text(
                "Trop de tentatives. Veuillez réessayer dans ",
                "Too many attempts. Try again in "
            )
        );
        state.notice = Some(Notice {
            place,
            text,
            code: Some("too_many_attempts".to_owned()),
        });
        state.status = StatusCode::TOO_MANY_REQUESTS;
        state.retry_after = Some(wait);
        if !use_discovery {
            state.prefill = submission.details;
        }
        return dashboard(&app, view, workspace, state).await;
    }
    let worker = Arc::clone(&app);
    let scope = workspace.clone();
    let (result, details) = tokio::spawn(async move {
        let details = submission.details;
        let result = worker
            .displays
            .pair(
                &worker.secrets,
                &scope,
                PairInput {
                    agent_url: &details.agent_url,
                    agent_fingerprint: &details.agent_fingerprint,
                    display_id: &details.display_id,
                    code: &details.code,
                    label: &details.label,
                },
            )
            .await;
        (result, details)
    })
    .await
    .map_err(WebError::internal)?;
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
            if matches!(error.status, 403 | 429) && error.code != "lan_pairing_unavailable" {
                app.limiter.record_failure(&ip, None);
            }
            if !use_discovery {
                state.prefill = details;
            }
            feedback_page(&app, view, workspace, state, place, error).await
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DisplaySubmission {
    csrf: String,
    value: String,
}

struct ActionOutcome {
    label: String,
    queued: bool,
}

async fn display_action(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
    form: Result<Form<DisplaySubmission>, FormRejection>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let workspace = principal.workspace_id;
    let worker = Arc::clone(&app);
    let scope = workspace.clone();
    let display_id = id.clone();
    let operation = action.clone();
    let value = form.value.clone();
    let outcome = tokio::spawn(async move {
        if operation == "update-channel" {
            return Ok(update_channel_action(worker, scope, display_id, &value).await);
        }
        let display = blocking({
            let worker = Arc::clone(&worker);
            let scope = scope.clone();
            let display_id = display_id.clone();
            move || Ok(worker.displays.store().get(&scope, &display_id))
        })
        .await?;
        let display = match display {
            Ok(display) => display,
            Err(error) => return Ok(Err(DisplayError::from(error))),
        };
        if display.transport == "web" {
            let queued = blocking(move || {
                Ok(reader_action(
                    &worker,
                    &scope,
                    &display_id,
                    &operation,
                    &value,
                ))
            })
            .await?;
            return Ok(queued.map(|queued| ActionOutcome {
                label: display.label,
                queued,
            }));
        }
        if display.transport == "remote" {
            let queued = blocking(move || {
                Ok(remote_action(
                    &worker,
                    &scope,
                    &display_id,
                    &operation,
                    &value,
                ))
            })
            .await?;
            return Ok(queued.map(|queued| ActionOutcome {
                label: display.label,
                queued,
            }));
        }
        let result = if operation == "revoke" {
            worker
                .displays
                .revoke(&worker.secrets, &scope, &display_id)
                .await
        } else {
            worker
                .displays
                .command(&worker.secrets, &scope, &display_id, &operation, &value)
                .await
                .map(|_| ())
        };
        Ok::<_, WebError>(result.map(|()| ActionOutcome {
            label: display.label,
            queued: false,
        }))
    })
    .await
    .map_err(WebError::internal)??;
    let place = format!("display:{id}");
    match outcome {
        Ok(outcome) => {
            let mut text = action_feedback(&view, &action, &form.value, &outcome.label);
            if outcome.queued {
                text.push_str(view.text(
                    " Cet écran est hors ligne : la commande sera appliquée à son retour.",
                    " This display is offline. The command will be applied when it comes back online.",
                ));
            }
            redirect_with_feedback(
                &app,
                view,
                StatusCode::FOUND,
                if action == "revoke" { "" } else { &place },
                text,
            )
        }
        Err(error) => {
            let state = PageState {
                display_url: (action == "url").then_some((id, form.value)),
                ..PageState::default()
            };
            feedback_page(&app, view, workspace, state, place, error).await
        }
    }
}

async fn update_channel_action(
    app: Arc<App>,
    workspace: String,
    display_id: String,
    value: &str,
) -> Result<ActionOutcome, DisplayError> {
    let channel = parse_update_channel(value)?;
    let display = app
        .displays
        .set_update_channel(&app.secrets, &workspace, &display_id, channel)
        .await?;
    if display.transport == "remote" {
        let _ = tokio::task::spawn_blocking(move || {
            app.remote
                .update_preference_changed(&workspace, &display_id)
        })
        .await;
    }
    Ok(ActionOutcome {
        label: display.label,
        queued: false,
    })
}

fn parse_update_channel(value: &str) -> Result<UpdateChannel, DisplayError> {
    UpdateChannel::parse(value).ok_or_else(|| DisplayError {
        code: "invalid_update_channel".into(),
        status: 422,
    })
}

fn remote_display_error(error: RemoteError) -> DisplayError {
    DisplayError {
        code: error.code.into(),
        status: error.status,
    }
}

fn remote_action(
    app: &App,
    workspace: &str,
    surface: &str,
    operation: &str,
    value: &str,
) -> Result<bool, DisplayError> {
    if operation == "revoke" {
        app.remote
            .revoke(workspace, surface)
            .map_err(remote_display_error)?;
        return Ok(false);
    }
    let result = app
        .remote
        .command(workspace, surface, operation, value, epoch_seconds())
        .map_err(remote_display_error)?;
    Ok(result["status"] == "queued")
}

fn reader_action(
    app: &App,
    workspace: &str,
    surface: &str,
    operation: &str,
    value: &str,
) -> Result<bool, DisplayError> {
    let reader = app.reader.as_ref().ok_or_else(|| DisplayError {
        code: "reader_unavailable".into(),
        status: 503,
    })?;
    let display_error = |error: SurfaceError| DisplayError {
        code: error.code.into(),
        status: error.status,
    };
    let now = epoch_seconds();
    if operation == "revoke" {
        reader
            .hub
            .revoke(workspace, surface, now)
            .map_err(display_error)?;
        return Ok(false);
    }
    reader
        .hub
        .command(
            workspace,
            surface,
            UserAction {
                action: operation,
                value: Some(value),
                command_id: None,
                expected_revision: None,
            },
            now,
        )
        .map_err(display_error)?;
    let observation = reader
        .hub
        .observation(workspace, surface, epoch_seconds())
        .map_err(display_error)?;
    Ok(observation.presence != "online")
}

fn action_feedback(view: &View, action: &str, value: &str, label: &str) -> String {
    match action {
        "url" => view.text(
            format!("Page envoyée à « {label} »."),
            format!("Page sent to “{label}”."),
        ),
        "reset" => view.text(
            format!("Retour à la page de départ demandé pour « {label} »."),
            format!("Return to the start page requested for “{label}”."),
        ),
        "refresh" => view.text(
            format!("Rafraîchissement demandé pour « {label} »."),
            format!("Refresh requested for “{label}”."),
        ),
        "power" if value == "off" => view.text(
            format!("Extinction demandée pour « {label} »."),
            format!("Power off requested for “{label}”."),
        ),
        "power" => view.text(
            format!("Allumage demandé pour « {label} »."),
            format!("Power on requested for “{label}”."),
        ),
        "revoke" => view.text(
            format!("« {label} » est dissocié."),
            format!("“{label}” is unpaired."),
        ),
        "update-channel" => view.text(
            format!("Canal de mise à jour enregistré pour « {label} »."),
            format!("Update channel saved for “{label}”."),
        ),
        _ => view.text(
            format!("Commande envoyée à « {label} »."),
            format!("Command sent to “{label}”."),
        ),
    }
}

pub(super) fn redirect_with_feedback(
    app: &App,
    mut view: View,
    status: StatusCode,
    place: &str,
    text: String,
) -> Result<Response, WebError> {
    if view.wants_json() {
        let body = json!({ "message": text, "place": place });
        return view.json(app, StatusCode::OK, body);
    }
    view.session
        .insert("feedback", json!({ " t": [place, text] }));
    view.redirect(app, status, "/")
}

async fn feedback_page(
    app: &Arc<App>,
    view: View,
    scope: String,
    mut state: PageState,
    place: String,
    error: DisplayError,
) -> Result<Response, WebError> {
    state.status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let (french, english) = display_message(&error.code);
    state.notice = Some(Notice {
        place,
        text: view.text(french, english).to_owned(),
        code: Some(error.code),
    });
    dashboard(app, view, scope, state).await
}

fn display_message(code: &str) -> (&'static str, &'static str) {
    match code {
        "invalid_enrolment_code" => (
            "Code incorrect. Ce code d’écran est incorrect ou a expiré.",
            "Incorrect code. This display code is incorrect or has expired.",
        ),
        "too_many_enrolment_tokens" => (
            "Trop de jetons. Plusieurs jetons d’enrôlement sont déjà en attente. Utilisez-les ou patientez quelques minutes.",
            "Too many enrolment tokens are pending. Use them or wait a few minutes.",
        ),
        "enrolment_busy" => (
            "Contrôleur occupé. Trop de jetons d’enrôlement sont en attente sur ce contrôleur. Réessayez dans quelques minutes.",
            "The controller has too many pending enrolment tokens. Try again in a few minutes.",
        ),
        "screen_limit_reached" => (
            "Limite d’écrans atteinte. Vous avez atteint votre limite d’écrans. Vos écrans actuels ne sont pas affectés. Vous pouvez encore remplacer un écran existant.",
            "Display limit reached. You can continue to manage existing displays and replace one if needed.",
        ),
        "subscription_lapsed" => (
            "Abonnement terminé. Votre abonnement est terminé. Vos écrans actuels ne sont pas affectés. Contactez votre exploitant pour ajouter un écran.",
            "Subscription ended. Your current displays still work. Contact your operator to add a display.",
        ),
        "entitlements_unavailable" => (
            "Service momentanément indisponible. La limite d’écrans ne peut pas être vérifiée actuellement. Vos écrans actuels ne sont pas affectés. Réessayez l’ajout plus tard.",
            "The display limit is temporarily unavailable. Try adding your display again later.",
        ),
        "lan_pairing_unavailable" => (
            "Appairage local indisponible. Ce compte ne peut ajouter que des écrans distants : l’appairage par le réseau local n’est pas disponible.",
            "Local pairing unavailable. This account can add only remote displays.",
        ),
        "unknown_display" => (
            "Écran introuvable. Cet écran n’est plus associé au contrôleur.",
            "Display not found. This display is no longer paired with the controller.",
        ),
        "invalid_update_channel" => (
            "Canal de mise à jour invalide. Choisissez Stable ou Test.",
            "Invalid update channel. Choose Stable or Test.",
        ),
        "already_paired" => (
            "Écran déjà appairé. Dissociez-le de celui-ci avant de saisir un nouveau code.",
            "Display already paired. Unpair it before entering a new code.",
        ),
        "discovery_unavailable" => (
            "Détection indisponible. La détection des écrans n’est pas disponible actuellement.",
            "Display discovery is currently unavailable.",
        ),
        "discovered_display_expired" => (
            "Écran introuvable. Cet écran n’apparaît plus sur le réseau. Actualisez la liste, puis réessayez.",
            "Display not found on the network. Refresh the list and try again.",
        ),
        "agent_unreachable" => (
            "Écran injoignable. Le contrôleur n’a pas pu joindre cet écran. Vérifiez qu’il est allumé et connecté au réseau.",
            "Display unreachable. Check that the display is powered on and connected to the network.",
        ),
        "invalid_pairing_code" => (
            "Code incorrect. Le code d’appairage saisi est incorrect.",
            "Incorrect pairing code.",
        ),
        "pairing_attempts_exhausted" => (
            "Trop de tentatives. Patientez avant de réessayer avec le code affiché sur l’écran.",
            "Too many attempts. Wait before trying again with the code on the display.",
        ),
        "invalid_pairing_details" => (
            "Informations invalides. L’adresse ou le code saisi n’est pas valide.",
            "The address or code is invalid.",
        ),
        "https_url_required" => (
            "Adresse non acceptée. Le contenu doit être servi en HTTPS.",
            "The content must be served over HTTPS.",
        ),
        "url_credentials_forbidden" => (
            "Adresse non acceptée. L’adresse ne doit contenir ni identifiant ni mot de passe.",
            "The address must not contain a username or password.",
        ),
        "invalid_url" => (
            "Adresse non acceptée. L’adresse saisie n’est pas valide.",
            "The address is invalid.",
        ),
        "display_off" => (
            "Écran éteint. Allumez l’écran avant de lui envoyer cette commande.",
            "Turn on the display before sending this command.",
        ),
        "display_disconnected" => (
            "Écran déconnecté. Cet écran n’est pas connecté actuellement.",
            "This display is currently disconnected.",
        ),
        "display_offline" => (
            "Écran hors ligne. Cet écran n’est pas connecté actuellement. Réessayez quand il sera de retour en ligne.",
            "Display offline. Try again when it is back online.",
        ),
        "certificate_fingerprint_mismatch" => (
            "Certificat différent. Le certificat de cet écran a changé. Vérifiez l’écran avant de poursuivre.",
            "The display certificate has changed. Check the display before continuing.",
        ),
        _ => (
            "Une erreur est survenue. L’opération n’a pas pu aboutir. Veuillez réessayer.",
            "The operation could not be completed. Try again.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::OpenFlags;
    use tempfile::tempdir;

    use super::*;
    use crate::auth::secrets::Secrets;
    use crate::controller::displays::DisplayService;
    use crate::storage::{DATABASE_NAME, connect, schema};

    #[tokio::test]
    async fn update_channel_only_saves_known_channels_for_owned_agent_screens() {
        let directory = tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, 1_000).unwrap();
        let db = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        db.execute_batch(
            "INSERT INTO workspaces (id, created_at) VALUES ('owner',1),('other',1);
             INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                state,workspace_id,transport,revision)
             VALUES ('lan','','','lan','Local','ticket-lan','paired','owner','lan',7),
                    ('remote','','','remote','Remote','ticket-remote','paired','owner','remote',5),
                    ('other','','','other','Other','ticket-other','paired','other','remote',4),
                    ('reader','','','reader','Reader','ticket-reader','paired','owner','web',3),
                    ('pending','','','pending','Pending','ticket-pending','pending','owner','lan',1);",
        )
        .unwrap();
        drop(db);
        let secrets = Secrets::load(directory.path()).unwrap();
        let service = DisplayService::new(path, String::new(), String::new());
        let store = service.store();

        assert_eq!(
            store.get("owner", "lan").unwrap().update_channel,
            UpdateChannel::Stable,
        );
        assert_eq!(
            store
                .get("owner", "lan")
                .unwrap()
                .update_preference()
                .revision,
            0
        );
        for id in ["lan", "remote"] {
            service
                .set_update_channel(&secrets, "owner", id, parse_update_channel("test").unwrap())
                .await
                .unwrap();
            assert_eq!(
                store.get("owner", id).unwrap().update_channel,
                UpdateChannel::Test
            );
            assert_eq!(
                store.get("owner", id).unwrap().update_preference().revision,
                1
            );
        }
        assert!(matches!(
            parse_update_channel("nightly"),
            Err(DisplayError { code, status: 422 }) if code == "invalid_update_channel"
        ));
        let lan = store.get("owner", "lan").unwrap();
        assert_eq!(lan.update_channel, UpdateChannel::Test);
        assert_eq!(lan.revision, 7);
        service
            .set_update_channel(&secrets, "owner", "lan", UpdateChannel::Test)
            .await
            .unwrap();
        assert_eq!(
            store
                .get("owner", "lan")
                .unwrap()
                .update_preference()
                .revision,
            1
        );
        service
            .set_update_channel(
                &secrets,
                "owner",
                "lan",
                parse_update_channel("stable").unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            store.get("owner", "lan").unwrap().update_channel,
            UpdateChannel::Stable
        );
        let lan = store.get("owner", "lan").unwrap();
        assert_eq!(lan.update_preference().revision, 2);
        assert_eq!(lan.revision, 7);

        for (workspace, id) in [
            ("other", "other"),
            ("owner", "reader"),
            ("owner", "pending"),
        ] {
            assert!(matches!(
                service.set_update_channel(&secrets, "owner", id, UpdateChannel::Test).await,
                Err(DisplayError { code, status: 404 }) if code == "unknown_display"
            ));
            assert_eq!(
                store.get(workspace, id).unwrap().update_channel,
                UpdateChannel::Stable
            );
        }
    }
}
