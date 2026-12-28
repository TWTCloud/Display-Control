// Manual browser-contract checks: node --test tests/reader_frontend_checks.mjs
// Cooperative targets echo protocol_version, nonce, generation and revision from
// display-control.render.challenge in a display-control.render.ready postMessage.
import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createReaderApi, createPlayer, readerBootstrapRoute } from "../twt_cast/reader/player.js";
import { createConnection } from "../twt_cast/reader/connection.js";
import { createTabLease } from "../twt_cast/reader/instance.js";
import { createPairing } from "../twt_cast/reader/pairing.js";
import { createScreens } from "../twt_cast/reader/screens.js";

test("the pairing screen keeps a square quiet zone and bounded rendering", async () => {
  const stylesheet = await readFile(new URL("../twt_cast/screens.css", import.meta.url), "utf8");
  const qrRule = stylesheet.match(/\.qr\s*\{([^}]+)\}/)?.[1];
  assert.match(qrRule ?? "", /width:\s*clamp\(280px, 25vw, 360px\)/);
  assert.doesNotMatch(qrRule ?? "", /border-radius/);
  assert.doesNotMatch(stylesheet, /(?:animation:\s*breathe\b|max-height:\s*800px)/);
  for (const width of [1400, 1000, 700]) {
    assert.ok(stylesheet.includes(`@media (max-width: ${width}px)`));
  }
  assert.match(stylesheet, /body\[data-low-power="true"\]\s*\*\s*\{\s*animation:\s*none\s*!important/);
});

function fakeControlsPage() {
  const target = () => {
    const listeners = new Map();
    return {
      addEventListener(name, listener) { listeners.set(name, [...(listeners.get(name) || []), listener]); },
      fire(name, event = {}) {
        const sent = { ...event, defaultPrevented: false, preventDefault() { this.defaultPrevented = true; } };
        for (const listener of listeners.get(name) || []) listener(sent);
        return sent;
      },
    };
  };
  const classes = new Set();
  const button = target();
  const controls = Object.assign(target(), {
    contains: (node) => node === button,
    classList: {
      contains: (name) => classes.has(name),
      add: (name) => classes.add(name),
      remove: (name) => classes.delete(name),
      toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)),
    },
  });
  const doc = Object.assign(target(), {
    visibilityState: "visible",
    querySelector: () => controls,
    getElementById: () => button,
  });
  const player = createPlayer({
    screens: { current: "loading", show() {} }, doc, win: new EventTarget(),
    readerOrigin: "https://reader.test", revisionStorage: null,
  });
  player.bindControls();
  return { doc, controls, button, idle: () => classes.has("idle") };
}

test("the player controls withdraw after five idle seconds and return on the first gesture", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc, idle } = fakeControlsPage();
  assert.equal(idle(), false);
  t.mock.timers.tick(4999);
  assert.equal(idle(), false);
  t.mock.timers.tick(1);
  assert.equal(idle(), true);
  doc.fire("mousemove", { movementX: 0, movementY: 0 });
  assert.equal(idle(), true, "a motionless mousemove is not a gesture");
  for (const [type, event] of [["mousemove", { movementX: 1, movementY: 0 }], ["mousedown"], ["wheel"], ["focusin"], ["keydown", { key: "a" }]]) {
    doc.fire(type, event);
    assert.equal(idle(), false, type);
    t.mock.timers.tick(5000);
    assert.equal(idle(), true, type);
  }
});

test("the gesture that reveals the player controls never presses a hidden button", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc, controls, button, idle } = fakeControlsPage();
  t.mock.timers.tick(5000);
  assert.equal(controls.fire("touchstart").defaultPrevented, true);
  assert.equal(controls.fire("touchstart").defaultPrevented, false);
  t.mock.timers.tick(5000);
  assert.equal(doc.fire("keydown", { key: "Tab", target: button }).defaultPrevented, false);
  t.mock.timers.tick(5000);
  assert.equal(doc.fire("keydown", { key: "Enter", target: button }).defaultPrevented, true);
  assert.equal(idle(), false);
  assert.equal(doc.fire("keydown", { key: "Enter", target: button }).defaultPrevented, false);
});

test("the player controls stay readable at rest", async () => {
  const stylesheet = await readFile(new URL("../twt_cast/reader/reader.css", import.meta.url), "utf8");
  const atRest = stylesheet.match(/\.player-controls\s*\{[^}]*?opacity:\s*([.\d]+)/)?.[1];
  assert.ok(Number(atRest) >= .85, `opacity ${atRest}`);
});

class FakeFrame {
  constructor() {
    this.attrs = {};
    this.listeners = new Map();
    this.className = "";
    this.sent = [];
    this.contentWindow = { postMessage: (message, origin) => this.sent.push({ message, origin }) };
  }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(name, listener) {
    this.listeners.set(name, [...(this.listeners.get(name) || []), listener]);
  }
  fire(name) { for (const listener of this.listeners.get(name) || []) listener(); }
  remove() { this.removed = true; }
}

function fakePage(options = {}) {
  const frames = [];
  const stage = {
    frames: [],
    querySelectorAll: () => stage.frames.filter((frame) => frame.className.includes("next")),
    append(frame) { frames.push(frame); stage.frames.push(frame); },
    replaceChildren(...next) { stage.frames = next; },
  };
  const doc = { getElementById: () => stage, createElement: () => new FakeFrame() };
  const win = new EventTarget();
  const screens = { current: "loading", show(value) { this.current = value; } };
  let counter = 0;
  const player = createPlayer({
    screens, doc, win, readerOrigin: "https://reader.test",
    makeNonce: options.makeNonce || (() => `nonce-${++counter}`),
    frameTimeoutMs: 5,
    revisionStorage: options.revisionStorage ?? null,
  });
  const report = [];
  player.setRenderReporter((proof) => { report.push(proof); return true; });
  return { player, screens, stage, frames, win, report };
}

