// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::LazyLock;

use askama::Template;
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use qrcode::{EcLevel, QrCode, render::svg};

const FONT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../display_control/fonts/hanken-grotesk-latin-wght-normal.woff2"
));

/// The kiosk loads its pages without a server, so the font travels inside the page.
pub(crate) static FONT_CSS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "@font-face{{font-family:\"Hanken Grotesk\";font-weight:100 900;\
         src:url(data:font/woff2;base64,{}) format(\"woff2\")}}\n",
        STANDARD.encode(FONT)
    )
});

static SCREEN_CSS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{}{}",
        *FONT_CSS,
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../display_control/screens.css"
        ))
    )
});

#[derive(Clone, Copy, Default)]
pub enum Locale {
    #[default]
    French,
    English,
}

impl Locale {
    pub fn from_accept_language(value: &str) -> Self {
        value
            .split(',')
            .filter_map(|item| {
                let (language, weight) = item.trim().split_once(';').unwrap_or((item.trim(), ""));
                let primary = language.split('-').next()?;
                let locale = if primary.eq_ignore_ascii_case("fr") {
                    Self::French
                } else if primary.eq_ignore_ascii_case("en") {
                    Self::English
                } else {
                    return None;
                };
                let weight: f32 = if weight.is_empty() {
                    1.0
                } else {
                    weight.trim().strip_prefix("q=")?.parse().ok()?
                };
                (weight > 0.0 && weight <= 1.0).then_some((locale, weight))
            })
            .fold(None, |best, candidate| match best {
                Some((_, weight)) if weight >= candidate.1 => best,
                _ => Some(candidate),
            })
            .map_or_else(Self::default, |(locale, _)| locale)
    }

    pub fn text<T>(self, french: T, english: T) -> T {
        match self {
            Self::French => french,
            Self::English => english,
        }
    }

    pub fn age(self, seconds: i64) -> String {
        if seconds < 60 {
            self.text("moins d’une minute", "less than a minute")
                .to_owned()
        } else if seconds < 3_600 {
            format!("{} min", seconds / 60)
        } else if seconds < 86_400 {
            format!("{} h", seconds / 3_600)
        } else {
            format!("{} {}", seconds / 86_400, self.text("j", "d"))
        }
    }
}

#[derive(Clone, Copy)]
pub struct Screen<'a> {
    pub locale: Locale,
    pub nonce: &'a str,
    pub timezone: &'a str,
    /// Set only when the visitor has an open session: the other pages never tell the version.
    pub version: Option<&'a str>,
    pub low_power: bool,
}

pub struct LoginFields<'a> {
    pub csrf: &'a str,
    pub email: &'a str,
    pub notice: &'a str,
    pub email_mode: bool,
    pub failed: bool,
    pub recovery: bool,
    pub signup: bool,
    pub local_enabled: bool,
    pub proxy_enabled: bool,
    pub providers: &'a [ProviderButton],
}

pub struct ProviderButton {
    pub name: String,
    pub label: String,
    pub href: String,
}

pub struct SetupFields<'a> {
    pub csrf: &'a str,
    pub email: &'a str,
    pub local_code: Option<&'a str>,
    pub failure: &'a str,
}

pub(crate) struct AccessCopy {
    pub(crate) title: &'static str,
    pub(crate) eyebrow: &'static str,
    pub(crate) headline_top: &'static str,
    pub(crate) headline_bottom: &'static str,
    pub(crate) intro: &'static str,
    pub(crate) card_title: &'static str,
    pub(crate) submit: &'static str,
    pub(crate) status: &'static str,
}

