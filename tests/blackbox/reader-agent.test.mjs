// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { csrfToken, formerPages, login, startController } from "./support.mjs";
import { connectWire } from "./wire.mjs";

const adminHost = "controller.example.test";
const readerHost = "reader.example.test";
const adminOrigin = `https://${adminHost}`;
const readerOrigin = `https://${readerHost}`;
const assignedUrl = "https://content.example.test/panneau";
const timeout = 40_000;

async function localController(t) {
  const account = { email: "operator@example.test", password: "synthetic-operator-password" };
  const controller = await startController(t, { env: {
    ...formerPages,
    DISPLAY_PUBLIC_URL: adminOrigin,
    DISPLAY_READER_URL: readerOrigin,
    DISPLAY_ADMIN_EMAIL: account.email,
    DISPLAY_ADMIN_PASSWORD: account.password,
  } });
  const admin = controller.client(adminHost);
  await login(admin, account);
  return { controller, admin };
}

async function validFrame(name) {
  const url = new URL(`../fixtures/reader/valid/${name}.json`, import.meta.url);
  return JSON.parse(await readFile(url, "utf8"));
}

async function pageOf(client, path = "/") {
  const page = await client.request(path);
  assert.equal(page.status, 200, path);
  return page.body;
}

async function postForm(client, page, action, fields, status = 302) {
  const reply = await client.request(action, {
    method: "POST",
    form: { ...fields, csrf: csrfToken(page, action) },
  });
  assert.equal(reply.status, status, action);
  return reply.body;
}

async function claim(admin, pagePath, action, fields) {
  const page = await pageOf(admin, pagePath);
  const preview = await postForm(admin, page, action, fields, 200);
  await postForm(admin, preview, `${action}/confirm`, fields);
}

async function displayAction(admin, id, action, fields = {}) {
  return postForm(admin, await pageOf(admin), `/displays/${id}/${action}`, fields);
}

async function enrolledToken(wire, output) {
  const { screens } = await wire.read("enrolled");
  assert.equal(screens.length, 1);
  const [screen] = screens;
  assert.equal(screen.output, output);
  assert.ok(typeof screen.screen_token === "string" && screen.screen_token.length > 0,
    "Le contrôleur fournit le jeton de l’écran appairé.");
  assert.ok(screen.success_url.startsWith(`${adminOrigin}/pairing/success/`));
  return screen.screen_token;
}

async function initialV2State(wire, surface, power) {
  const welcome = await wire.read("welcome");
  assert.equal(welcome.protocol_version, 2);
  assert.equal(welcome.protocol_minor, 0);
  assert.equal(welcome.heartbeat_seconds, 20);
  assert.equal(welcome.silence_seconds, 60);
  assert.equal(welcome.admin_origin, adminOrigin);
  assert.equal(welcome.surfaces.length, 1);
  const [binding] = welcome.surfaces;
  assert.equal(binding.output, surface.output);
  assert.deepEqual(new Set(binding.capabilities), new Set(surface.capabilities));
  assert.ok(Number.isSafeInteger(binding.generation) && binding.generation > 0);

  const snapshot = await wire.read("snapshot");
  assert.equal(snapshot.protocol_version, 2);
  assert.equal(snapshot.surfaces.length, 1);
  const [state] = snapshot.surfaces;
  assert.equal(state.output, binding.output);
  assert.equal(state.generation, binding.generation);
  assert.equal(state.content, null);
  assert.equal(state.revision, 0);
  assert.equal(state.power, power);
  return binding;
}

async function applyPageV2(admin, wire, binding, render) {
  await displayAction(admin, binding.surface_id, "url", { value: assignedUrl });
  const state = await wire.read("state");
  assert.equal(state.protocol_version, 2);
  assert.equal(state.output, binding.output);
  assert.equal(state.generation, binding.generation);
  assert.equal(state.revision, 1);
  assert.deepEqual(state.content, { kind: "web_url", url: assignedUrl });
  wire.send({ protocol_version: 2, type: "state_ack", output: state.output,
    generation: state.generation, revision: state.revision, status: "applied", render });
  return state;
}

