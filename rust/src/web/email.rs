// SPDX-License-Identifier: AGPL-3.0-only

use std::net::SocketAddr;
use std::sync::Arc;

use askama::Template;
use axum::Router;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Form, State, rejection::FormRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;

use crate::auth::email_accounts::{EmailAccounts, EmailError, valid_email_token};
use crate::auth::ui::{AccessCopy, Locale, Page, Screen};
use crate::storage::accounts::{MIN_EMAIL_MODE_PASSWORD, normalize_email, password_problem};

use super::access::{View, check_credentials, form_or_default};
use super::{App, WebError, epoch_seconds, setup};

const MAX_FORM_BYTES: usize = 16 * 1024;

pub(super) fn router() -> Router<Arc<App>> {
    Router::new()
        .route(
            "/signup",
            get(|State(app), headers| show_form(app, headers, EmailForm::Signup)).post(
                |State(app), ConnectInfo(peer), headers, form| {
                    request_link(app, peer, headers, form, EmailForm::Signup)
                },
            ),
        )
        .route(
            "/join",
            get(|State(app), headers| show_form(app, headers, EmailForm::Join)).post(join),
        )
        .route(
            "/recover",
            get(|State(app), headers| show_form(app, headers, EmailForm::Recover)).post(
                |State(app), ConnectInfo(peer), headers, form| {
                    request_link(app, peer, headers, form, EmailForm::Recover)
                },
            ),
        )
        .route(
            "/recover/confirm",
            get(|State(app), headers| show_form(app, headers, EmailForm::Reset)).post(reset),
        )
        .layer(DefaultBodyLimit::max(MAX_FORM_BYTES))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EmailForm {
    Signup,
    Join,
    Recover,
    Reset,
}

impl EmailForm {
    fn service(self, app: &App) -> Option<Arc<EmailAccounts>> {
        app.email_accounts
            .as_ref()
            .filter(|_| app.signup_enabled || matches!(self, Self::Recover | Self::Reset))
            .cloned()
    }
}

async fn show_form(
    app: Arc<App>,
    headers: HeaderMap,
    kind: EmailForm,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    if kind.service(&app).is_none() {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    }
    if kind == EmailForm::Signup && view.principal(&app).await?.is_some() {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/");
    }
    form_page(&app, view, kind, StatusCode::OK, "", "")
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RequestForm {
    csrf: String,
    email: String,
    password: String,
}

async fn request_link(
    app: Arc<App>,
    peer: SocketAddr,
    headers: HeaderMap,
    form: Result<Form<RequestForm>, FormRejection>,
    kind: EmailForm,
) -> Result<Response, WebError> {
    let view = View::new(&app, &headers)?;
    let Some(service) = kind.service(&app) else {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    };
    let signup = kind == EmailForm::Signup;
    if signup && view.principal(&app).await?.is_some() {
        return view.redirect(&app, StatusCode::SEE_OTHER, "/");
    }
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let displayed_email = if signup {
        normalize_email(&form.email)
    } else {
        form.email.clone()
    };
    let ip = app.request_ip(peer, &headers);
    let locale = view.text(Locale::French, Locale::English);
    let outcome = check_credentials(&app, move || {
        Ok(if signup {
            service.request_signup(&form.email, &form.password, &ip, locale)
        } else {
            service.request_recovery(&form.email, &ip, locale)
        })
    })
    .await?;
    match outcome {
        Ok(()) => view.html(&app, StatusCode::ACCEPTED, |screen, _| {
            render_sent(screen).map_err(WebError::internal)
        }),
        Err(error @ (EmailError::InvalidEmail | EmailError::WeakPassword)) => {
            let failure = if error == EmailError::InvalidEmail {
                view.text("Adresse e-mail invalide.", "Invalid email address.")
            } else {
                view.text(
                    "Le mot de passe doit comporter au moins 12 caractères.",
                    "The password must contain at least 12 characters.",
                )
            };
            form_page(
                &app,
                view,
                kind,
                StatusCode::BAD_REQUEST,
                &displayed_email,
                failure,
            )
        }
        Err(error) => email_error(&app, view, error),
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ConfirmationForm {
    csrf: String,
    token: String,
    password: String,
    confirmation: String,
}

async fn join(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<ConfirmationForm>, FormRejection>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    let Some(service) = EmailForm::Join.service(&app) else {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let ip = app.request_ip(peer, &headers);
    let sent_token = form.token.clone();
    let worker = Arc::clone(&app);
    let outcome = check_credentials(&app, move || {
        let retry_after = worker.limiter.retry_after(&ip, None);
        if retry_after > 0 {
            return Ok(Err(EmailError::RateLimited { retry_after }));
        }
        match service.confirm_signup(&form.token, &form.password) {
            Ok(account) => worker
                .sessions
                .create_session(&account, worker.session_seconds, epoch_seconds())
                .map(Ok)
                .map_err(WebError::internal),
            Err(error) => {
                if error == EmailError::InvalidToken {
                    worker.limiter.record_failure(&ip, None);
                }
                Ok(Err(error))
            }
        }
    })
    .await?;
    match outcome {
        Ok(sid) => {
            view.session.open(sid);
            view.redirect(&app, StatusCode::SEE_OTHER, "/")
        }
        Err(EmailError::InvalidToken) => {
            let failure = view.text(
                "Le mot de passe ne correspond pas à l’inscription, ou le lien est invalide ou expiré.",
                "The password does not match your signup, or the link is invalid or has expired.",
            );
            form_page(
                &app,
                view,
                EmailForm::Join,
                StatusCode::BAD_REQUEST,
                &sent_token,
                failure,
            )
        }
        Err(error) => email_error(&app, view, error),
    }
}

async fn reset(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    form: Result<Form<ConfirmationForm>, FormRejection>,
) -> Result<Response, WebError> {
    let mut view = View::new(&app, &headers)?;
    let Some(service) = EmailForm::Reset.service(&app) else {
        return view.error(&app, StatusCode::NOT_FOUND, None);
    };
    let form = form_or_default(form)?;
    if !view.session.csrf_valid(&form.csrf) {
        return view.error(&app, StatusCode::FORBIDDEN, None);
    }
    let ip = app.request_ip(peer, &headers);
    if let Some(problem) = password_problem(&form.password, &form.confirmation) {
        let failure = setup::password_problem_text(&view, problem);
        return form_page(
            &app,
            view,
            EmailForm::Reset,
            StatusCode::BAD_REQUEST,
            &form.token,
            failure,
        );
    }
    let sent_token = form.token.clone();
    let worker = Arc::clone(&app);
    let outcome = check_credentials(&app, move || {
        let retry_after = worker.limiter.retry_after(&ip, None);
        if retry_after > 0 {
            return Ok(Err(EmailError::RateLimited { retry_after }));
        }
        let outcome = service.confirm_recovery(&form.token, &form.password);
        if outcome == Err(EmailError::InvalidToken) {
            worker.limiter.record_failure(&ip, None);
        }
        Ok(outcome)
    })
    .await?;
    match outcome {
        Ok(()) => {
            view.session.fresh();
            view.redirect(&app, StatusCode::SEE_OTHER, "/login")
        }
        Err(EmailError::InvalidEmail | EmailError::WeakPassword) => {
            let failure = view.text("Mot de passe invalide.", "Invalid password.");
            form_page(
                &app,
                view,
                EmailForm::Reset,
                StatusCode::BAD_REQUEST,
                &sent_token,
                failure,
            )
        }
        Err(error) => email_error(&app, view, error),
    }
}

fn form_page(
    app: &App,
    view: View,
    kind: EmailForm,
    status: StatusCode,
    value: &str,
    failure: &str,
) -> Result<Response, WebError> {
    view.html(app, status, |screen, session| {
        render_form(screen, kind, session.csrf()?, value, failure).map_err(WebError::internal)
    })
}

fn email_error(app: &App, view: View, error: EmailError) -> Result<Response, WebError> {
    let (status, heading, message) = match error {
        EmailError::RateLimited { retry_after } => {
            return view.error(app, StatusCode::TOO_MANY_REQUESTS, Some(retry_after));
        }
        EmailError::InvalidToken => (
            StatusCode::BAD_REQUEST,
            view.text("Lien invalide ou expiré", "Invalid or expired link"),
            view.text(
                "Ce lien ne peut plus être utilisé. Demandez un nouvel e-mail.",
                "This link can no longer be used. Request a new email.",
            ),
        ),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            view.text("Service indisponible", "Service unavailable"),
            view.text(
                "L’opération est indisponible. Veuillez réessayer plus tard.",
                "The operation is unavailable. Try again later.",
            ),
        ),
    };
    view.html(app, status, |screen, _| {
        render_error(screen, heading, message, !app.signup_enabled).map_err(WebError::internal)
    })
}

#[derive(Template)]
#[template(path = "accounts/signup.html")]
struct SignupPage<'a> {
    page: Page<'a>,
    note: &'static str,
    email: &'a str,
    minimum: usize,
}

#[derive(Template)]
#[template(path = "accounts/recover.html")]
struct RecoverPage<'a> {
    page: Page<'a>,
    note: &'static str,
    email: &'a str,
}

#[derive(Template)]
#[template(path = "accounts/email_confirm.html")]
struct ConfirmationPage<'a> {
    page: Page<'a>,
    note: &'static str,
    token: &'a str,
    token_id: &'static str,
    signup: bool,
    minimum: usize,
}

#[derive(Template)]
#[template(path = "accounts/email_sent.html")]
struct SentPage<'a> {
    page: Page<'a>,
}

