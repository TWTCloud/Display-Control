// SPDX-License-Identifier: AGPL-3.0-only

// A display enrolled with the published beta, and what it needs to come back.

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { csrfToken } from "./support.mjs";
import { connectWire } from "./wire.mjs";

export const fixtureUrl = "https://content.example.invalid/avant-portage";

export async function sendForm(client, pagePath, action, fields, status = 302) {
  const page = await client.request(pagePath);
  assert.equal(page.status, 200, pagePath);
  const response = await client.request(action, {
    method: "POST", form: { ...fields, csrf: csrfToken(page.body, action) },
  });
  assert.equal(response.status, status, action);
  return response.body;
}

export async function enrolScreen(t, app, client) {
  const helloPath = new URL("../fixtures/reader/valid/hello_docker_enrolment_token.json", import.meta.url);
  const hello = JSON.parse(await readFile(helloPath, "utf8"));
  const tokenPage = await sendForm(client, "/", "/remote/tokens", {}, 200);
  const enrolment = tokenPage.match(/DISPLAY_ENROLMENT_TOKEN=([\w-]+)/);
  assert.ok(enrolment, "Le contrôleur historique fournit un jeton d’enrôlement.");
  const wire = await connectWire(t, { port: app.port, ca: app.ca, path: "/v2/readers/ws" });
  wire.send({ ...hello, enrolment_token: enrolment[1] });
  const [enrolled] = (await wire.read("enrolled")).screens;
  assert.ok(enrolled?.screen_token, "Un jeton est fourni à l’écran historique.");
  const [binding] = (await wire.read("welcome")).surfaces;
  await wire.read("snapshot");
  await sendForm(client, "/", `/displays/${binding.surface_id}/url`, { value: fixtureUrl });
  const state = await wire.read("state");
  assert.deepEqual(state.content, { kind: "web_url", url: fixtureUrl });
  wire.send({
    protocol_version: 2, type: "state_ack", output: state.output,
    generation: state.generation, revision: state.revision, status: "applied",
  });
  await sendForm(client, "/", `/displays/${binding.surface_id}/refresh`, {});
  const command = await wire.read("command");
  const identity = { output: command.output, generation: command.generation, command_id: command.command_id };
  wire.send({ protocol_version: 2, type: "command_received", ...identity });
  await wire.read("execute_grant");
  wire.send({ protocol_version: 2, type: "command_result", ...identity, status: "applied" });
  wire.send({ protocol_version: 2, type: "heartbeat" });
  await wire.read("heartbeat_ack");

  const { enrolment_token: _placeholder, ...resume } = hello;
  const [surface] = resume.surfaces;
  resume.surfaces = [{ ...surface, screen_token: enrolled.screen_token, applied_revision: state.revision }];
  return { resume, binding, revision: state.revision };
}
