// SPDX-License-Identifier: AGPL-3.0-only

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Form, Path, State, rejection::FormRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{
    Router,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::account_ui::{
    AccountChange, AccountFailure, AccountFields, IdentityFields, Permissions, RecoveryDisclosure,
    TotpState, recovery_count, render_account,
};
use crate::auth::manage::{ManageAuth, PasswordChange, TotpEnable};
use crate::auth::ui::{ProviderButton, qr_data_uri};
use crate::controller::displays::snapshot_text;
use crate::storage::account_commands::DeletionResult;
use crate::storage::accounts::{Account, MIN_EMAIL_MODE_PASSWORD};

use super::access::{View, blocking, check_credentials, form_or_default};
use super::{App, WebError, api_tokens, epoch_seconds, runtime};

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/account", get(account))
        .route("/account/{action}", post(general_action))
        .route("/account/totp/{action}", post(totp_action))
}

fn manager(app: &App) -> ManageAuth<'_> {
    ManageAuth::new(&app.accounts, &app.sessions, &app.secrets, &app.disclosures)
}

struct DisclosureView {
    remaining: i64,
    was_requested: bool,
    codes: Option<Vec<String>>,
}

enum FactorView {
    Disabled,
    Pending { secret: String, qr: String },
    Enabled(DisclosureView),
}

async fn account(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    if app.shared_password.is_some() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::FOUND, "/login");
    };
    if app.console.is_some() {
        return view.redirect(&app, StatusCode::FOUND, "/app/#/compte");
    }
    account_page(&app, view, principal.account, StatusCode::OK, None).await
}

async fn account_page(
    app: &Arc<App>,
    mut view: View,
    account: String,
    status: StatusCode,
    failure: Option<AccountFailure<'static>>,
) -> Result<Response, WebError> {
    if view.wants_json()
        && let Some(failure) = failure
    {
        let text = failure.text(view.locale());
        return view.json_error(app, status, failure.code(), text, "");
    }
    let identity = identity(app, &view).await?;
    let password_changed = view.session.take("password_changed").is_some();
    let password_managed = app.configured_account.as_deref() == Some(account.as_str());
    let Some((config_managed, factor)) = take_factor(app, &mut view, account).await? else {
        return view.redirect(app, StatusCode::FOUND, "/login");
    };
    view.html(app, status, |screen, session| {
        let totp = match &factor {
            FactorView::Disabled => TotpState::Disabled,
            FactorView::Pending { secret, qr } => TotpState::Pending {
                secret,
                qr_data_uri: qr,
            },
            FactorView::Enabled(disclosure) => TotpState::Enabled {
                remaining: disclosure.remaining,
                disclosure: match &disclosure.codes {
                    Some(codes) => RecoveryDisclosure::Codes(codes),
                    None if disclosure.was_requested => RecoveryDisclosure::Expired,
                    None => RecoveryDisclosure::None,
                },
            },
        };
        render_account(
            screen,
            AccountFields {
                csrf: session.csrf()?,
                password_managed,
                config_managed,
                totp,
                password_changed,
                failure,
                identity,
            },
        )
        .map_err(WebError::internal)
    })
}

async fn identity(app: &App, view: &View) -> Result<Option<IdentityFields>, WebError> {
    let external = app
        .federation
        .external_session(view.session.sid().unwrap_or_default())
        .await
        .map_err(WebError::internal)?;
    let mut providers: Vec<_> = app
        .federation
        .providers()
        .map(|provider| ProviderButton {
            name: provider.name.to_owned(),
            label: provider.label.to_owned(),
            href: String::new(),
        })
        .collect();
    let proxy_enabled = app.federation.proxy_enabled();
    if external.is_none() && providers.is_empty() && !proxy_enabled {
        return Ok(None);
    }
    let mut public_origin = None;
    if !view.on_public_origin() && !providers.is_empty() {
        providers.clear();
        public_origin = Some(app.public_url.clone());
    }
    let session = external.as_ref();
    Ok(Some(IdentityFields {
        can_confirm: view.on_public_origin() && session.is_some_and(|session| session.can_confirm),
        confirmed: session.is_some_and(|session| session.confirmed),
        provider: external.map(|session| session.provider),
        local_enabled: app.federation.local_enabled(),
        proxy_enabled,
        providers,
        public_origin,
    }))
}

