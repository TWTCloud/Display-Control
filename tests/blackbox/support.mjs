// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { createHmac } from "node:crypto";
import { once } from "node:events";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import http from "node:http";
import https from "node:https";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const loopback = "127.0.0.1";
export const legacySource = process.env.TWT_CAST_LEGACY_SOURCE ?? "/contract-tests/fixtures/legacy";

export function legacyController(options = {}) {
  return { ...options, cwd: legacySource, command: ["python3", "-B", "-m", "display_control"] };
}

function commandLine(command) {
  if (command === undefined) {
    try {
      command = JSON.parse(process.env.TWT_CAST_COMMAND ?? '["twt-cast"]');
    } catch {
      throw new TypeError("TWT_CAST_COMMAND must be a JSON array of command arguments");
    }
  }
  if (!Array.isArray(command) || !command[0] || !command.every((argument) => typeof argument === "string")) {
    throw new TypeError("The controller command must be a nonempty argument array");
  }
  return command;
}

function fixtureEnvironment(directory, extra) {
  return {
    PATH: process.env.PATH,
    HOME: directory,
    TMPDIR: directory,
    LANG: "C.UTF-8",
    PYTHONNOUSERSITE: "1",
    PYTHONDONTWRITEBYTECODE: "1",
    ...extra,
    DISPLAY_DATA_DIR: directory,
  };
}

async function unusedPorts(count) {
  const listeners = [];
  try {
    for (let index = 0; index < count; index += 1) {
      const socket = createServer().listen(0, loopback);
      await once(socket, "listening");
      listeners.push(socket);
    }
    return listeners.map((socket) => socket.address().port);
  } finally {
    await Promise.all(listeners.map((socket) => new Promise((resolve) => socket.close(resolve))));
  }
}

export function createClient({ port, ca, authority = loopback + ":" + port }) {
  const cookies = new Map();
  const transport = ca === undefined ? http : https;
  const tls = ca === undefined ? {} : { ca, rejectUnauthorized: true, servername: "" };

  function cookieHeader() {
    return [...cookies].map(([name, value]) => name + "=" + value).join("; ");
  }

  function request(path, { method = "GET", headers = {}, form, json, body, timeout = 5_000 } = {}) {
    const requestHeaders = { host: authority };
    const cookie = cookieHeader();
    if (cookie) requestHeaders.cookie = cookie;
    if (form !== undefined) {
      body = new URLSearchParams(form).toString();
      requestHeaders["content-type"] = "application/x-www-form-urlencoded";
    }
    if (json !== undefined) {
      body = JSON.stringify(json);
      requestHeaders["content-type"] = "application/json";
    }
    if (body !== undefined) requestHeaders["content-length"] = Buffer.byteLength(body);
    for (const [name, value] of Object.entries(headers)) {
      requestHeaders[name.toLowerCase()] = value;
    }

    return new Promise((resolve, reject) => {
      const connection = transport.request({
        ...tls,
        hostname: loopback,
        port,
        path,
        method,
        headers: requestHeaders,
        agent: false,
        signal: AbortSignal.timeout(timeout),
      }, async (response) => {
        try {
          response.setEncoding("utf8");
          let text = "";
          for await (const chunk of response) text += chunk;
          for (const cookie of response.headers["set-cookie"] ?? []) {
            const [pair, ...attributes] = cookie.split(";");
            const separator = pair.indexOf("=");
            if (separator <= 0) continue;
            const name = pair.slice(0, separator);
            const value = pair.slice(separator + 1);
            if (!value || attributes.some((entry) => /^\s*max-age\s*=\s*0\s*$/i.test(entry))) {
              cookies.delete(name);
            } else {
              cookies.set(name, value);
            }
          }
          resolve({ status: response.statusCode, headers: response.headers, body: text });
        } catch (error) {
          reject(error);
        }
      });
      connection.once("error", reject);
      connection.end(body);
    });
  }

  return { request, cookieHeader };
}

/** Les pages rendues par le serveur, à la place de la console. */
export const formerPages = { TWT_CAST_CONSOLE_APP: "0" };

/** Ce que la console lit à son ouverture. */
export async function consoleState(client) {
  const reply = await client.request("/app/api/state");
  assert.equal(reply.status, 200, "Console state");
  return JSON.parse(reply.body);
}

