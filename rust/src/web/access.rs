// SPDX-License-Identifier: AGPL-3.0-only

use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};

use axum::extract::{ConnectInfo, Form, State, rejection::FormRejection};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::{
    Json, Router,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::APPLICATION_VERSION;
use crate::auth::challenge::{ChallengeAuth, ChallengeOutcome};
use crate::auth::local::{LocalAuth, LoginMode, LoginOutcome};
use crate::auth::ui::{self, Locale, LoginFields, ProviderButton};
use crate::storage::account_sessions::Device;

use super::session::{Principal, Session, principal_for_sid, secure_response};
use super::{App, WebError, account_sessions, api_tokens, epoch_seconds, setup, token};

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/login", get(login).post(login_post))
        .route("/login/totp", get(verify).post(verify_post))
        .route("/setup", get(setup::page).post(setup::submit))
        .route("/logout", post(logout))
        .fallback(not_found)
}

pub(super) struct View {
    pub(super) session: Session,
    locale: Locale,
    nonce: String,
    public_origin: bool,
    json: bool,
    device: Device,
    version: OnceLock<&'static str>,
}

impl View {
    pub(super) fn new(app: &App, headers: &HeaderMap) -> Result<Self, WebError> {
        let locale = headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|header| header.to_str().ok())
            .map_or(Locale::French, Locale::from_accept_language);
        let session = Session::read(app, headers);
        let json = accepts_json(headers) || session.api_token.is_some();
        Ok(Self {
            session,
            locale,
            nonce: token::<16>()?,
            public_origin: public_origin_matches(&app.public_url, headers),
            json: app.console.is_some() && json,
            device: account_sessions::device(headers),
            version: OnceLock::new(),
        })
    }

    pub(super) fn answering_json(mut self) -> Self {
        self.json = true;
        self
    }

    /// The console sends the forms of the pages, and reads their outcome instead of a page.
    pub(super) fn wants_json(&self) -> bool {
        self.json
    }

    pub(super) fn locale(&self) -> Locale {
        self.locale
    }

    pub(super) fn on_public_origin(&self) -> bool {
        self.public_origin
    }

    pub(super) async fn principal(&self, app: &Arc<App>) -> Result<Option<Principal>, WebError> {
        let app = Arc::clone(app);
        let api_token = self.session.api_token.clone();
        let sid = self.session.sid().map(str::to_owned);
        let background = self.session.background;
        let device = self.device;
        let principal = blocking(move || {
            if let Some(token) = api_token {
                return api_tokens::principal(&app, &token);
            }
            let principal = principal_for_sid(&app, sid.as_deref(), background)?;
            // Only the console shows it, and only to a named account.
            if principal.is_some()
                && !background
                && app.console.is_some()
                && app.shared_password.is_none()
                && let Some(sid) = &sid
            {
                app.sessions
                    .remember_device(sid, device)
                    .map_err(WebError::internal)?;
            }
            Ok(principal)
        })
        .await?;
        if principal.is_some() {
            self.tell_version();
        }
        Ok(principal)
    }

    /// Only for a visitor whose session was found open.
    pub(super) fn tell_version(&self) {
        self.version.get_or_init(|| APPLICATION_VERSION);
    }

    pub(super) fn text<T>(&self, french: T, english: T) -> T {
        match self.locale {
            Locale::French => french,
            Locale::English => english,
        }
    }

    pub(super) fn html(
        mut self,
        app: &App,
        status: StatusCode,
        render: impl FnOnce(ui::Screen<'_>, &mut Session) -> Result<String, WebError>,
    ) -> Result<Response, WebError> {
        let version = self.version.get().copied();
        let body = render(
            app.screen(self.locale, &self.nonce, version),
            &mut self.session,
        )?;
        let mut response = (status, Html(body)).into_response();
        secure_response(&mut response, Some(&self.nonce))?;
        self.session.apply(app, &mut response)?;
        Ok(response)
    }

    pub(super) fn json(
        self,
        app: &App,
        status: StatusCode,
        body: Value,
    ) -> Result<Response, WebError> {
        let mut response =
            (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response();
        secure_response(&mut response, None)?;
        self.session.apply(app, &mut response)?;
        Ok(response)
    }

    /// `place` names the part of the page the message is about; it is empty for the whole page.
    pub(super) fn json_error(
        self,
        app: &App,
        status: StatusCode,
        code: &str,
        message: &str,
        place: &str,
    ) -> Result<Response, WebError> {
        let body = json!({ "error": code, "message": message, "place": place });
        self.json(app, status, body)
    }

    /// The session ends at the request of the account: for the console, this is a success.
    pub(super) fn signed_out(self, app: &App, status: StatusCode) -> Result<Response, WebError> {
        if self.json {
            return self.json(app, StatusCode::OK, json!({ "location": "/login" }));
        }
        self.redirect(app, status, "/login")
    }

    pub(super) fn redirect(
        self,
        app: &App,
        status: StatusCode,
        destination: &'static str,
    ) -> Result<Response, WebError> {
        if self.json && destination == "/login" {
            let message = self.text(
                "Votre session est terminée. Reconnectez-vous.",
                "Your session has ended. Sign in again.",
            );
            return self.json_error(app, StatusCode::UNAUTHORIZED, "login_required", message, "");
        }
        if self.json {
            return self.json(app, StatusCode::OK, json!({ "location": destination }));
        }
        let body = format!(
            "<!doctype html>\n<html lang=en>\n<title>Redirecting...</title>\n<h1>Redirecting...</h1>\n\
             <p>You should be redirected automatically to the target URL: <a href=\"{destination}\">{destination}</a>. If not, click the link.\n"
        );
        let mut response = (status, Html(body)).into_response();
        response
            .headers_mut()
            .insert(header::LOCATION, HeaderValue::from_static(destination));
        secure_response(&mut response, Some(&self.nonce))?;
        self.session.apply(app, &mut response)?;
        Ok(response)
    }

    pub(super) fn error(
        self,
        app: &App,
        status: StatusCode,
        retry_after: Option<u64>,
    ) -> Result<Response, WebError> {
        let mut response = if self.json {
            let code = match status {
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => "not_found",
                StatusCode::FORBIDDEN => "session_expired",
                StatusCode::TOO_MANY_REQUESTS => "too_many_attempts",
                _ => "internal_error",
            };
            let (heading, message) = ui::error_text(self.locale, status, retry_after);
            self.json_error(app, status, code, &format!("{heading}. {message}"), "")?
        } else {
            self.html(app, status, |screen, _| {
                ui::render_error(screen, status, retry_after, !app.signup_enabled)
                    .map_err(WebError::internal)
            })?
        };
        if let Some(wait) = retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(wait));
        }
        Ok(response)
    }
}