/// The second factor, with the recovery codes that this session may read once.
async fn take_factor(
    app: &Arc<App>,
    view: &mut View,
    account: String,
) -> Result<Option<(bool, FactorView)>, WebError> {
    let sid = view.session.sid().unwrap_or_default().to_owned();
    let pending = view
        .session
        .get("totp_setup")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let reference = view
        .session
        .take("recovery_codes_once")
        .and_then(|value| value.as_str().map(str::to_owned));
    let worker = Arc::clone(app);
    blocking(move || {
        let Some(user) = worker.accounts.user(&account).map_err(WebError::internal)? else {
            return Ok(None);
        };
        let factor = factor_view(
            &worker,
            &user,
            &sid,
            pending.as_deref(),
            reference.as_deref(),
        )?;
        Ok(Some((user.config_managed, factor)))
    })
    .await
}

/// What the console shows of the account. It is read again and again, so it holds no secret.
/// Read by `console/src/api/etat.ts`.
pub(super) async fn describe(
    app: &Arc<App>,
    view: &View,
    account: Account,
) -> Result<Value, WebError> {
    let identity = identity(app, view).await?;
    let permissions = Permissions::new(identity.as_ref());
    let password_managed = app.configured_account.as_deref() == Some(account.id.as_str());
    let config_managed = account.config_managed;
    let api_tokens = api_tokens::describe(app, account.id.clone()).await?;
    let worker = Arc::clone(app);
    let remaining = blocking(move || {
        account
            .totp_secret
            .is_some()
            .then(|| manager(&worker).remaining_recovery_codes(&account.id))
            .transpose()
            .map_err(WebError::internal)
    })
    .await?;
    let recovery = remaining.map(|remaining| {
        let (low, text) = recovery_count(view.locale(), remaining);
        json!({ "low": low, "text": text })
    });
    let identity = identity.map(|identity| {
        let providers = identity.providers.iter();
        let providers =
            providers.map(|provider| json!({ "name": provider.name, "label": provider.label }));
        json!({
            "provider": identity.provider,
            "can_confirm": identity.can_confirm,
            "confirmed": identity.confirmed,
            "local_enabled": identity.local_enabled,
            "proxy_enabled": identity.proxy_enabled,
            "providers": providers.collect::<Vec<_>>(),
            "public_origin": identity.public_origin,
        })
    });
    Ok(json!({
        "password_managed": password_managed,
        "config_managed": config_managed,
        "minimum_password_length": MIN_EMAIL_MODE_PASSWORD,
        "recovery": recovery,
        "identity": identity,
        "require_local_proof": permissions.require_local_proof,
        "can_submit_change": permissions.can_submit_change,
        "can_start_totp": permissions.can_start_totp,
        "api_tokens": api_tokens,
    }))
}

/// Answers the console with what the page shows after the same change.
/// The setup key and the recovery codes are only ever sent here, once.
async fn changed(
    app: &Arc<App>,
    mut view: View,
    account: String,
    action: Action,
) -> Result<Response, WebError> {
    view.session.take("password_changed");
    let Some((_, factor)) = take_factor(app, &mut view, account).await? else {
        return view.redirect(app, StatusCode::SEE_OTHER, "/login");
    };
    let (change, codes) = match (action, factor) {
        (Action::StartTotp, FactorView::Pending { secret, qr }) => {
            return view.json(app, StatusCode::OK, json!({ "secret": secret, "qr": qr }));
        }
        (Action::Password, _) => (AccountChange::PasswordChanged, None),
        (Action::DisableTotp, _) => (AccountChange::TotpDisabled, None),
        (Action::EnableTotp | Action::RecoveryCodes, FactorView::Enabled(disclosure))
            if disclosure.was_requested =>
        {
            match disclosure.codes {
                Some(codes) => (AccountChange::RecoveryCodes, Some(codes)),
                None => (AccountChange::RecoveryCodesExpired, None),
            }
        }
        _ => {
            let failure = AccountFailure::StaleSetup;
            let text = failure.text(view.locale());
            return view.json_error(app, StatusCode::CONFLICT, failure.code(), text, "");
        }
    };
    let mut body = json!({ "message": change.text(view.locale()), "place": "" });
    if matches!(action, Action::EnableTotp | Action::RecoveryCodes) {
        body["codes"] = json!(codes);
    }
    view.json(app, StatusCode::OK, body)
}

