// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict";
import { on, once } from "node:events";
import WebSocket from "ws";

const timeoutMs = 5_000;

async function beforeTimeout(operation, description) {
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`Délai dépassé (${description}).`)), timeoutMs);
  });
  try {
    return await Promise.race([operation, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

export async function connectWire(t, { port, ca, path, authority, origin, cookie }) {
  assert.ok(path.startsWith("/"));
  const headers = {};
  if (authority !== undefined) headers.Host = authority;
  if (origin !== undefined) headers.Origin = origin;
  if (cookie !== undefined) headers.Cookie = cookie;

  const socket = new WebSocket(`wss://127.0.0.1:${port}${path}`, {
    ca,
    rejectUnauthorized: true,
    servername: "",
    headers,
    agent: false,
    followRedirects: false,
    handshakeTimeout: timeoutMs,
    maxPayload: 1_048_576,
    perMessageDeflate: false,
  });
  const messages = on(socket, "message", { close: ["close"] });
  const closed = new Promise(resolve => {
    socket.once("close", (code, reason) => resolve({ code, reason: reason.toString() }));
  });
  t.after(async () => {
    socket.terminate();
    await beforeTimeout(closed, "fermeture WebSocket");
  });
  await once(socket, "open", { signal: AbortSignal.timeout(timeoutMs) });

  return {
    send(message) {
      assert.equal(socket.readyState, WebSocket.OPEN);
      socket.send(JSON.stringify(message));
    },
    async read(type) {
      const { value, done } = await beforeTimeout(messages.next(), `trame ${type}`);
      assert.ok(!done, `Connexion fermée avant la trame ${type}.`);
      const [payload, binary] = value;
      assert.equal(binary, false, "Une trame JSON texte est attendue.");
      let frame;
      try {
        frame = JSON.parse(payload.toString());
      } catch {
        assert.fail("Le contrôleur a envoyé une trame qui ne contient pas de JSON valide.");
      }
      assert.ok(frame?.type === type, `Trame ${type} attendue.`);
      return frame;
    },
    closed() {
      return beforeTimeout(closed, "fermeture WebSocket");
    },
  };
}