#[derive(Template)]
#[template(path = "accounts/error.html")]
struct EmailErrorPage<'a> {
    page: Page<'a>,
    heading: &'static str,
    message: &'static str,
}

fn render_form(
    screen: Screen<'_>,
    kind: EmailForm,
    csrf: &str,
    value: &str,
    failure: &str,
) -> Result<String, askama::Error> {
    let locale = screen.locale;
    let minimum = MIN_EMAIL_MODE_PASSWORD;
    match kind {
        EmailForm::Signup => SignupPage {
            page: Page::new(
                screen,
                locale.text(&SIGNUP_FR, &SIGNUP_EN),
                "/signup",
                csrf,
                "",
                failure,
            ),
            note: locale.text(
                "Saisissez votre adresse e-mail et choisissez un mot de passe. \
                 Un lien reçu par e-mail activera votre compte.",
                "Enter your email address and choose a password. \
                 A link sent by email will activate your account.",
            ),
            email: value,
            minimum,
        }
        .render(),
        EmailForm::Recover => RecoverPage {
            page: Page::new(
                screen,
                locale.text(&RECOVER_FR, &RECOVER_EN),
                "/recover",
                csrf,
                "",
                failure,
            ),
            note: locale.text(
                "Saisissez votre adresse e-mail.",
                "Enter your email address.",
            ),
            email: value,
        }
        .render(),
        EmailForm::Join | EmailForm::Reset => {
            let signup = kind == EmailForm::Join;
            let (action, copy, note, token_id) = if signup {
                (
                    "/join",
                    locale.text(&JOIN_FR, &JOIN_EN),
                    locale.text(
                        "Le lien est personnel et utilisable une seule fois. \
                         Ressaisissez le mot de passe choisi à l’inscription.",
                        "This link is personal and can only be used once. \
                         Re-enter the password you chose when signing up.",
                    ),
                    "join-token",
                )
            } else {
                (
                    "/recover/confirm",
                    locale.text(&RESET_FR, &RESET_EN),
                    locale.text(
                        "Toutes les sessions ouvertes seront fermées.",
                        "All open sessions will be closed.",
                    ),
                    "recover-token",
                )
            };
            ConfirmationPage {
                page: Page::new(screen, copy, action, csrf, "", failure),
                note,
                token: if valid_email_token(value) { value } else { "" },
                token_id,
                signup,
                minimum,
            }
            .render()
        }
    }
}