struct Labels {
    email: &'static str,
    password: &'static str,
    no_account: &'static str,
    forgot_password: &'static str,
    create_account: &'static str,
    verify_code: &'static str,
    verify_note: &'static str,
    verify_failure: &'static str,
    code: &'static str,
    read_code: &'static str,
    code_location: &'static str,
    choose_details: &'static str,
    details: &'static str,
    initial_password: &'static str,
    confirm_password: &'static str,
    back_to_code: &'static str,
    setup_note: [&'static str; 2],
    login_note: [&'static str; 2],
    login_failure: [&'static str; 2],
}

struct Catalogue {
    lang: &'static str,
    login: AccessCopy,
    verify: AccessCopy,
    setup: AccessCopy,
    labels: Labels,
}

const FRENCH: Catalogue = Catalogue {
    lang: "fr",
    login: AccessCopy {
        title: "Connexion",
        eyebrow: "Bienvenue",
        headline_top: "Accédez à",
        headline_bottom: "votre contrôleur.",
        intro: "Pilotez le contenu et l’alimentation de vos écrans depuis un seul endroit.",
        card_title: "Connexion",
        submit: "Se connecter",
        status: "",
    },
    verify: AccessCopy {
        title: "Vérification",
        eyebrow: "Vérification en deux étapes",
        headline_top: "Confirmez",
        headline_bottom: "votre identité.",
        intro: "Une protection supplémentaire pour votre compte.",
        card_title: "Code de vérification",
        submit: "Valider",
        status: "",
    },
    setup: AccessCopy {
        title: "Première installation",
        eyebrow: "Première installation",
        headline_top: "Créons",
        headline_bottom: "votre compte.",
        intro: "Le compte administrateur protège l’accès à vos écrans.",
        card_title: "Compte administrateur",
        submit: "Créer le compte",
        status: "Configuration initiale",
    },
    labels: Labels {
        email: "Adresse e-mail",
        password: "Mot de passe",
        no_account: "Vous n’avez pas encore de compte ?",
        forgot_password: "Mot de passe oublié ?",
        create_account: "Créer un compte",
        verify_code: "Code de vérification",
        verify_note: "Saisissez le code de votre application ou un code de secours.",
        verify_failure: "Code incorrect. Veuillez réessayer avec le code actuel.",
        code: "Code d’installation",
        read_code: "Relevez le code d’installation",
        code_location: "Il s’affiche sur l’écran du contrôleur, ou dans le fichier setup.code de son dossier de données.",
        choose_details: "Choisissez vos identifiants",
        details: "Une adresse e-mail et un mot de passe d’au moins 12 caractères.",
        initial_password: "Mot de passe (12 caractères minimum)",
        confirm_password: "Confirmer le mot de passe",
        back_to_code: "← Retour au code d’installation",
        setup_note: [
            "Saisissez le code affiché sur l’écran du contrôleur.",
            "Le code d’installation est déjà renseigné.",
        ],
        login_note: [
            "Saisissez le mot de passe du contrôleur pour continuer.",
            "Saisissez votre adresse e-mail et votre mot de passe pour continuer.",
        ],
        login_failure: [
            "Mot de passe incorrect. Veuillez réessayer.",
            "Adresse e-mail ou mot de passe incorrect. Veuillez réessayer.",
        ],
    },
};

const ENGLISH: Catalogue = Catalogue {
    lang: "en",
    login: AccessCopy {
        title: "Sign in",
        eyebrow: "Welcome",
        headline_top: "Sign in to",
        headline_bottom: "your controller.",
        intro: "Manage what your screens show and when they are on, all in one place.",
        card_title: "Sign in",
        submit: "Sign in",
        status: "",
    },
    verify: AccessCopy {
        title: "Verification",
        eyebrow: "Two-step verification",
        headline_top: "Confirm",
        headline_bottom: "your identity.",
        intro: "An extra layer of protection for your account.",
        card_title: "Verification code",
        submit: "Verify",
        status: "",
    },
    setup: AccessCopy {
        title: "First-time setup",
        eyebrow: "First-time setup",
        headline_top: "Create",
        headline_bottom: "your account.",
        intro: "The administrator account protects access to your screens.",
        card_title: "Administrator account",
        submit: "Create the account",
        status: "Initial setup",
    },
    labels: Labels {
        email: "Email address",
        password: "Password",
        no_account: "Don’t have an account yet?",
        forgot_password: "Forgot your password?",
        create_account: "Create an account",
        verify_code: "Verification code",
        verify_note: "Enter the code from your authenticator app or a recovery code.",
        verify_failure: "Incorrect code. Try again with the current code.",
        code: "Setup code",
        read_code: "Find the setup code",
        code_location: "It appears on the controller screen or in the setup.code file in its data directory.",
        choose_details: "Choose your sign-in details",
        details: "Use an email address and a password of at least 12 characters.",
        initial_password: "Password (at least 12 characters)",
        confirm_password: "Confirm password",
        back_to_code: "← Back to the setup code",
        setup_note: [
            "Enter the code shown on the controller screen.",
            "The setup code is already filled in.",
        ],
        login_note: [
            "Enter the controller password to continue.",
            "Enter your email address and password to continue.",
        ],
        login_failure: [
            "Incorrect password. Try again.",
            "Incorrect email address or password. Try again.",
        ],
    },
};

fn catalogue(locale: Locale) -> &'static Catalogue {
    match locale {
        Locale::French => &FRENCH,
        Locale::English => &ENGLISH,
    }
}

pub(crate) struct Page<'a> {
    pub(crate) screen: Screen<'a>,
    pub(crate) locale: &'static str,
    pub(crate) text: &'static AccessCopy,
    pub(crate) css: &'static str,
    pub(crate) action: &'static str,
    pub(crate) csrf: &'a str,
    pub(crate) notice: &'a str,
    pub(crate) failure: &'a str,
    pub(crate) show_clock: bool,
    pub(crate) show_status: bool,
    /// Shown by a display itself, not in the browser of a person.
    pub(crate) on_display: bool,
    pub(crate) tone: &'static str,
    pub(crate) has_nav: bool,
    pub(crate) show_form: bool,
    pub(crate) state: &'static str,
    pub(crate) identity: &'a str,
}

impl<'a> Page<'a> {
    pub(crate) fn new(
        screen: Screen<'a>,
        text: &'static AccessCopy,
        action: &'static str,
        csrf: &'a str,
        notice: &'a str,
        failure: &'a str,
    ) -> Self {
        Self {
            screen,
            locale: catalogue(screen.locale).lang,
            text,
            css: &SCREEN_CSS,
            action,
            csrf,
            notice,
            failure,
            show_clock: false,
            show_status: !text.status.is_empty(),
            on_display: false,
            tone: "neutral",
            has_nav: false,
            show_form: true,
            state: "web",
            identity: "",
        }
    }
}

#[derive(Template)]
#[template(path = "accounts/login.html")]
struct LoginTemplate<'a> {
    page: Page<'a>,
    labels: &'static Labels,
    note: &'static str,
    fields: LoginFields<'a>,
}

