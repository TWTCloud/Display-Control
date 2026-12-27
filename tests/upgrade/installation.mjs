// SPDX-License-Identifier: AGPL-3.0-only

// Fills an installation of the published beta, then checks what an upgrade kept.
//   node installation.mjs prepare PORT DIRECTORY
//   node installation.mjs verify PORT DIRECTORY PRODUCT_NAME [NEXT_PAGE]
// NEXT_PAGE is given to the screen at the end: the way back must cope with it.
// DIRECTORY holds server.pem and, for an installation without a configured password,
// setup.code: its account then has a second factor. UPGRADE_PASSWORD is the password.

import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { enrolScreen, fixtureUrl, sendForm } from "../blackbox/legacy-screen.mjs";
import { consoleState, createClient, login, totpCode } from "../blackbox/support.mjs";
import { connectWire } from "../blackbox/wire.mjs";

const [phase, port, directory, product, nextPage] = process.argv.slice(2);
const password = process.env.UPGRADE_PASSWORD;
const ca = await readFile(join(directory, "server.pem"));
const app = { port: Number(port), ca };
const client = createClient(app);
const stateFile = join(directory, "state.json");
const cleanups = [];
const context = { after: (cleanup) => cleanups.push(cleanup) };

async function enableSecondFactor() {
  await sendForm(client, "/account", "/account/totp/start", {});
  const page = await client.request("/account");
  const secret = /<code class="totp-secret">([A-Z2-7]+)<\/code>/.exec(page.body)?.[1];
  assert.ok(secret, "La clé du second facteur est affichée.");
  await sendForm(client, "/account", "/account/totp/enable", { code: totpCode(secret) });
  return secret;
}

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
  const secret = account.email && await enableSecondFactor();
  const screen = await enrolScreen(context, app, client);
  const state = { email: account.email, secret, screen, ca: ca.toString() };
  await writeFile(stateFile, JSON.stringify(state), { mode: 0o600 });
}

async function changePage(wire, saved) {
  const { screen } = saved;
  const { csrf } = await consoleState(client);
  const order = await client.request(`/displays/${screen.binding.surface_id}/url`, {
    method: "POST", form: { csrf, value: nextPage },
  });
  assert.equal(order.status, 302);
  const state = await wire.read("state");
  assert.deepEqual(state.content, { kind: "web_url", url: nextPage });
  assert.equal(state.revision, screen.revision + 1);
  screen.resume.surfaces[0].applied_revision = state.revision;
  await writeFile(stateFile, JSON.stringify(saved), { mode: 0o600 });
}

async function verify() {
  const saved = JSON.parse(await readFile(stateFile, "utf8"));
  const { email, secret, screen, ca: formerCa } = saved;
  assert.equal(ca.toString(), formerCa, "Le certificat du contrôleur est conservé.");

  const loginPage = await client.request("/login");
  assert.ok(loginPage.body.includes(product), `La page de connexion affiche « ${product} ».`);
  const { headers } = await login(client, { email, password });
  if (secret) {
    assert.equal(headers.location, "/login/totp", "Le second facteur est toujours demandé.");
    // The code used to enable it may still be the current one, and it serves once.
    await sendForm(client, "/login/totp", "/login/totp", { code: totpCode(secret, 1) });
  }
  const home = await client.request("/");
  if (product === "TWT Cast") {
    assert.equal(home.headers.location, "/app/", "La console remplace l’ancienne page.");
    const { displays } = await consoleState(client);
    assert.equal(displays[0].url, fixtureUrl, "La page affectée est conservée.");
  } else {
    assert.equal(home.status, 200, "Le compte se connecte.");
    assert.ok(home.body.includes(fixtureUrl), "La page affectée est conservée.");
  }

  const wire = await connectWire(context, { ...app, path: "/v2/readers/ws" });
  wire.send(screen.resume);
  const [binding] = (await wire.read("welcome")).surfaces;
  assert.equal(binding.surface_id, screen.binding.surface_id, "L’écran est toujours appairé.");
  const [state] = (await wire.read("snapshot")).surfaces;
  const followed = screen.resume.surfaces[0].applied_revision;
  assert.equal(state.revision, followed > screen.revision ? followed + 1 : screen.revision);
  assert.deepEqual(state.content, { kind: "web_url", url: fixtureUrl });
  if (nextPage) await changePage(wire, saved);
}

try {
  await { prepare, verify }[phase]();
} finally {
  await Promise.all(cleanups.map((cleanup) => cleanup()));
}
