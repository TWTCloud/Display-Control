"""Self-contained kiosk pages: available without fonts, assets or network access."""

import html
import os
from pathlib import Path

from . import RELEASE_LABEL


SCREEN_CSS = Path(__file__).with_name("screens.css").read_text(encoding="utf-8")
CLOCK_SCRIPT = """
const clock = document.getElementById('clock');
const date = document.getElementById('date');
const remaining = document.getElementById('remaining');
let expiresAt = Number(document.body.dataset.expiresAt);
window.setPairingExpiry = (value) => {
  expiresAt = Number(value);
  document.body.dataset.expiresAt = String(value);
};
let timeZone = document.body.dataset.timezone;
try { new Intl.DateTimeFormat('fr-FR', {timeZone}); }
catch (_) { timeZone = undefined; }
const timeFormat = new Intl.DateTimeFormat('fr-FR', {
  hour:'2-digit', minute:'2-digit', second:'2-digit', timeZone
});
const dateFormat = new Intl.DateTimeFormat('fr-FR', {
  weekday:'long', day:'numeric', month:'long', year:'numeric', timeZone
});
function capitalizeDatePart(value) {
  return value.charAt(0).toLocaleUpperCase('fr-FR') + value.slice(1);
}
let displayedDate = '';
function updateKioskTime() {
  const now = new Date();
  clock.textContent = timeFormat.format(now);
  clock.dateTime = now.toISOString();
  const formattedDate = dateFormat.formatToParts(now).map((part) =>
    part.type === 'weekday' || part.type === 'month' ? capitalizeDatePart(part.value) : part.value
  ).join('');
  if (formattedDate !== displayedDate) {
    displayedDate = formattedDate;
    date.textContent = formattedDate;
    date.dateTime = now.toISOString();
  }
  if (remaining && Number.isFinite(expiresAt)) {
    const seconds = Math.max(0, Math.ceil((expiresAt - now.getTime()) / 1000));
    remaining.textContent = seconds === 0 ? 'Renouvellement en cours…' :
      String(Math.floor(seconds / 60)).padStart(2, '0') + ':' +
      String(seconds % 60).padStart(2, '0');
  }
  window.setTimeout(updateKioskTime, 1000 - (Date.now() % 1000));
}
updateKioskTime();
"""


BRAND_MARK = ('<svg class="brand-mark" viewBox="0 0 32 32" aria-hidden="true">'
              '<rect x="3" y="5" width="26" height="19" rx="5"/><path d="M11 28h10"/></svg>')