function response(win, frame, data, origin = "https://target.test") {
  const event = new Event("message");
  Object.defineProperties(event, {
    source: { value: frame.contentWindow },
    origin: { value: origin },
    data: { value: data },
  });
  win.dispatchEvent(event);
}

function readyFor(challenge) {
  return { ...challenge, type: "display-control.render.ready" };
}

function targetState(revision = 1, generation = 4) {
  return { output: "web", generation, revision,
    content: { kind: "web_url", url: "https://target.test/page" } };
}

test("iframe load only starts a targeted challenge; a valid reply proves cooperative readiness once", async () => {
  const { player, screens, frames, win, report } = fakePage();
  const pending = player.applyState(targetState());
  const frame = frames[0];
  assert.equal(report.length, 0);
  frame.fire("load");
  assert.deepEqual(await pending, { status: "applied", render: "unknown" });
  assert.equal(report.length, 0);
  assert.equal(screens.current, "ready");
  assert.equal(frame.sent.length, 0);
  assert.equal(player.requestCooperativeProof(4, 1), true);
  assert.equal(frame.sent.length, 1);
  assert.equal(frame.sent[0].origin, "https://target.test");
  assert.deepEqual(frame.sent[0].message, {
    protocol_version: 2,
    type: "display-control.render.challenge",
    nonce: "nonce-1", generation: 4, revision: 1,
  });
  response(win, frame, readyFor(frame.sent[0].message));
  response(win, frame, readyFor(frame.sent[0].message));
  assert.deepEqual(report, [{ generation: 4, revision: 1, nonce: "nonce-1" }]);
});

test("forged origin, source, nonce, generation and revision never report cooperative readiness", async () => {
  const { player, frames, win, report } = fakePage();
  const pending = player.applyState(targetState());
  const frame = frames[0]; frame.fire("load"); await pending;
  player.requestCooperativeProof(4, 1);
  const good = readyFor(frame.sent[0].message);
  response(win, frame, good, "https://attacker.test");
  response(win, new FakeFrame(), good);
  response(win, frame, { ...good, nonce: "guessed" });
  response(win, frame, { ...good, generation: 3 });
  response(win, frame, { ...good, revision: 2 });
  response(win, frame, { ...good, type: "other" });
  assert.deepEqual(report, []);
  response(win, frame, good);
  assert.equal(report.length, 1);
});

test("clearing the reader retires the current iframe proof", async () => {
  const { player, frames, win, report } = fakePage();
  const pending = player.applyState(targetState());
  frames[0].fire("load"); await pending;
  player.requestCooperativeProof(4, 1);
  const oldReady = readyFor(frames[0].sent[0].message);
  player.clear();
  response(win, frames[0], oldReady);
  assert.deepEqual(report, []);
});

test("a player without a message listener cannot announce cooperative reporting", () => {
  const stage = { replaceChildren() {}, querySelectorAll: () => [] };
  const doc = { getElementById: () => stage };
  const player = createPlayer({ screens: { show() {} }, doc, win: null,
    readerOrigin: "https://reader.test", makeNonce: () => "nonce", revisionStorage: null });
  assert.equal(player.cooperativeReporting, false);
});

test("new navigation and generation rotate the nonce and invalidate the old frame", async () => {
  const { player, frames, win, report } = fakePage();
  const first = player.applyState(targetState());
  frames[0].fire("load"); await first;
  player.requestCooperativeProof(4, 1);
  const oldFrame = frames[0];
  const oldReady = readyFor(oldFrame.sent[0].message);
  const second = player.applyState(targetState(2));
  oldFrame.fire("load");
  assert.equal(oldFrame.sent.length, 1);
  response(win, oldFrame, oldReady);
  assert.deepEqual(report, []);
  frames[1].fire("load"); await second;
  player.requestCooperativeProof(4, 2);
  const newFrame = frames[1];
  assert.equal(newFrame.sent[0].message.nonce, "nonce-2");
  response(win, oldFrame, oldReady);
  response(win, newFrame, readyFor(newFrame.sent[0].message));
  assert.deepEqual(report, [{ generation: 4, revision: 2, nonce: "nonce-2" }]);
  await player.applyState(targetState(2, 5));
  player.requestCooperativeProof(5, 2);
  assert.equal(newFrame.sent[1].message.nonce, "nonce-3");
  response(win, newFrame, readyFor(newFrame.sent[0].message));
  assert.equal(report.length, 1);
  response(win, newFrame, readyFor(newFrame.sent[1].message));
  assert.deepEqual(report[1], { generation: 5, revision: 2, nonce: "nonce-3" });
});

test("timeout never reports render; a later valid page reply still can", async () => {
  const { player, frames, win, report } = fakePage();
  assert.deepEqual(await player.applyState(targetState()), { status: "applied", render: "unknown" });
  assert.equal(report.length, 0);
  assert.equal(frames[0].sent.length, 0);
  player.requestCooperativeProof(4, 1);
  assert.equal(frames[0].sent.length, 1);
  response(win, frames[0], readyFor(frames[0].sent[0].message));
  assert.equal(report.length, 1);
});

