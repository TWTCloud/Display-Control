// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { randomUUID, X509Certificate } from "node:crypto";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:https";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { json } from "node:stream/consumers";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";
import { createClient, csrfToken, login, startController } from "./support.mjs";

const run = promisify(execFile);
const loopback = "127.0.0.1";
const mqttPort = "1883";
const output = "HDMI-1";
const pairingCode = "624813";
const uuid = /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i;

async function broker(t, directory) {
  const config = join(directory, "mosquitto.conf");
  await writeFile(config, [
    `listener ${mqttPort} ${loopback}`, "allow_anonymous true", "persistence false",
    "log_dest stderr", "log_type information", "",
  ].join("\n"));
  const env = { PATH: process.env.PATH, HOME: directory, XDG_CONFIG_HOME: directory, LANG: "C.UTF-8" };
  const processBroker = spawn("mosquitto", ["-c", config], { env, stdio: ["ignore", "ignore", "pipe"] });
  let startError;
  processBroker.once("error", (error) => { startError = error.code; });
  const exited = new Promise((resolve) => processBroker.once("close", resolve));
  t.after(async () => {
    processBroker.kill("SIGTERM");
    const timer = setTimeout(() => processBroker.kill("SIGKILL"), 2_000);
    try {
      await exited;
    } finally {
      clearTimeout(timer);
    }
  });

  const logs = createInterface({ input: processBroker.stderr });
  const deadline = AbortSignal.timeout(5_000);
  const closeLogs = () => logs.close();
  deadline.addEventListener("abort", closeLogs, { once: true });
  let listening = false;
  try {
    for await (const line of logs) {
      if (/\bmosquitto version \S+ running$/.test(line)) {
        listening = true;
        break;
      }
    }
  } finally {
    deadline.removeEventListener("abort", closeLogs);
    logs.close();
    processBroker.stderr.resume();
  }
  assert.ok(listening, `Le courtier MQTT de test doit être prêt${startError ? ` (${startError})` : ""}.`);

  const mqtt = (tool, args) => run(tool, ["-h", loopback, "-p", mqttPort, "-q", "1", ...args], {
    env, timeout: 3_000, killSignal: "SIGKILL", maxBuffer: 128 * 1024,
  });
  const publish = (topic, value) => mqtt("mosquitto_pub", ["-t", topic, "-m", value]);

  async function receive(topic) {
    try {
      const { stdout } = await mqtt("mosquitto_sub", ["-t", topic, "-C", "1", "-W", "1", "-F", "%r\t%q\t%p"]);
      const frame = /^([01])\t([012])\t([\s\S]*)\n$/.exec(stdout);
      assert.ok(frame, "Mosquitto doit indiquer le drapeau retain et le QoS.");
      return { retain: frame[1] === "1", qos: Number(frame[2]), payload: frame[3] };
    } catch (error) {
      if (error.code === 27 && error.stdout === "") return null;
      throw error;
    }
  }

  async function retained(topic, expected) {
    const deadline = performance.now() + 7_000;
    while (performance.now() < deadline) {
      const frame = await receive(topic);
      if (frame?.retain && (expected === undefined || frame.payload === expected)) {
        assert.equal(frame.qos, 1, topic);
        return frame.payload;
      }
      await delay(75);
    }
    assert.fail(`Publication retenue attendue sur ${topic}.`);
  }

  return { publish, receive, retained };
}

function reply(response, status, payload) {
  response.writeHead(status, { "Content-Type": "application/json" });
  response.end(payload === undefined ? undefined : JSON.stringify(payload));
}

