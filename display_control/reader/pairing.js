import { ERROR_MESSAGES } from "./screens.js";

const PAIRING_CODE = /^[23456789ABCDEFGHJKMNPQRSTUVWXYZ]{8}$/;
const QR_IMAGE = /^data:image\/(?:png|svg\+xml)(?:;[^,]*)?,/i;

export function formatRemaining(seconds) {
  const remaining = Math.max(0, Math.ceil(Number.isFinite(seconds) ? seconds : 0));
  return `${String(Math.floor(remaining / 60)).padStart(2, "0")}:${String(remaining % 60).padStart(2, "0")}`;
}

export function createPairing({ api, screens, onClaimed, clock = performance,
  setTimeoutFn = setTimeout, clearTimeoutFn = clearTimeout,
  setIntervalFn = setInterval, clearIntervalFn = clearInterval }) {
  let active = false;
  let busy = false;
  let nextPoll = null;
  let countdown = null;
  let expiresAt = 0;
  let run = 0;

  function stop() {
    active = false;
    run += 1;
    clearTimeoutFn(nextPoll);
    clearIntervalFn(countdown);
    nextPoll = null;
    countdown = null;
  }

  function updateRemaining() {
    if (!expiresAt) { screens.remaining("--:--"); return; }
    screens.remaining(formatRemaining((expiresAt - clock.now()) / 1000));
  }

  function schedule(seconds) {
    clearTimeoutFn(nextPoll);
    if (active) nextPoll = setTimeoutFn(poll, Math.max(1, seconds) * 1000);
  }

  async function poll() {
    if (!active || busy) return;
    busy = true;
    const thisRun = run;
    try {
      const result = await api.pairing();
      if (thisRun !== run) return;
      if (result.screen === "ready") {
        stop();
        onClaimed();
        return;
      }
      if (result.screen !== "waiting" || !PAIRING_CODE.test(result.code || "") || typeof result.qr !== "string" ||
          !QR_IMAGE.test(result.qr) || !Number.isFinite(result.expires_in) || result.expires_in < 0) {
        throw new Error("invalid_message");
      }
      screens.show("pairing");
      screens.pairing(result.code, result.qr);
      screens.pairingMessage("");
      expiresAt = clock.now() + Math.max(0, result.expires_in) * 1000;
      updateRemaining();
      if (!api.csrfToken) await api.session();
      if (thisRun === run) schedule(4);
    } catch (error) {
      if (thisRun !== run) return;
      const code = error?.code || error?.message || "network_error";
      if (code === "session_expired" || code === "revoked") {
        stop();
        screens.show(code === "revoked" ? "revoked" : "expired");
        return;
      }
      if (code === "invalid_csrf") {
        try {
          const bootstrap = await api.session();
          if (thisRun !== run) return;
          if (bootstrap.screen === "ready") {
            stop();
            onClaimed();
            return;
          }
        } catch { /* The scheduled retry remains the recovery path. */ }
      }
      const limited = code === "too_many_pairings" || code === "too_many_attempts";
      const wait = limited ? Math.max(30, error.retryAfter || 0) : 5;
      screens.show("pairing");
      screens.pairingMessage(ERROR_MESSAGES[code] || "Connexion au contrôleur interrompue. Nouvel essai automatique…",
        !limited);
      schedule(wait);
    } finally { busy = false; }
  }

  function start() {
    stop();
    active = true;
    screens.show("pairing");
    screens.pairingMessage("");
    screens.pairing("", "");
    expiresAt = 0;
    screens.remaining("--:--");
    countdown = setIntervalFn(updateRemaining, 1000);
    if (busy) schedule(1);
    else poll();
  }

  function retry() {
    if (!active || busy) return;
    clearTimeoutFn(nextPoll);
    poll();
  }

  return { start, stop, retry };
}
