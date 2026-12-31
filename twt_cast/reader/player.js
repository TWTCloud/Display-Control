export class ReaderApiError extends Error {
  constructor(code, status = 0, retryAfter = 0) {
    super(code);
    this.name = "ReaderApiError";
    this.code = code;
    this.status = status;
    this.retryAfter = retryAfter;
  }
}

export function createReaderApi(fetcher = fetch, { timeoutMs = 10000 } = {}) {
  let csrfToken = "";
  let postTail = Promise.resolve();

  async function executeRequest(path, body, { keepalive = false } = {}) {
    const method = body === undefined ? "GET" : "POST";
    // Headers are constructed only when this request reaches the queue. A renew
    // may rotate the cookie and its CSRF token before the next POST is started.
    const headers = { Accept: "application/json" };
    if (method === "POST") {
      headers["Content-Type"] = "application/json";
      if (csrfToken) headers["X-CSRF-Token"] = csrfToken;
    }
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), timeoutMs);
    let response;
    let data;
    try {
      response = await fetcher(path, {
        method,
        headers,
        body: method === "POST" ? JSON.stringify(body) : undefined,
        cache: "no-store",
        credentials: "same-origin",
        signal: controller.signal,
        ...(keepalive ? { keepalive: true } : {}),
      });
      try { data = await response.json(); }
      catch { throw new ReaderApiError(controller.signal.aborted ? "network_error" :
        response.ok ? "invalid_message" : "server_error", response.status); }
    } catch (error) {
      if (error instanceof ReaderApiError) throw error;
      throw new ReaderApiError("network_error");
    } finally {
      clearTimeout(timeout);
    }
    if (!response.ok) {
      const code = typeof data?.error === "string" ? data.error : "server_error";
      const retryAfter = Number.parseInt(response.headers.get("Retry-After") || "0", 10);
      throw new ReaderApiError(code, response.status, Number.isFinite(retryAfter) ? retryAfter : 0);
    }
    if (!data || typeof data !== "object" || Array.isArray(data)) throw new ReaderApiError("invalid_message", response.status);
    if (typeof data.csrf_token === "string") csrfToken = data.csrf_token;
    return data;
  }

  function request(path, body, options) {
    if (body === undefined) return executeRequest(path, body, options);
    const next = postTail.then(() => executeRequest(path, body, options));
    postTail = next.then(() => undefined, () => undefined);
    return next;
  }

  return {
    get csrfToken() { return csrfToken; },
    resetCsrf() { csrfToken = ""; },
    session: async () => {
      const result = await request("/v2/reader/session");
      csrfToken = typeof result.csrf_token === "string" ? result.csrf_token : "";
      return result;
    },
    pairing: () => request("/v2/reader/pairing", {}),
    renew: () => request("/v2/reader/renew", {}),
    ticket: () => request("/v2/reader/ticket", {}),
    sync: (instance, appliedRevision, generation, messages) => request("/v2/reader/sync", {
      instance,
      applied_revision: appliedRevision,
      ...(generation === null ? {} : { generation }),
      messages,
    }),
    release: (instance, appliedRevision, generation) => {
      if (!csrfToken || generation === null) return Promise.resolve();
      const body = {
        instance,
        applied_revision: appliedRevision,
        generation,
        messages: [{ protocol_version: 2, type: "release" }],
      };
      // This can wait behind an in-flight renew. If pagehide freezes it, the
      // server still expires the silent lease after 60 s.
      return request("/v2/reader/sync", body, { keepalive: true }).then(() => {}, () => {});
    },
  };
}

export function isAllowedTarget(raw, adminOrigin, readerOrigin) {
  if (typeof raw !== "string" || !raw || raw !== raw.trim() || /[\\\u0000-\u001f\u007f]/.test(raw)) return false;
  try {
    const target = new URL(raw);
    if (target.protocol !== "https:" || target.username || target.password) return false;
    return target.origin !== adminOrigin && target.origin !== readerOrigin;
  } catch { return false; }
}

const FRAME_TIMEOUT_MS = 12000;
const CONTROLS_IDLE_MS = 5000;
const CHALLENGE_TYPE = "display-control.render.challenge";
const READY_TYPE = "display-control.render.ready";
const REVISION_KEY = "display-control.reader.applied-revisions.v2";
const MAX_REVISION_IDS = 32;
const SURFACE_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function browserRevisionStorage() {
  try { return globalThis.localStorage ?? null; }
  catch { return null; }
}

