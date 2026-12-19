// SPDX-License-Identifier: AGPL-3.0-only

use askama::Template;

use crate::auth::ui::{AccessCopy, Locale, Page, Screen};

use super::service::Claimable;

pub struct Replacement<'a> {
    pub id: &'a str,
    pub label: &'a str,
}

pub struct ClaimFields<'a> {
    pub csrf: &'a str,
    pub code: &'a str,
    pub name: &'a str,
    pub replace_surface_id: &'a str,
    pub replacements: &'a [Replacement<'a>],
    pub failure: &'a str,
}

pub struct ConfirmFields<'a> {
    pub csrf: &'a str,
    pub code: &'a str,
    pub name: &'a str,
    pub replace_surface_id: &'a str,
    pub replacement_label: Option<&'a str>,
    pub facts: &'a Claimable,
}

const CLAIM_FR: AccessCopy = AccessCopy {
    title: "Ajouter un lecteur",
    eyebrow: "Lecteur web expérimental",
    headline_top: "Ajoutons",
    headline_bottom: "votre écran.",
    intro: "Saisissez le code affiché sur votre écran, puis vérifiez ses informations.",
    card_title: "Votre écran",
    submit: "Continuer",
    status: "",
};

const CLAIM_EN: AccessCopy = AccessCopy {
    title: "Add a player",
    eyebrow: "Experimental web player",
    headline_top: "Add your",
    headline_bottom: "display.",
    intro: "Enter the code shown on your display, then check its details.",
    card_title: "Your display",
    submit: "Continue",
    status: "",
};

const CONFIRM_FR: AccessCopy = AccessCopy {
    title: "Confirmer l’écran",
    eyebrow: "Lecteur web expérimental",
    headline_top: "Est-ce bien",
    headline_bottom: "votre écran ?",
    intro: "Vérifiez que ces informations correspondent à l’écran devant vous.",
    card_title: "Confirmer l’écran",
    submit: "Ajouter cet écran",
    status: "",
};

const CONFIRM_EN: AccessCopy = AccessCopy {
    title: "Confirm the display",
    eyebrow: "Experimental web player",
    headline_top: "Is this",
    headline_bottom: "your display?",
    intro: "Check that these details match the display in front of you.",
    card_title: "Confirm the display",
    submit: "Add this display",
    status: "",
};

#[derive(Template)]
#[template(path = "accounts/reader_claim.html")]
struct ClaimTemplate<'a> {
    page: Page<'a>,
    fields: ClaimFields<'a>,
    name: &'a str,
    note: &'static str,
}

pub fn render_reader_claim(
    screen: Screen<'_>,
    fields: ClaimFields<'_>,
) -> Result<String, askama::Error> {
    let copy = match screen.locale {
        Locale::French => &CLAIM_FR,
        Locale::English => &CLAIM_EN,
    };
    let note = screen.locale.text(
        "Une connexion à votre compte est nécessaire.",
        "You need to sign in to your account.",
    );
    let name = if fields.name.is_empty() {
        fields
            .replacements
            .iter()
            .find(|replacement| replacement.id == fields.replace_surface_id)
            .map_or("", |replacement| replacement.label)
    } else {
        fields.name
    };
    ClaimTemplate {
        page: Page::new(
            screen,
            copy,
            "/reader/claim",
            fields.csrf,
            "",
            fields.failure,
        ),
        fields,
        name,
        note,
    }
    .render()
}

#[derive(Template)]
#[template(path = "accounts/reader_confirm.html")]
struct ConfirmTemplate<'a> {
    page: Page<'a>,
    fields: ConfirmFields<'a>,
    note: String,
}

pub fn render_reader_confirm(
    screen: Screen<'_>,
    fields: ConfirmFields<'_>,
) -> Result<String, askama::Error> {
    let copy = match screen.locale {
        Locale::French => &CONFIRM_FR,
        Locale::English => &CONFIRM_EN,
    };
    let note = confirmation_note(screen.locale, fields.facts, fields.replacement_label);
    ConfirmTemplate {
        page: Page::new(screen, copy, "/reader/claim/confirm", fields.csrf, "", ""),
        fields,
        note,
    }
    .render()
}

fn confirmation_note(locale: Locale, facts: &Claimable, replacement: Option<&str>) -> String {
    let age = format_age(locale, facts.age);
    let mut note = match locale {
        Locale::French => format!(
            "Navigateur : {} · adresse vue par le contrôleur : {} · demande faite il y a {age}.",
            facts.browser_family, facts.ip,
        ),
        Locale::English => format!(
            "Browser: {} · address seen by the controller: {} · requested {age} ago.",
            facts.browser_family, facts.ip,
        ),
    };
    if let Some(label) = replacement {
        let detail = match locale {
            Locale::French => format!(
                " Vous allez réassocier {label} et conserver sa page sans ajouter de place à votre quota."
            ),
            Locale::English => format!(
                " You’ll pair {label} again and keep its page without using another slot in your quota."
            ),
        };
        note.push_str(&detail);
    }
    note
}

fn format_age(locale: Locale, seconds: i64) -> String {
    if seconds < 60 {
        locale
            .text("moins d’une minute", "less than a minute")
            .to_owned()
    } else if seconds < 3_600 {
        format!("{} min", seconds / 60)
    } else if seconds < 86_400 {
        format!("{} h", seconds / 3_600)
    } else {
        format!("{} {}", seconds / 86_400, locale.text("j", "d"))
    }
}
