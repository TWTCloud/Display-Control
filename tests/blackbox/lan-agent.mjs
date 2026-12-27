// SPDX-License-Identifier: AGPL-3.0-only

// L’agent LAN de la bêta publiée, sans écran.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { X509Certificate } from "node:crypto";
import { once } from "node:events";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { connect, createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pipeline } from "node:stream";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { createClient, legacySource } from "./support.mjs";

const agentFixture = fileURLToPath(new URL("./fixtures/lan_agent.py", import.meta.url));

export async function startAgent(t, controller) {
  const directory = await mkdtemp(join(tmpdir(), "twt-cast-lan-"));
  let stop = async () => {};
  t.after(async () => {
    try {
      await stop();
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
  });
  const child = spawn("python3", ["-B", agentFixture, directory, controller.origin], {
    env: {
      PATH: process.env.PATH,
      HOME: directory,
      TMPDIR: directory,
      LANG: "C.UTF-8",
      PYTHONNOUSERSITE: "1",
      PYTHONDONTWRITEBYTECODE: "1",
      PYTHONPATH: legacySource,
    },
    stdio: "ignore",
  });
  let exit;
  const stopped = new Promise((resolve) => {
    child.once("error", () => { exit = "démarrage impossible"; });
    child.once("close", (code, signal) => {
      exit ??= String(signal ?? code);
      resolve();
    });
  });
  stop = async () => {
    if (exit !== undefined) return stopped;
    child.kill("SIGINT");
    const timer = setTimeout(() => child.kill("SIGKILL"), 2_000);
    try {
      await stopped;
    } finally {
      clearTimeout(timer);
    }
  };

  let port;
  const deadline = performance.now() + 10_000;
  while (port === undefined && exit === undefined && performance.now() < deadline) {
    try {
      ({ port } = JSON.parse(await readFile(join(directory, "ready.json"), "utf8")));
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
      await delay(50);
    }
  }
  assert.ok(Number.isInteger(port) && port > 0 && port <= 65535,
    `L’agent LAN de test doit écouter (${exit ?? "délai dépassé"}).`);
  const ca = await readFile(join(directory, "agent.pem"));
  // The fixture picks its own port: this one is the agent port given to the controller.
  const entry = createServer((socket) => {
    pipeline(socket, connect(port, "127.0.0.1"), socket, () => {});
  }).listen(controller.agentPort, "127.0.0.1");
  t.after(() => new Promise((resolve) => entry.close(resolve)));
  await once(entry, "listening");
  return {
    address: `127.0.0.1:${controller.agentPort}`,
    fingerprint: new X509Certificate(ca).fingerprint256.replaceAll(":", "").toLowerCase(),
    client: createClient({ port, ca }),
    async events() {
      const { events } = JSON.parse(await readFile(join(directory, "events.json"), "utf8"));
      return events;
    },
  };
}