pub fn render_login(screen: Screen<'_>, fields: LoginFields<'_>) -> Result<String, askama::Error> {
    let copy = catalogue(screen.locale);
    let mode = usize::from(fields.email_mode);
    let failure = if fields.failed {
        copy.labels.login_failure[mode]
    } else {
        ""
    };
    let mut page = Page::new(
        screen,
        &copy.login,
        "/login",
        fields.csrf,
        fields.notice,
        failure,
    );
    page.show_form = fields.local_enabled;
    let note = if fields.local_enabled {
        copy.labels.login_note[mode]
    } else {
        ""
    };
    LoginTemplate {
        page,
        labels: &copy.labels,
        note,
        fields,
    }
    .render()
}

#[derive(Template)]
#[template(path = "accounts/verify.html")]
struct VerifyTemplate<'a> {
    page: Page<'a>,
    label: &'static str,
    note: &'static str,
}

pub fn render_verify(
    screen: Screen<'_>,
    csrf: &str,
    failed: bool,
) -> Result<String, askama::Error> {
    let copy = catalogue(screen.locale);
    let failure = if failed {
        copy.labels.verify_failure
    } else {
        ""
    };
    VerifyTemplate {
        page: Page::new(screen, &copy.verify, "/login/totp", csrf, "", failure),
        label: copy.labels.verify_code,
        note: copy.labels.verify_note,
    }
    .render()
}

#[derive(Template)]
#[template(path = "accounts/setup.html")]
struct SetupTemplate<'a> {
    page: Page<'a>,
    labels: &'static Labels,
    note: &'static str,
    fields: SetupFields<'a>,
}

