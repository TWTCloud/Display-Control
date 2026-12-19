// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { createServer } from "node:tls";
import test from "node:test";
import { promisify } from "node:util";
import { csrfToken, login, startController } from "./support.mjs";

const exec = promisify(execFile);
const loopback = "127.0.0.1";
const origin = "https://mail.example.test";
const recipient = "compte-recette@example.test";
const smtpUser = "smtp-fixture";
const smtpPassword = "synthetic-smtp-fixture-password";

async function smtpFixture(t) {
  const directory = await mkdtemp(join(tmpdir(), "display-control-smtp-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const cert = join(directory, "smtp.pem");
  const key = join(directory, "smtp.key");
  await exec("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
    "-subj", `/CN=${loopback}`, "-addext", `subjectAltName=IP:${loopback}`, "-keyout", key, "-out", cert]);
  const messages = [];
  const sockets = new Set();
  const server = createServer({ cert: await readFile(cert), key: await readFile(key) }, socket => {
    sockets.add(socket);
    socket.setEncoding("utf8");
    socket.setTimeout(5000, () => socket.destroy());
    socket.on("close", () => sockets.delete(socket));
    socket.on("error", () => socket.destroy());
    socket.write("220 smtp-fixture.example.test ESMTP\r\n");
    let queued = "";
    let body;
    let authenticated = false;
    let envelope = {};
    socket.on("data", chunk => {
      queued += chunk;
      let end;
      while ((end = queued.indexOf("\r\n")) !== -1) {
        const line = queued.slice(0, end);
        queued = queued.slice(end + 2);
        const command = line.toUpperCase();
        if (body !== undefined) {
          if (line === ".") {
            messages.push({ ...envelope, body: body.join("\r\n") });
            body = undefined;
            envelope = {};
            socket.write("250 queued\r\n");
          } else {
            body.push(line.startsWith("..") ? line.slice(1) : line);
          }
        } else if (command.startsWith("EHLO ")) {
          socket.write("250-smtp-fixture.example.test\r\n250 AUTH PLAIN\r\n");
        } else if (command.startsWith("AUTH PLAIN ")) {
          authenticated = Buffer.from(line.slice(11), "base64").toString() === `\0${smtpUser}\0${smtpPassword}`;
          socket.write(authenticated ? "235 authenticated\r\n" : "535 rejected\r\n");
        } else if (command.startsWith("MAIL FROM:") && authenticated) {
          envelope.from = line;
          socket.write("250 sender accepted\r\n");
        } else if (command.startsWith("RCPT TO:") && envelope.from) {
          envelope.to = line;
          socket.write("250 recipient accepted\r\n");
        } else if (command === "DATA" && envelope.to) {
          body = [];
          socket.write("354 finish with a dot\r\n");
        } else if (command === "QUIT") {
          socket.end("221 goodbye\r\n");
        } else {
          socket.write("503 unexpected command\r\n");
        }
      }
    });
  });
  server.listen(0, loopback);
  await once(server, "listening");
  t.after(async () => {
    for (const socket of sockets) socket.destroy();
    await new Promise(resolve => server.close(resolve));
  });
  return { cert, port: String(server.address().port), messages };
}

async function mailToken(fixture, index, path) {
  const until = performance.now() + 8_000;
  while (fixture.messages.length <= index && performance.now() < until) await delay(20);
  const message = fixture.messages[index];
  assert.ok(message, "Le serveur SMTP TLS a reçu un e-mail.");
  assert.ok(message.from.includes("display-control@example.test") && message.to.includes(recipient));
  const [headers, ...parts] = message.body.split("\r\n\r\n");
  const body = parts.join("\r\n\r\n");
  const mime = /Content-Transfer-Encoding:\s*base64/i.test(headers)
    ? Buffer.from(body, "base64").toString("utf8")
    : body.replace(/=\r?\n/g, "").replace(/=([0-9A-F]{2})/g, (_, pair) => String.fromCharCode(parseInt(pair, 16)));
  const link = mime.match(/https:\/\/mail\.example\.test\/(join|recover)#t=([\w-]{43})/);
  assert.ok(link?.[1] === path, "L’e-mail contient le lien attendu et un jeton de 43 caractères.");
  return link[2];
}

async function submit(client, path, body, expected) {
  const page = await client.request(path);
  assert.equal(page.status, 200, path);
  const sent = await client.request(path, { method: "POST", form: { ...body, csrf: csrfToken(page.body, path) } });
  assert.equal(sent.status, expected, path);
  return sent;
}

test("E-mail TLS, activation, récupération et révocation des sessions", { timeout: 45_000 }, async t => {
  const smtp = await smtpFixture(t);
  const app = await startController(t, { env: {
    DISPLAY_PUBLIC_URL: origin, DISPLAY_SIGNUP_ENABLED: "true",
    DISPLAY_SMTP_HOST: loopback, DISPLAY_SMTP_PORT: smtp.port, DISPLAY_SMTP_SECURITY: "tls",
    DISPLAY_SMTP_USER: smtpUser, DISPLAY_SMTP_PASSWORD: smtpPassword,
    DISPLAY_SMTP_CA_FILE: smtp.cert, DISPLAY_MAIL_FROM: "display-control@example.test",
  } });
  const authority = new URL(origin).host;
  const first = app.client(authority);
  const password = "initial-synthetic-email-password";
  const replacement = "replacement-synthetic-email-password";
  assert.equal((await first.request("/setup")).headers.location, "/signup");
  await submit(first, "/signup", { email: recipient, password, confirmation: password }, 202);
  const activation = await mailToken(smtp, 0, "join");
  await submit(first, "/join", { token: activation, password: "different-fixture-password" }, 400);
  await submit(first, "/join", { token: activation, password }, 303);
  assert.equal((await first.request("/")).status, 200);
  await submit(app.client(authority), "/join", { token: activation, password }, 400);

  const recovery = app.client(authority);
  const reply = await submit(recovery, "/recover", { email: recipient }, 202);
  const reset = await mailToken(smtp, 1, "recover");
  const unknown = await submit(recovery, "/recover", { email: "absent@example.test" }, 202);
  assert.match(reply.body, /Vérifiez votre messagerie/);
  assert.match(unknown.body, /Vérifiez votre messagerie/);
  await submit(recovery, "/recover/confirm", { token: reset, password: replacement, confirmation: replacement }, 303);
  assert.equal((await first.request("/")).headers.location, "/login", "La session précédente est révoquée.");
  await submit(recovery, "/recover/confirm", { token: reset, password: replacement, confirmation: replacement }, 400);
  await login(recovery, { email: recipient, password: replacement });
  assert.equal((await recovery.request("/")).status, 200);
  assert.equal(smtp.messages.length, 2);
});