test("a later iframe navigation resets a previous proof and challenges the new document", async () => {
  const { player, frames, win, report } = fakePage();
  const pending = player.applyState(targetState());
  frames[0].fire("load"); await pending;
  player.requestCooperativeProof(4, 1);
  const first = readyFor(frames[0].sent[0].message);
  response(win, frames[0], first);
  assert.equal(report.length, 1);
  frames[0].fire("load");
  assert.deepEqual(report[1], { render: "unknown", generation: 4, revision: 1, nonce: "nonce-2" });
  assert.equal(frames[0].sent[1].message.nonce, "nonce-2");
  response(win, frames[0], first);
  assert.equal(report.length, 2);
  response(win, frames[0], readyFor(frames[0].sent[1].message));
  assert.deepEqual(report[2], { generation: 4, revision: 1, nonce: "nonce-2" });
});

test("nonce creation failure still clears a previously confirmed render", async () => {
  let requested = 0;
  const { player, frames, win, report } = fakePage({ makeNonce: () => {
    if (++requested === 1) return "nonce-1";
    throw new Error("entropy unavailable");
  } });
  const pending = player.applyState(targetState());
  frames[0].fire("load"); await pending;
  player.requestCooperativeProof(4, 1);
  response(win, frames[0], readyFor(frames[0].sent[0].message));
  frames[0].fire("load");
  assert.deepEqual(report[1], { render: "unknown", generation: 4, revision: 1, nonce: "" });
  assert.equal(frames[0].sent.length, 1);
});

test("connection announces and reports cooperative render only after welcome and unknown ack", async () => {
  const before = {
    window: globalThis.window, document: globalThis.document,
    navigator: globalThis.navigator, location: globalThis.location, WebSocket: globalThis.WebSocket,
  };
  globalThis.window = new EventTarget();
  globalThis.document = new EventTarget();
  globalThis.document.visibilityState = "visible";
  Object.defineProperty(globalThis, "navigator", { value: { onLine: true }, configurable: true });
  globalThis.location = { origin: "https://reader.test" };
  const sockets = [];
  const order = [];
  class Socket {
    static OPEN = 1;
    static CLOSED = 3;
    constructor() { this.readyState = 0; this.events = {}; this.sent = []; sockets.push(this); }
    addEventListener(name, listener) { this.events[name] = listener; }
    send(value) {
      const frame = JSON.parse(value);
      this.sent.push(frame);
      if (frame.type === "state_ack") order.push(frame.render);
    }
    close() { this.readyState = Socket.CLOSED; }
    emit(name, value) { this.events[name]?.(value); }
  }
  globalThis.WebSocket = Socket;
  let reporter;
  const player = {
    cooperativeReporting: true,
    appliedRevision: 7,
    setRenderReporter(callback) { reporter = callback; },
    setAdminOrigin() {},
    requestCooperativeProof() { order.push("challenge"); return true; },
    async applyState() { return { status: "applied", render: "unknown" }; },
    clear() {},
  };
  const screens = { current: "loading", show(value) { this.current = value; }, lastContact() {} };
  const connection = createConnection({
    api: { ticket: async () => ({ ticket: "ticket" }) }, player, screens,
    instance: "3f2b8c1e-5d4a-4e7b-9a10-6c2d8e4f1a01", applicationVersion: "1", buildId: "build",
  });
  try {
    connection.start();
    assert.equal(reporter?.({ generation: 4, revision: 7, nonce: "nonce" }), false);
    await new Promise((resolve) => setImmediate(resolve));
    const socket = sockets[0]; socket.readyState = Socket.OPEN; socket.emit("open");
    assert.deepEqual(socket.sent[0].surfaces[0].capabilities,
      ["content.navigate", "content.reload", "player.reload", "render.cooperative-report"]);
    const welcome = { protocol_version: 2, type: "welcome", server_time: 1791600000,
      heartbeat_seconds: 20, admin_origin: "https://admin.test", surfaces: [{ output: "web", generation: 4 }] };
    socket.emit("message", { data: JSON.stringify(welcome) });
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(reporter({ generation: 4, revision: 7, nonce: "nonce" }), false);
    const snapshot = { protocol_version: 2, type: "snapshot",
      surfaces: [{ output: "web", generation: 4, revision: 7, content: null }] };
    socket.emit("message", { data: JSON.stringify(snapshot) });
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(socket.sent[1], { protocol_version: 2, type: "state_ack", output: "web",
      generation: 4, revision: 7, status: "applied", render: "unknown" });
    assert.deepEqual(order, ["unknown", "challenge"]);
    assert.equal(reporter({ generation: 3, revision: 7, nonce: "wrong" }), false);
    assert.equal(reporter({ generation: 4, revision: 6, nonce: "wrong" }), false);
    assert.equal(reporter({ generation: 4, revision: 7, nonce: "" }), false);
    assert.equal(reporter({ generation: 4, revision: 7, nonce: "nonce" }), true);
    assert.equal(reporter({ generation: 4, revision: 7, nonce: "nonce" }), false);
    assert.deepEqual(socket.sent[2], { protocol_version: 2, type: "state_ack", output: "web",
      generation: 4, revision: 7, status: "applied", render: "ready_cooperative" });
    assert.equal(socket.sent.length, 3);
    assert.equal(reporter({ render: "unknown", generation: 4, revision: 7, nonce: "next" }), true);
    assert.equal(reporter({ generation: 4, revision: 7, nonce: "" }), false);
    assert.equal(reporter({ generation: 4, revision: 7, nonce: "nonce" }), false);
    assert.equal(reporter({ generation: 4, revision: 7, nonce: "next" }), true);
    assert.deepEqual(socket.sent.slice(3).map((frame) => frame.render), ["unknown", "ready_cooperative"]);
  } finally {
    connection.stop();
    globalThis.window = before.window;
    globalThis.document = before.document;
    Object.defineProperty(globalThis, "navigator", { value: before.navigator, configurable: true });
    globalThis.location = before.location;
    globalThis.WebSocket = before.WebSocket;
  }
});

