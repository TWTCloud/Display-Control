{# SPDX-License-Identifier: AGPL-3.0-only #}
const clock = document.getElementById('clock');
const date = document.getElementById('date');
const language = document.documentElement.lang === 'fr' ? 'fr-FR' : 'en-GB';
let timeZone = document.body.dataset.timezone;
try { new Intl.DateTimeFormat(language, {timeZone}); }
catch (_) { timeZone = undefined; }
const timeFormat = new Intl.DateTimeFormat(language, {
  hour:'2-digit', minute:'2-digit', second:'2-digit', timeZone
});
const dateFormat = new Intl.DateTimeFormat(language, {
  weekday:'long', day:'numeric', month:'long', year:'numeric', timeZone
});
let displayedDate = '';
function updateKioskTime() {
  const now = new Date();
  clock.textContent = timeFormat.format(now);
  clock.dateTime = now.toISOString();
  const formattedDate = dateFormat.formatToParts(now).map((part) =>
    part.type === 'weekday' || part.type === 'month' ?
      part.value.charAt(0).toLocaleUpperCase(language) + part.value.slice(1) : part.value
  ).join('');
  if (formattedDate !== displayedDate) {
    displayedDate = formattedDate;
    date.textContent = formattedDate;
    date.dateTime = now.toISOString();
  }
  window.setTimeout(updateKioskTime, 1000 - (Date.now() % 1000));
}
updateKioskTime();
