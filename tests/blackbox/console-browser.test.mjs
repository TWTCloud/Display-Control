// SPDX-License-Identifier: AGPL-3.0-only

// La console telle qu’elle est livrée, dans le Chromium de l’image : ce que ni l’API ni les tests de composants ne montrent.

import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { startBrowser } from "./browser.mjs";
import { startAgent } from "./lan-agent.mjs";
import { announcement, resource } from "./relay-catalogue.mjs";
import { consoleState, login, startController } from "./support.mjs";
import { connectWire } from "./wire.mjs";

const adminHost = "controller.example.test";
const adminOrigin = `https://${adminHost}`;
const readerOrigin = "https://reader.example.test";
const contentUrl = "https://content.example.invalid/panneau";
const account = { email: "console-browser@example.invalid", password: "synthetic-console-browser" };
const credentials = { DISPLAY_ADMIN_EMAIL: account.email, DISPLAY_ADMIN_PASSWORD: account.password };
const timeout = 90_000;

async function signIn(page) {
  await page.locator("#admin-email").fill(account.email);
  await page.locator("#admin-password").fill(account.password);
  await page.locator('form[action="/login"] button[type="submit"]').click();
}

const arriveAt = (page, hash) => page.waitForURL((url) => url.pathname === "/app/" && url.hash === hash);
const visible = (locator) => locator.waitFor({ state: "visible" });
const gone = (locator) => locator.waitFor({ state: "hidden" });
const heading = (page, name) => page.getByRole("heading", { name });
const button = (scope, name) => scope.getByRole("button", { name, exact: true });

/** Suit un lien de la console, sans recharger la page. */
const follow = (page, hash) => page.evaluate((place) => { window.location.hash = place; }, hash);

async function checkTabTitle(page, expected) {
  const deadline = performance.now() + 5_000;
  while (await page.title() !== expected && performance.now() < deadline) await delay(50);
  assert.equal(await page.title(), expected);
}

/** Un agent distant qui attend son code, sans écran. */
async function waitingAgent(t, controller) {
  const wire = await connectWire(t, {
    port: controller.port, ca: controller.ca, path: "/v1/agent/ws", authority: adminHost,
  });
  wire.send({ type: "hello", v: 1, agent_id: randomUUID(), hostname: "agent-recette", outputs: ["VGA-1"], screen_tokens: {} });
  await wire.read("welcome");
  const { code } = await wire.read("code");
  return { wire, code };
}

test("Console dans Chromium, QR code d’un écran local, page et remise à zéro", { timeout }, async (t) => {
  const controller = await startController(t, { env: credentials });
  const agent = await startAgent(t, controller);
  const page = await (await startBrowser(t, controller.port))();
  const sent = [];
  page.on("request", (request) => {
    if (request.method() === "POST") sent.push(new URL(request.url()).pathname);
  });

  const screen = await agent.client.request("/view?display=VGA-1");
  const digits = screen.body.match(/id="pair-code-first">(\d{3})<\/span>\s*<span id="pair-code-last">(\d{3})<\/span>/);
  assert.ok(digits, "L’écran affiche son code.");
  const code = digits[1] + digits[2];
  const scanned = new URLSearchParams({
    pair: code, agent_url: "https://" + agent.address, agent_fingerprint: agent.fingerprint, display_id: "VGA-1",
  });
  await page.goto(`${controller.origin}/?${scanned}`);
  await signIn(page);

  await arriveAt(page, "#/ajouter/adresse/qr");
  await visible(heading(page, "Dernière étape"));
  assert.equal(await page.getByLabel("Adresse de l’écran").inputValue(), "https://" + agent.address);
  assert.equal((await page.getByLabel("Code à six chiffres").inputValue()).replace(/\D/g, ""), code);
  assert.ok(!page.url().includes(code), "Le code n’est pas dans l’adresse de la page.");
  await page.getByRole("textbox", { name: /^Nom/ }).fill("Écran du hall");
  await button(page, "Ajouter l’écran").click();
  await visible(heading(page, /Écran du hall.*est ajouté/));

  const address = page.getByLabel("Adresse de la page");
  await address.fill("mon écran");
  await button(page, "Afficher la page").click();
  await visible(page.getByText("Cette adresse n’est pas valide."));
  assert.ok(!sent.some((path) => path.endsWith("/url")), "Une adresse mal écrite reste dans le navigateur.");
  await address.fill(contentUrl);
  await button(page, "Réessayer").click();
  const reset = button(page, "Remettre à zéro…");
  await visible(reset);

  const notice = page.locator("[data-kumo-part=surface]");
  await visible(notice);
  assert.equal(await notice.locator('[aria-label="Close"]').count(), 0, "Le bouton du message est traduit.");
  await notice.locator('[aria-label="Fermer"]').click();
  await notice.waitFor({ state: "hidden", timeout: 3_000 });

  await checkTabTitle(page, "Écran du hall · TWT Cast");
  await reset.click();
  await button(page.getByRole("alertdialog"), "Remettre à zéro").click();
  await visible(page.getByText("Aucune page choisie : l’écran est déjà à sa page de départ."));
  const [[, , start], chosen, restored, ...others] = await agent.events();
  assert.ok(start.startsWith(controller.origin + "/pairing/success/"));
  assert.deepEqual([chosen, restored], [["VGA-1", "navigate", contentUrl], ["VGA-1", "navigate", start]]);
  assert.equal(others.length, 0);

  for (const [hash, title] of [
    ["#/", "Écrans"], ["#/ajouter", "Ajouter un écran"], ["#/calendrier", "Calendrier"],
    ["#/pages", "Pages enregistrées"], ["#/compte", "Compte et accès"],
  ]) {
    await follow(page, hash);
    await checkTabTitle(page, title + " · TWT Cast");
  }
});

