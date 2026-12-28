// SPDX-License-Identifier: AGPL-3.0-only

use askama::Template;
use serde::Serialize;
use url::form_urlencoded::Serializer;

use crate::auth::ui::{AccessCopy, FONT_CSS, Locale, Page, Screen, qr_data_uri};

use super::state::{AgentError, PairingSnapshot};

const fn copy(title: &'static str, status: &'static str) -> AccessCopy {
    AccessCopy {
        title,
        eyebrow: "",
        headline_top: "",
        headline_bottom: "",
        intro: "",
        card_title: "",
        submit: "",
        status,
    }
}

static PAIR_FR: AccessCopy = copy("Appairer cet écran", "En attente d’appairage");
static PAIR_EN: AccessCopy = copy("Pair this display", "Waiting to pair");
static CONNECT_FR: AccessCopy = copy("Connexion au contrôleur", "Connexion au contrôleur");
static CONNECT_EN: AccessCopy = copy("Connecting to controller", "Connecting to controller");
static OFFLINE_FR: AccessCopy = copy("Contrôleur indisponible", "Contrôleur indisponible");
static OFFLINE_EN: AccessCopy = copy("Controller unavailable", "Controller unavailable");
pub(super) const CONNECTION_NOTICE: (&str, &str) =
    ("Connexion au contrôleur…", "Connecting to the controller…");

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PairingImage<'a> {
    pub code: &'a str,
    expires_at: i64,
    qr_src: String,
}

impl<'a> PairingImage<'a> {
    pub fn new(snapshot: &'a PairingSnapshot) -> Result<Self, AgentError> {
        Ok(Self {
            code: &snapshot.code,
            expires_at: snapshot.expires_at.saturating_mul(1000),
            qr_src: qr_data_uri(&qr_url(snapshot), 10)
                .map_err(|_| AgentError::new("pairing_page_unavailable", 503))?,
        })
    }
}

#[derive(Template)]
#[template(path = "agent/pairing.html")]
struct PairingTemplate<'a> {
    page: Page<'a>,
    image: &'a PairingImage<'a>,
    first: &'a str,
    last: &'a str,
    address: &'a str,
    remote: bool,
    reachable: bool,
    controller: &'a str,
}

pub(super) fn pairing(
    screen: Screen<'_>,
    snapshot: &PairingSnapshot,
) -> Result<String, AgentError> {
    let remote = !snapshot.addresses.remote_url.is_empty();
    if remote && snapshot.code.is_empty() {
        return status(screen, &snapshot.output, true);
    }
    let image = PairingImage::new(snapshot)?;
    let mut page = shell(
        screen,
        localized(screen.locale, &PAIR_FR, &PAIR_EN),
        &snapshot.output,
    );
    page.state = "pairing";
    let (first, last) = split_code(image.code);
    let controller = [
        &snapshot.remote_admin_origin,
        &snapshot.addresses.remote_url,
        &snapshot.addresses.public_url,
        &snapshot.addresses.controller_url,
    ]
    .into_iter()
    .find(|value| !value.is_empty())
    .map_or("", String::as_str);
    PairingTemplate {
        page,
        image: &image,
        first,
        last,
        address: &snapshot.addresses.agent_url,
        remote,
        reachable: remote || !snapshot.addresses.public_url.is_empty(),
        controller,
    }
    .render()
    .map_err(|_| AgentError::new("pairing_page_unavailable", 503))
}

#[derive(Template)]
#[template(path = "agent/status.html")]
struct StatusTemplate<'a> {
    page: Page<'a>,
    connecting: bool,
}

pub(super) fn status(
    screen: Screen<'_>,
    output: &str,
    connecting: bool,
) -> Result<String, AgentError> {
    let text = if connecting {
        localized(screen.locale, &CONNECT_FR, &CONNECT_EN)
    } else {
        localized(screen.locale, &OFFLINE_FR, &OFFLINE_EN)
    };
    let mut page = shell(screen, text, output);
    (page.state, page.tone) = if connecting {
        ("connecting", "neutral")
    } else {
        ("offline", "warning")
    };
    StatusTemplate { page, connecting }
        .render()
        .map_err(|_| AgentError::new("pairing_page_unavailable", 503))
}

fn localized(
    locale: Locale,
    french: &'static AccessCopy,
    english: &'static AccessCopy,
) -> &'static AccessCopy {
    match locale {
        Locale::French => french,
        Locale::English => english,
    }
}

fn shell<'a>(screen: Screen<'a>, text: &'static AccessCopy, output: &'a str) -> Page<'a> {
    let mut page = Page::new(screen, text, "", "", "", "");
    page.identity = output;
    page.show_clock = true;
    page.show_status = true;
    page.on_display = true;
    page
}

