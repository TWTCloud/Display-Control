const COMMAND_KEY = "display-control.reader.command-ids.v2";
const COMMAND_LIMIT = 256;
const COMMAND_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function rememberCommand(storage, id, expiresAt, serverNow) {
  if (!storage || !COMMAND_ID.test(id) || !Number.isFinite(expiresAt) || !Number.isFinite(serverNow) || expiresAt <= serverNow) return false;
  try {
    const raw = storage.getItem(COMMAND_KEY);
    const saved = raw ? JSON.parse(raw) : [];
    if (!Array.isArray(saved)) return false;
    const live = saved.filter((item) => item && COMMAND_ID.test(item.id) && Number.isFinite(item.expires_at) && item.expires_at > serverNow);
    if (live.some((item) => item.id === id) || live.length >= COMMAND_LIMIT) return false;
    live.push({ id, expires_at: expiresAt });
    storage.setItem(COMMAND_KEY, JSON.stringify(live));
    return true;
  } catch { return false; }
}

export function createCommands({ player, send, getGeneration, getServerNow, storage, reload = () => location.reload() }) {
  const pending = new Map();

  function onCommand(frame) {
    const now = getServerNow();
    if (frame.output !== "web" || frame.generation !== getGeneration() ||
        !COMMAND_ID.test(frame.command_id || "") ||
        !["reload_content", "reload_player"].includes(frame.action) ||
        !Number.isInteger(frame.target_revision) || frame.target_revision !== player.appliedRevision ||
        !Number.isFinite(now) || !Number.isFinite(frame.expires_at) || frame.expires_at <= now) return;
    // An unavailable or full store fails closed: no grant is requested and no effect is repeated.
    if (!rememberCommand(storage, frame.command_id, frame.expires_at, now)) return;
    pending.set(frame.command_id, {
      generation: frame.generation,
      action: frame.action,
      targetRevision: frame.target_revision,
      expiresAt: frame.expires_at,
    });
    send({ protocol_version: 2, type: "command_received", output: "web", generation: frame.generation, command_id: frame.command_id });
  }

  async function onGrant(frame) {
    if (frame.output !== "web" || frame.generation !== getGeneration()) return;
    const command = pending.get(frame.command_id);
    if (!command || command.generation !== frame.generation) return;
    pending.delete(frame.command_id);
    const result = {
      protocol_version: 2,
      type: "command_result",
      output: "web",
      generation: frame.generation,
      command_id: frame.command_id,
    };
    // The pending TTL was checked before receipt; a grant means the server has
    // already moved the command to received, with its own result deadline.
    if (command.targetRevision !== player.appliedRevision) {
      send({ ...result, status: "failed", error: "stale_revision" });
      return;
    }
    if (command.action === "reload_player") {
      // Full-page navigation destroys this connection. The controller reports unknown if
      // no result can be delivered; reporting applied before reloading would be false.
      reload();
      return;
    }
    try {
      const applied = await player.reloadContent();
      send(applied ? { ...result, status: "applied" } : { ...result, status: "failed", error: "invalid_url" });
    } catch {
      send({ ...result, status: "failed", error: "invalid_url" });
    }
  }

  function clear() { pending.clear(); }

  return { onCommand, onGrant, clear };
}
