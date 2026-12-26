// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use askama::Template;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use crate::auth::ui::{AccessCopy, Locale, Page, Screen};
use crate::entitlements::{PlanState, Snapshot};
use crate::relay::dashboard_ui::{RelaySection, present_url};
use crate::remote::enrolment_ui::RemoteForm;
use crate::storage::displays::UpdateChannel;

const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub struct DashboardFields<'a> {
    pub csrf: &'a str,
    pub show_account: bool,
    pub show_console: bool,
    pub controller_url: &'a str,
    pub fingerprint: &'a str,
    pub reader_enabled: bool,
    pub relay: Option<&'a RelaySection>,
    pub pairing: Option<PairForm<'a>>,
    pub remote: RemoteForm<'a>,
    pub quota: Option<Snapshot>,
    pub quota_unavailable: bool,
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
    pub label: &'a str,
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
    pub update_channel: Option<UpdateChannel>,
    pub web: Option<WebControls>,
    pub remote: Option<RemoteControls<'a>>,
}

impl DisplayCard<'_> {
    fn waiting(&self) -> bool {
        self.remote.is_some_and(|remote| remote.waiting)
    }
}

#[derive(Clone, Copy)]
pub struct WebControls {
    pub online: bool,
    pub navigate: bool,
    pub refresh: bool,
}

#[derive(Clone, Copy)]
pub struct RemoteControls<'a> {
    pub online: bool,
    pub waiting: bool,
    pub navigate: bool,
    pub refresh: bool,
    pub power: bool,
    pub refresh_status: Option<&'a str>,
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
    offline: bool,
    link: String,
    render_text: Option<&'static str>,
    refresh_text: Option<&'static str>,
    restore_pending: bool,
    lan_actions: bool,
    navigate: bool,
    refresh: bool,
    refresh_disabled: bool,
    power: bool,
    revoke: bool,
    action_id: String,
    input_url: &'a str,
    display_url: Cow<'a, str>,
    power_target: &'static str,
    power_button: &'static str,
    revoke_question: String,
    revoke_effect: &'static str,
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
        let offline = match card.transport {
            Transport::Lan => false,
            Transport::Remote => !card.remote.is_some_and(|remote| remote.online),
            Transport::Web => !card.web.is_some_and(|web| web.online),
        };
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
            Transport::Remote => {
                let (class, state) = if offline {
                    ("pill-off", locale.text("Hors ligne", "Offline"))
                } else if card.power == "off" {
                    ("pill-off", locale.text("Éteint", "Off"))
                } else {
                    ("", locale.text("Allumé", "On"))
                };
                (
                    locale.text("Écran distant", "Remote display"),
                    locale.text("distant", "remote"),
                    class,
                    state,
                )
            }
            Transport::Web => (
                locale.text("Lecteur web expérimental", "Experimental web player"),
                locale.text("navigateur", "browser"),
                if offline { "pill-off" } else { "" },
                if offline {
                    locale.text("Hors ligne", "Offline")
                } else {
                    locale.text("En ligne", "Online")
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
            Transport::Remote if offline => remote_link_status(locale, card.offline_for),
            Transport::Remote if card.waiting() => locale.text("En attente d’application", "Waiting to apply").to_owned(),
            Transport::Remote => locale.text("En ligne", "Online").to_owned(),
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
        let revoke = lan_actions || card.web.is_some() || card.remote.is_some();
        let (action_id, revoke_question) = if revoke {
            (
                utf8_percent_encode(card.id, PATH_SEGMENT).to_string(),
                match locale {
                    Locale::French => format!("Dissocier « {} » ?", card.label),
                    Locale::English => format!("Unpair “{}”?", card.label),
                },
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
            offline,
            link,
            render_text,
            refresh_text: card
                .remote
                .and_then(|remote| remote.refresh_status)
                .map(|status| refresh_label(locale, status)),
            restore_pending,
            lan_actions,
            navigate: lan_actions
                || card.web.is_some_and(|web| web.navigate)
                || card.remote.is_some_and(|remote| remote.navigate),
            refresh: lan_actions
                || card.web.is_some_and(|web| web.refresh)
                || card.remote.is_some_and(|remote| remote.refresh),
            refresh_disabled: card.web.is_some_and(|web| !web.online)
                || card.remote.is_some_and(|remote| !remote.online),
            power: lan_actions || card.remote.is_some_and(|remote| remote.power),
            revoke,
            action_id,
            input_url,
            display_url,
            power_target,
            power_button,
            revoke_question,
            revoke_effect: locale.text(
                "Pour le piloter ensuite, il faudra l’appairer avec le code affiché dessus.",
                "You’ll need the code shown on the display to control it again.",
            ),
            feedback,
        }
    }

    /// The card reduced to one status, most urgent first, with a detail that may be empty.
    fn status(&self, locale: Locale) -> (&'static str, &str, Cow<'_, str>) {
        let last_command = locale.text("D’après la dernière commande", "As of the last command");
        let render = self.render_text.unwrap_or_default();
        match self.card.transport {
            _ if self.restore_pending => (
                "restore",
                locale.text("À réassocier", "Pair again"),
                locale
                    .text(
                        "Après la restauration du contrôleur",
                        "After the controller was restored",
                    )
                    .into(),
            ),
            _ if self.offline => ("offline", self.power_text, self.offline_detail(locale)),
            Transport::Remote if self.card.waiting() => (
                "waiting",
                &self.link,
                locale
                    .text(
                        "L’écran n’a pas encore répondu",
                        "The display has not answered yet",
                    )
                    .into(),
            ),
            Transport::Lan if self.card.power == "off" => {
                ("off", self.power_text, last_command.into())
            }
            Transport::Lan => ("on", self.power_text, last_command.into()),
            Transport::Remote if self.card.power == "off" => {
                ("off", self.power_text, self.link.as_str().into())
            }
            _ if self.card.render_status == Some("error_observed") => (
                "error",
                locale.text("Erreur signalée", "Error reported"),
                render.into(),
            ),
            Transport::Remote if render.is_empty() => {
                ("online", &self.link, self.power_text.into())
            }
            Transport::Remote => ("online", &self.link, render.into()),
            Transport::Web => ("online", self.power_text, render.into()),
        }
    }

    fn offline_detail(&self, locale: Locale) -> Cow<'_, str> {
        let Some(seconds) = self.card.offline_for else {
            return Cow::Borrowed("");
        };
        let elapsed = elapsed_text(locale, seconds);
        let mut detail = match locale {
            Locale::French => format!("Depuis {elapsed}"),
            Locale::English => format!("For {elapsed}"),
        };
        if self.card.waiting() {
            detail.push_str(locale.text(", changement en attente", ", change pending"));
        }
        detail.into()
    }
}