#[derive(Template)]
#[template(path = "agent/link.html")]
struct LinkTemplate<'a> {
    screen: Screen<'a>,
    font: &'static str,
    snapshot: &'a PairingSnapshot,
    destination: String,
    first: &'a str,
    last: &'a str,
}

pub(super) fn link(screen: Screen<'_>, snapshot: &PairingSnapshot) -> Result<String, AgentError> {
    let (first, last) = split_code(&snapshot.code);
    LinkTemplate {
        screen,
        font: &FONT_CSS,
        snapshot,
        destination: controller_pairing(&snapshot.addresses.controller_url, snapshot),
        first,
        last,
    }
    .render()
    .map_err(|_| AgentError::new("pairing_page_unavailable", 503))
}

fn split_code(code: &str) -> (&str, &str) {
    let byte_index = code
        .char_indices()
        .nth(code.chars().count() / 2)
        .map_or(0, |(index, _)| index);
    code.split_at(byte_index)
}

fn qr_url(snapshot: &PairingSnapshot) -> String {
    let addresses = &snapshot.addresses;
    if !addresses.remote_url.is_empty() {
        let origin = if snapshot.remote_admin_origin.is_empty() {
            &addresses.remote_url
        } else {
            &snapshot.remote_admin_origin
        };
        return with_query(origin, &[("claim", &snapshot.code)]);
    }
    if !addresses.public_url.is_empty() {
        return controller_pairing(&addresses.public_url, snapshot);
    }
    with_query(
        &addresses.agent_url,
        &[("pair", &snapshot.code), ("display", &snapshot.output)],
    )
}

fn controller_pairing(origin: &str, snapshot: &PairingSnapshot) -> String {
    with_query(
        origin,
        &[
            ("pair", &snapshot.code),
            ("agent_url", &snapshot.addresses.agent_url),
            ("agent_fingerprint", &snapshot.addresses.agent_fingerprint),
            ("display_id", &snapshot.output),
        ],
    )
}

fn with_query(origin: &str, values: &[(&str, &str)]) -> String {
    let query = Serializer::new(String::new())
        .extend_pairs(values.iter().copied())
        .finish();
    format!("{}/?{query}", origin.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::super::state::AgentAddresses;
    use super::*;

    #[test]
    fn only_the_page_opened_on_a_phone_names_the_publisher() {
        let screen = Screen {
            locale: Locale::French,
            nonce: "",
            timezone: "UTC",
            version: None,
            low_power: false,
        };
        let snapshot = PairingSnapshot {
            output: "HDMI-1".into(),
            code: "482915".into(),
            expires_at: 1,
            addresses: AgentAddresses {
                agent_url: "https://192.0.2.22:8781".into(),
                agent_fingerprint: "ab".repeat(32),
                controller_url: "https://192.0.2.10:8443".into(),
                public_url: String::new(),
                remote_url: String::new(),
            },
            remote_admin_origin: String::new(),
        };
        for (language, pairing_title, connecting, offline, notice, powered_by) in [
            (
                "fr",
                "Appairer cet écran",
                "Connexion en cours.",
                "On se reconnecte.",
                "Connexion au contrôleur…",
                "Propulsé par",
            ),
            (
                "en",
                "Pair this display",
                "Connecting.",
                "Reconnecting.",
                "Connecting to the controller…",
                "Powered by",
            ),
        ] {
            let locale = Locale::from_accept_language(language);
            let screen = Screen { locale, ..screen };
            let phone = link(screen, &snapshot).ok().unwrap();
            assert!(phone.contains(&format!(
                "TWT Cast · {powered_by} <a href=\"https://www.twtcloud.com\""
            )));
            let shown = [
                pairing(screen, &snapshot).ok().unwrap(),
                status(screen, "HDMI-1", true).ok().unwrap(),
                status(screen, "HDMI-1", false).ok().unwrap(),
            ];
            for (page, message) in shown.iter().zip([pairing_title, connecting, offline]) {
                assert!(page.contains(message));
                assert!(page.contains(&format!("lang=\"{language}\" class=\"device\"")));
                assert!(!page.contains("TWT Cloud"));
            }
            for page in shown.iter().chain([&phone]) {
                assert!(page.contains("src:url(data:font/woff2;base64,d09GMg"));
                assert!(!page.contains(crate::APPLICATION_VERSION));
            }
            assert_eq!(
                locale.text(CONNECTION_NOTICE.0, CONNECTION_NOTICE.1),
                notice
            );
        }
    }
}