export async function startController(t, { command, cwd, directory, env = {} } = {}) {
  const ownsDirectory = directory === undefined;
  directory ??= await mkdtemp(join(tmpdir(), "twt-cast-blackbox-"));
  let stop = async () => {};
  t.after(async () => {
    await stop();
    if (ownsDirectory) await rm(directory, { recursive: true, force: true });
  });

  const [port, metricsPort, relayPort, agentPort] = await unusedPorts(4);
  const fixture = { port, metricsPort, relayPort, agentPort, directory };
  const extra = typeof env === "function" ? env(fixture) : env;
  const [program, ...commandArgs] = commandLine(command);
  const child = spawn(program, commandArgs, {
    cwd,
    env: fixtureEnvironment(directory, {
      ...extra,
      DISPLAY_ROLE: "server",
      DISPLAY_PUBLIC_HOST: loopback,
      DISPLAY_SERVER_PORT: String(port),
      DISPLAY_SERVER_METRICS_PORT: String(metricsPort),
      DISPLAY_RELAY_PORT: String(relayPort),
      DISPLAY_AGENT_PORT: String(agentPort),
    }),
    stdio: "ignore",
  });

  let result;
  const exited = new Promise((resolve) => {
    child.once("error", () => { result = "could not start"; });
    child.once("close", (code, signal) => {
      result ??= "exited with " + (signal ?? code);
      resolve();
    });
  });

  stop = async () => {
    if (result !== undefined) return exited;
    child.kill("SIGINT");
    const deadline = setTimeout(() => child.kill("SIGKILL"), 2_000);
    try {
      await exited;
    } finally {
      clearTimeout(deadline);
    }
  };

  const deadline = performance.now() + 15_000;
  let lastError = "no health response";
  while (performance.now() < deadline && result === undefined) {
    try {
      const ca = await readFile(join(directory, "server.pem"));
      const client = (authority) => createClient({ port, ca, authority });
      const health = await client().request("/v1/health", { timeout: 1_000 });
      if (health.status === 200) {
        return { ...fixture, ca, client, origin: "https://" + loopback + ":" + port, stop };
      }
      lastError = "health status " + health.status;
    } catch (error) {
      lastError = error.code ?? "health request failed";
    }
    await delay(50);
  }
  const reason = result ?? lastError;
  await stop();
  throw new Error("Controller did not become ready: " + reason);
}

export function runCli(args, { directory, command, cwd, env = {}, input = "" }) {
  const [program, ...commandArgs] = commandLine(command);
  return new Promise((resolve, reject) => {
    const child = execFile(program, [...commandArgs, ...args], {
      cwd,
      env: fixtureEnvironment(directory, env),
      encoding: "utf8",
      timeout: 15_000,
      killSignal: "SIGKILL",
    }, (error, stdout, stderr) => {
      if (error && typeof error.code !== "number") {
        reject(new Error("Fixture CLI did not finish normally"));
      } else {
        resolve({ status: error?.code ?? 0, stdout, stderr });
      }
    });
    child.stdin.on("error", (error) => {
      if (error.code !== "EPIPE" && error.code !== "ERR_STREAM_DESTROYED") {
        reject(new Error("Could not write fixture CLI input"));
      }
    });
    child.stdin.end(input);
  });
}

function attribute(markup, name) {
  const pattern = new RegExp("(?:^|\\s)" + name + "\\s*=\\s*(?:\"([^\"]*)\"|'([^']*)'|([^\\s\"'<>]+))", "i");
  const match = pattern.exec(markup);
  return match?.[1] ?? match?.[2] ?? match?.[3];
}

export function csrfToken(html, action) {
  if (action !== undefined) {
    const form = [...html.matchAll(/<form\b([^>]*)>([\s\S]*?)<\/form\s*>/gi)]
      .find(([, attrs]) => attribute(attrs, "action") === action);
    assert.ok(form, "The expected form was not returned");
    html = form[2];
  }
  for (const [, attrs] of html.matchAll(/<input\b([^>]*)>/gi)) {
    if (attribute(attrs, "name") === "csrf") {
      const token = attribute(attrs, "value");
      assert.ok(token, "The form has an empty CSRF token");
      return token;
    }
  }
  assert.fail("The form is missing a CSRF token");
}

export async function login(client, { email, password }) {
  const loginPage = await client.request("/login");
  assert.equal(loginPage.status, 200, "Login form status");
  const form = { csrf: csrfToken(loginPage.body, "/login"), password };
  if (email !== undefined) form.email = email;
  const response = await client.request("/login", { method: "POST", form });
  assert.equal(response.status, 302, "Successful login status");
  return response;
}

/** The code of the current 30 seconds, or of a later step, which an account also accepts. */
export function totpCode(secret, ahead = 0) {
  const base32Alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  const bytes = [];
  let buffer = 0;
  let bits = 0;
  for (const character of secret) {
    const value = base32Alphabet.indexOf(character);
    assert.ok(value >= 0, "Invalid synthetic TOTP secret encoding");
    buffer = (buffer << 5) | value;
    bits += 5;
    if (bits >= 8) {
      bits -= 8;
      bytes.push((buffer >> bits) & 0xff);
    }
  }
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000) + ahead));
  const mac = createHmac("sha1", Buffer.from(bytes)).update(counter).digest();
  const truncated = mac.readUInt32BE(mac[mac.length - 1] & 15) & 0x7fff_ffff;
  return String(truncated % 1_000_000).padStart(6, "0");
}