function storedRevisions(storage) {
  try {
    const raw = storage?.getItem(REVISION_KEY) || "[]";
    if (raw.length > 4096) return [];
    const value = JSON.parse(raw);
    if (!Array.isArray(value)) return [];
    return value.filter((entry) => Array.isArray(entry) && entry.length === 2 &&
      typeof entry[0] === "string" && SURFACE_ID.test(entry[0]) &&
      Number.isSafeInteger(entry[1]) && entry[1] >= 0).slice(-MAX_REVISION_IDS);
  } catch { return []; }
}

function revisionFor(rows, surfaceId) {
  return rows.reduce((highest, [id, revision]) =>
    id === surfaceId ? Math.max(highest, revision) : highest, 0);
}

export function readerBootstrapRoute(answer) {
  if (answer?.screen === "pairing" || answer?.screen === "waiting") return "pairing";
  if (answer?.screen === "ready") return typeof answer.surface_id === "string" &&
    SURFACE_ID.test(answer.surface_id) ? "reader" : "error";
  if (answer?.screen === "expired" || answer?.screen === "revoked") return answer.screen;
  return "error";
}

function randomNonce() {
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function createPlayer({ screens, doc = document, readerOrigin = location.origin,
  win = typeof window === "undefined" ? null : window, makeNonce = randomNonce,
  frameTimeoutMs = FRAME_TIMEOUT_MS, revisionStorage = browserRevisionStorage() }) {
  const stage = doc.getElementById("frame-stage");
  const english = screens.language === "en";
  let currentFrame = null;
  let currentUrl = null;
  let appliedRevision = 0;
  let revisionHint = 0;
  let hasAppliedState = false;
  let boundSurfaceId = null;
  let currentGeneration = null;
  let stageToken = 0;
  let adminOrigin = null;
  let wakeLock = null;
  let renderReporter = null;
  let activeProof = null;
  let navigationPending = false;
  let wakeControls = () => {};
  const cooperativeReporting = !!win?.addEventListener && typeof makeNonce === "function" &&
    (makeNonce !== randomNonce || typeof globalThis.crypto?.getRandomValues === "function");

  function rememberApplied(revision) {
    if (!boundSurfaceId || !Number.isSafeInteger(revision) || revision < 0) return;
    revisionHint = Math.max(revisionHint, revision);
    try {
      const previous = storedRevisions(revisionStorage);
      revisionHint = Math.max(revisionHint, revisionFor(previous, boundSurfaceId));
      const rows = previous.filter((entry) => entry[0] !== boundSurfaceId);
      rows.push([boundSurfaceId, revisionHint]);
      revisionStorage?.setItem(REVISION_KEY, JSON.stringify(rows.slice(-MAX_REVISION_IDS)));
    } catch { /* This page can still report its in-memory revision. */ }
  }

  function bindSurface(surfaceId) {
    if (typeof surfaceId !== "string" || !SURFACE_ID.test(surfaceId)) return false;
    if (boundSurfaceId !== surfaceId) {
      clear();
      boundSurfaceId = surfaceId;
      revisionHint = 0;
    }
    revisionHint = Math.max(revisionHint, revisionFor(storedRevisions(revisionStorage), surfaceId));
    return true;
  }

  function prepareProof(frame, url, generation, revision) {
    activeProof = null;
    if (!cooperativeReporting || !frame?.contentWindow) return;
    try {
      activeProof = {
        frame,
        origin: new URL(url).origin,
        nonce: makeNonce(),
        generation,
        revision,
        sent: false,
        reported: false,
      };
    } catch { /* No challenge means the render remains unknown. */ }
  }

  function requestCooperativeProof(generation, revision) {
    const proof = activeProof;
    if (!proof || proof.sent || proof.frame !== currentFrame ||
        proof.generation !== generation || proof.revision !== revision) return false;
    try {
      proof.frame.contentWindow.postMessage({
        protocol_version: 2,
        type: CHALLENGE_TYPE,
        nonce: proof.nonce,
        generation,
        revision,
      }, proof.origin);
      proof.sent = true;
      return true;
    } catch { return false; }
  }

  function onMessage(event) {
    const proof = activeProof;
    const data = event.data;
    if (!proof || navigationPending || !proof.sent || proof.reported || !renderReporter ||
        proof.frame !== currentFrame || event.source !== currentFrame.contentWindow ||
        event.origin !== proof.origin || !data || typeof data !== "object" || Array.isArray(data) ||
        data.protocol_version !== 2 || data.type !== READY_TYPE || data.nonce !== proof.nonce ||
        data.generation !== proof.generation || data.revision !== proof.revision ||
        currentGeneration !== proof.generation || appliedRevision !== proof.revision) return;
    try {
      if (renderReporter({ generation: proof.generation, revision: proof.revision, nonce: proof.nonce }) === true) {
        proof.reported = true;
      }
    } catch { /* A reporting failure leaves the render unknown. */ }
  }

  if (cooperativeReporting) win.addEventListener("message", onMessage);

  function makeFrame(url) {
    const frame = doc.createElement("iframe");
    frame.className = "reader-frame next";
    frame.setAttribute("title", english ? "Display content" : "Contenu de l’écran");
    frame.setAttribute("sandbox", "allow-scripts allow-same-origin allow-forms");
    frame.setAttribute("referrerpolicy", "no-referrer");
    frame.setAttribute("allow", "autoplay; fullscreen");
    frame.setAttribute("allowfullscreen", "");
    frame.addEventListener("load", () => {
      if (frame !== currentFrame || !currentUrl || navigationPending) return;
      const wasReady = activeProof?.reported === true;
      prepareProof(frame, currentUrl, currentGeneration, appliedRevision);
      if (!wasReady || renderReporter?.({ render: "unknown", generation: currentGeneration,
        revision: appliedRevision, nonce: activeProof?.nonce || "" }) === true) {
        requestCooperativeProof(currentGeneration, appliedRevision);
      }
    });
    frame.src = url;
    return frame;
  }

  async function navigate(url, generation, revision) {
    activeProof = null;
    navigationPending = true;
    const token = ++stageToken;
    const frame = makeFrame(url);
    for (const stale of stage.querySelectorAll(".reader-frame.next")) stale.remove();
    const loaded = new Promise((resolve) => {
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        clearTimeout(timeout);
        resolve();
      };
      frame.addEventListener("load", finish, { once: true });
      frame.addEventListener("error", finish, { once: true });
      const timeout = setTimeout(finish, frameTimeoutMs);
    });
    stage.append(frame);
    await loaded;
    if (token !== stageToken) {
      frame.remove();
      return false;
    }
    // Keep the loaded iframe attached so the browser does not reload its document.
    currentFrame?.remove();
    frame.className = "reader-frame current";
    currentFrame = frame;
    currentUrl = url;
    currentGeneration = generation;
    navigationPending = false;
    prepareProof(frame, url, generation, revision);
    if (screens.current !== "reconnecting" && screens.current !== "offline") screens.show("ready");
    return true;
  }

  async function applyState(state) {
    if (!state || state.output !== "web" || !Number.isSafeInteger(state.generation) || state.generation < 0 ||
        !Number.isSafeInteger(state.revision) || state.revision < 0) {
      return { status: "failed", error: "invalid_message" };
    }
    if (state.revision < appliedRevision) return null;
    const content = state.content;
    if (content !== null && (content?.kind !== "web_url" || !isAllowedTarget(content.url, adminOrigin, readerOrigin))) {
      return { status: "failed", error: "invalid_url" };
    }
    const url = content === null ? null : content.url;
    if (state.revision === appliedRevision && url === currentUrl) {
      if (state.generation !== currentGeneration) {
        currentGeneration = state.generation;
        if (currentFrame) prepareProof(currentFrame, url, state.generation, state.revision);
      }
      screens.show(url ? "ready" : "waiting");
      hasAppliedState = true;
      rememberApplied(state.revision);
      return { status: "applied", render: "unknown" };
    }
    if (url === null) {
      clear();
      appliedRevision = state.revision;
      hasAppliedState = true;
      currentGeneration = state.generation;
      rememberApplied(state.revision);
      screens.show("waiting");
      return { status: "applied", render: "unknown" };
    }
    if (!currentFrame) {
      screens.show("ready");
      wakeControls();
    }
    const accepted = await navigate(url, state.generation, state.revision);
    if (!accepted) return null;
    appliedRevision = state.revision;
    hasAppliedState = true;
    rememberApplied(state.revision);
    // A load event only says that navigation ended; it does not prove that a third-party page rendered.
    return { status: "applied", render: "unknown" };
  }

  function clear() {
    stageToken += 1;
    activeProof = null;
    navigationPending = false;
    stage.replaceChildren();
    currentFrame = null;
    currentUrl = null;
    appliedRevision = 0;
    hasAppliedState = false;
    currentGeneration = null;
  }

  async function reloadContent() {
    if (!currentUrl) return false;
    const accepted = await navigate(currentUrl, currentGeneration, appliedRevision);
    if (accepted && renderReporter?.({ render: "unknown", generation: currentGeneration,
      revision: appliedRevision, nonce: activeProof?.nonce || "" }) === true) {
      requestCooperativeProof(currentGeneration, appliedRevision);
    }
    return accepted;
  }

  function bindControlsVisibility() {
    const controls = doc.querySelector(".player-controls");
    const isIdle = () => controls.classList.contains("idle");
    let idleTimer = null;
    wakeControls = () => {
      clearTimeout(idleTimer);
      controls.classList.remove("idle");
      idleTimer = setTimeout(() => {
        // Once the content itself is in use, only the controls' corner may intercept a tap.
        controls.classList.toggle("content-active", !!currentFrame && doc.activeElement === currentFrame);
        controls.classList.add("idle");
      }, CONTROLS_IDLE_MS);
    };
    doc.addEventListener("mousemove", (event) => {
      // Browsers emit a motionless mousemove when the idle veil appears under a still cursor.
      if (event.movementX || event.movementY) wakeControls();
    });
    for (const type of ["mousedown", "wheel", "focusin"]) {
      doc.addEventListener(type, () => wakeControls(), { passive: true });
    }
    // The gesture that reveals the controls must not also press a button nobody could see.
    controls.addEventListener("touchstart", (event) => {
      if (isIdle()) event.preventDefault();
      wakeControls();
    }, { passive: false });
    doc.addEventListener("keydown", (event) => {
      if (isIdle() && event.key !== "Tab" && controls.contains(event.target)) event.preventDefault();
      wakeControls();
    });
    wakeControls();
  }

  function bindControls() {
    bindControlsVisibility();
    doc.getElementById("fullscreen-button").addEventListener("click", async () => {
      try {
        if (!stage.requestFullscreen) throw new Error("unavailable");
        await stage.requestFullscreen();
        screens.actionMessage(english ? "Full screen enabled." : "Plein écran activé.");
      } catch { screens.actionMessage(english ? "Full screen is unavailable in this browser." : "Le plein écran n’est pas disponible dans ce navigateur."); }
    });
    doc.getElementById("wake-button").addEventListener("click", async () => {
      try {
        if (!navigator.wakeLock?.request) throw new Error("unavailable");
        wakeLock = await navigator.wakeLock.request("screen");
        screens.actionMessage(english ? "Asked the browser to keep the display awake." : "Maintien de l’écran actif demandé.");
      } catch { screens.actionMessage(english ? "This browser cannot keep the display awake." : "Le maintien de l’écran actif n’est pas disponible ici."); }
    });
    doc.addEventListener("visibilitychange", async () => {
      if (doc.visibilityState !== "visible" || !wakeLock || !wakeLock.released) return;
      try { wakeLock = await navigator.wakeLock.request("screen"); }
      catch {
        screens.actionMessage(english ? "The display may now go to sleep." : "Le maintien de l’écran actif s’est arrêté.");
        wakeControls();
      }
    });
  }

  return {
    applyState, clear, reloadContent, bindControls, requestCooperativeProof, bindSurface,
    cooperativeReporting,
    setRenderReporter(callback) { renderReporter = typeof callback === "function" ? callback : null; },
    setAdminOrigin(value) { adminOrigin = value; },
    get appliedRevision() { return hasAppliedState ? appliedRevision : revisionHint; },
    get currentUrl() { return currentUrl; },
  };
}
