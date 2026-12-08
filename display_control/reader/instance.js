// Best-effort local coordination. localStorage has no compare-and-swap: the
// settle check, storage event and heartbeat make racing documents converge.
// Without shared storage, use a fresh UUID per document. A normal reload may
// then wait for the controller's silent-lease limit (60 s); no Safari-specific
// storage behavior is assumed here.
const INSTANCE_KEY = "display-control.reader.instance.v2";
const LEASE_PREFIX = "display-control.reader.tab-lease.";
const CLAIM_SETTLE_MS = 150;
const LEASE_SECONDS = 20;
const HEARTBEAT_MS = 5000;
const MAX_CLAIMS = 4;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function browserUuid() {
  if (globalThis.crypto?.randomUUID) return globalThis.crypto.randomUUID();
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

function parseLease(raw) {
  try {
    const value = JSON.parse(raw);
    if (value && typeof value.owner === "string" && Number.isFinite(value.until)) return value;
  } catch { /* A damaged lease is treated as absent. */ }
  return null;
}

function browserStore(name) {
  try { return globalThis[name] ?? null; }
  catch { return null; }
}

export function createTabLease({
  sessionStore = browserStore("sessionStorage"),
  sharedStore = browserStore("localStorage"),
  win = globalThis.window,
  now = Date.now,
  randomUuid = browserUuid,
  pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
  setIntervalFn = setInterval,
  clearIntervalFn = clearInterval,
  onConflict = () => {},
} = {}) {
  const owner = randomUuid(); // Fresh per document; duplicated sessionStorage cannot clone it.
  let instance = null;
  let held = false;
  let guarded = false;
  let heartbeat = null;
  let claiming = null;

  function rememberedInstance() {
    try {
      const value = sessionStore?.getItem(INSTANCE_KEY);
      return UUID.test(value || "") ? value : null;
    } catch { return null; }
  }

  function saveInstance(value) {
    try { sessionStore?.setItem(INSTANCE_KEY, value); }
    catch { /* The live document still keeps its identity in memory. */ }
  }

  function leaseKey(value) { return LEASE_PREFIX + value; }

  function currentLease(value) {
    return parseLease(sharedStore.getItem(leaseKey(value)));
  }

  function loseLease() {
    if (!held) return;
    held = false;
    guarded = false;
    if (heartbeat !== null) clearIntervalFn(heartbeat);
    heartbeat = null;
    onConflict();
  }

  function verifyOwnership() {
    if (!held) return;
    try {
      if (currentLease(instance)?.owner !== owner) loseLease();
    } catch { loseLease(); }
  }

  function refresh() {
    if (!held) return;
    try {
      if (currentLease(instance)?.owner !== owner) { loseLease(); return; }
      sharedStore.setItem(leaseKey(instance), JSON.stringify({ owner, until: now() + LEASE_SECONDS * 1000 }));
      verifyOwnership();
    } catch { loseLease(); }
  }

  function onStorage(event) {
    if (held && event.key === leaseKey(instance)) verifyOwnership();
  }
  win?.addEventListener?.("storage", onStorage);

  function unguarded(forceNew) {
    // No shared storage: never trust a copied sessionStorage value in a new
    // document. BFCache keeps this helper in memory and may reuse its own UUID.
    if (!instance || forceNew) instance = randomUuid();
    saveInstance(instance);
    guarded = false;
    return { instance, guarded: false };
  }

  async function claim({ forceNew = false } = {}) {
    if (held && !forceNew) return { instance, guarded: true };
    if (claiming) return claiming;
    claiming = (async () => {
      if (forceNew) release();
      if (!sharedStore) return unguarded(forceNew);
      let candidate = forceNew ? randomUuid() : instance || rememberedInstance() || randomUuid();
      for (let attempt = 0; attempt < MAX_CLAIMS; attempt += 1) {
        try {
          const previous = currentLease(candidate);
          if (previous && previous.owner !== owner && previous.until > now()) {
            candidate = randomUuid();
            continue;
          }
          sharedStore.setItem(leaseKey(candidate), JSON.stringify({ owner, until: now() + LEASE_SECONDS * 1000 }));
          await pause(CLAIM_SETTLE_MS);
          if (currentLease(candidate)?.owner === owner) {
            instance = candidate;
            held = true;
            guarded = true;
            saveInstance(instance);
            heartbeat = setIntervalFn(refresh, HEARTBEAT_MS);
            return { instance, guarded: true };
          }
        } catch {
          return unguarded(true);
        }
        candidate = randomUuid();
      }
      // A repeatedly contested or quota-blocked store falls back to a new
      // document identity. The server can still hold the old lease for 60 s.
      return unguarded(true);
    })();
    try { return await claiming; }
    finally { claiming = null; }
  }

  function release() {
    if (heartbeat !== null) clearIntervalFn(heartbeat);
    heartbeat = null;
    if (held) {
      try {
        if (currentLease(instance)?.owner === owner) sharedStore.removeItem(leaseKey(instance));
      } catch { /* Its 20 s lease also expires without cleanup. */ }
    }
    held = false;
    guarded = false;
  }

  function dispose() {
    release();
    win?.removeEventListener?.("storage", onStorage);
  }

  return { claim, release, dispose, verifyOwnership,
    get instance() { return instance; }, get guarded() { return guarded; } };
}