test("Console dans Chromium, QR codes d’un écran distant et d’un lecteur web", { timeout }, async (t) => {
  const controller = await startController(t, { env: {
    ...credentials, DISPLAY_PUBLIC_URL: adminOrigin, DISPLAY_READER_URL: readerOrigin,
  } });
  const openPage = await startBrowser(t, controller.port);
  const page = await openPage();
  await page.goto(adminOrigin + "/app/");
  await signIn(page);
  await arriveAt(page, "");

  const { wire, code } = await waitingAgent(t, controller);
  await page.goto(`${adminOrigin}/?claim=${code}`);
  await arriveAt(page, "#/ajouter/distant/qr");
  assert.equal((await page.getByLabel("Code à huit caractères").inputValue()).replace(/\s/g, ""), code);
  await button(page, "Continuer").click();
  await visible(heading(page, "Est-ce bien votre écran ?"));
  await visible(page.getByText("agent-recette"));
  await button(page, "Ajouter cet écran").click();
  await visible(heading(page, /est ajouté/));
  await wire.read("enrolled");

  const reader = await openPage();
  await reader.goto(readerOrigin);
  const shown = reader.locator("#pairing-code");
  await visible(shown.filter({ hasText: /^\s*[2-9A-Z]{4}\s?[2-9A-Z]{4}\s*$/ }));
  const readerCode = (await shown.innerText()).replace(/\s/g, "");
  await page.goto(`${adminOrigin}/claim#${readerCode}`);
  await arriveAt(page, "#/ajouter/navigateur/qr");
  await visible(heading(page, "Donnez un nom à cet écran"));
  assert.equal((await page.getByLabel("Code affiché par le lecteur").inputValue()).replace(/\s/g, ""), readerCode);
  await page.getByLabel("Nom de cet écran").fill("Télévision du hall");
  await button(page, "Continuer").click();
  await visible(heading(page, "Est-ce bien votre appareil ?"));
  await button(page, "Ajouter cet écran").click();
  await visible(heading(page, /Télévision du hall.*est ajouté/));
  await visible(reader.getByRole("heading", { name: "En attente d’un contenu." }));

  const operator = controller.client(adminHost);
  await login(operator, account);
  const { csrf, displays } = await consoleState(operator);
  const display = displays.find((screen) => screen.transport === "web" && screen.label === "Télévision du hall");
  assert.ok(display);
  const secondContentUrl = `${contentUrl}-suivant`;
  const loaded = [];
  for (const [url, title] of [[contentUrl, "Page A"], [secondContentUrl, "Page B"]]) {
    await reader.route(url, (route) => {
      loaded.push(url);
      return route.fulfill({ contentType: "text/html", body: `<h1>${title}</h1>` });
    });
    const reply = await operator.request(`/displays/${display.id}/url`, {
      method: "POST", headers: { accept: "application/json" }, form: { csrf, value: url },
    });
    assert.equal(reply.status, 200);
    await visible(heading(reader.frameLocator("iframe.reader-frame.current"), title));
  }
  assert.deepEqual(loaded, [contentUrl, secondContentUrl], "Chaque page est chargée une fois.");
  assert.equal(await reader.locator("iframe.reader-frame").count(), 1);

  const englishReader = await openPage(undefined, "en-GB");
  await englishReader.goto(readerOrigin);
  await visible(heading(englishReader, "Connect this display."));
  assert.equal(await englishReader.locator("html").getAttribute("lang"), "en");
});