fn factor_view(
    app: &App,
    user: &Account,
    sid: &str,
    pending: Option<&str>,
    reference: Option<&str>,
) -> Result<FactorView, WebError> {
    let auth = manager(app);
    if user.totp_secret.is_some() {
        let remaining = auth
            .remaining_recovery_codes(&user.id)
            .map_err(WebError::internal)?;
        let codes = reference
            .and_then(|reference| auth.take_disclosure(&user.id, sid, reference, epoch_seconds()));
        return Ok(FactorView::Enabled(DisclosureView {
            remaining,
            was_requested: reference.is_some(),
            codes,
        }));
    }
    if let Some(sealed) = pending
        && let Some(pending) = auth
            .pending_totp(&user.id, sealed)
            .map_err(WebError::internal)?
    {
        let qr = qr_data_uri(&pending.uri, 6).map_err(WebError::internal)?;
        return Ok(FactorView::Pending {
            secret: pending.secret,
            qr,
        });
    }
    Ok(FactorView::Disabled)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Password,
    RecoveryCodes,
    Delete,
    StartTotp,
    EnableTotp,
    DisableTotp,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SecurityForm {
    csrf: String,
    current: String,
    password: String,
    confirmation: String,
    code: String,
}

async fn general_action(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(action): Path<String>,
    form: Result<Form<SecurityForm>, FormRejection>,
) -> Result<Response, WebError> {
    let action = match action.as_str() {
        "password" => Action::Password,
        "recovery-codes" => Action::RecoveryCodes,
        "delete" => Action::Delete,
        _ => return View::new(&app, &headers)?.error(&app, StatusCode::NOT_FOUND, None),
    };
    submit(app, peer, headers, action, form).await
}

async fn totp_action(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(action): Path<String>,
    form: Result<Form<SecurityForm>, FormRejection>,
) -> Result<Response, WebError> {
    let action = match action.as_str() {
        "start" => Action::StartTotp,
        "enable" => Action::EnableTotp,
        "disable" => Action::DisableTotp,
        _ => return View::new(&app, &headers)?.error(&app, StatusCode::NOT_FOUND, None),
    };
    submit(app, peer, headers, action, form).await
}

enum Outcome {
    Redirect,
    NotFound,
    Blocked(u64),
    Failed(StatusCode, AccountFailure<'static>),
    Pending(String),
    Disclose { reference: String, enabled: bool },
    ChangedPassword,
    Deleted(DeletionResult),
}

async fn submit(
    app: Arc<App>,
    peer: SocketAddr,
    headers: HeaderMap,
    action: Action,
    form: Result<Form<SecurityForm>, FormRejection>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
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
    let account = principal.account;
    let actor = account.clone();
    let sid = view.session.sid().unwrap_or_default().to_owned();
    let external = app
        .federation
        .external_session(&sid)
        .await
        .map_err(WebError::internal)?;
    let local_proof = app.federation.local_enabled()
        && match action {
            Action::Password => !form.current.is_empty(),
            Action::StartTotp | Action::EnableTotp => false,
            _ => !form.password.is_empty(),
        };
    let use_confirmation = external.is_some() && !local_proof;
    if (use_confirmation && !external.is_some_and(|session| session.confirmed))
        || (!app.federation.local_enabled() && !use_confirmation)
    {
        return account_page(
            &app,
            view,
            account,
            StatusCode::FORBIDDEN,
            Some(AccountFailure::IdentityProof),
        )
        .await;
    }
    let pending = view
        .session
        .get("totp_setup")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let ip = app.request_ip(peer, &headers);
    let worker = Arc::clone(&app);
    let outcome = check_credentials(&app, move || {
        apply(
            &worker,
            Actor {
                account: &actor,
                sid: &sid,
                ip: &ip,
                use_confirmation,
            },
            &pending,
            action,
            form,
        )
    })
    .await?;
    match outcome {
        Outcome::NotFound => return view.error(&app, StatusCode::NOT_FOUND, None),
        Outcome::Blocked(wait) => {
            return view.error(&app, StatusCode::TOO_MANY_REQUESTS, Some(wait));
        }
        Outcome::Failed(status, failure) => {
            return account_page(&app, view, account, status, Some(failure)).await;
        }
        Outcome::Deleted(deleted) => {
            if let Some(workspace) = &deleted.workspace_id {
                for display in &deleted.displays {
                    if snapshot_text(display, "transport") == Some("remote")
                        && let (Some(id), Some(output)) = (
                            snapshot_text(display, "id"),
                            snapshot_text(display, "display_id"),
                        )
                    {
                        app.remote.account_display_removed(workspace, id, output);
                    }
                }
            }
            let worker = Arc::clone(&app);
            tokio::spawn(async move {
                worker
                    .displays
                    .cleanup_deleted_account(&worker.secrets, &deleted)
                    .await;
            });
            view.session.clear();
            view.session.insert("account_deleted", Value::Bool(true));
            return view.signed_out(&app, StatusCode::SEE_OTHER);
        }
        Outcome::Pending(secret) => view.session.insert("totp_setup", Value::String(secret)),
        Outcome::Disclose { reference, enabled } => {
            if enabled {
                view.session.take("totp_setup");
            }
            view.session
                .insert("recovery_codes_once", Value::String(reference));
        }
        Outcome::ChangedPassword => view.session.insert("password_changed", Value::Bool(true)),
        Outcome::Redirect => {}
    }
    if view.wants_json() {
        return changed(&app, view, account, action).await;
    }
    view.redirect(&app, StatusCode::FOUND, "/account")
}

struct Actor<'a> {
    account: &'a str,
    sid: &'a str,
    ip: &'a str,
    use_confirmation: bool,
}

fn apply(
    app: &App,
    actor: Actor<'_>,
    pending: &str,
    action: Action,
    form: SecurityForm,
) -> Result<Outcome, WebError> {
    let Actor {
        account,
        sid,
        ip,
        use_confirmation,
    } = actor;
    let Some(user) = app.accounts.user(account).map_err(WebError::internal)? else {
        return Ok(Outcome::NotFound);
    };
    if action == Action::Password && app.configured_account.as_deref() == Some(account)
        || action == Action::RecoveryCodes && user.totp_secret.is_none()
        || action == Action::Delete && user.config_managed
    {
        return Ok(Outcome::NotFound);
    }

    let auth = manager(app);
    let key = app.secrets.account_key(&user.email);
    let now = epoch_seconds();
    if action == Action::StartTotp {
        return Ok(auth
            .start_totp(account)
            .map_err(WebError::internal)?
            .map_or(Outcome::Redirect, Outcome::Pending));
    }
    if action == Action::EnableTotp {
        let enabled = if use_confirmation {
            auth.enable_totp_confirmed(account, sid, pending, &form.code, now)
        } else {
            auth.enable_totp(account, sid, pending, &form.code, now)
        }
        .map_err(WebError::internal)?;
        return match enabled {
            TotpEnable::Unavailable if use_confirmation => Ok(Outcome::Failed(
                StatusCode::FORBIDDEN,
                AccountFailure::IdentityProof,
            )),
            TotpEnable::Unavailable => Ok(Outcome::Redirect),
            TotpEnable::IncorrectCode => Ok(Outcome::Failed(
                StatusCode::BAD_REQUEST,
                AccountFailure::TotpCode,
            )),
            TotpEnable::Enabled(reference) => {
                eprintln!("auth event=totp_enabled ip={ip} user={key}");
                Ok(Outcome::Disclose {
                    reference,
                    enabled: true,
                })
            }
        };
    }
    let wait = app.limiter.retry_after(ip, Some(&key));
    if wait > 0 {
        eprintln!("auth event=login_blocked ip={ip} user={key}");
        return Ok(Outcome::Blocked(wait));
    }
    let (outcome, event) = match action {
        Action::Password => match if use_confirmation {
            auth.change_password_confirmed(account, sid, &form.password, &form.confirmation)
        } else {
            auth.change_password(
                account,
                sid,
                &form.current,
                &form.password,
                &form.confirmation,
            )
        }
        .map_err(WebError::internal)?
        {
            PasswordChange::Unavailable => return Ok(Outcome::NotFound),
            PasswordChange::IncorrectPassword if use_confirmation => {
                return Ok(Outcome::Failed(
                    StatusCode::FORBIDDEN,
                    AccountFailure::IdentityProof,
                ));
            }
            PasswordChange::IncorrectPassword => (
                rejected(AccountFailure::CurrentPassword),
                "password_change_failed",
            ),
            PasswordChange::InvalidPassword(problem) => {
                return Ok(Outcome::Failed(
                    StatusCode::BAD_REQUEST,
                    AccountFailure::InvalidPassword(problem),
                ));
            }
            PasswordChange::Changed => (Outcome::ChangedPassword, "password_changed"),
        },
        Action::DisableTotp => {
            let disabled = if use_confirmation {
                auth.disable_confirmed(account, sid)
            } else {
                auth.disable_totp(account, sid, &form.password, &form.code, now)
            }
            .map_err(WebError::internal)?;
            if disabled {
                (Outcome::Redirect, "totp_disabled")
            } else if use_confirmation {
                return Ok(Outcome::Failed(
                    StatusCode::FORBIDDEN,
                    AccountFailure::IdentityProof,
                ));
            } else {
                (rejected(AccountFailure::TotpCredentials), "totp_failed")
            }
        }
        Action::RecoveryCodes => {
            let reference = if use_confirmation {
                auth.regenerate_confirmed(account, sid, now)
            } else {
                auth.regenerate_recovery_codes(account, sid, &form.password, &form.code, now)
            }
            .map_err(WebError::internal)?;
            match reference {
                Some(reference) => (
                    Outcome::Disclose {
                        reference,
                        enabled: false,
                    },
                    "recovery_codes_regenerated",
                ),
                None if use_confirmation => {
                    return Ok(Outcome::Failed(
                        StatusCode::FORBIDDEN,
                        AccountFailure::IdentityProof,
                    ));
                }
                None => (
                    rejected(AccountFailure::RecoveryCredentials),
                    "recovery_codes_failed",
                ),
            }
        }
        Action::Delete => {
            let deleted = if use_confirmation {
                auth.delete_confirmed(account, sid, now)
            } else {
                auth.delete(account, &form.password, &form.code, now)
            }
            .map_err(|_| WebError(StatusCode::SERVICE_UNAVAILABLE))?;
            if let Some(deleted) = deleted {
                notify_deleted_readers(app, &deleted);
                if app.onboarding {
                    let mut code = app.setup_code.lock().map_err(WebError::internal)?;
                    *code = runtime::prepare_setup_code_file(&app.directory, &app.accounts)
                        .map_err(WebError::internal)?;
                }
                (Outcome::Deleted(deleted), "account_deleted")
            } else if use_confirmation {
                return Ok(Outcome::Failed(
                    StatusCode::FORBIDDEN,
                    AccountFailure::IdentityProof,
                ));
            } else {
                (
                    rejected(AccountFailure::DeleteCredentials),
                    "account_delete_failed",
                )
            }
        }
        Action::StartTotp | Action::EnableTotp => unreachable!("setup actions handled above"),
    };
    if matches!(&outcome, Outcome::Failed(StatusCode::UNAUTHORIZED, _)) {
        app.limiter.record_failure(ip, Some(&key));
    } else {
        app.limiter.record_success(&key, ip);
    }
    eprintln!("auth event={event} ip={ip} user={key}");
    Ok(outcome)
}

fn rejected(failure: AccountFailure<'static>) -> Outcome {
    Outcome::Failed(StatusCode::UNAUTHORIZED, failure)
}

fn notify_deleted_readers(app: &App, deleted: &DeletionResult) {
    let Some(reader) = &app.reader else { return };
    let Some(workspace) = deleted.workspace_id.as_deref() else {
        return;
    };
    for snapshot in &deleted.displays {
        let transport = snapshot.get("transport");
        let id = snapshot.get("id");
        if let (
            Some(rusqlite::types::Value::Text(transport)),
            Some(rusqlite::types::Value::Text(id)),
        ) = (transport, id)
            && transport == "web"
            && reader.hub.notify_revocation(workspace, id).is_err()
        {
            eprintln!("auth event=deleted_account_cleanup_failed transport=web");
        }
    }
}
