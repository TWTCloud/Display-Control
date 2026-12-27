// SPDX-License-Identifier: AGPL-3.0-only

use std::net::SocketAddr;
use std::sync::Arc;

use askama::Template;
use axum::Router;
use axum::extract::{ConnectInfo, Form, Path, RawQuery, State, rejection::FormRejection};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;

use crate::auth::federation::{
    BrowserOutcome, BrowserStart, FederationError, OIDC_COOKIE, OIDC_COOKIE_MAX_AGE,
};
use crate::auth::manage::ManageAuth;
use crate::auth::ui::{AccessCopy, Locale, Page};

use super::access::{View, check_credentials, form_or_default, login_page, resume_signed_in};
use super::session::secure_response;
use super::{App, WebError, epoch_seconds};

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/login/oidc/{provider}", get(start))
        .route("/login/oidc/{provider}/callback", get(callback))
        .route("/login/proxy", post(proxy))
        .route("/account/identity/confirm", post(confirm))
        .route("/account/identity/link/{provider}", post(link))
        .route("/account/identity/proxy", post(link_proxy))
}

async fn start(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(provider): Path<String>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    if !view.on_public_origin()
        && app
            .federation
            .providers()
            .any(|entry| entry.name == provider)
    {
        return navigate(
            &app,
            &view,
            &format!("{}/login/oidc/{provider}", app.public_url),
        );
    }
    let ip = app.request_ip(peer, &headers);
    match app.federation.begin_sign_in(&provider, &ip).await {
        Ok(start) => redirect(&app, &view, start),
        Err(error) => failed(&app, view, error),
    }
}

