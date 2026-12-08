export const SCREEN_IDS = new Set([
  "loading", "pairing", "waiting", "ready", "reconnecting", "offline",
  "already_open", "expired", "revoked", "error",
]);

export const ERROR_MESSAGES = Object.freeze({
  invalid_message: "Le contrôleur a reçu un message incompatible. Rechargez la page.",
  message_too_large: "Un message dépasse la taille autorisée. Rechargez la page.",
  unsupported_version: "Le contrôleur et ce lecteur utilisent des versions incompatibles. Une mise à jour sera recherchée automatiquement.",
  hello_timeout: "La connexion a pris trop de temps. Rechargez la page.",
  nothing_to_serve: "Aucun écran n’est disponible pour ce lecteur.",
  too_many_pending: "Trop de demandes sont en attente. Réessayez dans un instant.",
  enrolment_token_invalid: "Le jeton d’installation a été refusé.",
  origin_refused: "Cette origine n’est pas autorisée à utiliser le lecteur.",
  invalid_ticket: "Le ticket de connexion a expiré. Une nouvelle connexion sera tentée.",
  session_expired: "La session de cet écran a expiré. Un nouvel appairage est nécessaire.",
  revoked: "Cet écran a été retiré du contrôleur.",
  already_open: "Ce lecteur est déjà ouvert dans un autre onglet.",
  stale_generation: "La connexion a été remplacée. Une nouvelle tentative sera lancée.",
  invalid_csrf: "La protection de session doit être renouvelée. Rechargez la page.",
  too_many_attempts: "Trop de tentatives ont été effectuées. Réessayez plus tard.",
  too_many_pairings: "Trop d’écrans sont en cours d’appairage. Réessayez dans un instant.",
  capability_missing: "Cette action n’est pas disponible sur cet écran.",
  stale_revision: "La configuration a changé. Actualisez le tableau de bord.",
  invalid_url: "L’adresse du contenu est invalide.",
  url_credentials_forbidden: "L’adresse du contenu contient des identifiants interdits.",
  https_url_required: "Le contenu doit utiliser une adresse HTTPS.",
  url_forbidden_origin: "Cette adresse est réservée au contrôleur.",
  display_offline: "Cet écran est hors ligne.",
  display_off: "Cet écran est éteint.",
  command_conflict: "Cette commande entre en conflit avec une autre action.",
  command_unknown: "Cette commande n’est plus connue du contrôleur.",
});

const STATUS = Object.freeze({
  loading: "Connexion au contrôleur",
  pairing: "Appairage en cours",
  waiting: "En attente d’un contenu",
  ready: "Adresse appliquée au lecteur",
  reconnecting: "Reconnexion au contrôleur",
  offline: "Contrôleur indisponible",
  already_open: "Lecteur déjà ouvert",
  expired: "Session expirée",
  revoked: "Écran retiré",
  error: "Lecteur interrompu",
});

export function createScreens(doc = document) {
  const sections = [...doc.querySelectorAll("[data-state]")];
  const body = doc.body;
  const byId = (id) => doc.getElementById(id);
  let current = "loading";

  function show(screen) {
    if (!SCREEN_IDS.has(screen)) screen = "error";
    if (current === screen && body.dataset.screen === screen) return;
    current = screen;
    body.dataset.screen = screen;
    for (const section of sections) section.hidden = section.dataset.state !== screen;
    byId("footer-status-text").textContent = STATUS[screen];
    byId("screen-announcement").textContent = STATUS[screen];
    doc.title = `${STATUS[screen]} · Display Control`;
  }

  function name(value) {
    const display = typeof value === "string" && value.trim() ? value.trim() : "cet écran";
    for (const node of doc.querySelectorAll(".surface-name")) node.textContent = display;
    byId("footer-identity").textContent = display === "cet écran" ? "" : display;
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

  function pairingMessage(message, canRetry = false) {
    byId("pairing-message").textContent = message || "";
    byId("pairing-retry").hidden = !canRetry;
  }

  function remaining(value) { byId("pairing-remaining").textContent = value; }

  function lastContact(seconds, timeLabel = null) {
    const origin = `Dernier échange avec le contrôleur${timeLabel ? ` à ${timeLabel}` : ""}`;
    const detail = seconds === null ? "Dernier échange inconnu." :
      seconds < 5 ? `${origin}, à l’instant.` :
      `${origin}, il y a ${Math.floor(seconds)} secondes.`;
    for (const node of doc.querySelectorAll(".last-contact")) node.textContent = detail;
  }

  function error(code) {
    byId("error-description").textContent = ERROR_MESSAGES[code] || "Une erreur inattendue s’est produite. Rechargez la page pour réessayer.";
    byId("error-code").textContent = typeof code === "string" ? `Code : ${code}` : "";
    show("error");
  }

  function actionMessage(message) { byId("player-action-message").textContent = message || ""; }

  return { show, name, pairing, pairingMessage, remaining, lastContact, error, actionMessage, get current() { return current; } };
}