pub fn render_setup(screen: Screen<'_>, fields: SetupFields<'_>) -> Result<String, askama::Error> {
    let copy = catalogue(screen.locale);
    SetupTemplate {
        page: Page::new(
            screen,
            &copy.setup,
            "/setup",
            fields.csrf,
            "",
            fields.failure,
        ),
        labels: &copy.labels,
        note: copy.labels.setup_note[usize::from(fields.local_code.is_some())],
        fields,
    }
    .render()
}

const SETUP_SCREEN: AccessCopy = AccessCopy {
    title: "Première installation",
    eyebrow: "",
    headline_top: "",
    headline_bottom: "",
    intro: "",
    card_title: "",
    submit: "",
    status: "En attente de configuration",
};

const ENGLISH_SETUP_SCREEN: AccessCopy = AccessCopy {
    title: "First-time setup",
    status: "Waiting for setup",
    ..SETUP_SCREEN
};

#[derive(Template)]
#[template(path = "accounts/setup_screen.html")]
struct SetupScreenTemplate<'a> {
    page: Page<'a>,
    address: &'a str,
    code: &'a str,
    qr: Option<&'a str>,
}

pub fn qr_data_uri(value: &str, scale: u32) -> Result<String, qrcode::types::QrError> {
    let svg = QrCode::with_error_correction_level(value.as_bytes(), EcLevel::M)?
        .render::<svg::Color<'_>>()
        .module_dimensions(scale, scale)
        .build();
    Ok(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(svg)
    ))
}

pub fn render_setup_screen(
    screen: Screen<'_>,
    address: &str,
    code: &str,
    qr: Option<&str>,
) -> Result<String, askama::Error> {
    let text = match screen.locale {
        Locale::French => &SETUP_SCREEN,
        Locale::English => &ENGLISH_SETUP_SCREEN,
    };
    let mut page = Page::new(screen, text, "", "", "", "");
    page.show_clock = true;
    page.on_display = true;
    SetupScreenTemplate {
        page,
        address,
        code,
        qr,
    }
    .render()
}

const ERROR: AccessCopy = AccessCopy {
    title: "Erreur",
    status: "Contrôleur actif",
    ..SETUP_SCREEN
};
const ENGLISH_ERROR: AccessCopy = AccessCopy {
    title: "Error",
    status: "Controller active",
    ..ERROR
};

#[derive(Template)]
#[template(path = "accounts/error.html")]
struct ErrorTemplate<'a> {
    page: Page<'a>,
    heading: &'static str,
    message: &'a str,
}

pub fn error_text(locale: Locale, status: StatusCode, wait: Option<u64>) -> (&'static str, String) {
    match wait {
        Some(wait) => (
            locale.text("Trop de tentatives", "Too many attempts"),
            format!(
                "{}{wait} s.",
                locale.text("Veuillez réessayer dans ", "Try again in ")
            ),
        ),
        None => {
            let (heading, message) = match status {
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => (
                    locale.text("Page introuvable", "Page not found"),
                    locale.text(
                        "Cette page n’existe pas ou n’est plus disponible.",
                        "This page does not exist or is no longer available.",
                    ),
                ),
                StatusCode::FORBIDDEN => (
                    locale.text("Session expirée", "Session expired"),
                    locale.text(
                        "Votre session a expiré. Rechargez la page, puis réessayez.",
                        "Your session has expired. Reload the page and try again.",
                    ),
                ),
                _ => (
                    locale.text("Une erreur est survenue", "An error occurred"),
                    locale.text(
                        "L’opération n’a pas pu aboutir. Veuillez réessayer.",
                        "The operation could not be completed. Try again.",
                    ),
                ),
            };
            (heading, message.to_owned())
        }
    }
}

pub fn render_error(
    screen: Screen<'_>,
    status: StatusCode,
    wait: Option<u64>,
    show_status: bool,
) -> Result<String, askama::Error> {
    let (heading, message) = error_text(screen.locale, status, wait);
    let copy = match screen.locale {
        Locale::French => &ERROR,
        Locale::English => &ENGLISH_ERROR,
    };
    let mut page = Page::new(screen, copy, "", "", "", "");
    page.tone = "warning";
    page.show_clock = show_status;
    page.show_status = show_status;
    ErrorTemplate {
        page,
        heading,
        message: &message,
    }
    .render()
}
