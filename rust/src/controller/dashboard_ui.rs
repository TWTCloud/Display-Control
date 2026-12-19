// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use askama::Template;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::auth::ui::{AccessCopy, Locale, Page, Screen};
use crate::relay::dashboard_ui::{RelaySection, present_url};

const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub struct DashboardFields<'a> {
    pub csrf: &'a str,
    pub show_account: bool,
    pub controller_url: &'a str,
    pub fingerprint: &'a str,
    pub reader_enabled: bool,
    pub relay: Option<&'a RelaySection>,
    pub pairing: Option<PairForm<'a>>,
    pub discovery: Option<&'a [DiscoveredCard<'a>]>,
    pub displays: &'a [DisplayCard<'a>],
    pub feedback: Option<Feedback<'a>>,
}

#[derive(Clone, Copy, Default)]
pub struct PairForm<'a> {
    pub agent_url: &'a str,
    pub agent_fingerprint: &'a str,
    pub display_id: &'a str,
    pub code: &'a str,
    pub prefilled: bool,
}

pub struct DiscoveredCard<'a> {
    pub key: &'a str,
    pub host_name: &'a str,
    pub display_id: &'a str,
    pub paired: bool,
    pub code: &'a str,
}

pub struct DisplayCard<'a> {
    pub id: &'a str,
    pub display_id: &'a str,
    pub label: &'a str,
    pub agent_url: &'a str,
    pub url: &'a str,
    pub input_url: Option<&'a str>,
    pub power: &'a str,
    pub transport: Transport,
    pub offline_for: Option<i64>,
    pub render_status: Option<&'a str>,
    pub restore_pending: bool,
    pub web: Option<WebControls>,
}

#[derive(Clone, Copy)]
pub struct WebControls {
    pub online: bool,
    pub navigate: bool,
    pub refresh: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Lan,
    Remote,
    Web,
}

#[derive(Clone, Copy)]
pub struct Feedback<'a> {
    pub place: &'a str,
    pub text: &'a str,
    pub error: bool,
}

#[derive(Clone, Copy)]
pub enum PairingStatus {
    Pending,
    Paired,
    Unknown,
}

const DASHBOARD_FR: AccessCopy = AccessCopy {
    title: "Contrôle des écrans",
    eyebrow: "Tableau de bord",
    headline_top: "Vos écrans",
    headline_bottom: "",
    intro: "Gérez l’affichage et l’alimentation de chaque écran appairé.",
    card_title: "",
    submit: "",
    status: "Contrôleur actif",
};

const DASHBOARD_EN: AccessCopy = AccessCopy {
    title: "Display controls",
    eyebrow: "Dashboard",
    headline_top: "Your displays",
    headline_bottom: "",
    intro: "Manage what each paired display shows and when it is on.",
    card_title: "",
    submit: "",
    status: "Controller active",
};

struct CardView<'a> {
    card: &'a DisplayCard<'a>,
    eyebrow: &'static str,
    origin: &'a str,
    power_class: &'static str,
    power_text: &'static str,
    link: String,
    render_text: Option<&'static str>,
    restore_pending: bool,
    lan_actions: bool,
    navigate: bool,
    refresh: bool,
    refresh_disabled: bool,
    revoke: bool,
    action_id: String,
    input_url: &'a str,
    display_url: Cow<'a, str>,
    power_target: &'static str,
    power_button: &'static str,
    revoke_confirmation: String,
    feedback: Option<Feedback<'a>>,
}

