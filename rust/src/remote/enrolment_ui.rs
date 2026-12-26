// SPDX-License-Identifier: AGPL-3.0-only

use askama::Template;
use serde_json::{Value, json};

use crate::auth::ui::{AccessCopy, Locale, Page, Screen};

use super::{hub::Pending, protocol::normalize_code};

#[derive(Clone, Copy, Default)]
pub struct RemoteForm<'a> {
    pub code: &'a str,
    pub prefilled: bool,
    pub limit_reached: bool,
}

const TOKEN_FR: AccessCopy = AccessCopy {
    title: "Jeton d’enrôlement",
    eyebrow: "Écran distant",
    headline_top: "Ajoutez",
    headline_bottom: "un écran distant.",
    intro: "L’agent s’enrôle seul dès qu’il démarre avec ce jeton.",
    card_title: "Jeton d’enrôlement",
    submit: "",
    status: "",
};

const TOKEN_EN: AccessCopy = AccessCopy {
    title: "Enrolment token",
    eyebrow: "Remote display",
    headline_top: "Add a",
    headline_bottom: "remote display.",
    intro: "The agent enrols automatically when it starts with this token.",
    card_title: "Enrolment token",
    submit: "",
    status: "",
};

const CONFIRM_FR: AccessCopy = AccessCopy {
    title: "Confirmer l’écran",
    eyebrow: "Nouvel écran distant",
    headline_top: "Est-ce bien",
    headline_bottom: "votre écran ?",
    intro: "Vérifiez que ces informations correspondent à l’écran devant vous.",
    card_title: "Confirmer l’écran",
    submit: "Ajouter cet écran",
    status: "",
};

const CONFIRM_EN: AccessCopy = AccessCopy {
    title: "Confirm the display",
    eyebrow: "New remote display",
    headline_top: "Is this",
    headline_bottom: "your display?",
    intro: "Check that these details match the display in front of you.",
    card_title: "Confirm the display",
    submit: "Add this display",
    status: "",
};

#[derive(Template)]
#[template(path = "controller/remote_token.html")]
struct TokenTemplate<'a> {
    page: Page<'a>,
    public_url: &'a str,
    token: &'a str,
    lan_only: bool,
}

pub fn render_remote_token(
    screen: Screen<'_>,
    public_url: &str,
    token: &str,
    lan_only: bool,
) -> Result<String, askama::Error> {
    let copy = match screen.locale {
        Locale::French => &TOKEN_FR,
        Locale::English => &TOKEN_EN,
    };
    TokenTemplate {
        page: Page::new(screen, copy, "", "", "", ""),
        public_url,
        token,
        lan_only,
    }
    .render()
}

#[derive(Template)]
#[template(path = "controller/remote_confirm.html")]
struct ConfirmTemplate<'a> {
    page: Page<'a>,
    note: String,
    code: String,
}

fn computer(locale: Locale, pending: &Pending) -> &str {
    if pending.hostname.is_empty() {
        locale.text("inconnu", "unknown")
    } else {
        &pending.hostname
    }
}

fn age(locale: Locale, pending: &Pending, now: i64) -> String {
    locale.age(now.saturating_sub(pending.created_at))
}

/// What the confirmation page shows. Read by `console/src/pages/ajouter.tsx`.
pub fn describe_pending(locale: Locale, pending: &Pending, now: i64) -> Value {
    json!({
        "computer": computer(locale, pending),
        "output": pending.output,
        "address": pending.ip,
        "age": age(locale, pending, now),
    })
}

pub fn render_remote_confirm(
    screen: Screen<'_>,
    csrf: &str,
    code: &str,
    pending: &Pending,
    now: i64,
) -> Result<String, askama::Error> {
    let copy = match screen.locale {
        Locale::French => &CONFIRM_FR,
        Locale::English => &CONFIRM_EN,
    };
    let age = age(screen.locale, pending, now);
    let host = computer(screen.locale, pending);
    let note = match screen.locale {
        Locale::French => format!(
            "Ordinateur : {host} · sortie : {} · adresse vue par le contrôleur : {} · demande faite il y a {age}.",
            pending.output, pending.ip,
        ),
        Locale::English => format!(
            "Computer: {host} · output: {} · address seen by the controller: {} · requested {age} ago.",
            pending.output, pending.ip,
        ),
    };
    ConfirmTemplate {
        page: Page::new(screen, copy, "/remote/claim/confirm", csrf, "", ""),
        note,
        code: normalize_code(code),
    }
    .render()
}
