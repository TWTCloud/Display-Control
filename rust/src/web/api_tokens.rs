// SPDX-License-Identifier: AGPL-3.0-only

//! Personal API tokens: their two forms, and the few routes that accept one.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Form, MatchedPath, Request, State, rejection::FormRejection};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use axum::{Router, routing::post};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::account_ui::AccountFailure;
use crate::auth::manage::{ManageAuth, Proof};
use crate::storage::{DATABASE_NAME, api_tokens, connect};

use super::access::{View, blocking, check_credentials, form_or_default};
use super::session::Principal;
use super::{App, WebError, epoch_seconds};

const MAX_NAME_CHARS: usize = 80;
/// 31 December 9999: what a browser can still show as a date.
const LAST_EXPIRY: i64 = 253_402_300_799;

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/account/api-tokens", post(create))
        .route("/account/api-tokens/revoke", post(revoke))
}

/// The API token of the request. Any other `Authorization` header keeps its current meaning.
pub(super) fn presented(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && token.starts_with(api_tokens::PREFIX))
        .then_some(token)
}

/// What the console reads and sends for the displays. The account, its tokens and the
/// enrolment tokens of remote displays stay out of reach.
fn accepts_token(method: &Method, route: &str) -> bool {
    matches!(
        (method.as_str(), route),
        ("GET", "/app/api/state")
            | (
                "POST",
                "/displays/{id}/{action}"
                    | "/pair"
                    | "/pair/discovered"
                    | "/remote/claim"
                    | "/remote/claim/confirm"
                    | "/reader/claim"
                    | "/reader/claim/confirm"
                    | "/relay/{resource}/{action}"
            )
    )
}

/// Refuse a token outside its routes, or one that is not valid, before any handler runs.
pub(super) async fn guard(
    State(app): State<Arc<App>>,
    request: Request,
    next: Next,
) -> Result<Response, WebError> {
    if presented(request.headers()).is_none() {
        return Ok(next.run(request).await);
    }
    let view = View::new(&app, request.headers())?;
    let accepted = app.console.is_some()
        && request
            .extensions()
            .get::<MatchedPath>()
            .is_some_and(|route| accepts_token(request.method(), route.as_str()));
    if !accepted {
        let message = view.text(
            "Un jeton d’API n’est pas accepté à cette adresse.",
            "An API token is not accepted at this address.",
        );
        let code = "api_token_not_accepted";
        return view.json_error(&app, StatusCode::FORBIDDEN, code, message, "");
    }
    if view.principal(&app).await?.is_none() {
        let message = view.text(
            "Ce jeton d’API n’est pas valable, ou ne l’est plus.",
            "This API token is not valid, or no longer is.",
        );
        let code = "invalid_api_token";
        return view.json_error(&app, StatusCode::UNAUTHORIZED, code, message, "");
    }
    Ok(next.run(request).await)
}

/// The owner of the token, with the workspace the owner has now.
pub(super) fn principal(app: &App, token: &str) -> Result<Option<Principal>, WebError> {
    if app.shared_password.is_some() {
        return Ok(None);
    }
    let account = api_tokens::authenticate(&database(app)?, token, epoch_seconds())
        .map_err(WebError::internal)?;
    let Some(account) = account else {
        return Ok(None);
    };
    let workspace = app
        .accounts
        .account_workspace(&account)
        .map_err(WebError::internal)?;
    Ok(workspace.map(|workspace_id| Principal {
        account,
        workspace_id,
    }))
}

/// Read by `console/src/jetons.ts`.
pub(super) async fn describe(app: &Arc<App>, account: String) -> Result<Value, WebError> {
    let app = Arc::clone(app);
    blocking(move || {
        let tokens = api_tokens::list(&database(&app)?, &account).map_err(WebError::internal)?;
        let rows = tokens.iter().map(|token| {
            json!({
                "id": token.id,
                "name": token.name,
                "created_at": token.created_at,
                "expires_at": token.expires_at,
                "last_used_at": token.last_used_at,
            })
        });
        Ok(rows.collect())
    })
    .await
}