async function lanAgent(t, directory, controller) {
  const certPath = join(directory, "agent.pem");
  const keyPath = join(directory, "agent.key");
  await run("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
    "-keyout", keyPath, "-out", certPath, "-subj", `/CN=${loopback}`,
    "-addext", `subjectAltName=IP:${loopback}`], { timeout: 5_000, killSignal: "SIGKILL" });
  const [cert, key] = await Promise.all([readFile(certPath), readFile(keyPath)]);
  const fingerprint = new X509Certificate(controller.ca).fingerprint256.replaceAll(":", "").toLowerCase();
  const agentId = randomUUID();
  const token = randomUUID();
  const displayPath = `/v1/displays/${output}`;
  const commands = [];
  const state = { connected: true, paired: false, power: "on", url: "", revision: 0, server_online: true };

  const server = createServer({ cert, key }, async (request, response) => {
    try {
      const { method, url } = request;
      if (method === "GET" && url === "/v1/health") {
        return reply(response, 200, { ok: true, api_version: 1, agent_id: agentId });
      }
      if (method === "POST" && url === "/v1/pairings") {
        const data = await json(request);
        if (state.paired || data.code !== pairingCode || !["", output].includes(data.display_id) ||
            data.server_url !== controller.origin || data.server_fingerprint !== fingerprint ||
            !data.success_url?.startsWith(`${controller.origin}/pairing/success/`)) {
          return reply(response, 403, { error: "invalid_pairing_details" });
        }
        state.paired = true;
        return reply(response, 201, { agent_id: agentId, display_id: output, pairing_id: randomUUID(), token });
      }
      if (!state.paired || request.headers.authorization !== `Bearer ${token}`) {
        return reply(response, 401, { error: "unauthorized" });
      }
      if (method === "GET" && url === displayPath) return reply(response, 200, state);
      if (method === "DELETE" && url === `/v1/pairings/${output}`) {
        state.paired = false;
        return reply(response, 204);
      }
      if (method === "PUT" && [displayPath + "/url", displayPath + "/power"].includes(url)) {
        const action = url.slice(displayPath.length + 1);
        const data = await json(request);
        const value = data[action];
        const valid = action === "power" ? ["on", "off"].includes(value) : typeof value === "string";
        if (!valid || !uuid.test(data.command_id) || data.desired_revision !== state.revision + 1) {
          return reply(response, 422, { error: "invalid_command" });
        }
        state.revision = data.desired_revision;
        state[action] = value;
        commands.push({ action, value, revision: state.revision });
        return reply(response, 200, { command_id: data.command_id, status: "applied",
          display_id: output, action, revision: state.revision });
      }
      reply(response, 404, { error: "not_found" });
    } catch {
      reply(response, 400, { error: "invalid_message" });
    }
  });
  server.listen(controller.agentPort, loopback);
  t.after(() => new Promise((resolve) => {
    server.close(resolve);
    server.closeAllConnections();
  }));
  await once(server, "listening");
  const { port } = server.address();
  const client = createClient({ port, ca: cert });
  return { origin: `https://${loopback}:${port}`, commands,
    readDisplay: () => client.request(displayPath, { headers: { Authorization: `Bearer ${token}` } }) };
}

test("MQTT, découverte Home Assistant, commandes LAN et dissociation", { timeout: 55_000 }, async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "twt-cast-mqtt-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const mqtt = await broker(t, directory);
  const account = { email: "mqtt@example.invalid", password: "synthetic-mqtt-password" };
  const controller = await startController(t, { env: {
    DISPLAY_ADMIN_EMAIL: account.email, DISPLAY_ADMIN_PASSWORD: account.password,
    DISPLAY_MQTT_ENABLED: "true", DISPLAY_MQTT_BROKER: loopback, DISPLAY_MQTT_PORT: mqttPort,
    DISPLAY_MQTT_HOSTS: `fixture=${loopback}`,
  } });
  const agent = await lanAgent(t, directory, controller);
  const admin = controller.client();
  await login(admin, account);

  await mqtt.retained("kiosk/display-control/availability", "online");
  const hostDiscovery = JSON.parse(await mqtt.retained("homeassistant/text/kiosk_fixture_url/config"));
  assert.equal(hostDiscovery.command_topic, "kiosk/fixture/url");
  assert.equal(hostDiscovery.state_topic, "kiosk/fixture/url/state");
  assert.equal(hostDiscovery.qos, 1);

  const pairing = await admin.request("/pair", { method: "POST", form: {
    csrf: csrfToken((await admin.request("/")).body, "/pair"),
    agent_url: agent.origin, code: pairingCode,
  } });
  assert.equal(pairing.status, 302);
  const paired = await admin.request("/");
  assert.equal(paired.status, 200);
  const revoke = paired.body.match(/\/displays\/([\da-f-]{36})\/revoke\b/);
  assert.ok(revoke && uuid.test(revoke[1]), "Le tableau de bord identifie l’écran appairé.");
  const screenKey = revoke[1].replaceAll("-", "");
  const assignedUrl = "https://content.example.invalid/mqtt";

  await mqtt.publish(hostDiscovery.command_topic, assignedUrl);
  await mqtt.retained(hostDiscovery.state_topic, assignedUrl);
  const displayTopic = `kiosk/display/${screenKey}`;
  const discoveryTopic = `homeassistant/switch/display_control_${screenKey}/config`;
  const screenDiscovery = JSON.parse(await mqtt.retained(discoveryTopic));
  assert.equal(screenDiscovery.command_topic, `${displayTopic}/cmd`);
  assert.equal(screenDiscovery.state_topic, `${displayTopic}/state`);
  await mqtt.retained(`${displayTopic}/availability`, "online");
  await mqtt.publish(screenDiscovery.command_topic, "off");
  await mqtt.retained(screenDiscovery.state_topic, "off");
  assert.deepEqual(agent.commands, [
    { action: "url", value: assignedUrl, revision: 1 },
    { action: "power", value: "off", revision: 2 },
  ]);

  const revoked = await admin.request(revoke[0], { method: "POST",
    form: { csrf: csrfToken(paired.body, revoke[0]) } });
  assert.equal(revoked.status, 302);
  assert.equal((await agent.readDisplay()).status, 401);
  // A command triggers immediate publication of the updated broker state.
  await mqtt.publish("kiosk/fixture/cmd", "on");
  await mqtt.retained(`${displayTopic}/availability`, "offline");
  assert.equal(await mqtt.receive(discoveryTopic), null, "La découverte de l’écran dissocié est retirée.");
  assert.equal(agent.commands.length, 2);
});