fn accepts_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .filter_map(|range| range.split(';').next())
                .any(|range| range.trim().eq_ignore_ascii_case("application/json"))
        })
}

fn public_origin_matches(origin: &str, headers: &HeaderMap) -> bool {
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    let Some(authority) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<axum::http::uri::Authority>().ok())
    else {
        return false;
    };
    let host = authority.host().trim_matches(['[', ']']);
    url.port_or_known_default() == Some(authority.port_u16().unwrap_or(443))
        && url
            .host_str()
            .is_some_and(|expected| expected.trim_matches(['[', ']']).eq_ignore_ascii_case(host))
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, WebError> + Send + 'static,
) -> Result<T, WebError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(WebError::internal)?
}

/// Check a password or a code, a few at a time: each check takes memory, and `work` reads
/// the limit of attempts once the previous ones are counted.
pub(super) async fn check_credentials<T: Send + 'static>(
    app: &App,
    work: impl FnOnce() -> Result<T, WebError> + Send + 'static,
) -> Result<T, WebError> {
    let place = Arc::clone(&app.credential_checks)
        .acquire_owned()
        .await
        .map_err(WebError::internal)?;
    // The work goes on when the visitor leaves: it keeps its place until it ends.
    blocking(move || {
        let _place = place;
        work()
    })
    .await
}

pub(super) fn form_or_default<T: Default>(
    form: Result<Form<T>, FormRejection>,
) -> Result<T, WebError> {
    match form {
        Ok(Form(form)) => Ok(form),
        Err(error) if error.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE => Ok(T::default()),
        Err(error) => Err(WebError(error.status())),
    }
}

