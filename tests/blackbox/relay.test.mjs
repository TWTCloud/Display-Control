// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { startBrowser } from "./browser.mjs";
import { announcement, resource } from "./relay-catalogue.mjs";
import { createClient, csrfToken, formerPages, login, startController } from "./support.mjs";
import { connectWire } from "./wire.mjs";

const adminHost = "controller.example.test";
const relayDomain = "relay.example.test";
const fixtureBody = "Ressource de qualification.\n";
const fixturePage = `<!doctype html><title>Page relayée</title><h1></h1><script type="module" src="/dashboard/page.js"></script>`;
const fixtureScript = `document.querySelector("h1").textContent = "Panneau affiché";`;

async function dashboard(admin) {
  const reply = await admin.request("/");
  assert.equal(reply.status, 200, "Le tableau de bord est accessible.");
  return reply.body;
}

async function submit(admin, page, action, fields, status = 303) {
  const reply = await admin.request(action, {
    method: "POST",
    form: { ...fields, csrf: csrfToken(page, action) },
  });
  assert.equal(reply.status, status, action);
  return reply.body;
}

function bootstrapLocation(content) {
  let url;
  try {
    url = new URL(content);
  } catch {
    assert.fail("Un lien de bootstrap valide est attendu.");
  }
  assert.ok(url.protocol === "https:" && url.hostname.endsWith("." + relayDomain) &&
    url.host === url.hostname && url.pathname === "/_relay/enter" && url.hash.length > 1,
  "Le contrôleur envoie un lien de bootstrap sur l’hôte de la ressource.");
  return url;
}

async function answer(wire, method, path, type, content) {
  const request = await wire.read("relay.request");
  assert.ok(request.resource === resource.id, "Le fournisseur reçoit l’identifiant déclaré.");
  assert.equal(request.method, method);
  assert.ok(request.path === path, "Le chemin et la requête sont transmis.");
  assert.equal(request.body, false);
  const headers = new Map(request.headers.map(([name, value]) => [name.toLowerCase(), value]));
  assert.ok(!headers.has("cookie"), "Le cookie du relais reste sur la façade.");
  const hasBody = method === "GET";
  wire.send({
    protocol_version: 2,
    type: "relay.response",
    rid: request.rid,
    status: 200,
    headers: [["Content-Type", `${type}; charset=utf-8`], ["Content-Length", String(Buffer.byteLength(content))]],
    body: hasBody,
  });
  if (hasBody) {
    wire.send({
      protocol_version: 2,
      type: "relay.data",
      rid: request.rid,
      seq: 0,
      data: Buffer.from(content).toString("base64"),
      last: true,
    });
  }
  return headers;
}