async fn callback(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(provider): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    if !view.on_public_origin() {
        return failed(&app, view, FederationError::Invalid);
    }
    let data = query
        .as_deref()
        .filter(|query| query.len() <= 16 * 1024)
        .unwrap_or_default();
    let received = browser_cookie(&headers);
    let mut response = match app
        .federation
        .finish(
            &provider,
            received,
            data,
            view.session.sid(),
            app.session_seconds,
        )
        .await
    {
        Ok(BrowserOutcome::SignedIn { sid }) => {
            view.session.open(sid);
            resume_signed_in(&app, view)
        }
        Ok(BrowserOutcome::Linked | BrowserOutcome::Confirmed) => {
            view.redirect(&app, StatusCode::SEE_OTHER, "/account")
        }
        Err(error) => failed(&app, view, error),
    }?;
    set_browser_cookie(response.headers_mut(), "", 0)?;
    Ok(response)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ProofForm {
    csrf: String,
    password: String,
    code: String,
}

async fn proxy(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<ProofForm>, FormRejection>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    if !app.federation.proxy_enabled() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    if !view.session.csrf_valid(&form_or_default(form)?.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    match app
        .federation
        .proxy_sign_in(peer.ip(), &headers, view.session.sid(), app.session_seconds)
        .await
    {
        Ok(Some(sid)) => {
            view.session.open(sid);
            resume_signed_in(&app, view)
        }
        Ok(None) => failed(&app, view, FederationError::Denied),
        Err(error) => failed(&app, view, error),
    }
}

async fn confirm(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<ProofForm>, FormRejection>,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    if !view.on_public_origin() {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    if !view.session.csrf_valid(&form_or_default(form)?.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let Some(sid) = view.session.sid() else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let ip = app.request_ip(peer, &headers);
    match app.federation.begin_confirmation(sid, &ip).await {
        Ok(start) => follow_provider(&app, view, start),
        Err(error) => failed(&app, view, error),
    }
}

async fn link(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(provider): Path<String>,
    form: Result<Form<ProofForm>, FormRejection>,
) -> Result<Response, WebError> {
    prove_link(app, peer, headers, Some(provider), form_or_default(form)?).await
}

async fn link_proxy(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<ProofForm>, FormRejection>,
) -> Result<Response, WebError> {
    prove_link(app, peer, headers, None, form_or_default(form)?).await
}

async fn prove_link(
    app: Arc<App>,
    peer: SocketAddr,
    headers: HeaderMap,
    provider: Option<String>,
    form: ProofForm,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    if let Some(name) = provider.as_deref() {
        if !view.on_public_origin() {
            return view.error(&app, StatusCode::FORBIDDEN, None);
        }
        if !app.federation.providers().any(|entry| entry.name == name) {
            return view.error(&app, StatusCode::NOT_FOUND, None);
        }
    } else if !app.federation.proxy_enabled() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    let Some(principal) = view.principal(&app).await? else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    let Some(sid) = view.session.sid() else {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/login");
    };
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let ip = app.request_ip(peer, &headers);
    let wait = app.limiter.retry_after(&ip, None);
    if wait > 0 {
        return view.error(&app, StatusCode::TOO_MANY_REQUESTS, Some(wait));
    }
    let visitor = ip.clone();
    let application = Arc::clone(&app);
    let prove_local = move || async move {
        if form.password.is_empty() {
            return Ok(false);
        }
        let worker = Arc::clone(&application);
        check_credentials(&application, move || {
            if worker.limiter.retry_after(&ip, None) > 0 {
                return Ok(false);
            }
            let proven = ManageAuth::new(
                &worker.accounts,
                &worker.sessions,
                &worker.secrets,
                &worker.disclosures,
            )
            .verify_link_proof(
                &principal.account,
                &form.password,
                &form.code,
                epoch_seconds(),
            )
            .map_err(WebError::internal)?;
            if !proven {
                worker.limiter.record_failure(&ip, None);
            }
            Ok(proven)
        })
        .await
        .map_err(|_| FederationError::Storage)
    };
    if let Some(provider) = provider {
        match app
            .federation
            .begin_link(&provider, sid, &visitor, prove_local)
            .await
        {
            Ok(start) => follow_provider(&app, view, start),
            Err(error) => failed(&app, view, error),
        }
    } else {
        let assertion = match app.federation.prepare_proxy_link(peer.ip(), &headers).await {
            Ok(assertion) => assertion,
            Err(error) => return failed(&app, view, error),
        };
        match assertion.link(sid, prove_local).await {
            Ok(()) => view.redirect(&app, StatusCode::SEE_OTHER, "/account"),
            Err(error) => failed(&app, view, error),
        }
    }
}

fn browser_cookie(headers: &HeaderMap) -> Option<&str> {
    let mut cookies = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|value| value.trim().split_once('='))
        .filter_map(|(name, token)| (name == OIDC_COOKIE).then_some(token));
    let first = cookies.next()?;
    if cookies.next().is_some() {
        None
    } else {
        Some(first)
    }
}

fn set_browser_cookie(headers: &mut HeaderMap, token: &str, age: u64) -> Result<(), WebError> {
    let value = HeaderValue::from_str(&format!(
        "{OIDC_COOKIE}={token}; Max-Age={age}; Secure; HttpOnly; SameSite=Lax; Path=/"
    ))
    .map_err(WebError::internal)?;
    headers.append(header::SET_COOKIE, value);
    Ok(())
}

fn redirect(app: &App, view: &View, start: BrowserStart) -> Result<Response, WebError> {
    let mut response = navigate(app, view, &start.authorization_url)?;
    set_browser_cookie(
        response.headers_mut(),
        &start.browser_token,
        OIDC_COOKIE_MAX_AGE,
    )?;
    Ok(response)
}

fn navigate(app: &App, view: &View, destination: &str) -> Result<Response, WebError> {
    let location = HeaderValue::from_str(destination).map_err(WebError::internal)?;
    let mut response = (StatusCode::FOUND, [(header::LOCATION, location)]).into_response();
    secure_response(&mut response, None)?;
    view.session.apply(app, &mut response)?;
    Ok(response)
}

const FORWARD_FR: AccessCopy = AccessCopy {
    title: "Confirmation de l’identité",
    eyebrow: "Compte",
    headline_top: "Confirmez votre identité",
    headline_bottom: "",
    intro: "Continuez chez votre fournisseur d’identité.",
    card_title: "",
    submit: "Continuer vers le fournisseur",
    status: "",
};
const FORWARD_EN: AccessCopy = AccessCopy {
    title: "Confirm your identity",
    eyebrow: "Account",
    headline_top: "Confirm your identity",
    headline_bottom: "",
    intro: "Continue to your identity provider.",
    card_title: "",
    submit: "Continue to the provider",
    status: "",
};

#[derive(Template)]
#[template(path = "accounts/identity_forward.html")]
struct Forward<'a> {
    page: Page<'a>,
    url: &'a str,
}

fn follow_provider(app: &App, view: View, start: BrowserStart) -> Result<Response, WebError> {
    view.tell_version();
    // The local proof form stays same-origin. A separate document opens the provider.
    let mut response = view.html(app, StatusCode::OK, |screen, _| {
        let copy = match screen.locale {
            Locale::French => &FORWARD_FR,
            Locale::English => &FORWARD_EN,
        };
        Forward {
            page: Page::new(screen, copy, "", "", "", ""),
            url: &start.authorization_url,
        }
        .render()
        .map_err(WebError::internal)
    })?;
    set_browser_cookie(
        response.headers_mut(),
        &start.browser_token,
        OIDC_COOKIE_MAX_AGE,
    )?;
    Ok(response)
}

fn failed(app: &App, view: View, error: FederationError) -> Result<Response, WebError> {
    let (status, fr, en) = match error {
        FederationError::UnknownProvider => (
            StatusCode::NOT_FOUND,
            "Fournisseur indisponible.",
            "The identity provider is unavailable.",
        ),
        FederationError::Expired | FederationError::Invalid | FederationError::SessionMismatch => (
            StatusCode::BAD_REQUEST,
            "La demande de connexion est invalide ou a expiré.",
            "The sign-in request is invalid or has expired.",
        ),
        FederationError::UnknownIdentity => (
            StatusCode::FORBIDDEN,
            "Aucun compte TWT Cast n’est lié à cette identité.",
            "No TWT Cast account is linked to this identity.",
        ),
        FederationError::LinkRequired => (
            StatusCode::FORBIDDEN,
            "Connectez-vous à votre compte puis liez ce fournisseur depuis Compte.",
            "Sign in to your account and link this provider under Account.",
        ),
        FederationError::IdentityTaken => (
            StatusCode::CONFLICT,
            "Cette identité est déjà liée à un compte.",
            "This identity is already linked to an account.",
        ),
        FederationError::NotConfirmed => (
            StatusCode::FORBIDDEN,
            "Confirmez votre identité avant de continuer.",
            "Confirm your identity to continue.",
        ),
        FederationError::Denied => (
            StatusCode::FORBIDDEN,
            "Le fournisseur a refusé la connexion.",
            "The provider denied sign-in.",
        ),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Le service de connexion est momentanément indisponible.",
            "Sign-in is temporarily unavailable.",
        ),
    };
    let message = view.text(fr, en);
    login_page(app, view, status, "", message)
}