fn render_sent(screen: Screen<'_>) -> Result<String, askama::Error> {
    SentPage {
        page: Page::new(
            screen,
            screen.locale.text(&SENT_FR, &SENT_EN),
            "",
            "",
            "",
            "",
        ),
    }
    .render()
}

fn render_error(
    screen: Screen<'_>,
    heading: &'static str,
    message: &'static str,
    show_status: bool,
) -> Result<String, askama::Error> {
    let mut page = Page::new(
        screen,
        screen.locale.text(&ERROR_FR, &ERROR_EN),
        "",
        "",
        "",
        "",
    );
    page.tone = "warning";
    page.show_clock = show_status;
    page.show_status = show_status;
    EmailErrorPage {
        page,
        heading,
        message,
    }
    .render()
}

const SIGNUP_FR: AccessCopy = AccessCopy {
    title: "Créer un compte",
    eyebrow: "Bienvenue",
    headline_top: "Créez",
    headline_bottom: "votre compte.",
    intro: "Votre espace pour piloter vos écrans.",
    card_title: "Votre compte",
    submit: "Créer le compte",
    status: "",
};

const SIGNUP_EN: AccessCopy = AccessCopy {
    title: "Create an account",
    eyebrow: "Welcome",
    headline_top: "Create",
    headline_bottom: "your account.",
    intro: "Your workspace for managing your displays.",
    card_title: "Your account",
    submit: "Create account",
    status: "",
};

const JOIN_FR: AccessCopy = AccessCopy {
    title: "Confirmez votre adresse",
    eyebrow: "Activation du compte",
    headline_top: "Confirmez",
    headline_bottom: "votre adresse.",
    intro: "Votre compte sera activé après cette confirmation.",
    card_title: "Confirmer mon adresse",
    submit: "Activer mon compte",
    status: "",
};