def screen_page(title: str, status: str, content: str, *, tone: str = "neutral",
                identity: str = "", script: str = "", state: str = "pairing",
                expires_at: int | None = None, nonce: str = "",
                nav_html: str = "", show_clock: bool = True,
                show_status: bool = True) -> str:
    """Content, script and nav_html are trusted markup; all plain-text metadata is escaped.
    The controller's own pages use this shell too and pass the nonce its CSP requires."""
    timezone = html.escape(os.environ.get("DISPLAY_TIMEZONE", "Europe/Paris"), quote=True)
    low_power = os.environ.get("DISPLAY_LOW_POWER") == "1"
    expiry_attribute = (f' data-expires-at="{expires_at}"'
                        if expires_at is not None else "")
    if state == "pending":
        # Poll without restarting entrance animations or blanking the kiosk page.
        script += """
async function checkPairing() {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 8000);
  try {
    const response = await fetch(location.href, {cache:'no-store', signal:controller.signal});
    if (response.ok || response.status === 404) {
      const next = new DOMParser().parseFromString(await response.text(), 'text/html');
      const state = next.body.dataset.state;
      if (state === 'paired' || state === 'unknown') {
        location.reload();
        return;
      }
    }
  } catch (_) { /* Keep the local animation while the network recovers. */ }
  finally { clearTimeout(timeout); }
  setTimeout(checkPairing, 2000);
}
setTimeout(checkPairing, 2000);
"""
    nonce_attribute = f' nonce="{html.escape(nonce, quote=True)}"' if nonce else ""
    actions = f'<nav class="header-actions" aria-label="Compte">{nav_html}</nav>' if nav_html else ""
    clock = '<time id="clock" aria-label="Heure locale">--:--:--</time>' if show_clock else ""
    date = '<time id="date" aria-label="Date locale"></time>' if show_clock else ""
    header_classes = " ".join(name for name, applies in (("no-clock", not show_clock),
                                                         ("with-nav", actions)) if applies)
    header_class = f' class="{header_classes}"' if header_classes else ""
    status_markup = (f'<span class="status"><i aria-hidden="true"></i>'
                     f'{html.escape(status)}</span>' if show_status else "")
    footer = (f'<footer>{status_markup}<span class="identity">{html.escape(identity)}</span></footer>'
              if status_markup or identity else "")
    clock_script = CLOCK_SCRIPT if show_clock else ""
    return f"""<!doctype html>
<html lang="fr"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{html.escape(title)} · Display Control</title>
<style>{SCREEN_CSS}</style></head>
<body class="{tone}" data-timezone="{timezone}" data-state="{html.escape(state, quote=True)}" data-low-power="{'true' if low_power else 'false'}"{expiry_attribute}><div class="screen">
<header{header_class}><div class="brand">{BRAND_MARK}
<span>Display Control</span><span class="brand-release">{RELEASE_LABEL}</span></div>
{clock}{date}{actions}</header>
<main>{content}</main>
{footer}
</div><script{nonce_attribute}>{clock_script}\n{script}</script></body></html>"""


def status_screen(state: str, name: str = "", *, nonce: str = "") -> str:
    states = {
        "paired": ("Prêt à diffuser.", "Écran appairé", "success", "✓",
                   "Tout est prêt",
                   "Votre écran est appairé. Choisissez maintenant le contenu "
                   "à afficher depuis le contrôleur.",
                   "Dans le tableau de bord, sélectionnez cet écran et renseignez l’URL du contenu."),
        "offline": ("On se reconnecte.", "Contrôleur indisponible", "warning", "↻",
                    "Un instant…",
                    "Le contrôleur est momentanément indisponible. "
                    "Votre contenu reviendra dès que la connexion sera rétablie.",
                    "Si l’attente se prolonge, vérifiez le réseau et le contrôleur."),
        "pending": ("La connexion se prépare.", "Appairage en cours", "neutral", "↗",
                    "Presque prêt",
                    "Nous attendons la confirmation du contrôleur.",
                    "L’écran se mettra à jour automatiquement."),
        "connecting": ("Connexion en cours.", "Connexion au contrôleur", "neutral", "↗",
                       "Un instant…",
                       "Cet écran contacte le contrôleur pour obtenir son code d’appairage.",
                       "Le code s’affichera ici dans quelques secondes."),
        "unknown": ("Reconnectons cet écran.", "Appairage introuvable", "warning", "!",
                    "Une vérification est nécessaire",
                    "Cet appairage n’est plus disponible.",
                    "Vérifiez l’association de cet écran depuis le tableau de bord."),
    }
    title, status, tone, icon, subtitle, description, note = states[state]
    if state == "paired":
        icon = '<svg viewBox="0 0 48 48"><path class="checkmark" d="M12 25l8 8 17-19"/></svg>'
    elif state in {"pending", "offline", "connecting"}:
        icon = '<span class="tv-loader"><i></i><i></i><i></i><i></i></span>'
    content = f"""<section class="state-panel">
<div class="state-icon" aria-hidden="true">{icon}</div>
<p class="eyebrow">{html.escape(subtitle)}</p><h1>{title}</h1>
<p class="description">{description}</p><p class="state-note">{note}</p>
</section>"""
    return screen_page(status, status, content, tone=tone, identity=name,
                       state=state, nonce=nonce)
