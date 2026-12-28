import { createCommands } from "./commands.js";

const BASE_WEB_CAPABILITIES = Object.freeze([
  "content.navigate", "content.reload", "player.reload",
]);
const MAX_FRAME_BYTES = 128 * 1024;
const CLIENT_SILENCE_MS = 45000;
const OFFLINE_AFTER_MS = 120000;
const SYNC_INTERVAL_MS = 30000;

export function retryDelay(attempt, random = Math.random) {
  const base = Math.min(30000, 1000 * (2 ** Math.min(attempt, 10)));
  return Math.min(30000, Math.floor(base + random() * Math.min(base, 5000)));
}

export function createConnection({ api, screens, player, instance, applicationVersion, buildId,
  onTerminal, onBuildId, storage = null, clock = performance }) {
  let running = false;
  let suspended = false;
  let socket = null;
  let socketReady = false;
  let attempting = false;
  let syncing = false;
  let timer = null;
  let retryAt = 0;
  let syncAt = 0;
  let retryCount = 0;
  let heartbeatAt = 0;
  let handshakeAt = 0;
  let lastFrameAt = null;
  let lastContactAt = null;
  let lostAt = null;
  let generation = null;
  let acknowledgedGeneration = null;
  let acknowledgedRevision = null;
  let serverTimeBase = null;
  let serverTimeMono = null;
  let processQueue = Promise.resolve();
  const outbox = [];
  const contactTimeFormat = new Intl.DateTimeFormat(screens.language === "en" ? "en-GB" : "fr-FR",
    { hour: "2-digit", minute: "2-digit" });
  const cooperativeReporting = player.cooperativeReporting === true &&
    typeof player.setRenderReporter === "function" && typeof player.requestCooperativeProof === "function";
  const capabilities = cooperativeReporting ? [...BASE_WEB_CAPABILITIES, "render.cooperative-report"] : BASE_WEB_CAPABILITIES;
  let lastCooperativeNonce = null;
  let expectedProofNonce = null;

  function serverNow() {
    return serverTimeBase === null ? null : serverTimeBase + (clock.now() - serverTimeMono) / 1000;
  }

  function updateServerTime(value) {
    if (Number.isFinite(value)) {
      serverTimeBase = value;
      serverTimeMono = clock.now();
    }
  }

  function send(frame) {
    if (!running || suspended) return false;
    if ("generation" in frame && generation !== null && frame.generation !== generation) return false;
    if (socketReady && socket?.readyState === WebSocket.OPEN) {
      try { socket.send(JSON.stringify(frame)); return true; }
      catch { /* HTTPS sync below retains the message. */ }
    }
    outbox.push(frame);
    syncAt = clock.now();
    return true;
  }

  function onCooperativeProof(proof) {
    if (!cooperativeReporting || !running || suspended || generation === null ||
        !proof || typeof proof.nonce !== "string" ||
        proof.generation !== generation || proof.revision !== player.appliedRevision ||
        acknowledgedGeneration !== proof.generation || acknowledgedRevision !== proof.revision) return false;
    if (proof.render === "unknown") {
      const accepted = send({ protocol_version: 2, type: "state_ack", output: "web",
        generation: proof.generation, revision: proof.revision, status: "applied", render: "unknown" });
      if (accepted) {
        lastCooperativeNonce = null;
        expectedProofNonce = proof.nonce;
      }
      return accepted;
    }
    if (proof.render !== undefined || !proof.nonce || proof.nonce === lastCooperativeNonce ||
        (expectedProofNonce !== null && proof.nonce !== expectedProofNonce)) return false;
    const accepted = send({ protocol_version: 2, type: "state_ack", output: "web",
      generation: proof.generation, revision: proof.revision, status: "applied", render: "ready_cooperative" });
    if (accepted) {
      lastCooperativeNonce = proof.nonce;
      expectedProofNonce = null;
    }
    return accepted;
  }

  const commands = createCommands({
    player, send,
    getGeneration: () => generation,
    getServerNow: serverNow,
    storage,
  });

  function showConnectionState() {
    if (screens.current === "already_open") return;
    const serverEpoch = lastContactAt === null || serverTimeBase === null ? null :
      serverTimeBase + (lastContactAt - serverTimeMono) / 1000;
    screens.lastContact(serverEpoch === null ? null : contactTimeFormat.format(new Date(serverEpoch * 1000)));
    if (navigator.onLine === false || (lostAt !== null && clock.now() - lostAt >= OFFLINE_AFTER_MS)) {
      screens.show("offline");
    } else if (!["already_open", "expired", "revoked", "error"].includes(screens.current)) {
      screens.show("reconnecting");
    }
  }

  function detachSocket() {
    const old = socket;
    socket = null;
    socketReady = false;
    handshakeAt = 0;
    if (old && old.readyState !== WebSocket.CLOSED) {
      old.onopen = null;
      old.onmessage = null;
      old.onerror = null;
      old.onclose = null;
      try { old.close(); } catch { /* Already closed. */ }
    }
  }

  function connectionLost() {
    if (!running || suspended) return;
    const hadSocket = socket !== null;
    detachSocket();
    // A replacement transport may receive a new generation. Old socket messages
    // cannot be replayed safely over its HTTPS lease.
    if (hadSocket) outbox.length = 0;
    if (lostAt === null) lostAt = clock.now();
    retryAt = clock.now() + retryDelay(retryCount++);
    syncAt = clock.now();
    showConnectionState();
  }

  function terminal(code) {
    stop();
    player.clear();
    commands.clear();
    if (code === "revoked") screens.show("revoked");
    else if (code === "session_expired") screens.show("expired");
    else screens.error(code);
    onTerminal?.(code);
  }

  async function applyState(state) {
    if (!state || state.output !== "web" || !Number.isInteger(state.generation)) {
      terminal("invalid_message");
      return;
    }
    if (generation !== null && state.generation !== generation) return;
    const result = await player.applyState(state);
    if (!result || !running || state.generation !== generation) return;
    // The player leaves the notice in place while it loads: only the connection knows that it is back.
    if (result.status === "applied" && lostAt === null) screens.show(player.currentUrl ? "ready" : "waiting");
    if (result.status === "applied" && acknowledgedGeneration === state.generation && acknowledgedRevision === state.revision) return;
    const accepted = send({
      protocol_version: 2,
      type: "state_ack",
      output: "web",
      generation: state.generation,
      revision: state.revision,
      ...result,
    });
    if (accepted && result.status === "applied") {
      acknowledgedGeneration = state.generation;
      acknowledgedRevision = state.revision;
      if (cooperativeReporting) player.requestCooperativeProof(state.generation, state.revision);
    }
  }

  async function dispatch(frame) {
    if (!running) return;
    if (!frame || frame.protocol_version !== 2 || typeof frame.type !== "string") {
      terminal("invalid_message");
      return;
    }
    if (frame.type === "welcome") {
      const surface = Array.isArray(frame.surfaces) && frame.surfaces.length === 1 ? frame.surfaces[0] : null;
      if (!surface || surface.output !== "web" || !Number.isInteger(surface.generation)) { terminal("invalid_message"); return; }
      if (generation !== null && generation !== surface.generation) {
        commands.clear();
        lastCooperativeNonce = null;
        expectedProofNonce = null;
        for (let index = outbox.length - 1; index >= 0; index -= 1) {
          if ("generation" in outbox[index] && outbox[index].generation !== surface.generation) outbox.splice(index, 1);
        }
      }
      generation = surface.generation;
      updateServerTime(frame.server_time);
      player.setAdminOrigin(frame.admin_origin);
      if (typeof frame.build_id === "string") onBuildId?.(frame.build_id);
      socketReady = socket?.readyState === WebSocket.OPEN;
      heartbeatAt = clock.now() + Math.max(1, Number(frame.heartbeat_seconds) || 20) * 1000;
      retryCount = 0;
      lostAt = null;
      return;
    }
    if (frame.type === "snapshot") {
      if (generation === null) { terminal("invalid_message"); return; }
      const surface = Array.isArray(frame.surfaces) && frame.surfaces.length === 1 ? frame.surfaces[0] : null;
      if (!surface || surface.output !== "web") { terminal("invalid_message"); return; }
      await applyState(surface);
      return;
    }
    if (frame.type === "state") {
      if (generation === null) { terminal("invalid_message"); return; }
      await applyState(frame);
      return;
    }
    if (frame.type === "heartbeat_ack") { updateServerTime(frame.server_time); return; }
    if (frame.type === "command") {
      if (generation === null) { terminal("invalid_message"); return; }
      commands.onCommand(frame);
      return;
    }
    if (frame.type === "execute_grant") {
      if (generation === null) { terminal("invalid_message"); return; }
      await commands.onGrant(frame);
      return;
    }
    if (frame.type === "revoked") { terminal(frame.output === "web" ? "revoked" : "invalid_message"); return; }
    if (frame.type === "error") {
      if (frame.code === "already_open") {
        detachSocket();
        screens.show("already_open");
        retryAt = clock.now() + 5000;
        syncAt = Number.POSITIVE_INFINITY;
        return;
      }
      if (frame.code === "invalid_ticket" || frame.code === "stale_generation") {
        connectionLost();
        return;
      }
      terminal(frame.code);
      return;
    }
    terminal("invalid_message");
  }

  function enqueue(frame) {
    processQueue = processQueue.then(() => dispatch(frame)).catch(() => { if (running) terminal("invalid_message"); });
    return processQueue;
  }

  async function attemptWebSocket() {
    if (!running || suspended || attempting || syncing || socket || outbox.length) return;
    attempting = true;
    retryAt = Number.POSITIVE_INFINITY;
    try {
      const answer = await api.ticket();
      if (!running || suspended) return;
      if (typeof answer.ticket !== "string" || !answer.ticket) {
        terminal("invalid_message");
        return;
      }
      const address = new URL("/v2/readers/ws", location.origin);
      address.protocol = "wss:";
      const ws = new WebSocket(address.href);
      socket = ws;
      handshakeAt = clock.now() + 5000;
      lastFrameAt = clock.now();
      ws.addEventListener("open", () => {
        if (socket !== ws || !running || suspended) return;
        ws.send(JSON.stringify({
          protocol_version: 2,
          type: "hello",
          protocol_minor: 0,
          client_kind: "web",
          application_version: applicationVersion,
          build_id: buildId,
          instance,
          ticket: answer.ticket,
          surfaces: [{ output: "web", capabilities, applied_revision: player.appliedRevision }],
        }));
      });
      ws.addEventListener("message", (event) => {
        if (socket !== ws) return;
        if (typeof event.data !== "string" || new TextEncoder().encode(event.data).length > MAX_FRAME_BYTES) {
          terminal("invalid_message");
          return;
        }
        lastFrameAt = clock.now();
        lastContactAt = lastFrameAt;
        try { enqueue(JSON.parse(event.data)); }
        catch { terminal("invalid_message"); }
      });
      ws.addEventListener("close", () => { if (socket === ws) connectionLost(); });
      ws.addEventListener("error", () => { if (socket === ws) connectionLost(); });
    } catch (error) {
      if (["session_expired", "revoked", "unsupported_version", "origin_refused", "invalid_csrf"].includes(error?.code)) terminal(error.code);
      else connectionLost();
    } finally { attempting = false; }
  }

  async function sync() {
    if (!running || suspended || syncing || attempting || socket || clock.now() < syncAt) return;
    syncing = true;
    syncAt = clock.now() + SYNC_INTERVAL_MS;
    const batch = outbox.slice();
    try {
      const response = await api.sync(instance, player.appliedRevision, generation, batch);
      if (!running || suspended) return;
      outbox.splice(0, batch.length);
      lastContactAt = clock.now();
      lastFrameAt = lastContactAt;
      lostAt = null;
      if (typeof response.build_id === "string") onBuildId?.(response.build_id);
      if (!Array.isArray(response.messages) || !response.snapshot || response.snapshot.type !== "snapshot") {
        terminal("invalid_message");
        return;
      }
      const welcomes = response.messages.filter((message) => message.type === "welcome");
      const others = response.messages.filter((message) => message.type !== "welcome");
      for (const message of welcomes) await enqueue(message);
      if (!running) return;
      await enqueue(response.snapshot);
      if (!running) return;
      for (const message of others) await enqueue(message);
      retryCount = 0;
    } catch (error) {
      if (["session_expired", "revoked", "unsupported_version", "origin_refused", "invalid_csrf"].includes(error?.code)) {
        terminal(error.code);
      } else if (error?.code === "already_open") {
        screens.show("already_open");
        syncAt = Number.POSITIVE_INFINITY;
        retryAt = clock.now() + 5000;
      } else if (error?.code && !["network_error", "server_error", "invalid_ticket", "stale_generation"].includes(error.code)) {
        terminal(error.code);
      } else {
        if (lostAt === null) lostAt = clock.now();
        showConnectionState();
      }
    } finally { syncing = false; }
  }

  function tick() {
    if (!running || suspended) return;
    const now = clock.now();
    if (socket && handshakeAt && now >= handshakeAt && !socketReady) connectionLost();
    if (socket && lastFrameAt !== null && now - lastFrameAt >= CLIENT_SILENCE_MS) connectionLost();
    if (socketReady && socket?.readyState === WebSocket.OPEN && now >= heartbeatAt) {
      send({ protocol_version: 2, type: "heartbeat" });
      heartbeatAt = now + 20000;
    }
    if (!socket && !attempting && !syncing) {
      if (now >= syncAt) sync();
      else if (now >= retryAt && !outbox.length) attemptWebSocket();
    }
    if (!socketReady && lostAt !== null && screens.current !== "already_open") showConnectionState();
    timer = setTimeout(tick, 1000);
  }

  function wake() {
    if (!running) return;
    suspended = false;
    retryAt = clock.now();
    if (lostAt !== null) syncAt = clock.now();
    clearTimeout(timer);
    timer = setTimeout(tick, 0);
  }

  function pagehide() {
    suspended = true;
    clearTimeout(timer);
    if (socket?.readyState === WebSocket.OPEN) {
      try { socket.send(JSON.stringify({ protocol_version: 2, type: "release" })); }
      catch { /* The server also frees silent leases. */ }
    } else {
      api.release?.(instance, player.appliedRevision, generation);
    }
    detachSocket();
  }

  function onOnline() { wake(); }
  function onVisibility() { if (document.visibilityState === "visible") wake(); }
  function onPageshow() { wake(); }

  function start() {
    if (running) return;
    running = true;
    if (cooperativeReporting) player.setRenderReporter(onCooperativeProof);
    retryAt = clock.now();
    syncAt = Number.POSITIVE_INFINITY;
    lostAt = null;
    window.addEventListener("online", onOnline);
    window.addEventListener("pageshow", onPageshow);
    window.addEventListener("pagehide", pagehide);
    document.addEventListener("visibilitychange", onVisibility);
    tick();
  }

  function stop() {
    running = false;
    if (cooperativeReporting) player.setRenderReporter(null);
    suspended = true;
    clearTimeout(timer);
    detachSocket();
    window.removeEventListener("online", onOnline);
    window.removeEventListener("pageshow", onPageshow);
    window.removeEventListener("pagehide", pagehide);
    document.removeEventListener("visibilitychange", onVisibility);
  }

  return { start, stop, wake, get generation() { return generation; }, get serverNow() { return serverNow(); } };
}