impl<'a> CardView<'a> {
    fn new(
        card: &'a DisplayCard<'a>,
        locale: Locale,
        feedback: Option<Feedback<'a>>,
        relay: Option<&'a RelaySection>,
    ) -> Self {
        let lan_actions = card.transport == Transport::Lan;
        let restore_pending = card.transport == Transport::Web && card.restore_pending;
        let online = card.web.is_some_and(|web| web.online);
        let (eyebrow, origin, power_class, power_text) = match card.transport {
            Transport::Lan => {
                let (class, state) = if card.power == "off" {
                    ("pill-off", locale.text("Éteint", "Off"))
                } else {
                    ("pill-neutral", locale.text("Allumé", "On"))
                };
                (
                    locale.text("Écran du réseau local", "Local network display"),
                    card.agent_url,
                    class,
                    state,
                )
            }
            Transport::Remote => (
                locale.text("Écran distant", "Remote display"),
                locale.text("distant", "remote"),
                "pill-off",
                locale.text("Hors ligne", "Offline"),
            ),
            Transport::Web => (
                locale.text("Lecteur web expérimental", "Experimental web player"),
                locale.text("navigateur", "browser"),
                if online { "" } else { "pill-off" },
                if online {
                    locale.text("En ligne", "Online")
                } else {
                    locale.text("Hors ligne", "Offline")
                },
            ),
        };
        let link = match card.transport {
            Transport::Lan => locale
                .text(
                    "État relevé à la dernière commande. Le contrôleur ne surveille pas cet écran en continu.",
                    "Status recorded at the last command. The controller does not monitor this display continuously.",
                )
                .to_owned(),
            Transport::Remote => remote_link_status(locale, card.offline_for),
            Transport::Web => String::new(),
        };
        let render_text = match card.transport {
            Transport::Remote => card.render_status.map(|state| render_label(locale, state)),
            Transport::Web if !restore_pending => Some(render_label(
                locale,
                card.render_status.unwrap_or("unknown"),
            )),
            _ => None,
        };
        let (power_target, power_button) = if card.power == "on" {
            ("off", locale.text("Éteindre", "Turn off"))
        } else {
            ("on", locale.text("Allumer", "Turn on"))
        };
        let revoke = lan_actions || card.web.is_some();
        let (action_id, revoke_confirmation) = if revoke {
            let confirmation = match locale {
                Locale::French => format!(
                    "Dissocier « {} » ? Pour le piloter ensuite, il faudra l’appairer avec le code affiché dessus.",
                    card.label
                ),
                Locale::English => format!(
                    "Unpair “{}”? You’ll need the code shown on the display to control it again.",
                    card.label
                ),
            };
            (
                utf8_percent_encode(card.id, PATH_SEGMENT).to_string(),
                confirmation,
            )
        } else {
            (String::new(), String::new())
        };
        let (display_url, _) = present_url(card.url, locale, relay);
        let (_, input_url) = present_url(card.input_url.unwrap_or(card.url), locale, relay);
        Self {
            card,
            eyebrow,
            origin,
            power_class,
            power_text,
            link,
            render_text,
            restore_pending,
            lan_actions,
            navigate: lan_actions || card.web.is_some_and(|web| web.navigate),
            refresh: lan_actions || card.web.is_some_and(|web| web.refresh),
            refresh_disabled: card.web.is_some_and(|web| !web.online),
            revoke,
            action_id,
            input_url,
            display_url,
            power_target,
            power_button,
            revoke_confirmation,
            feedback,
        }
    }
}

fn remote_link_status(locale: Locale, offline_for: Option<i64>) -> String {
    let Some(seconds) = offline_for else {
        return locale.text("Hors ligne", "Offline").to_owned();
    };
    let elapsed = if seconds < 60 {
        locale
            .text("moins d’une minute", "less than a minute")
            .to_owned()
    } else if seconds < 3600 {
        format!("{} min", seconds / 60)
    } else if seconds < 86400 {
        format!("{} h", seconds / 3600)
    } else {
        format!("{} {}", seconds / 86400, locale.text("j", "d"))
    };
    match locale {
        Locale::French => format!("Hors ligne depuis {elapsed}"),
        Locale::English => format!("Offline for {elapsed}"),
    }
}

fn render_label(locale: Locale, state: &str) -> &'static str {
    match state {
        "loading" => locale.text("Chargement du contenu en cours", "Content is loading"),
        "ready_cooperative" => locale.text(
            "Contenu confirmé par la page",
            "Content confirmed by the page",
        ),
        "error_observed" => locale.text(
            "Le lecteur signale une erreur",
            "The player reports an error",
        ),
        _ => locale.text(
            "Rendu du contenu non vérifié",
            "Content rendering unverified",
        ),
    }
}

struct DiscoveredView<'a> {
    card: &'a DiscoveredCard<'a>,
    feedback: Option<Feedback<'a>>,
}

fn take_feedback<'a>(
    pending: &mut Option<Feedback<'a>>,
    prefix: &str,
    key: &str,
) -> Option<Feedback<'a>> {
    pending.take_if(|message| message.place.strip_prefix(prefix) == Some(key))
}

#[derive(Template)]
#[template(path = "controller/dashboard.html")]
struct DashboardTemplate<'a> {
    page: Page<'a>,
    fields: DashboardFields<'a>,
    cards: Vec<CardView<'a>>,
    discovered: Option<Vec<DiscoveredView<'a>>>,
    pairing_feedback: Option<Feedback<'a>>,
    relay_feedback: Option<Feedback<'a>>,
    unplaced_feedback: Option<Feedback<'a>>,
    prefilled: bool,
    display_count: String,
}

