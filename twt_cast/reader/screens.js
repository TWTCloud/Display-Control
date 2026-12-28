export const SCREEN_IDS = new Set([
  "loading", "pairing", "waiting", "ready", "reconnecting", "offline",
  "already_open", "expired", "revoked", "error",
]);

const ERROR_MESSAGES = Object.freeze({
  __proto__: null,
  invalid_message: ["Le contrôleur a reçu un message incompatible. Rechargez la page.", "The controller received an incompatible message. Reload the page."],
  message_too_large: ["Un message dépasse la taille autorisée. Rechargez la page.", "A message is too large. Reload the page."],
  unsupported_version: ["Le contrôleur et ce lecteur utilisent des versions incompatibles. Une mise à jour sera recherchée automatiquement.", "The controller and this player use incompatible versions. The player will check for an update."],
  hello_timeout: ["La connexion a pris trop de temps. Rechargez la page.", "The connection took too long. Reload the page."],
  nothing_to_serve: ["Aucun écran n’est disponible pour ce lecteur.", "No display is available for this player."],
  too_many_pending: ["Trop de demandes sont en attente. Réessayez dans un instant.", "Too many requests are pending. Try again in a moment."],
  enrolment_token_invalid: ["Le jeton d’installation a été refusé.", "The setup token was rejected."],
  origin_refused: ["Cette origine n’est pas autorisée à utiliser le lecteur.", "This site cannot use the player."],
  invalid_ticket: ["Le ticket de connexion a expiré. Une nouvelle connexion sera tentée.", "The connection ticket expired. The player will try to reconnect."],
  session_expired: ["La session de cet écran a expiré. Un nouvel appairage est nécessaire.", "The session for this display expired. Pair it again."],
  revoked: ["Cet écran a été retiré du contrôleur.", "This display was removed from the controller."],
  already_open: ["Ce lecteur est déjà ouvert dans un autre onglet.", "This player is already open in another tab."],
  stale_generation: ["La connexion a été remplacée. Une nouvelle tentative sera lancée.", "The connection was replaced. The player will try again."],
  invalid_csrf: ["La protection de session doit être renouvelée. Rechargez la page.", "The session protection needs to be renewed. Reload the page."],
  too_many_attempts: ["Trop de tentatives ont été effectuées. Réessayez plus tard.", "Too many attempts. Try again later."],
  too_many_pairings: ["Trop d’écrans sont en cours d’appairage. Réessayez dans un instant.", "Too many displays are pairing. Try again in a moment."],
  capability_missing: ["Cette action n’est pas disponible sur cet écran.", "This action is unavailable on this display."],
  stale_revision: ["La configuration a changé. Actualisez le tableau de bord.", "The settings changed. Refresh the dashboard."],
  invalid_url: ["L’adresse du contenu est invalide.", "The content URL is invalid."],
  url_credentials_forbidden: ["L’adresse du contenu contient des identifiants interdits.", "The content URL contains credentials, which are forbidden."],
  https_url_required: ["Le contenu doit utiliser une adresse HTTPS.", "Use an HTTPS URL for the content."],
  url_forbidden_origin: ["Cette adresse est réservée au contrôleur.", "This URL is reserved for the controller."],
  display_offline: ["Cet écran est hors ligne.", "This display is offline."],
  display_off: ["Cet écran est éteint.", "This display is off."],
  command_conflict: ["Cette commande entre en conflit avec une autre action.", "This command conflicts with another action."],
  command_unknown: ["Cette commande n’est plus connue du contrôleur.", "The controller no longer recognises this command."],
});

const STATUS = Object.freeze({
  loading: ["Connexion au contrôleur", "Connecting to the controller"],
  pairing: ["Appairage en cours", "Pairing in progress"],
  waiting: ["En attente d’un contenu", "Waiting for content"],
  ready: ["Adresse appliquée au lecteur", "Content URL set"],
  reconnecting: ["Reconnexion au contrôleur", "Reconnecting to the controller"],
  offline: ["Contrôleur indisponible", "Controller unavailable"],
  already_open: ["Lecteur déjà ouvert", "Player already open"],
  expired: ["Session expirée", "Session expired"],
  revoked: ["Écran retiré", "Display removed"],
  error: ["Lecteur interrompu", "Player stopped"],
});

export function createScreens(doc = document, preferences = [...(globalThis.navigator?.languages ?? []), globalThis.navigator?.language]) {
  const language = preferences.find((value) => /^(fr|en)(-|$)/i.test(value))?.slice(0, 2).toLowerCase() ?? "fr";
  const english = language === "en";
  const column = english ? 1 : 0;
  if (english) {
    doc.documentElement.lang = language;
    for (const node of doc.querySelectorAll("[data-en]")) node.textContent = node.dataset.en;
    for (const attribute of ["alt", "aria-label"]) {
      for (const node of doc.querySelectorAll(`[data-en-${attribute}]`)) {
        node.setAttribute(attribute, node.getAttribute(`data-en-${attribute}`));
      }
    }
  }
  const sections = [...doc.querySelectorAll("[data-state]")];
  const body = doc.body;
  const byId = (id) => doc.getElementById(id);
  const unnamedDisplay = english ? "this display" : "cet écran";
  let current = "loading";

  function show(screen) {
    if (!SCREEN_IDS.has(screen)) screen = "error";
    if (current === screen && body.dataset.screen === screen) return;
    current = screen;
    body.dataset.screen = screen;
    for (const section of sections) section.hidden = section.dataset.state !== screen;
    const status = STATUS[screen][column];
    byId("footer-status-text").textContent = status;
    byId("screen-announcement").textContent = status;
    doc.title = `${status} · TWT Cast`;
  }

  function name(value) {
    const display = typeof value === "string" && value.trim() ? value.trim() : unnamedDisplay;
    for (const node of doc.querySelectorAll(".surface-name")) node.textContent = display;
    byId("footer-identity").textContent = display === unnamedDisplay ? "" : display;
  }

  function pairing(code, qr) {
    byId("pairing-code").textContent = typeof code === "string" && code ? code : "···· ····";
    const image = byId("pairing-qr");
    if (typeof qr === "string" && /^data:image\/(?:png|svg\+xml)(?:;[^,]*)?,/i.test(qr)) {
      image.src = qr;
      image.hidden = false;
    } else {
      image.removeAttribute("src");
      image.hidden = true;
    }
  }

  function pairingMessage(code, canRetry = false) {
    const message = ERROR_MESSAGES[code]?.[column] ??
      (english ? "Connection to the controller lost. Retrying automatically…" : "Connexion au contrôleur interrompue. Nouvel essai automatique…");
    byId("pairing-message").textContent = code ? message : "";
    byId("pairing-retry").hidden = !canRetry;
  }

  function remaining(value) { byId("pairing-remaining").textContent = value; }

  function lastContact(time) {
    const detail = time === null ? "" : (english ? `Last contact at ${time}` : `Dernier échange à ${time}`);
    for (const node of doc.querySelectorAll(".last-contact")) node.textContent = detail;
  }

  function error(code) {
    byId("error-description").textContent = ERROR_MESSAGES[code]?.[column] ??
      (english ? "An unexpected error occurred. Reload the page to try again." : "Une erreur inattendue s’est produite. Rechargez la page pour réessayer.");
    byId("error-code").textContent = typeof code === "string" ? `${english ? "Code:" : "Code :"} ${code}` : "";
    show("error");
  }

  function actionMessage(message) { byId("player-action-message").textContent = message || ""; }

  return { language, show, name, pairing, pairingMessage, remaining, lastContact, error, actionMessage, get current() { return current; } };
}
