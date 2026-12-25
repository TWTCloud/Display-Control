import { createScreens } from "./screens.js";
import { createReaderApi, createPlayer, readerBootstrapRoute } from "./player.js";
import { createPairing } from "./pairing.js";
import { createConnection } from "./connection.js";
import { createTabLease } from "./instance.js";

const RELOAD_KEY = "display-control.reader.auto-reloads.v2";
const RENEW_INTERVAL_MS = 23 * 60 * 60 * 1000;
const RELOAD_CHECK_MS = 5 * 60 * 1000;

function canAutoReload(newBuild) {
  try {
    const saved = JSON.parse(sessionStorage.getItem(RELOAD_KEY) || "{}");
    const now = Date.now();
    const times = Array.isArray(saved.times) ? saved.times.filter((value) => Number.isFinite(value) && value > now - 3600000 && value <= now) : [];
    const builds = Array.isArray(saved.builds) ? saved.builds.filter((value) => typeof value === "string") : [];
    if (times.length >= 3 || builds.includes(newBuild)) return false;
    sessionStorage.setItem(RELOAD_KEY, JSON.stringify({ times: [...times, now], builds: [...builds, newBuild].slice(-16) }));
    return true;
  } catch { return false; }
}

const screens = createScreens();
const api = createReaderApi();
const player = createPlayer({ screens });
let instance = null;
let connection = null;
let bootstrapBuild = null;
let versionProbe = null;
let lastRenewAt = performance.now();
let booting = false;
let renewing = false;
let binding = null;
let rebindAgain = false;
let pageHidden = false;
const tabLease = createTabLease({ onConflict: () => {
  // Stop the socket before acquiring a new identity when another tab takes this one.
  stopConnection();
  rebindInstance(true);
} });

async function checkBuild() {
  if (screens.current !== "error") return;
  try {
    const answer = await api.session();
    if (typeof answer.build_id === "string" && answer.build_id !== bootstrapBuild && canAutoReload(answer.build_id)) {
      location.reload();
    }
  } catch { /* Keep the readable error screen while the service is unavailable. */ }
}

function probeUnsupportedVersion() {
  if (versionProbe !== null) return;
  versionProbe = setInterval(checkBuild, RELOAD_CHECK_MS);
}

function stopProbe() {
  if (versionProbe !== null) clearInterval(versionProbe);
  versionProbe = null;
}

function stopConnection() {
  connection?.stop();
  connection = null;
}

const pairing = createPairing({ api, screens, onClaimed: () => { boot(); } });

function startConnection(answer) {
  if (!instance) return;
  stopConnection();
  let storage = null;
  try { storage = localStorage; } catch { /* No durable UUID store means no command effect. */ }
  connection = createConnection({
    api, screens, player, instance, storage,
    applicationVersion: answer.application_version,
    buildId: answer.build_id,
    onTerminal: (code) => {
      if (code === "unsupported_version") probeUnsupportedVersion();
      if (code === "invalid_csrf") queueMicrotask(boot);
    },
    onBuildId: () => { /* The active build changes only after a page reload. */ },
  });
  connection.start();
}

async function boot() {
  if (!instance) return;
  if (booting) return;
  booting = true;
  stopProbe();
  stopConnection();
  try {
    const answer = await api.session();
    if (typeof answer.application_version !== "string" || typeof answer.build_id !== "string") {
      screens.error("invalid_message");
      return;
    }
    bootstrapBuild = answer.build_id;
    screens.name(answer.name);
    const route = readerBootstrapRoute(answer);
    if (route === "pairing") { player.clear(); pairing.start(); return; }
    pairing.stop();
    if (route === "expired" || route === "revoked") {
      player.clear();
      screens.show(route);
      return;
    }
    if (route !== "reader" || !player.bindSurface(answer.surface_id)) {
      player.clear();
      screens.error("invalid_message");
      return;
    }
    if (!api.csrfToken) { screens.error("invalid_csrf"); return; }
    screens.show("loading");
    startConnection(answer);
  } catch (error) {
    if (error?.code === "session_expired") { player.clear(); screens.show("expired"); }
    else if (error?.code === "revoked") { player.clear(); screens.show("revoked"); }
    else if (error?.code === "network_error" || error?.status >= 500) { screens.show("offline"); setTimeout(boot, 5000); }
    else {
      screens.error(error?.code || "invalid_message");
      if (error?.code === "unsupported_version") probeUnsupportedVersion();
    }
  } finally { booting = false; }
}

async function renewIfDue() {
  if (!connection || renewing || performance.now() - lastRenewAt < RENEW_INTERVAL_MS) return;
  renewing = true;
  try {
    const answer = await api.renew();
    lastRenewAt = performance.now();
    if (answer.screen === "expired" || answer.screen === "revoked") {
      stopConnection();
      player.clear();
      screens.show(answer.screen);
    }
  } catch (error) {
    if (error?.code === "session_expired" || error?.code === "revoked") {
      stopConnection();
      player.clear();
      screens.show(error.code === "revoked" ? "revoked" : "expired");
    } else if (error?.code === "invalid_csrf") boot();
  } finally { renewing = false; }
}

async function rebindInstance(forceNew = false) {
  if (binding) {
    rebindAgain ||= forceNew;
    return binding;
  }
  stopConnection();
  binding = (async () => {
    const claimed = await tabLease.claim({ forceNew });
    if (pageHidden) { tabLease.release(); return; }
    instance = claimed.instance;
    await boot();
  })();
  try { await binding; }
  finally {
    binding = null;
    if (pageHidden) rebindAgain = false;
    else if (rebindAgain) {
      rebindAgain = false;
      queueMicrotask(() => rebindInstance(true));
    }
  }
}

// CSS alone cannot tell a zoomed window from a narrow one: only the outer width ignores zoom.
// Rounding hides window borders and scrollbars, so that 100% stays exactly 1.
function followBrowserZoom() {
  const root = document.documentElement;
  if (!window.outerWidth || !root.clientWidth) return;
  root.style.setProperty("--zoom", String(Math.round(window.outerWidth / root.clientWidth * 20) / 20));
}

followBrowserZoom();
window.addEventListener("resize", followBrowserZoom);
player.bindControls();
document.getElementById("pairing-retry").addEventListener("click", () => pairing.retry());
for (const button of document.querySelectorAll(".restart-pairing")) {
  button.addEventListener("click", () => {
    stopConnection();
    player.clear();
    api.resetCsrf();
    pairing.start();
  });
}
document.getElementById("reload-button").addEventListener("click", () => location.reload());
window.addEventListener("pagehide", () => {
  pageHidden = true;
  tabLease.release();
});
window.addEventListener("pageshow", async (event) => {
  if (event.persisted) {
    pageHidden = false;
    await rebindInstance();
  }
  renewIfDue();
});
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") {
    tabLease.verifyOwnership();
    renewIfDue();
  }
});
setInterval(renewIfDue, 60 * 60 * 1000);
rebindInstance();