test("Console dans Chromium, réseaux élargis d’une ressource partagée", { timeout }, async (t) => {
  const controller = await startController(t, { env: {
    ...credentials, DISPLAY_PUBLIC_URL: adminOrigin, DISPLAY_RELAY_DOMAIN: "relay.example.test",
  } });
  const page = await (await startBrowser(t, controller.port))();
  await page.goto(adminOrigin + "/app/");
  await signIn(page);
  await arriveAt(page, "");
  await follow(page, "#/ajouter/jeton");
  await button(page, "Générer un jeton").click();
  const lines = await page.locator("pre").innerText();
  const enrolment = lines.match(/^DISPLAY_ENROLMENT_TOKEN=([\w-]+)$/m);
  assert.ok(enrolment, "La console montre le jeton d’enrôlement.");
  assert.match(lines, /^DISPLAY_LANGUAGE=fr$/m, "L’agent parle la langue de la console.");

  const hello = JSON.parse(await readFile(new URL("../fixtures/reader/valid/hello_docker_enrolment_token.json", import.meta.url), "utf8"));
  const wire = await connectWire(t, {
    port: controller.port, ca: controller.ca, path: "/v2/readers/ws", authority: adminHost,
  });
  wire.send({ ...hello, enrolment_token: enrolment[1], capabilities: ["relay.http.provide"] });
  for (const type of ["enrolled", "welcome", "snapshot"]) await wire.read(type);
  wire.send({ protocol_version: 2, type: "relay.resources", resources: [announcement()] });
  wire.send({ protocol_version: 2, type: "heartbeat" });
  await wire.read("heartbeat_ack");

  await follow(page, "#/ressources");
  await visible(page.getByText(resource.label, { exact: true }));
  await visible(page.getByText("Réseaux élargis : cette ressource autorise des réseaux en dehors des plages privées habituelles."));
  await checkTabTitle(page, "Ressources partagées · TWT Cast");
});

test("Console dans Chromium, jetons d’API, sessions ouvertes et page d’erreur", { timeout }, async (t) => {
  const controller = await startController(t, { env: credentials });
  const openPage = await startBrowser(t, controller.port);
  const [page, other] = [await openPage(), await openPage()];
  for (const each of [other, page]) {
    await each.goto(controller.origin + "/app/");
    await signIn(each);
    await arriveAt(each, "");
  }
  const dialog = page.getByRole("dialog");
  const confirmWithPassword = async (action) => {
    await dialog.getByLabel("Mot de passe actuel").fill(account.password);
    await button(dialog, action).click();
  };
  await follow(page, "#/compte");

  await button(page, "Créer un jeton").click();
  await dialog.getByLabel("Nom").fill("Supervision");
  await confirmWithPassword("Créer le jeton");
  const shown = dialog.locator("pre");
  await visible(shown);
  const token = await shown.innerText();
  const program = controller.client();
  const useToken = () => program.request("/app/api/state", { headers: { authorization: "Bearer " + token } });
  const accepted = await useToken();
  assert.equal(accepted.status, 200, "Le jeton montré ouvre l’API.");
  assert.deepEqual(JSON.parse(accepted.body).displays, []);
  await button(dialog, "J’ai rangé mon jeton").click();
  await gone(dialog);
  assert.ok(!(await page.content()).includes(token), "Le jeton n’est plus dans la page.");

  await button(page, "Révoquer Supervision").click();
  await confirmWithPassword("Révoquer");
  await visible(page.getByRole("dialog", { name: "Jeton révoqué" }));
  await gone(page.locator('[aria-label="Révoquer Supervision"]'));
  assert.equal((await useToken()).status, 401, "Un jeton révoqué est refusé.");

  await page.getByRole("button", { name: /^Fermer la session : / }).click();
  await confirmWithPassword("Fermer la session");
  await visible(page.getByText("Aucun autre appareil n’est connecté à ce compte."));
  await other.waitForURL((url) => url.pathname === "/login");

  const refused = await page.goto(controller.origin + "/pair");
  assert.equal(refused.status(), 405);
  await page.getByRole("link", { name: "Retour au contrôleur" }).click();
  await arriveAt(page, "");
  await checkTabTitle(page, "Écrans · TWT Cast");
});