function memoryStore(entries = []) {
  const values = new Map(entries);
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => { values.set(key, String(value)); },
    removeItem: (key) => { values.delete(key); },
    entries: () => [...values.entries()],
  };
}

let uuidCount = 0;
function nextUuid() {
  uuidCount += 1;
  return `00000000-0000-4000-8000-${String(uuidCount).padStart(12, "0")}`;
}

function leaseOptions(sessionStore, sharedStore, extra = {}) {
  return { sessionStore, sharedStore, win: new EventTarget(), now: () => 1000,
    randomUuid: nextUuid, pause: async () => {},
    setIntervalFn: () => 1, clearIntervalFn: () => {}, ...extra };
}

test("two documents with cloned sessionStorage settle on different instances", async () => {
  const copied = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
  const firstSession = memoryStore([["display-control.reader.instance.v2", copied]]);
  const secondSession = memoryStore(firstSession.entries());
  const shared = memoryStore();
  const first = createTabLease(leaseOptions(firstSession, shared));
  const second = createTabLease(leaseOptions(secondSession, shared));
  const [a, b] = await Promise.all([first.claim(), second.claim()]);
  assert.equal(a.guarded, true);
  assert.equal(b.guarded, true);
  assert.notEqual(a.instance, b.instance);
  assert.equal(firstSession.getItem("display-control.reader.instance.v2"), a.instance);
  assert.equal(secondSession.getItem("display-control.reader.instance.v2"), b.instance);
  first.release(); second.release();
});

test("a released document reload reclaims its existing instance", async () => {
  const copied = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
  const session = memoryStore([["display-control.reader.instance.v2", copied]]);
  const shared = memoryStore();
  const oldPage = createTabLease(leaseOptions(session, shared));
  assert.equal((await oldPage.claim()).instance, copied);
  oldPage.release();
  const reloadedPage = createTabLease(leaseOptions(session, shared));
  assert.equal((await reloadedPage.claim()).instance, copied);
  reloadedPage.release();
});

test("BFCache pagehide and pageshow reacquire the same free instance", async () => {
  const copied = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
  const session = memoryStore([["display-control.reader.instance.v2", copied]]);
  const lease = createTabLease(leaseOptions(session, memoryStore()));
  assert.equal((await lease.claim()).instance, copied);
  lease.release();
  assert.equal((await lease.claim()).instance, copied);
  lease.release();
});

test("a stolen lease is detected and the old document takes a fresh instance", async () => {
  const copied = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
  const session = memoryStore([["display-control.reader.instance.v2", copied]]);
  const shared = memoryStore();
  const win = new EventTarget();
  let conflicts = 0;
  const lease = createTabLease(leaseOptions(session, shared, { win, onConflict: () => { conflicts += 1; } }));
  await lease.claim();
  const key = `display-control.reader.tab-lease.${copied}`;
  shared.setItem(key, JSON.stringify({ owner: "other", until: 30000 }));
  const event = new Event("storage");
  Object.defineProperty(event, "key", { value: key });
  win.dispatchEvent(event);
  assert.equal(conflicts, 1);
  const next = await lease.claim({ forceNew: true });
  assert.notEqual(next.instance, copied);
  lease.release();
});

test("without shared storage each new document gets a new instance and reports its limitation", async () => {
  const copied = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
  const session = memoryStore([["display-control.reader.instance.v2", copied]]);
  const first = createTabLease(leaseOptions(session, null));
  const a = await first.claim();
  assert.equal(a.guarded, false);
  assert.notEqual(a.instance, copied);
  first.release();
  assert.equal((await first.claim()).instance, a.instance);
  const reloaded = createTabLease(leaseOptions(session, null));
  const b = await reloaded.claim();
  assert.equal(b.guarded, false);
  assert.notEqual(b.instance, a.instance);
});

test("storage getters that throw fall back to a document-unique instance", async () => {
  const previousLocal = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  const previousSession = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
  Object.defineProperty(globalThis, "localStorage", { configurable: true,
    get() { throw new Error("storage blocked"); } });
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true,
    get() { throw new Error("storage blocked"); } });
  try {
    const lease = createTabLease({ win: new EventTarget(), randomUuid: nextUuid,
      pause: async () => {}, setIntervalFn: () => 1, clearIntervalFn: () => {} });
    const result = await lease.claim();
    assert.equal(result.guarded, false);
    assert.match(result.instance, /^[0-9a-f]{8}-/);
  } finally {
    if (previousLocal) Object.defineProperty(globalThis, "localStorage", previousLocal);
    else delete globalThis.localStorage;
    if (previousSession) Object.defineProperty(globalThis, "sessionStorage", previousSession);
    else delete globalThis.sessionStorage;
  }
});

function jsonResponse(value, status = 200) {
  return new Response(JSON.stringify(value), { status, headers: { "Content-Type": "application/json" } });
}

test("renew finishes before ticket and sync begin, so both use the rotated CSRF", async () => {
  const calls = [];
  let finishRenew;
  const api = createReaderApi(async (path, options) => {
    if (path.endsWith("/session")) return jsonResponse({ csrf_token: "old" });
    calls.push({ path, csrf: options.headers["X-CSRF-Token"] });
    if (path.endsWith("/renew")) return new Promise((resolve) => { finishRenew = resolve; });
    if (path.endsWith("/ticket")) return jsonResponse({ ticket: "fresh" });
    return jsonResponse({ snapshot: {}, messages: [] });
  });
  await api.session();
  const renew = api.renew();
  const ticket = api.ticket();
  const sync = api.sync("instance", 2, 3, []);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(calls.map((call) => call.path), ["/v2/reader/renew"]);
  finishRenew(jsonResponse({ screen: "ready", csrf_token: "new", expires_in: 100 }));
  await Promise.all([renew, ticket, sync]);
  assert.deepEqual(calls.map((call) => call.path),
    ["/v2/reader/renew", "/v2/reader/ticket", "/v2/reader/sync"]);
  assert.deepEqual(calls.map((call) => call.csrf), ["old", "new", "new"]);
});