/// A display as the console reads it: the rules and the wording of its card on the dashboard.
pub fn describe_display(
    card: &DisplayCard<'_>,
    locale: Locale,
    relay: Option<&RelaySection>,
) -> Value {
    let view = CardView::new(card, locale, None, relay);
    let (status, label, detail) = view.status(locale);
    json!({
        "id": card.id,
        "label": card.label,
        "output": card.display_id,
        "transport": match card.transport {
            Transport::Lan => "lan",
            Transport::Remote => "remote",
            Transport::Web => "web",
        },
        "kind": view.eyebrow,
        "agent_url": card.agent_url,
        "status": { "code": status, "label": label, "detail": detail },
        "link": if view.link.is_empty() { view.power_text } else { &view.link },
        "render": view.render_text,
        "refresh_result": view.refresh_text,
        "url": view.display_url,
        "input_url": view.input_url,
        "restore_pending": view.restore_pending,
        "navigate": view.navigate,
        "refresh": view.refresh,
        "refresh_disabled": view.refresh_disabled,
        "power": view.power.then(|| json!({
            "value": view.power_target,
            "label": view.power_button,
        })),
        "update_channel": card.update_channel.map(|channel| channel.as_str()),
        "revoke": view.revoke.then(|| json!({
            "question": view.revoke_question,
            "effect": view.revoke_effect,
        })),
    })
}

fn refresh_label(locale: Locale, status: &str) -> &'static str {
    match status {
        "applied" => locale.text(
            "Rafraîchissement confirmé par l’agent. Le contenu de la page reste non vérifié.",
            "The agent confirmed the refresh. Page content remains unverified.",
        ),
        "failed" => locale.text("Rafraîchissement échoué.", "Refresh failed."),
        "pending" => locale.text("Rafraîchissement en attente.", "Refresh pending."),
        "received" => locale.text(
            "Rafraîchissement autorisé. Résultat en attente.",
            "Refresh authorized. Waiting for the result.",
        ),
        "expired" => locale.text("Rafraîchissement expiré.", "Refresh expired."),
        _ => locale.text(
            "Résultat du rafraîchissement inconnu.",
            "Refresh result unknown.",
        ),
    }
}

fn elapsed_text(locale: Locale, seconds: i64) -> String {
    if seconds < 60 {
        locale
            .text("moins d’une minute", "less than a minute")
            .to_owned()
    } else if seconds < 3600 {
        format!("{} min", seconds / 60)
    } else if seconds < 86400 {
        format!("{} h", seconds / 3600)
    } else {
        format!("{} {}", seconds / 86400, locale.text("j", "d"))
    }
}