const JOIN_EN: AccessCopy = AccessCopy {
    title: "Confirm your address",
    eyebrow: "Account activation",
    headline_top: "Confirm",
    headline_bottom: "your address.",
    intro: "Your account will be activated after you confirm your address.",
    card_title: "Confirm my address",
    submit: "Activate my account",
    status: "",
};

const RECOVER_FR: AccessCopy = AccessCopy {
    title: "Mot de passe oublié",
    eyebrow: "Récupération du compte",
    headline_top: "Retrouvez",
    headline_bottom: "votre accès.",
    intro: "Recevez un lien pour choisir un nouveau mot de passe.",
    card_title: "Mot de passe oublié",
    submit: "Recevoir le lien",
    status: "",
};

const RECOVER_EN: AccessCopy = AccessCopy {
    title: "Forgot your password",
    eyebrow: "Account recovery",
    headline_top: "Regain",
    headline_bottom: "access to your account.",
    intro: "Receive a link to choose a new password.",
    card_title: "Forgot your password",
    submit: "Send me the link",
    status: "",
};

const RESET_FR: AccessCopy = AccessCopy {
    title: "Nouveau mot de passe",
    eyebrow: "Récupération du compte",
    headline_top: "Choisissez",
    headline_bottom: "un mot de passe.",
    intro: "Le second facteur restera actif sur votre compte.",
    card_title: "Nouveau mot de passe",
    submit: "Enregistrer le mot de passe",
    status: "",
};

const RESET_EN: AccessCopy = AccessCopy {
    title: "New password",
    eyebrow: "Account recovery",
    headline_top: "Choose",
    headline_bottom: "a password.",
    intro: "Your second factor will stay enabled on your account.",
    card_title: "New password",
    submit: "Save password",
    status: "",
};

const SENT_FR: AccessCopy = AccessCopy {
    title: "Consultez votre messagerie",
    eyebrow: "Vérification par e-mail",
    headline_top: "Consultez",
    headline_bottom: "votre messagerie.",
    intro: "Un lien personnel permet de poursuivre.",
    card_title: "Vérifiez votre messagerie",
    submit: "",
    status: "",
};

const SENT_EN: AccessCopy = AccessCopy {
    title: "Check your inbox",
    eyebrow: "Email verification",
    headline_top: "Check",
    headline_bottom: "your inbox.",
    intro: "Use your personal link to continue.",
    card_title: "Check your inbox",
    submit: "",
    status: "",
};

const ERROR_FR: AccessCopy = AccessCopy {
    title: "Erreur",
    eyebrow: "",
    headline_top: "",
    headline_bottom: "",
    intro: "",
    card_title: "",
    submit: "",
    status: "Contrôleur actif",
};

const ERROR_EN: AccessCopy = AccessCopy {
    title: "Error",
    status: "Controller active",
    ..ERROR_FR
};

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(locale: Locale) -> Screen<'static> {
        Screen {
            locale,
            nonce: "fixture-nonce",
            timezone: "UTC",
            version: None,
            low_power: false,
        }
    }

    #[test]
    fn re_rendering_confirmation_preserves_only_valid_tokens() {
        let token = "T".repeat(43);
        for (kind, id) in [
            (EmailForm::Join, "join-token"),
            (EmailForm::Reset, "recover-token"),
        ] {
            let valid = render_form(
                screen(Locale::French),
                kind,
                "csrf-fixture",
                &token,
                "Erreur",
            )
            .unwrap();
            assert!(valid.contains(&format!("<div hidden><label for=\"{id}\">")));
            assert!(valid.contains(&format!("name=\"token\" value=\"{token}\"")));
            assert!(valid.contains("history.replaceState(null, \"\", location.pathname)"));
            assert!(valid.contains("name=\"csrf\" value=\"csrf-fixture\""));
            let invalid = render_form(
                screen(Locale::French),
                kind,
                "csrf-fixture",
                "invalid-fixture",
                "Erreur",
            )
            .unwrap();
            assert!(invalid.contains("name=\"token\" value=\"\""));
            assert!(!invalid.contains("invalid-fixture"));
        }
    }

    #[test]
    fn accepted_pages_use_fixed_copy_in_both_languages() {
        let french = render_sent(screen(Locale::French)).unwrap();
        let english = render_sent(screen(Locale::English)).unwrap();
        assert!(french.contains("Si cette adresse peut être utilisée"));
        assert!(english.contains("If this address can be used"));
        for page in [french, english] {
            assert!(page.contains("href=\"/login\""));
            assert!(!page.contains("name=\"email\""));
            assert!(!page.contains("name=\"token\""));
        }
    }
}