test("failed POST does not block later queued reader calls", async () => {
  const calls = [];
  const api = createReaderApi(async (path) => {
    if (path.endsWith("/session")) return jsonResponse({ csrf_token: "old" });
    calls.push(path);
    if (path.endsWith("/renew")) return jsonResponse({ error: "invalid_csrf" }, 403);
    return jsonResponse({ ticket: "fresh" });
  });
  await api.session();
  const renew = api.renew();
  const ticket = api.ticket();
  await assert.rejects(renew, (error) => error.code === "invalid_csrf");
  assert.equal((await ticket).ticket, "fresh");
  assert.deepEqual(calls, ["/v2/reader/renew", "/v2/reader/ticket"]);
});

test("timeout frees the POST queue and the next request begins", async () => {
  const calls = [];
  const api = createReaderApi(async (path, options) => {
    if (path.endsWith("/session")) return jsonResponse({ csrf_token: "old" });
    calls.push(path);
    if (path.endsWith("/renew")) return new Promise((_, reject) => {
      options.signal.addEventListener("abort", () => reject(new Error("aborted")));
    });
    return jsonResponse({ ticket: "fresh" });
  }, { timeoutMs: 5 });
  await api.session();
  const renew = api.renew();
  const ticket = api.ticket();
  await assert.rejects(renew, (error) => error.code === "network_error");
  assert.equal((await ticket).ticket, "fresh");
  assert.deepEqual(calls, ["/v2/reader/renew", "/v2/reader/ticket"]);
});

test("best-effort release is queued and captures the post-renew CSRF at execution", async () => {
  const calls = [];
  let finishRenew;
  const api = createReaderApi(async (path, options) => {
    if (path.endsWith("/session")) return jsonResponse({ csrf_token: "old" });
    calls.push({ path, csrf: options.headers["X-CSRF-Token"], keepalive: options.keepalive });
    if (path.endsWith("/renew")) return new Promise((resolve) => { finishRenew = resolve; });
    return jsonResponse({ snapshot: {}, messages: [] });
  });
  await api.session();
  const renew = api.renew();
  const release = api.release("instance", 2, 3);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls.length, 1);
  finishRenew(jsonResponse({ screen: "ready", csrf_token: "new", expires_in: 100 }));
  await renew;
  await release;
  assert.deepEqual(calls, [
    { path: "/v2/reader/renew", csrf: "old", keepalive: undefined },
    { path: "/v2/reader/sync", csrf: "new", keepalive: true },
  ]);
});

const RESTORED_SURFACE = "11111111-1111-4111-8111-111111111111";
const OTHER_SURFACE = "22222222-2222-4222-8222-222222222222";

test("bootstrap waiting resumes the pairing exchange without a reader ticket", () => {
  assert.equal(readerBootstrapRoute({ screen: "waiting", csrf_token: "pairing-csrf" }), "pairing");
  assert.equal(readerBootstrapRoute({ screen: "pairing" }), "pairing");
  assert.equal(readerBootstrapRoute({ screen: "ready", surface_id: RESTORED_SURFACE }), "reader");
  assert.equal(readerBootstrapRoute({ screen: "ready" }), "error");
});

test("same surface ID restores its revision hint, while another surface starts at zero", async () => {
  const store = memoryStore();
  const first = fakePage({ revisionStorage: store });
  assert.equal(first.player.bindSurface(RESTORED_SURFACE), true);
  const applied = first.player.applyState(targetState(100));
  first.frames[0].fire("load");
  assert.deepEqual(await applied, { status: "applied", render: "unknown" });
  assert.equal(first.player.appliedRevision, 100);
  const second = fakePage({ revisionStorage: store });
  assert.equal(second.player.bindSurface(RESTORED_SURFACE), true);
  assert.equal(second.player.appliedRevision, 100);
  assert.equal(second.player.currentUrl, null);
  assert.equal(second.player.bindSurface(OTHER_SURFACE), true);
  assert.equal(second.player.appliedRevision, 0);
});

test("a persisted hint never substitutes for loading the same-revision snapshot", async () => {
  const store = memoryStore();
  const first = fakePage({ revisionStorage: store });
  first.player.bindSurface(RESTORED_SURFACE);
  const initial = first.player.applyState(targetState(100));
  first.frames[0].fire("load"); await initial;
  const restored = fakePage({ revisionStorage: store });
  restored.player.bindSurface(RESTORED_SURFACE);
  assert.equal(restored.player.appliedRevision, 100); // Only the hello/sync hint.
  const pending = restored.player.applyState(targetState(100));
  assert.equal(restored.frames.length, 1);
  restored.frames[0].fire("load");
  assert.deepEqual(await pending, { status: "applied", render: "unknown" });
  assert.equal(restored.player.currentUrl, "https://target.test/page");
  assert.equal(restored.frames[0].src, "https://target.test/page");
  assert.equal(restored.report.length, 0);
});