async function refreshV2(admin, wire, id, state) {
  await displayAction(admin, id, "refresh");
  const command = await wire.read("command");
  assert.equal(command.protocol_version, 2);
  assert.equal(command.action, "reload_content");
  assert.equal(command.target_revision, state.revision);
  assert.equal(command.output, state.output);
  assert.equal(command.generation, state.generation);
  const identity = { output: state.output, generation: state.generation, command_id: command.command_id };
  const receipt = { protocol_version: 2, type: "command_received", ...identity };
  wire.send(receipt);
  assert.deepEqual(await wire.read("execute_grant"), {
    protocol_version: 2, type: "execute_grant", ...identity,
  });

  wire.send(receipt);
  wire.send({ protocol_version: 2, type: "command_result", ...identity, status: "applied" });
  wire.send({ protocol_version: 2, type: "heartbeat" });
  // A repeated receipt must leave the next frame as the heartbeat answer.
  const heartbeat = await wire.read("heartbeat_ack");
  assert.equal(heartbeat.protocol_version, 2);
  assert.ok(Number.isSafeInteger(heartbeat.server_time));
}

async function readerPost(reader, operation, json = {}, csrf) {
  const headers = { Origin: readerOrigin };
  if (csrf !== undefined) headers["X-CSRF-Token"] = csrf;
  const reply = await reader.request(`/v2/reader/${operation}`, { method: "POST", headers, json });
  assert.equal(reply.status, 200, operation);
  return reply;
}

function checkReaderCookie(reply, name) {
  const cookie = (reply.headers["set-cookie"] ?? []).find(value => value.startsWith(`${name}=`));
  assert.ok(cookie, `Le cookie ${name} est attendu.`);
  const attributes = new Set(cookie.split(";").slice(1).map(value => value.trim().toLowerCase()));
  for (const required of ["secure", "httponly", "samesite=strict", "path=/"]) {
    assert.ok(attributes.has(required), `${name} doit inclure ${required}.`);
  }
  assert.ok([...attributes].every(value => !value.startsWith("domain=")), `${name} reste lié à son hôte.`);
}

test("Agent distant v1, appairage par code, commandes et révocation", { timeout }, async t => {
  const { controller, admin } = await localController(t);
  const output = "VGA-1";
  const wire = await connectWire(t, {
    port: controller.port, ca: controller.ca, path: "/v1/agent/ws", authority: adminHost,
  });
  wire.send({ type: "hello", v: 1, agent_id: randomUUID(), hostname: "agent-recette",
    outputs: [output], screen_tokens: {} });
  assert.deepEqual(await wire.read("welcome"), { type: "welcome", v: 1, heartbeat_seconds: 20 });
  const pairing = await wire.read("code");
  assert.equal(pairing.output, output);
  assert.ok(/^[23456789ABCDEFGHJKMNPQRSTUVWXYZ]{8}$/.test(pairing.code));
  await claim(admin, "/", "/remote/claim", { code: pairing.code });
  await enrolledToken(wire, output);
  const initial = await wire.read("state");
  assert.equal(initial.output, output);
  assert.equal(initial.revision, 0);
  assert.equal(initial.power, "on");

  const dashboard = await pageOf(admin);
  const displays = [...dashboard.matchAll(/\/displays\/([\da-f-]{36})\/url\b/g)];
  assert.equal(displays.length, 1);
  const id = displays[0][1];
  await displayAction(admin, id, "url", { value: assignedUrl });
  assert.deepEqual(await wire.read("state"), { type: "state", output, revision: 1, url: assignedUrl, power: "on" });
  wire.send({ type: "ack", output, revision: 1, status: "applied" });
  await displayAction(admin, id, "power", { value: "off" });
  assert.deepEqual(await wire.read("state"), { type: "state", output, revision: 2, url: assignedUrl, power: "off" });
  wire.send({ type: "ack", output, revision: 2, status: "applied" });
  wire.send({ type: "heartbeat" });
  assert.deepEqual(await wire.read("heartbeat_ack"), { type: "heartbeat_ack" });

  await displayAction(admin, id, "revoke");
  assert.deepEqual(await wire.read("revoked"), { type: "revoked", output });
  assert.ok(!(await pageOf(admin)).includes(`/displays/${id}/url`));
});