fn remote_link_status(locale: Locale, offline_for: Option<i64>) -> String {
    let Some(seconds) = offline_for else {
        return locale.text("Hors ligne", "Offline").to_owned();
    };
    let elapsed = elapsed_text(locale, seconds);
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
    remote_feedback: Option<Feedback<'a>>,
    relay_feedback: Option<Feedback<'a>>,
    unplaced_feedback: Option<Feedback<'a>>,
    prefilled: bool,
    display_count: String,
    quota: QuotaTexts,
}

pub struct QuotaTexts {
    pub caption: Option<String>,
    pub period_notice: Option<&'static str>,
    pub limit_notice: Option<&'static str>,
}

impl QuotaTexts {
    pub fn new(
        locale: Locale,
        quota: Option<Snapshot>,
        unavailable: bool,
        limit_reached: bool,
    ) -> Self {
        let caption = quota.map(|quota| {
            let used = quota.used;
            match (quota.limit, locale) {
                (Some(limit), Locale::French) => {
                    let unit = if limit == 1 { "écran" } else { "écrans" };
                    format!("Écrans distants : {used} sur {limit} {unit}. Les écrans du réseau local ne sont pas comptés dans cette limite.")
                }
                (None, Locale::French) => {
                    let unit = if used == 1 { "écran" } else { "écrans" };
                    format!("Écrans distants : {used} {unit}, sans limite. Les écrans du réseau local ne sont pas comptés dans cette limite.")
                }
                (Some(limit), Locale::English) => format!("Remote displays: {used} of {limit}. Local network displays do not count toward this limit."),
                (None, Locale::English) => format!("Remote displays: {used}, unlimited. Local network displays do not count toward this limit."),
            }
        });
        let period_notice = quota.and_then(|quota| match quota.state {
            PlanState::Grace => Some(locale.text(
                "Votre abonnement est arrivé à échéance. Pendant la période de grâce, votre limite actuelle reste disponible. Contactez votre exploitant pour le renouveler.",
                "Your subscription has ended. Your current limit remains available during the grace period. Contact your operator to renew it.",
            )),
            PlanState::Lapsed => Some(locale.text(
                "Votre abonnement est terminé. La limite par défaut s’applique aux nouveaux écrans. Vos écrans déjà appairés continuent de fonctionner.",
                "Your subscription has ended. The default limit applies to new displays. Your paired displays will continue working.",
            )),
            _ => None,
        });
        let limit_notice = if unavailable {
            Some(locale.text(
                "La limite d’écrans est momentanément indisponible. Vous pouvez continuer à gérer vos écrans actuels ; réessayez les ajouts plus tard.",
                "The display limit is temporarily unavailable. You can continue to manage existing displays and try adding more later.",
            ))
        } else {
            limit_reached.then(|| locale.text(
                "Vous avez atteint votre limite d’écrans. Un nouvel écran serait refusé. Vous pouvez encore remplacer un écran existant.",
                "You have reached your display limit. You can still replace an existing display.",
            ))
        };
        Self {
            caption,
            period_notice,
            limit_notice,
        }
    }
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
    let remote_feedback = take_feedback(&mut unplaced_feedback, "", "remote");
    let relay_feedback = fields.relay.and_then(|relay| {
        unplaced_feedback.take_if(|message| relay.has_feedback_place(message.place))
    });
    let count = fields.displays.len();
    let label = match count {
        1 => screen.locale.text("écran", "display"),
        _ => screen.locale.text("écrans", "displays"),
    };
    let quota = QuotaTexts::new(
        screen.locale,
        fields.quota,
        fields.quota_unavailable,
        fields.remote.limit_reached,
    );