test("clear and rebind of the same surface retain the nonsecret revision hint", async () => {
  const store = memoryStore();
  const { player, frames } = fakePage({ revisionStorage: store });
  player.bindSurface(RESTORED_SURFACE);
  const pending = player.applyState(targetState(100));
  frames[0].fire("load"); await pending;
  player.clear();
  assert.equal(player.appliedRevision, 100);
  assert.equal(player.currentUrl, null);
  assert.equal(player.bindSurface(RESTORED_SURFACE), true);
  assert.equal(player.appliedRevision, 100);
});

test("a restored tab rebinds the highest revision applied by another tab", async () => {
  const store = memoryStore();
  const first = fakePage({ revisionStorage: store });
  const stale = fakePage({ revisionStorage: store });
  first.player.bindSurface(RESTORED_SURFACE);
  stale.player.bindSurface(RESTORED_SURFACE);
  await first.player.applyState({ output: "web", generation: 1, revision: 10, content: null });
  stale.player.clear();
  assert.equal(stale.player.bindSurface(RESTORED_SURFACE), true);
  assert.equal(stale.player.appliedRevision, 10);
  assert.equal(stale.player.currentUrl, null);
});

test("a stale tab cannot overwrite a higher persisted revision for the same surface", async () => {
  const store = memoryStore();
  const first = fakePage({ revisionStorage: store });
  const stale = fakePage({ revisionStorage: store });
  first.player.bindSurface(RESTORED_SURFACE);
  stale.player.bindSurface(RESTORED_SURFACE);
  await first.player.applyState({ output: "web", generation: 1, revision: 10, content: null });
  await stale.player.applyState({ output: "web", generation: 1, revision: 9, content: null });
  assert.equal(stale.player.appliedRevision, 9); // The displayed snapshot remains explicit.
  assert.deepEqual(JSON.parse(store.getItem("display-control.reader.applied-revisions.v2")),
    [[RESTORED_SURFACE, 10]]);
  stale.player.clear();
  stale.player.bindSurface(RESTORED_SURFACE);
  assert.equal(stale.player.appliedRevision, 10);
});

test("corrupt or denied localStorage yields a zero hint and does not block rendering", async () => {
  const corrupt = memoryStore([["display-control.reader.applied-revisions.v2", "{not-json"]]);
  const oversized = memoryStore([["display-control.reader.applied-revisions.v2", "x".repeat(5000)]]);
  const denied = { getItem() { throw new Error("denied"); }, setItem() { throw new Error("denied"); } };
  for (const store of [corrupt, oversized, denied]) {
    const { player, frames } = fakePage({ revisionStorage: store });
    assert.equal(player.bindSurface(RESTORED_SURFACE), true);
    assert.equal(player.appliedRevision, 0);
    const pending = player.applyState(targetState(100));
    frames[0].fire("load");
    assert.equal((await pending).status, "applied");
  }
});

test("revision storage keeps at most 32 UUIDs and only safe integer revisions", async () => {
  const store = memoryStore();
  const { player } = fakePage({ revisionStorage: store });
  for (let index = 0; index < 33; index += 1) {
    const id = `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`;
    assert.equal(player.bindSurface(id), true);
    assert.equal((await player.applyState({ output: "web", generation: 1,
      revision: index, content: null })).status, "applied");
  }
  const saved = JSON.parse(store.getItem("display-control.reader.applied-revisions.v2"));
  assert.equal(saved.length, 32);
  assert.equal(JSON.stringify(saved).includes("https://"), false);
  assert.equal(player.bindSurface(RESTORED_SURFACE), true);
  assert.equal((await player.applyState({ output: "web", generation: 1,
    revision: Number.MAX_SAFE_INTEGER, content: null })).status, "applied");
  assert.equal((await player.applyState({ output: "web", generation: 1,
    revision: Number.MAX_SAFE_INTEGER + 1, content: null })).status, "failed");
});

test("restored hint travels in hello and first HTTPS sync before any snapshot renders", async () => {
  const previous = {
    window: globalThis.window, document: globalThis.document,
    navigator: globalThis.navigator, location: globalThis.location, WebSocket: globalThis.WebSocket,
  };
  globalThis.window = new EventTarget();
  globalThis.document = new EventTarget();
  globalThis.document.visibilityState = "visible";
  Object.defineProperty(globalThis, "navigator", { value: { onLine: true }, configurable: true });
  globalThis.location = { origin: "https://reader.test" };
  const store = memoryStore([["display-control.reader.applied-revisions.v2", JSON.stringify([[RESTORED_SURFACE, 100]])]]);
  const { player, screens } = fakePage({ revisionStorage: store });
  screens.lastContact = () => {};
  player.bindSurface(RESTORED_SURFACE);
  const sockets = [];
  class Socket {
    static OPEN = 1;
    static CLOSED = 3;
    constructor() { this.readyState = 0; this.events = {}; this.sent = []; sockets.push(this); }
    addEventListener(name, fn) { this.events[name] = fn; }
    send(raw) { this.sent.push(JSON.parse(raw)); }
    close() { this.readyState = Socket.CLOSED; }
    emit(name) { this.events[name]?.(); }
  }
  const common = { player, screens, instance: "3f2b8c1e-5d4a-4e7b-9a10-6c2d8e4f1a01",
    applicationVersion: "1", buildId: "build", clock: { now: () => 0 } };
  let connection = null;
  try {
    globalThis.WebSocket = Socket;
    connection = createConnection({ ...common, api: { ticket: async () => ({ ticket: "short" }) } });
    connection.start();
    await new Promise((resolve) => setImmediate(resolve));
    sockets[0].readyState = Socket.OPEN;
    sockets[0].emit("open");
    assert.equal(sockets[0].sent[0].surfaces[0].applied_revision, 100);
    connection.stop();
    assert.equal(player.currentUrl, null);
    const synced = [];
    globalThis.WebSocket = class { constructor() { throw new Error("WSS unavailable"); } static OPEN = 1; static CLOSED = 3; };
    connection = createConnection({ ...common, api: {
      ticket: async () => ({ ticket: "short" }),
      sync: async (...args) => { synced.push(args); throw Object.assign(new Error("stopped"), { code: "session_expired" }); },
    } });
    connection.start();
    await new Promise((resolve) => setTimeout(resolve, 1120));
    assert.equal(synced[0][1], 100);
  } finally {
    connection?.stop();
    globalThis.window = previous.window;
    globalThis.document = previous.document;
    Object.defineProperty(globalThis, "navigator", { value: previous.navigator, configurable: true });
    globalThis.location = previous.location;
    globalThis.WebSocket = previous.WebSocket;
  }
});