/** Les textes que coupe un bord du cadre, ou que leur créneau ne montre pas en entier. */
const unreadable = (list) => {
  const frame = list.querySelector("li[aria-hidden]").getBoundingClientRect();
  return [...list.querySelectorAll(".creneau")].flatMap((slot) => {
    const box = slot.getBoundingClientRect();
    return [...slot.querySelectorAll("b, span")].filter((text) => {
      const { left, right, bottom } = text.getBoundingClientRect();
      return [frame.left, frame.right].some((edge) => left < edge - 1 && edge + 1 < right) || bottom > box.bottom + 1;
    }).map((text) => text.textContent);
  });
};

/** Les textes d’un créneau que la ligne de l’heure barre quand elle passe à leur hauteur. */
const crossedOut = (line) => {
  line.style.pointerEvents = "auto";
  const column = line.parentElement;
  return [...column.querySelectorAll(".creneau > :is(b, span:not(.sr-only))")].filter((text) => {
    text.scrollIntoView({ block: "center" });
    const { left, top, width, height } = text.getBoundingClientRect();
    const [x, y] = [left + width / 2, top + height / 2];
    line.style.top = `${y - column.getBoundingClientRect().top - 1}px`;
    const [first, ...below] = document.elementsFromPoint(x, y);
    return first !== text || !below.includes(line) || getComputedStyle(text).backgroundColor === "rgba(0, 0, 0, 0)";
  }).map((text) => text.textContent);
};

test("Console dans Chromium, le calendrier reste lisible", { timeout }, async (t) => {
  const controller = await startController(t, { env: { ...credentials, DISPLAY_PUBLIC_URL: adminOrigin } });
  const operator = controller.client(adminHost);
  await login(operator, account);
  const { csrf } = await consoleState(operator);
  const submit = async (path, form) => {
    const reply = await operator.request(path, { method: "POST", headers: { accept: "application/json" }, form: { ...form, csrf } });
    assert.equal(reply.status, 200, path);
    return JSON.parse(reply.body);
  };
  const { code } = await waitingAgent(t, controller);
  await submit("/remote/claim", { code });
  const display = (await submit("/remote/claim/confirm", { code })).place.replace("display:", "");
  const lunch = (await submit("/app/api/pages", { name: "Menu du midi", url: "https://menu.example.invalid/midi" })).place.replace("page:", "");
  await submit("/app/api/pages", { name: "Menu du soir", url: "https://menu.example.invalid/soir" });
  const { now } = JSON.parse((await operator.request("/app/api/schedule")).body);
  await submit(`/app/api/displays/${display}/slots`, {
    page: lunch, weekdays: "1,2,3,4,5,6,7", first: now.slice(0, 10), last: "", start: "11:30", end: "14:30",
  });

  const page = await (await startBrowser(t, controller.port))({ width: 390, height: 844 });
  await page.goto(adminOrigin + "/app/");
  await signIn(page);
  await arriveAt(page, "");
  await follow(page, "#/calendrier");
  await button(page, "Ajouter un créneau").click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("combobox", { name: "Page" }).click();
  await page.getByRole("option", { name: "Menu du soir" }).click();
  for (const [start, end] of [["14:00", "16:00"], ["10:00", "12:00"], ["12:00", "13:00"]]) {
    await dialog.getByLabel("À partir de").fill(start);
    await dialog.getByLabel("Jusqu’à").fill(end);
    await button(dialog, "Ajouter le créneau").click();
    await visible(heading(page, "Deux créneaux se chevauchent"));
    for (const viewport of [{ width: 390, height: 844 }, { width: 1280, height: 800 }]) {
      await page.setViewportSize(viewport);
      assert.deepEqual(await dialog.locator(".calendrier ol").evaluate(unreadable), [], `${start} – ${end}, ${viewport.width} px`);
    }
    await page.setViewportSize({ width: 390, height: 844 });
    await button(dialog, "Changer les heures").click();
  }

  await page.setViewportSize({ width: 1280, height: 800 });
  await page.reload();
  const line = page.locator(".colonne > .trait");
  await line.waitFor({ state: "attached" });
  assert.equal(await line.locator("..").locator(".creneau > b").count(), 1);
  assert.deepEqual(await line.evaluate(crossedOut), []);
});