fn database(app: &App) -> Result<Connection, WebError> {
    connect(
        &app.directory.join(DATABASE_NAME),
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .map_err(WebError::internal)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct TokenForm {
    csrf: String,
    password: String,
    code: String,
    name: String,
    /// Seconds since 1970, or nothing for a token without an end.
    expires_at: String,
    id: String,
}

enum Change {
    Create {
        name: String,
        expires_at: Option<i64>,
    },
    Revoke {
        id: String,
    },
}

impl Change {
    fn creation(form: &TokenForm) -> Result<Self, Invalid> {
        let name = form.name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(Invalid::Name);
        }
        let expires_at = match form.expires_at.trim() {
            "" => None,
            value => {
                let end: i64 = value.parse().map_err(|_| Invalid::Expiry)?;
                if end <= epoch_seconds() || end > LAST_EXPIRY {
                    return Err(Invalid::Expiry);
                }
                Some(end)
            }
        };
        Ok(Self::Create {
            name: name.to_owned(),
            expires_at,
        })
    }

    fn revocation(form: &TokenForm) -> Result<Self, Invalid> {
        Ok(Self::Revoke {
            id: form.id.clone(),
        })
    }
}

enum Invalid {
    Name,
    Expiry,
}

enum Outcome {
    NoAccount,
    Blocked(u64),
    Refused,
    Created(String),
    Revoked,
    Unknown,
}

async fn create(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<TokenForm>, FormRejection>,
) -> Result<Response, WebError> {
    submit(app, peer, headers, form, Change::creation).await
}

async fn revoke(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<TokenForm>, FormRejection>,
) -> Result<Response, WebError> {
    submit(app, peer, headers, form, Change::revocation).await
}

async fn submit(
    app: Arc<App>,
    peer: SocketAddr,
    headers: HeaderMap,
    form: Result<Form<TokenForm>, FormRejection>,
    read: fn(&TokenForm) -> Result<Change, Invalid>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?.answering_json();
    if app.console.is_none() || app.shared_password.is_some() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let change = match read(&form) {
        Ok(change) => change,
        Err(invalid) => {
            let (code, message) = match invalid {
                Invalid::Name => (
                    "invalid_token_name",
                    view.text(
                        "Donnez un nom au jeton, de 80 caractères au plus.",
                        "Name the token, in 80 characters at most.",
                    ),
                ),
                Invalid::Expiry => (
                    "invalid_token_expiry",
                    view.text(
                        "La date de fin doit être à venir.",
                        "The end date must be in the future.",
                    ),
                ),
            };
            return view.json_error(&app, StatusCode::UNPROCESSABLE_ENTITY, code, message, "");
        }
    };

    // The same proof as the other sensitive changes: see `submit` in `account.rs`.
    let sid = view.session.sid().unwrap_or_default().to_owned();
    let external = app
        .federation
        .external_session(&sid)
        .await
        .map_err(WebError::internal)?;
    let local = app.federation.local_enabled();
    let use_confirmation = external.is_some() && !(local && !form.password.is_empty());
    let confirmed = external.is_some_and(|session| session.confirmed);
    if (use_confirmation && !confirmed) || (!local && !use_confirmation) {
        return refuse(&app, view, true);
    }
    let ip = app.request_ip(peer, &headers);
    let worker = Arc::clone(&app);
    let outcome = check_credentials(&app, move || {
        let proof = if use_confirmation {
            Proof::Confirmed { sid: &sid }
        } else {
            Proof::Local {
                password: &form.password,
                code: &form.code,
            }
        };
        apply(&worker, &principal.account, &ip, proof, change)
    })
    .await?;
    match outcome {
        Outcome::NoAccount => view.error(&app, StatusCode::NOT_FOUND, None),
        Outcome::Blocked(wait) => view.error(&app, StatusCode::TOO_MANY_REQUESTS, Some(wait)),
        Outcome::Refused => refuse(&app, view, use_confirmation),
        Outcome::Created(token) => {
            let message = view.text(
                "Copiez ce jeton maintenant : il ne sera plus affiché.",
                "Copy this token now: it will not be shown again.",
            );
            let body = json!({ "message": message, "place": "", "token": token });
            view.json(&app, StatusCode::OK, body)
        }
        Outcome::Revoked => {
            let message = view.text("Jeton révoqué.", "Token revoked.");
            let body = json!({ "message": message, "place": "" });
            view.json(&app, StatusCode::OK, body)
        }
        Outcome::Unknown => {
            let message = view.text("Ce jeton n’existe plus.", "This token no longer exists.");
            view.json_error(&app, StatusCode::NOT_FOUND, "unknown_token", message, "")
        }
    }
}

fn refuse(app: &App, view: View, identity: bool) -> Result<Response, WebError> {
    let (status, failure) = if identity {
        (StatusCode::FORBIDDEN, AccountFailure::IdentityProof)
    } else {
        (StatusCode::UNAUTHORIZED, AccountFailure::TotpCredentials)
    };
    let text = failure.text(view.locale());
    view.json_error(app, status, failure.code(), text, "")
}

fn apply(
    app: &App,
    account: &str,
    ip: &str,
    proof: Proof<'_>,
    change: Change,
) -> Result<Outcome, WebError> {
    let Some(user) = app.accounts.user(account).map_err(WebError::internal)? else {
        return Ok(Outcome::NoAccount);
    };
    let key = app.secrets.account_key(&user.email);
    let wait = app.limiter.retry_after(ip, Some(&key));
    if wait > 0 {
        eprintln!("auth event=login_blocked ip={ip} user={key}");
        return Ok(Outcome::Blocked(wait));
    }
    // An expired confirmation is not a wrong password: it does not count as an attempt.
    let local = matches!(proof, Proof::Local { .. });
    let auth = ManageAuth::new(&app.accounts, &app.sessions, &app.secrets, &app.disclosures);
    let now = epoch_seconds();
    let outcome = match change {
        Change::Create { name, expires_at } => auth
            .create_api_token(account, proof, &name, expires_at, now)
            .map_err(WebError::internal)?
            .map(Outcome::Created),
        Change::Revoke { id } => auth
            .revoke_api_token(account, proof, &id, now)
            .map_err(WebError::internal)?
            .map(|revoked| {
                if revoked {
                    Outcome::Revoked
                } else {
                    Outcome::Unknown
                }
            }),
    };
    let Some(outcome) = outcome else {
        if local {
            app.limiter.record_failure(ip, Some(&key));
            eprintln!("auth event=api_token_change_failed ip={ip} user={key}");
        }
        return Ok(Outcome::Refused);
    };
    app.limiter.record_success(&key, ip);
    // Neither the token nor its name: the event only tells who changed what kind of access.
    match outcome {
        Outcome::Created(_) => eprintln!("auth event=api_token_created ip={ip} user={key}"),
        Outcome::Revoked => eprintln!("auth event=api_token_revoked ip={ip} user={key}"),
        _ => {}
    }
    Ok(outcome)
}