test("a page survives an outage without reloading, and the notice leaves with it", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const sockets = [];
  class Socket {
    static OPEN = 1;
    static CLOSED = 3;
    constructor() { this.readyState = Socket.OPEN; this.events = {}; sockets.push(this); }
    addEventListener(name, listener) { this.events[name] = listener; }
    send() {}
    close() { this.readyState = Socket.CLOSED; }
    receive(frame) { this.events.message({ data: JSON.stringify({ protocol_version: 2, ...frame }) }); }
  }
  const replaced = {
    window: new EventTarget(), document: Object.assign(new EventTarget(), { visibilityState: "visible" }),
    navigator: { onLine: true }, location: { origin: "https://reader.test" }, WebSocket: Socket,
  };
  let connection = null;
  t.after(() => connection?.stop());
  for (const [name, value] of Object.entries(replaced)) {
    const before = globalThis[name];
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => Object.defineProperty(globalThis, name, { value: before, configurable: true, writable: true }));
  }
  const { player, screens, frames } = fakePage();
  screens.language = "en";
  let lastContact;
  screens.lastContact = (time) => { lastContact = time; };
  let now = 0;
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  const wait = async (ms) => { now += ms; t.mock.timers.tick(1000); await settle(); t.mock.timers.tick(1000); await settle(); };
  connection = createConnection({
    player, screens, instance: "3f2b8c1e-5d4a-4e7b-9a10-6c2d8e4f1a01", applicationVersion: "1", buildId: "build",
    clock: { now: () => now },
    api: {
      ticket: async () => ({ ticket: "ticket" }),
      sync: async () => { throw Object.assign(new Error("down"), { code: "network_error" }); },
    },
  });
  const nextSocket = async () => {
    for (const known = sockets.length; sockets.length === known;) await wait(5000);
  };
  const welcome = async (state) => {
    const socket = sockets.at(-1);
    socket.events.open();
    socket.receive({ type: "welcome", server_time: 1791600000, heartbeat_seconds: 20,
      admin_origin: "https://admin.test", surfaces: [{ output: "web", generation: 4 }] });
    socket.receive({ type: "snapshot", surfaces: [state] });
    await settle();
    return socket;
  };

  connection.start();
  await settle();
  const first = await welcome(targetState(1));
  frames[0].fire("load");
  await settle();
  assert.equal(screens.current, "ready");

  first.events.close();
  assert.equal(screens.current, "reconnecting");
  await wait(121000);
  assert.equal(screens.current, "offline");
  assert.equal(player.currentUrl, "https://target.test/page");
  const lastExchange = new Date(1791600000 * 1000);
  assert.equal(lastContact, [lastExchange.getHours(), lastExchange.getMinutes()]
    .map((part) => String(part).padStart(2, "0")).join(":"));

  await nextSocket();
  const second = await welcome(targetState(1));
  assert.equal(screens.current, "ready");
  assert.equal(frames.length, 1, "the page is not loaded again");

  second.events.close();
  await nextSocket();
  await welcome({ ...targetState(2), content: { kind: "web_url", url: "https://target.test/evening" } });
  frames[1].fire("load");
  await settle();
  assert.equal(player.currentUrl, "https://target.test/evening");
  assert.equal(screens.current, "ready", "the notice does not outlive the outage");
});