test("Lecteur web v2, appairage, commandes et repli HTTPS", { timeout }, async t => {
  const { controller, admin } = await localController(t);
  const reader = controller.client(readerHost);
  const initial = await reader.request("/v2/reader/session");
  assert.equal(initial.status, 200);
  assert.equal(JSON.parse(initial.body).screen, "pairing");

  const waiting = await readerPost(reader, "pairing");
  checkReaderCookie(waiting, "__Host-reader-pairing");
  const pairing = JSON.parse(waiting.body);
  assert.equal(pairing.screen, "waiting");
  assert.ok(/^[23456789ABCDEFGHJKMNPQRSTUVWXYZ]{8}$/.test(pairing.code));
  await claim(admin, "/claim", "/reader/claim", { code: pairing.code, name: "Salle de recette" });
  const exchanged = await readerPost(reader, "pairing", {}, pairing.csrf_token);
  checkReaderCookie(exchanged, "__Host-reader");
  assert.equal(JSON.parse(exchanged.body).screen, "ready");
  const bootstrap = await reader.request("/v2/reader/session");
  assert.equal(bootstrap.status, 200);
  const session = JSON.parse(bootstrap.body);
  assert.equal(session.screen, "ready");
  assert.equal(session.name, "Salle de recette");

  const hello = await validFrame("hello_web");
  const issued = await readerPost(reader, "ticket", {}, session.csrf_token);
  hello.ticket = JSON.parse(issued.body).ticket;
  assert.ok(typeof hello.ticket === "string" && hello.ticket.length > 0);
  const wire = await connectWire(t, {
    port: controller.port, ca: controller.ca, path: "/v2/readers/ws", authority: readerHost,
    origin: readerOrigin, cookie: reader.cookieHeader(),
  });
  wire.send(hello);
  const binding = await initialV2State(wire, hello.surfaces[0]);
  assert.equal(binding.surface_id, session.surface_id);
  const state = await applyPageV2(admin, wire, binding, "ready_cooperative");
  assert.ok(!Object.hasOwn(state, "power"));
  await refreshV2(admin, wire, binding.surface_id, state);
  assert.ok((await pageOf(admin)).includes("Contenu confirmé par la page"));

  wire.send({ protocol_version: 2, type: "release" });
  assert.deepEqual(await wire.closed(), { code: 1000, reason: "released" });
  const fallback = JSON.parse((await readerPost(reader, "sync", {
    instance: hello.instance, applied_revision: state.revision, messages: [],
  }, session.csrf_token)).body);
  assert.equal(fallback.messages[0].type, "welcome");
  assert.equal(fallback.messages[0].surfaces[0].surface_id, session.surface_id);
  const [resumed] = fallback.snapshot.surfaces;
  assert.ok(resumed.generation > binding.generation);
  assert.equal(resumed.revision, state.revision);
  assert.deepEqual(resumed.content, state.content);

  await displayAction(admin, binding.surface_id, "revoke");
  const revoked = await reader.request("/v2/reader/session");
  assert.equal(revoked.status, 200);
  assert.equal(JSON.parse(revoked.body).screen, "revoked");
});

test("Docker v2, enrôlement par jeton, autorisation unique et reprise en v1", { timeout }, async t => {
  const { controller, admin } = await localController(t);
  const hello = await validFrame("hello_docker_enrolment_token");
  const tokenPage = await postForm(admin, await pageOf(admin), "/remote/tokens", {}, 200);
  const token = tokenPage.match(/DISPLAY_ENROLMENT_TOKEN=([\w-]+)/);
  assert.ok(token, "Le tableau de bord fournit le jeton d’enrôlement.");
  hello.enrolment_token = token[1];
  const wire = await connectWire(t, {
    port: controller.port, ca: controller.ca, path: "/v2/readers/ws", authority: adminHost,
  });
  wire.send(hello);
  const [{ output }] = hello.surfaces;
  const screenToken = await enrolledToken(wire, output);
  const binding = await initialV2State(wire, hello.surfaces[0], "on");
  const state = await applyPageV2(admin, wire, binding, "unknown");
  await refreshV2(admin, wire, binding.surface_id, state);
  assert.ok((await pageOf(admin)).includes("Rafraîchissement confirmé par l’agent."));

  const legacy = await connectWire(t, {
    port: controller.port, ca: controller.ca, path: "/v1/agent/ws", authority: adminHost,
  });
  legacy.send({ type: "hello", v: 1, agent_id: hello.agent_id, hostname: hello.hostname,
    outputs: [output], screen_tokens: { [output]: screenToken } });
  assert.deepEqual(await legacy.read("welcome"), { type: "welcome", v: 1, heartbeat_seconds: 20 });
  assert.deepEqual(await legacy.read("state"), {
    type: "state", output, revision: state.revision, url: assignedUrl, power: "on",
  });
  assert.deepEqual(await wire.closed(), { code: 1000, reason: "replaced" });
  const dashboard = await pageOf(admin);
  assert.ok(dashboard.includes(`/displays/${binding.surface_id}/url`));
});