async fn not_found(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, WebError> {
    View::new(&app, &headers)?.error(&app, StatusCode::NOT_FOUND, None)
}

async fn login(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    if setup::code(&app)?.is_some() {
        return view.redirect(&app, StatusCode::FOUND, "/setup");
    }
    let notice = if view.session.take("account_deleted").is_some() {
        view.text(
            "Votre compte a été supprimé.",
            "Your account has been deleted.",
        )
    } else if view.session.take("account_created").is_some() {
        view.text(
            "Compte créé. Connectez-vous avec votre adresse e-mail et votre mot de passe.",
            "Account created. Sign in with your email address and password.",
        )
    } else {
        ""
    };
    login_page(&app, view, StatusCode::OK, "", notice)
}

pub(super) fn login_page(
    app: &App,
    view: View,
    status: StatusCode,
    email: &str,
    notice: &str,
) -> Result<Response, WebError> {
    let providers: Vec<_> = app
        .federation
        .providers()
        .map(|provider| ProviderButton {
            name: provider.name.to_owned(),
            label: provider.label.to_owned(),
            href: format!("{}/login/oidc/{}", app.public_url, provider.name),
        })
        .collect();
    view.html(app, status, |screen, session| {
        ui::render_login(
            screen,
            LoginFields {
                csrf: session.csrf()?,
                email,
                notice,
                email_mode: app.shared_password.is_none(),
                failed: status == StatusCode::UNAUTHORIZED,
                recovery: app.email_accounts.is_some(),
                signup: app.signup_enabled,
                local_enabled: app.federation.local_enabled(),
                proxy_enabled: app.federation.proxy_enabled(),
                providers: &providers,
            },
        )
        .map_err(WebError::internal)
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LoginForm {
    csrf: String,
    email: String,
    password: String,
}

async fn login_post(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<LoginForm>, FormRejection>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    if !app.federation.local_enabled() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    if setup::code(&app)?.is_some() {
        return view.redirect(&app, StatusCode::FOUND, "/setup");
    }
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let ip = app.request_ip(peer, &headers);
    let email = form.email.clone();
    let worker = Arc::clone(&app);
    let outcome = check_credentials(&app, move || {
        let mode = worker.shared_password.as_deref().map_or(
            LoginMode::Email {
                dummy_hash: &worker.dummy_hash,
                session_seconds: worker.session_seconds,
            },
            |password| LoginMode::SharedPassword { password },
        );
        LocalAuth::new(
            &worker.accounts,
            &worker.sessions,
            &worker.secrets,
            &worker.limiter,
            mode,
        )
        .sign_in(&ip, &form.email, &form.password, epoch_seconds())
        .map_err(WebError::internal)
    })
    .await?;
    match outcome {
        LoginOutcome::Refused => login_page(&app, view, StatusCode::UNAUTHORIZED, &email, ""),
        LoginOutcome::Throttled { retry_after } => {
            view.error(&app, StatusCode::TOO_MANY_REQUESTS, Some(retry_after))
        }
        LoginOutcome::Challenge { challenge } => {
            view.session.begin_challenge(challenge);
            view.redirect(&app, StatusCode::FOUND, "/login/totp")
        }
        LoginOutcome::Authenticated { sid, .. } => {
            view.session.open(sid);
            resume_signed_in(&app, view)
        }
    }
}

async fn verify(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    if !app.federation.local_enabled() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    if app.shared_password.is_some() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    let challenge = view.session.challenge().unwrap_or_default().to_owned();
    let valid = if challenge.is_empty() {
        false
    } else {
        let worker = Arc::clone(&app);
        blocking(move || {
            let account = worker
                .sessions
                .challenge_account(&challenge, epoch_seconds())
                .map_err(WebError::internal)?;
            if let Some(account) = account
                && worker
                    .accounts
                    .user(&account)
                    .map_err(WebError::internal)?
                    .is_some()
            {
                return Ok(true);
            }
            worker
                .sessions
                .end_challenge(&challenge)
                .map_err(WebError::internal)?;
            Ok(false)
        })
        .await?
    };
    if !valid {
        view.session.take("challenge");
        return view.redirect(&app, StatusCode::FOUND, "/login");
    }
    verify_page(&app, view, false)
}

fn verify_page(app: &App, view: View, failed: bool) -> Result<Response, WebError> {
    let status = if failed {
        StatusCode::UNAUTHORIZED
    } else {
        StatusCode::OK
    };
    view.html(app, status, |screen, session| {
        ui::render_verify(screen, session.csrf()?, failed).map_err(WebError::internal)
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CodeForm {
    csrf: String,
    code: String,
}

async fn verify_post(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<CodeForm>, FormRejection>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    if !app.federation.local_enabled() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    if app.shared_password.is_some() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let challenge = view.session.challenge().unwrap_or_default().to_owned();
    let ip = app.request_ip(peer, &headers);
    let worker = Arc::clone(&app);
    let outcome = check_credentials(&app, move || {
        ChallengeAuth::new(
            &worker.accounts,
            &worker.sessions,
            &worker.secrets,
            &worker.limiter,
            worker.session_seconds,
        )
        .complete(&ip, &challenge, &form.code, epoch_seconds())
        .map_err(WebError::internal)
    })
    .await?;
    match outcome {
        ChallengeOutcome::Expired
        | ChallengeOutcome::Rejected {
            challenge_active: false,
            ..
        } => {
            view.session.take("challenge");
            view.redirect(&app, StatusCode::FOUND, "/login")
        }
        ChallengeOutcome::Blocked { retry_after, .. } => {
            view.error(&app, StatusCode::TOO_MANY_REQUESTS, Some(retry_after))
        }
        ChallengeOutcome::Rejected {
            challenge_active: true,
            ..
        } => verify_page(&app, view, true),
        ChallengeOutcome::Authenticated { session_id, .. } => {
            view.session.open(session_id);
            resume_signed_in(&app, view)
        }
    }
}

async fn logout(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    form: Result<Form<CodeForm>, FormRejection>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    if view.principal(&app).await?.is_none() {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    }
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let sid = view.session.sid().unwrap_or_default().to_owned();
    let worker = Arc::clone(&app);
    blocking(move || {
        worker
            .sessions
            .end_session(&sid)
            .map_err(WebError::internal)
    })
    .await?;
    view.session.clear();
    view.signed_out(&app, StatusCode::FOUND)
}

pub(super) fn resume_signed_in(app: &App, view: View) -> Result<Response, WebError> {
    let destination = if app.reader.is_some() && view.session.get("web_claim").is_some() {
        "/claim"
    } else {
        "/"
    };
    view.redirect(app, StatusCode::FOUND, destination)
}