test("reader copy follows supported browser languages and falls back to readable French", async () => {
  const page = await readFile(new URL("../twt_cast/reader/index.html", import.meta.url), "utf8");
  const banners = [...page.matchAll(/<section class="connection-banner"[^]*?<\/section>/g)].map(([banner]) => banner);
  assert.equal(banners.length, 2);
  for (const banner of banners) {
    assert.match(banner, /Connexion au contrôleur…/);
    assert.match(banner, /data-en="Connecting to the controller…"/);
    assert.doesNotMatch(banner, /La page reste affichée|Vérifiez/);
  }

  const heading = page.match(/id="pairing-title" data-en="([^"]+)">([^<]+)</);
  const qr = page.match(/id="pairing-qr"[^>]+ alt="([^"]+)" data-en-alt="([^"]+)"/);
  for (const [preferences, language] of [
    [["de-DE", "en-US", "fr"], "en"], [["fr-CA", "en"], "fr"], [["de-DE"], "fr"], [[], "fr"],
  ]) {
    const english = language === "en";
    const contact = {};
    const pairingTitle = { dataset: { en: heading[1] }, textContent: heading[2] };
    const image = new FakeFrame();
    image.attrs = { alt: qr[1], "data-en-alt": qr[2] };
    image.getAttribute = (name) => image.attrs[name];
    const nodes = {
      "pairing-message": {}, "pairing-retry": {}, "error-description": {}, "error-code": {},
      "footer-status-text": {}, "screen-announcement": {},
    };
    const doc = {
      documentElement: { lang: "fr" }, body: { dataset: { screen: "loading" } },
      getElementById: (id) => nodes[id],
      querySelectorAll: (selector) => ({
        "[data-en]": [pairingTitle], "[data-en-alt]": [image], ".last-contact": [contact],
      })[selector] ?? [],
    };
    const screens = createScreens(doc, preferences);
    assert.equal(doc.documentElement.lang, language);
    assert.equal(pairingTitle.textContent, english ? "Connect this display." : "Connectez cet écran.");
    assert.equal(image.attrs.alt, english ? "QR code to pair this display" : "QR code pour appairer cet écran");
    screens.show("pairing");
    const status = english ? "Pairing in progress" : "Appairage en cours";
    assert.equal(nodes["screen-announcement"].textContent, status);
    assert.equal(doc.title, `${status} · TWT Cast`);
    screens.pairingMessage("too_many_pairings");
    assert.equal(nodes["pairing-message"].textContent, english ? "Too many displays are pairing. Try again in a moment." : "Trop d’écrans sont en cours d’appairage. Réessayez dans un instant.");
    screens.pairingMessage("network_error", true);
    assert.equal(nodes["pairing-message"].textContent, english ? "Connection to the controller lost. Retrying automatically…" : "Connexion au contrôleur interrompue. Nouvel essai automatique…");
    assert.equal(nodes["pairing-retry"].hidden, false);
    screens.show("offline");
    screens.lastContact("14:32");
    assert.equal(contact.textContent, english ? "Last contact at 14:32" : "Dernier échange à 14:32");
    screens.lastContact(null);
    assert.equal(contact.textContent, "");
    screens.error("constructor");
    assert.equal(nodes["error-description"].textContent, english ? "An unexpected error occurred. Reload the page to try again." : "Une erreur inattendue s’est produite. Rechargez la page pour réessayer.");
  }
});

const WAITING_CODE = { screen: "waiting", code: "K7M2QX9R",
  qr: "data:image/png;base64,AA==", expires_in: 300, csrf_token: "pairing-csrf" };

function pairingHarness(responses, bootstrap = { screen: "waiting", csrf_token: "pairing-csrf" }) {
  const scheduled = [];
  const seen = { screens: [], codes: [], messages: [], remaining: [], claims: 0, sessions: 0, posts: 0 };
  const screens = {
    show(value) { seen.screens.push(value); },
    pairing(code, qr) { seen.codes.push([code, qr]); },
    pairingMessage(message, canRetry) { seen.messages.push([message, canRetry]); },
    remaining(value) { seen.remaining.push(value); },
  };
  const api = {
    csrfToken: "pairing-csrf",
    async pairing() {
      seen.posts += 1;
      const value = responses.shift();
      if (value instanceof Error) throw value;
      return value;
    },
    async session() { seen.sessions += 1; return bootstrap; },
  };
  const pairing = createPairing({ api, screens, onClaimed: () => { seen.claims += 1; },
    clock: { now: () => 1000 },
    setTimeoutFn: (fn, ms) => { scheduled.push({ fn, ms }); return scheduled.length; },
    clearTimeoutFn: () => {}, setIntervalFn: () => 1, clearIntervalFn: () => {} });
  return { pairing, seen, scheduled, api };
}

test("waiting with a code displays it and schedules polling without restarting bootstrap", async (t) => {
  assert.equal(readerBootstrapRoute({ screen: "waiting", csrf_token: "pairing-csrf" }), "pairing");
  const { pairing, seen, scheduled } = pairingHarness([WAITING_CODE]);
  t.after(() => pairing.stop());
  pairing.start();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen.codes.at(-1), [WAITING_CODE.code, WAITING_CODE.qr]);
  assert.equal(seen.remaining.at(-1), "05:00");
  assert.equal(seen.claims, 0);
  assert.equal(scheduled.at(-1).ms, 4000);
});

test("only a ready pairing response completes the exchange", async (t) => {
  const { pairing, seen, scheduled } = pairingHarness([WAITING_CODE, { screen: "ready" }]);
  t.after(() => pairing.stop());
  pairing.start();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(seen.claims, 0);
  scheduled.at(-1).fn();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(seen.posts, 2);
  assert.equal(seen.claims, 1);
});

test("rate-limited pairing keeps its screen and honors Retry-After", async (t) => {
  const error = Object.assign(new Error("too_many_pairings"), { code: "too_many_pairings", retryAfter: 45 });
  const { pairing, seen, scheduled } = pairingHarness([error]);
  t.after(() => pairing.stop());
  pairing.start();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(seen.screens.at(-1), "pairing");
  assert.deepEqual(seen.messages.at(-1), ["too_many_pairings", false]);
  assert.equal(scheduled.at(-1).ms, 45000);
  assert.equal(seen.claims, 0);
});

test("CSRF refresh seeing waiting retries the code, while ready completes the exchange", async (t) => {
  const invalid = Object.assign(new Error("invalid_csrf"), { code: "invalid_csrf" });
  const waiting = pairingHarness([invalid, WAITING_CODE]);
  t.after(() => waiting.pairing.stop());
  waiting.api.csrfToken = "";
  waiting.pairing.start();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(waiting.seen.sessions, 1);
  assert.equal(waiting.seen.claims, 0);
  assert.equal(waiting.scheduled.at(-1).ms, 5000);
  waiting.scheduled.at(-1).fn();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(waiting.seen.codes.at(-1), [WAITING_CODE.code, WAITING_CODE.qr]);
  assert.equal(waiting.seen.claims, 0);

  const ready = pairingHarness([invalid], { screen: "ready" });
  t.after(() => ready.pairing.stop());
  ready.pairing.start();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(ready.seen.sessions, 1);
  assert.equal(ready.seen.claims, 1);
});