pub fn render_dashboard(
    screen: Screen<'_>,
    fields: DashboardFields<'_>,
) -> Result<String, askama::Error> {
    let copy = match screen.locale {
        Locale::French => &DASHBOARD_FR,
        Locale::English => &DASHBOARD_EN,
    };
    let mut page = Page::new(screen, copy, "", fields.csrf, "", "");
    page.show_clock = true;
    page.has_nav = true;

    let prefilled = fields.pairing.is_some_and(|pairing| pairing.prefilled);
    let mut unplaced_feedback = fields.feedback;
    let cards = fields
        .displays
        .iter()
        .map(|card| {
            let feedback = take_feedback(&mut unplaced_feedback, "display:", card.id);
            CardView::new(card, screen.locale, feedback, fields.relay)
        })
        .collect();
    let discovered = if !prefilled && fields.pairing.is_some() {
        fields.discovery.map(|rows| {
            rows.iter()
                .map(|card| DiscoveredView {
                    card,
                    feedback: take_feedback(&mut unplaced_feedback, "discovered:", card.key),
                })
                .collect()
        })
    } else {
        None
    };
    let pairing_feedback = fields
        .pairing
        .and_then(|_| take_feedback(&mut unplaced_feedback, "", "pair"));
    let relay_feedback = fields.relay.and_then(|relay| {
        unplaced_feedback.take_if(|message| relay.has_feedback_place(message.place))
    });
    let count = fields.displays.len();
    let label = match count {
        1 => screen.locale.text("écran", "display"),
        _ => screen.locale.text("écrans", "displays"),
    };

    DashboardTemplate {
        page,
        fields,
        cards,
        discovered,
        pairing_feedback,
        relay_feedback,
        unplaced_feedback,
        prefilled,
        display_count: format!("{count} {label}"),
    }
    .render()
}

struct StatusCopy {
    access: AccessCopy,
    note: &'static str,
}

const fn status_copy(
    status: &'static str,
    title: &'static str,
    eyebrow: &'static str,
    description: &'static str,
    note: &'static str,
) -> StatusCopy {
    StatusCopy {
        access: AccessCopy {
            title: status,
            eyebrow,
            headline_top: title,
            headline_bottom: "",
            intro: description,
            card_title: "",
            submit: "",
            status,
        },
        note,
    }
}

const PENDING_FR: StatusCopy = status_copy(
    "Appairage en cours",
    "La connexion se prépare.",
    "Presque prêt",
    "Nous attendons la confirmation du contrôleur.",
    "L’écran se mettra à jour automatiquement.",
);
const PAIRED_FR: StatusCopy = status_copy(
    "Écran appairé",
    "Prêt à diffuser.",
    "Tout est prêt",
    "Votre écran est appairé. Choisissez maintenant le contenu à afficher depuis le contrôleur.",
    "Dans le tableau de bord, sélectionnez cet écran et renseignez l’URL du contenu.",
);
const UNKNOWN_FR: StatusCopy = status_copy(
    "Appairage introuvable",
    "Reconnectons cet écran.",
    "Une vérification est nécessaire",
    "Cet appairage n’est plus disponible.",
    "Vérifiez l’association de cet écran depuis le tableau de bord.",
);

const PENDING_EN: StatusCopy = status_copy(
    "Pairing in progress",
    "Connecting your display.",
    "Almost ready",
    "We are waiting for confirmation from the controller.",
    "The display will update automatically.",
);
const PAIRED_EN: StatusCopy = status_copy(
    "Display paired",
    "Ready to display.",
    "All set",
    "Your display is paired. Choose what to show from the controller.",
    "Select this display in the dashboard and enter the content URL.",
);
const UNKNOWN_EN: StatusCopy = status_copy(
    "Pairing not found",
    "Reconnect this display.",
    "Check the pairing",
    "This pairing is no longer available.",
    "Check this display’s pairing in the dashboard.",
);

#[derive(Template)]
#[template(path = "controller/status.html")]
struct StatusTemplate<'a> {
    page: Page<'a>,
    status: PairingStatus,
    note: &'static str,
}

pub fn render_status(
    screen: Screen<'_>,
    status: PairingStatus,
    identity: &str,
) -> Result<String, askama::Error> {
    let copy = match (screen.locale, status) {
        (Locale::French, PairingStatus::Pending) => &PENDING_FR,
        (Locale::French, PairingStatus::Paired) => &PAIRED_FR,
        (Locale::French, PairingStatus::Unknown) => &UNKNOWN_FR,
        (Locale::English, PairingStatus::Pending) => &PENDING_EN,
        (Locale::English, PairingStatus::Paired) => &PAIRED_EN,
        (Locale::English, PairingStatus::Unknown) => &UNKNOWN_EN,
    };
    let mut page = Page::new(screen, &copy.access, "", "", "", "");
    (page.state, page.tone) = match status {
        PairingStatus::Pending => ("pending", "neutral"),
        PairingStatus::Paired => ("paired", "success"),
        PairingStatus::Unknown => ("unknown", "warning"),
    };
    page.identity = identity;
    page.show_clock = true;
    StatusTemplate {
        page,
        status,
        note: copy.note,
    }
    .render()
}
