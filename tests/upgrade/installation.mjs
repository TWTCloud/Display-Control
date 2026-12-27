// SPDX-License-Identifier: AGPL-3.0-only

// Fills an installation of the published beta, then checks what an upgrade kept.
//   node installation.mjs prepare PORT DIRECTORY
//   node installation.mjs verify PORT DIRECTORY PRODUCT_NAME
// DIRECTORY holds server.pem and, for an installation without a configured password,
// setup.code. UPGRADE_PASSWORD is the password of the account.

import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { enrolScreen, fixtureUrl, sendForm } from "../blackbox/legacy-screen.mjs";
import { createClient, login } from "../blackbox/support.mjs";
import { connectWire } from "../blackbox/wire.mjs";

const [phase, port, directory, product] = process.argv.slice(2);
const password = process.env.UPGRADE_PASSWORD;
const ca = await readFile(join(directory, "server.pem"));
const app = { port: Number(port), ca };
const client = createClient(app);
const stateFile = join(directory, "state.json");
const cleanups = [];
const context = { after: (cleanup) => cleanups.push(cleanup) };

async function prepare() {
  const account = { password };
  const setupCode = join(directory, "setup.code");
  if (existsSync(setupCode)) {
    account.email = "upgrade@example.invalid";
    await sendForm(client, "/setup?manual", "/setup", {
      ...account, confirmation: password, setup_code: (await readFile(setupCode, "utf8")).trim(),
    });
  }
  await login(client, account);
  const screen = await enrolScreen(context, app, client);
  await writeFile(stateFile, JSON.stringify({ email: account.email, screen, ca: ca.toString() }), { mode: 0o600 });
}

async function verify() {
  const { email, screen, ca: formerCa } = JSON.parse(await readFile(stateFile, "utf8"));
  assert.equal(ca.toString(), formerCa, "Le certificat du contrôleur est conservé.");

  const loginPage = await client.request("/login");
  assert.ok(loginPage.body.includes(product), `La page de connexion affiche « ${product} ».`);
  await login(client, { email, password });
  const dashboard = await client.request("/");
  assert.equal(dashboard.status, 200, "Le compte se connecte.");
  assert.ok(dashboard.body.includes(fixtureUrl), "La page affectée est conservée.");

  const wire = await connectWire(context, { ...app, path: "/v2/readers/ws" });
  wire.send(screen.resume);
  const [binding] = (await wire.read("welcome")).surfaces;
  assert.equal(binding.surface_id, screen.binding.surface_id, "L’écran est toujours appairé.");
  const [state] = (await wire.read("snapshot")).surfaces;
  assert.equal(state.revision, screen.revision);
  assert.deepEqual(state.content, { kind: "web_url", url: fixtureUrl });
}

try {
  await { prepare, verify }[phase]();
} finally {
  await Promise.all(cleanups.map((cleanup) => cleanup()));
}
