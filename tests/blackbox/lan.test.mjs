// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict";
import test from "node:test";
import { isDeepStrictEqual } from "node:util";
import { startAgent } from "./lan-agent.mjs";
import { csrfToken, formerPages, login, runCli, startController } from "./support.mjs";

const output = "VGA-1";
const contentUrl = "https://content.example.invalid/panneau";

async function dashboard(client) {
  const reply = await client.request("/");
  assert.equal(reply.status, 200, "Le tableau de bord authentifié est accessible.");
  return reply.body;
}

async function submit(client, action, csrf, fields = {}, status = 302) {
  const reply = await client.request(action, { method: "POST", form: { ...fields, csrf } });
  assert.equal(reply.status, status, action);
  if (status === 302) {
    assert.ok(reply.headers.location === "/", "La commande ramène au tableau de bord.");
  }
}

test("Agent LAN, appairage, commandes et isolation des espaces", { timeout: 45_000 }, async (t) => {
  const owner = { email: "lan-owner@example.invalid", password: "synthetic-lan-owner" };
  const other = { email: "lan-other@example.invalid", password: "synthetic-lan-other" };
  const controller = await startController(t, { env: {
    ...formerPages, DISPLAY_ADMIN_EMAIL: owner.email, DISPLAY_ADMIN_PASSWORD: owner.password,
  } });
  const created = await runCli(["create-account", other.email], {
    directory: controller.directory, input: other.password + "\n",
  });
  assert.equal(created.status, 0, "La CLI crée un second compte local.");

  const admin = controller.client();
  const otherWorkspace = controller.client();
  await login(admin, owner);
  await login(otherWorkspace, other);

  const agent = await startAgent(t, controller);
  const preview = "/view?display=" + encodeURIComponent(output);
  const before = await agent.client.request(preview);
  assert.equal(before.status, 200, "Le code apparaît sur l’écran local.");
  const code = before.body.match(/id="pair-code-first">(\d{3})<\/span>\s*<span id="pair-code-last">(\d{3})<\/span>/);
  assert.ok(code, "L’écran fournit un code d’appairage à six chiffres.");
  const pairing = { agent_url: agent.address, code: code[1] + code[2] };

  const unpairedOther = await dashboard(otherWorkspace);
  assert.ok(!unpairedOther.includes('action="/pair"'), "Le formulaire LAN est réservé à l’espace d’origine.");
  await submit(otherWorkspace, "/pair", csrfToken(unpairedOther, "/logout"), pairing, 403);
  assert.equal((await agent.events()).length, 0, "Le refus laisse l’agent disponible pour le compte d’origine.");

  const label = "Écran du hall";
  const wrongCode = pairing.code === "000000" ? "000001" : "000000";
  const refused = await admin.request("/pair", { method: "POST", form: {
    ...pairing, code: wrongCode, label, csrf: csrfToken(await dashboard(admin), "/pair"),
  } });
  assert.equal(refused.status, 403, "Un mauvais code est refusé.");
  assert.ok(refused.body.includes(`name="label" value="${label}"`), "Le refus garde le nom saisi.");
  await submit(admin, "/pair", csrfToken(await dashboard(admin), "/pair"), { ...pairing, label });
  assert.equal((await agent.client.request(preview)).status, 404, "L’agent a quitté l’appairage.");

  const events = await agent.events();
  assert.equal(events.length, 1, "L’appairage envoie une seule navigation initiale.");
  const [[name, action, destination]] = events;
  assert.ok(name === output && action === "navigate", "La navigation initiale atteint la sortie appairée.");
  assert.ok(typeof destination === "string" && destination.startsWith(controller.origin + "/"),
    "La confirmation est servie par le contrôleur local.");
  const ticketPath = destination.slice(controller.origin.length);
  assert.ok(/^\/pairing\/success\/[A-Za-z0-9_-]+$/.test(ticketPath), "Le lien contient un ticket de confirmation.");
  const guest = controller.client();
  const confirmation = await guest.request(ticketPath);
  assert.equal(confirmation.status, 200, "La confirmation est accessible sans session.");
  assert.ok(confirmation.body.includes('data-state="paired"'), "Le ticket confirme l’appairage de l’écran.");

  const pairedPage = await dashboard(admin);
  assert.ok(pairedPage.includes(label), "L’écran porte le nom choisi à l’ajout.");
  const displays = [...pairedPage.matchAll(/action="(\/displays\/[0-9a-f-]{36})\/url"/g)];
  assert.equal(displays.length, 1, "Le tableau de bord pilote la sortie appairée.");
  const display = displays[0][1];
  const isolatedPage = await dashboard(otherWorkspace);
  assert.ok(!isolatedPage.includes(display) && !isolatedPage.includes(output),
    "Le second espace ne voit aucun écran de l’espace d’origine.");
  const otherCsrf = csrfToken(isolatedPage, "/logout");
  await submit(otherWorkspace, display + "/power", otherCsrf, { value: "off" }, 404);
  await submit(otherWorkspace, display + "/update-channel", otherCsrf, { value: "test" }, 404);
  await submit(otherWorkspace, display + "/revoke", otherCsrf, {}, 404);
  assert.equal((await agent.events()).length, 1, "Les commandes d’un autre espace ne touchent pas l’agent.");

  async function control(operation, fields = {}) {
    const action = `${display}/${operation}`;
    await submit(admin, action, csrfToken(await dashboard(admin), action), fields);
  }

  await control("update-channel", { value: "test" });
  assert.ok((await dashboard(admin)).includes('<option value="test" selected>'),
    "Le choix reste enregistré avec l’ancien agent qui ne connaît pas la route.");
  assert.equal((await agent.events()).length, 1, "Le changement de canal ne modifie pas le rendu.");
  await control("url", { value: contentUrl });
  assert.ok((await dashboard(admin)).includes(contentUrl), "Le tableau de bord présente la page HTTPS affectée.");
  await control("refresh");
  await control("power", { value: "off" });
  await control("power", { value: "on" });
  await control("revoke");

  assert.ok(isDeepStrictEqual((await agent.events()).slice(1), [
    [output, "navigate", contentUrl],
    [output, "refresh", null],
    [output, "power", "off"],
    [output, "power", "on"],
    [output, "navigate", contentUrl],
    [output, "pairing", null],
  ]), "L’agent applique la page, le rafraîchissement, l’alimentation et la dissociation dans l’ordre.");
  assert.ok(!(await dashboard(admin)).includes(display), "L’écran dissocié disparaît du tableau de bord.");
  assert.equal((await guest.request(ticketPath)).status, 404, "Le ticket disparaît après la dissociation.");
  assert.equal((await agent.client.request(preview)).status, 200, "L’agent revient sur l’écran d’appairage.");
});