    DashboardTemplate {
        page,
        fields,
        cards,
        discovered,
        pairing_feedback,
        remote_feedback,
        relay_feedback,
        unplaced_feedback,
        prefilled,
        display_count: format!("{count} {label}"),
        quota,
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
    page.on_display = true;
    StatusTemplate {
        page,
        status,
        note: copy.note,
    }
    .render()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Template)]
    #[template(
        source = "{% import \"controller/display_card.html\" as cards %}{{ cards::display(view, csrf, locale) }}",
        ext = "html"
    )]
    struct TestDisplayCard<'a> {
        view: CardView<'a>,
        csrf: &'a str,
        locale: Locale,
    }

    const LAN: DisplayCard<'static> = DisplayCard {
        id: "fixture",
        display_id: "HDMI-1",
        label: "Display",
        agent_url: "https://agent.example.test",
        url: "",
        input_url: None,
        power: "on",
        transport: Transport::Lan,
        offline_for: None,
        render_status: None,
        restore_pending: false,
        update_channel: Some(UpdateChannel::Stable),
        web: None,
        remote: None,
    };

    fn render(card: &DisplayCard<'_>, locale: Locale) -> String {
        TestDisplayCard {
            view: CardView::new(card, locale, None, None),
            csrf: "fixture-csrf",
            locale,
        }
        .render()
        .unwrap()
    }

    #[test]
    fn update_channel_form_shows_the_saved_option_in_french_and_english() {
        let mut card = LAN;
        let french = render(&card, Locale::French);
        assert!(french.contains(r#"action="/displays/fixture/update-channel""#));
        assert!(french.contains("Canal de mise à jour"));
        assert!(french.contains(r#"name="csrf" value="fixture-csrf""#));
        assert!(french.contains(r#"value="stable" selected"#));

        card.update_channel = Some(UpdateChannel::Test);
        let english = render(&card, Locale::English);
        assert!(english.contains("Update channel"));
        assert!(english.contains(r#"value="test" selected"#));

        card.update_channel = None;
        card.transport = Transport::Web;
        assert!(!render(&card, Locale::English).contains("/update-channel"));
    }

    #[test]
    fn the_console_gives_each_display_one_status_in_the_words_of_its_card() {
        let remote = RemoteControls {
            online: true,
            waiting: false,
            navigate: true,
            refresh: true,
            power: true,
            refresh_status: Some("pending"),
        };
        let remote_card = |controls, power| DisplayCard {
            transport: Transport::Remote,
            agent_url: "",
            power,
            offline_for: Some(7_300),
            remote: Some(controls),
            ..LAN
        };
        let offline = RemoteControls {
            online: false,
            ..remote
        };
        let waiting = RemoteControls {
            waiting: true,
            ..remote
        };
        let web_card = |online, render_status, restore_pending| DisplayCard {
            transport: Transport::Web,
            agent_url: "",
            update_channel: None,
            render_status,
            restore_pending,
            web: Some(WebControls {
                online,
                navigate: true,
                refresh: true,
            }),
            ..LAN
        };
        let cases = [
            (LAN, ["on", "Allumé", "D’après la dernière commande"]),
            (
                DisplayCard {
                    power: "off",
                    ..LAN
                },
                ["off", "Éteint", "D’après la dernière commande"],
            ),
            (remote_card(remote, "on"), ["online", "En ligne", "Allumé"]),
            (
                DisplayCard {
                    render_status: Some("ready_cooperative"),
                    ..remote_card(remote, "on")
                },
                ["online", "En ligne", "Contenu confirmé par la page"],
            ),
            (remote_card(remote, "off"), ["off", "Éteint", "En ligne"]),
            (
                remote_card(waiting, "off"),
                [
                    "waiting",
                    "En attente d’application",
                    "L’écran n’a pas encore répondu",
                ],
            ),
            (
                remote_card(offline, "off"),
                ["offline", "Hors ligne", "Depuis 2 h"],
            ),
            (
                remote_card(
                    RemoteControls {
                        online: false,
                        ..waiting
                    },
                    "on",
                ),
                ["offline", "Hors ligne", "Depuis 2 h, changement en attente"],
            ),
            (
                web_card(true, Some("loading"), false),
                ["online", "En ligne", "Chargement du contenu en cours"],
            ),
            (
                web_card(true, Some("error_observed"), false),
                ["error", "Erreur signalée", "Le lecteur signale une erreur"],
            ),
            (
                web_card(false, Some("error_observed"), false),
                ["offline", "Hors ligne", ""],
            ),
            (
                web_card(false, None, true),
                [
                    "restore",
                    "À réassocier",
                    "Après la restauration du contrôleur",
                ],
            ),
        ];
        for (card, [code, label, detail]) in &cases {
            assert_eq!(
                describe_display(card, Locale::French, None)["status"],
                json!({ "code": code, "label": label, "detail": detail })
            );
            for locale in [Locale::French, Locale::English] {
                let display = describe_display(card, locale, None);
                let html = render(card, locale);
                let question = display["revoke"]["question"].as_str().unwrap();
                let effect = display["revoke"]["effect"].as_str().unwrap();
                assert!(html.contains(&format!(r#"data-confirm="{question} {effect}""#)));
                for text in [
                    &display["kind"],
                    &display["link"],
                    &display["render"],
                    &display["refresh_result"],
                    &display["power"]["label"],
                ] {
                    assert!(html.contains(text.as_str().unwrap_or_default()), "{text}");
                }
                for (action, available) in [
                    ("url", display["navigate"] == true),
                    ("refresh", display["refresh"] == true),
                    ("power", !display["power"].is_null()),
                    ("update-channel", !display["update_channel"].is_null()),
                ] {
                    assert_eq!(
                        html.contains(&format!("/displays/fixture/{action}\"")),
                        available,
                        "{code} {action}"
                    );
                }
                assert_eq!(
                    html.contains(" disabled>"),
                    display["refresh_disabled"] == true
                );
            }
        }
    }
}