test("Relais HTTP v2, approbation, bootstrap, GET/HEAD et révocation", { timeout: 90_000 }, async (t) => {
  const account = { email: "relay-owner@example.test", password: "synthetic-relay-password" };
  const app = await startController(t, {
    env: {
      ...formerPages,
      DISPLAY_PUBLIC_URL: "https://" + adminHost,
      DISPLAY_RELAY_DOMAIN: relayDomain,
      DISPLAY_ADMIN_EMAIL: account.email,
      DISPLAY_ADMIN_PASSWORD: account.password,
    },
  });
  const admin = app.client(adminHost);
  await login(admin, account);

  const tokenPage = await submit(admin, await dashboard(admin), "/remote/tokens", {}, 200);
  const enrolment = tokenPage.match(/DISPLAY_ENROLMENT_TOKEN=([\w-]+)/);
  assert.ok(enrolment, "Un jeton d’enrôlement est fourni à l’administrateur.");
  const helloFixture = new URL("../fixtures/reader/valid/hello_docker_enrolment_token.json", import.meta.url);
  const hello = JSON.parse(await readFile(helloFixture, "utf8"));
  const wire = await connectWire(t, {
    port: app.port, ca: app.ca, path: "/v2/readers/ws", authority: adminHost,
  });
  wire.send({ ...hello, enrolment_token: enrolment[1], capabilities: ["relay.http.provide"] });
  await wire.read("enrolled");
  const welcome = await wire.read("welcome");
  assert.ok(welcome.capabilities.includes("relay.http.broker"), "La capacité de courtage est négociée.");
  assert.equal(welcome.surfaces.length, 1);
  const [binding] = welcome.surfaces;
  await wire.read("snapshot");

  const entry = announcement();
  wire.send({ protocol_version: 2, type: "relay.resources", resources: [entry] });
  wire.send({ protocol_version: 2, type: "heartbeat" });
  await wire.read("heartbeat_ack");
  const pending = await dashboard(admin);
  assert.ok(pending.includes(resource.label) && pending.includes("À approuver"), "La ressource attend une approbation.");
  const approval = pending.match(/<form\b[^>]*\baction\s*=\s*["'](\/relay\/[\w%-]+\/enable)["'][^>]*>[\s\S]*?<\/form\s*>/i);
  assert.ok(approval, "Le formulaire d’approbation est affiché.");
  const displayedDigest = approval[0].match(/<input\b(?=[^>]*\sname\s*=\s*["']digest["'])(?=[^>]*\svalue\s*=\s*["']([a-f0-9]{64})["'])/i)?.[1];
  assert.ok(displayedDigest === entry.digest, "L’approbation reprend le condensat du catalogue.");
  await submit(admin, pending, approval[1], { digest: displayedDigest });
  const action = approval[1].slice(0, -"/enable".length);
  await submit(admin, await dashboard(admin), action + "/assign", { screen_id: binding.surface_id });
  const update = await wire.read("state");
  assert.equal(update.output, binding.output);
  assert.equal(update.generation, binding.generation);
  assert.equal(update.revision, 1);
  assert.ok(update.content?.kind === "web_url", "L’affectation envoie une URL à l’écran.");
  wire.send({
    protocol_version: 2, type: "state_ack", output: update.output, generation: update.generation,
    revision: update.revision, status: "applied", render: "unknown",
  });
  const bootstrap = bootstrapLocation(update.content.url);
  const capability = bootstrap.hash.slice(1);
  const browser = createClient({ port: app.relayPort, ca: app.ca, authority: bootstrap.host });
  const enter = await browser.request(bootstrap.pathname);
  assert.equal(enter.status, 200);
  assert.ok(enter.body.includes("/_relay/session") && !enter.body.includes(capability),
    "La page échange la capacité côté navigateur.");

  const openSession = (headers) =>
    browser.request("/_relay/session", { method: "POST", headers, form: { capability } });
  for (const headers of [{}, { Origin: "null" }, { Origin: "https://" + adminHost }]) {
    assert.equal((await openSession(headers)).status, 403, "Seul l’hôte de la ressource ouvre la session.");
  }
  const session = await openSession({ Origin: bootstrap.origin });
  assert.equal(session.status, 303);
  assert.ok(session.headers.location === resource.start, "La session redirige vers la page déclarée.");
  assert.ok(session.headers["cache-control"] === "private, no-store");
  const cookie = (session.headers["set-cookie"] ?? []).find((value) => value.startsWith("__Host-relay="));
  assert.ok(cookie, "Un cookie __Host-relay est attribué.");
  const attributes = cookie.split(";").slice(1).map((field) => field.trim().toLowerCase());
  for (const required of ["secure", "httponly", "samesite=lax", "path=/"]) {
    assert.ok(attributes.includes(required), "Attribut du cookie relais attendu " + required);
  }
  assert.ok(attributes.every((field) => !field.startsWith("domain=")), "Le cookie reste sur l’hôte de la ressource.");

  // The fixture uses a documentation address and the provider answers on the control socket.
  for (const method of ["GET", "HEAD"]) {
    const [reply, headers] = await Promise.all([
      browser.request(resource.start, { method, headers: { Accept: "text/plain", Origin: bootstrap.origin } }),
      answer(wire, method, resource.start, "text/plain", fixtureBody),
    ]);
    assert.ok(headers.get("accept") === "text/plain", "Le fournisseur reçoit le type de réponse demandé.");
    assert.ok(headers.get("origin") === "http://192.0.2.33:18080", "L’origine est adaptée à la cible déclarée.");
    assert.equal(reply.status, 200, method);
    assert.ok(reply.body === (method === "GET" ? fixtureBody : ""), "Le navigateur reçoit la réponse de la cible.");
    assert.ok(reply.headers["cache-control"] === "private, no-store");
  }

  // The client above writes its own Origin header; only a browser shows which one it really sends.
  const screen = await (await startBrowser(t, app.relayPort))();
  await Promise.all([
    screen.goto(bootstrap.href, { waitUntil: "commit" }),
    answer(wire, "GET", resource.start, "text/html", fixturePage)
      .then(() => answer(wire, "GET", "/dashboard/page.js", "text/javascript", fixtureScript)),
  ]);
  await screen.getByRole("heading", { name: "Panneau affiché" }).waitFor();
  assert.equal(screen.url(), bootstrap.origin + resource.start);

  await submit(admin, await dashboard(admin), action + "/disable", {});
  const revoked = await browser.request(resource.start);
  assert.equal(revoked.status, 403, "Le cookie ne donne plus accès à une ressource désactivée.");
  assert.ok(revoked.headers["cache-control"] === "private, no-store");
  wire.send({ protocol_version: 2, type: "heartbeat" });
  await wire.read("heartbeat_ack");
});
