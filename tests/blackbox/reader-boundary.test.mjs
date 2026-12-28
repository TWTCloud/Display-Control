// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { login, startController } from "./support.mjs";

const adminHost = "controller.example.test";
const readerHost = "reader.example.test";
const adminOrigin = `https://${adminHost}`;
const readerOrigin = `https://${readerHost}`;
const sessionPath = "/v2/reader/session";
const pairingPath = "/v2/reader/pairing";
const syncPath = "/v2/reader/sync";
const assetNames = [
  "commands.js", "connection.js", "index.html", "instance.js",
  "main.js", "pairing.js", "player.js", "reader.css", "screens.js",
];
const jsonHeaders = { Origin: readerOrigin, "Content-Type": "application/json" };

function digest(body) {
  return createHash("sha256").update(body).digest("hex");
}

async function rejectedPost(client, path, status, code, body, headers = jsonHeaders) {
  const reply = await client.request(path, { method: "POST", headers, body });
  assert.equal(reply.status, status, code);
  const payload = JSON.parse(reply.body);
  assert.ok(payload.error === code && Object.keys(payload).length === 1, code);
  assert.equal(reply.headers["cache-control"], "no-store", code);
  assert.ok(!reply.headers["set-cookie"], code + " ne délivre aucun cookie.");
}

test("Lecteur web, ressources HTTP et séparation des origines", { timeout: 35_000 }, async (t) => {
  const account = { email: "boundary-owner@example.invalid", password: "synthetic-reader-owner" };
  const controller = await startController(t, { env: {
    DISPLAY_PUBLIC_URL: adminOrigin, DISPLAY_READER_URL: readerOrigin,
    DISPLAY_ADMIN_EMAIL: account.email, DISPLAY_ADMIN_PASSWORD: account.password,
  } });
  const reader = controller.client(readerHost);
  const admin = controller.client(adminHost);
  const sources = new Map(await Promise.all(assetNames.map(async (name) => {
    const bytes = await readFile(new URL(`../fixtures/reader/assets/${name}`, import.meta.url));
    return [name, bytes];
  })));

  const shell = await reader.request("/");
  assert.equal(shell.status, 200);
  assert.equal(digest(shell.body), digest(sources.get("index.html")), "La coque correspond aux fichiers du lecteur.");
  assert.equal(shell.headers["cache-control"], "no-store");
  assert.equal(shell.headers["x-frame-options"], "DENY");
  assert.ok(!shell.headers["set-cookie"], "La coque ne délivre pas de cookie.");
  const policy = shell.headers["content-security-policy"]?.split(";").map(value => value.trim()) ?? [];
  assert.ok(policy.includes("script-src 'self'"));
  assert.ok(policy.includes("font-src 'self'"));
  assert.ok(policy.includes("connect-src 'self' wss://" + readerHost));
  assert.ok(policy.includes("frame-src https:"));
  assert.ok(policy.includes("frame-ancestors 'none'"));

  const buildDigest = createHash("sha256");
  for (const [name, bytes] of sources) {
    buildDigest.update(name).update("\0").update(bytes);
    if (name === "index.html") continue;
    const path = "/reader/" + name;
    const etag = '"' + digest(bytes) + '"';
    const asset = await reader.request(path);
    assert.equal(asset.status, 200, path);
    assert.equal(digest(asset.body), digest(bytes), path);
    assert.equal(asset.headers.etag, etag, path);
    assert.equal(asset.headers["cache-control"], "no-cache", path);
    assert.equal(asset.headers["x-content-type-options"], "nosniff", path);
    assert.ok(!asset.headers["access-control-allow-origin"] && !asset.headers["set-cookie"], path);

    const unchanged = await reader.request(path, { headers: { "If-None-Match": etag } });
    assert.equal(unchanged.status, 304, path);
    assert.equal(unchanged.body, "", path);
    assert.equal(unchanged.headers.etag, etag, path);
    assert.equal(unchanged.headers["cache-control"], "no-cache", path);
  }

  const font = await reader.request("/reader/hanken-grotesk.woff2");
  assert.equal(font.status, 200, "Le lecteur sert sa police.");
  assert.equal(font.headers["content-type"], "font/woff2");

  for (const [client, path] of [
    [reader, "/login"], [reader, "/account"], [reader, "/reader/index.html"],
    [admin, "/reader/main.js"], [admin, sessionPath],
  ]) {
    assert.equal((await client.request(path)).status, 404, path);
  }
  await login(admin, account);
  const adminCookie = admin.cookieHeader();
  assert.ok(adminCookie.startsWith("__Host-session="));
  const bootstrapWithAdmin = await controller.client(readerHost).request(sessionPath, {
    headers: { Cookie: adminCookie },
  });
  assert.equal(bootstrapWithAdmin.status, 200);
  assert.equal(JSON.parse(bootstrapWithAdmin.body).screen, "pairing");
  assert.ok(!(bootstrapWithAdmin.headers["set-cookie"] ?? []).some(
    (cookie) => /^__Host-reader(?:-pairing)?=/.test(cookie),
  ), "Un cookie administrateur ne donne aucun accès lecteur.");
  const bootstrap = await reader.request(sessionPath);
  assert.equal(bootstrap.status, 200);
  assert.equal(bootstrap.headers["cache-control"], "no-store");
  assert.ok(!bootstrap.headers["set-cookie"], "Le bootstrap reste sans cookie lecteur.");
  const state = JSON.parse(bootstrap.body);
  assert.equal(state.screen, "pairing");
  assert.equal(state.build_id, buildDigest.digest("hex"));

  await rejectedPost(reader, pairingPath, 403, "origin_refused", "{}", { "Content-Type": "application/json" });
  await rejectedPost(reader, pairingPath, 403, "origin_refused", "{}", { ...jsonHeaders, Origin: adminOrigin });
  await rejectedPost(reader, pairingPath, 415, "invalid_message", "{}", { ...jsonHeaders, "Content-Type": "text/plain" });
  await rejectedPost(reader, pairingPath, 400, "invalid_message", "{");
  await rejectedPost(reader, pairingPath, 400, "invalid_message", "[]");

  const pairingMax = 16 * 1024;
  const syncMax = 128 * 1024;
  const sync = JSON.stringify({
    instance: "7e1fdd22-1af4-4b83-b7ee-cc9ab7094df0", applied_revision: 0, messages: [],
  });
  await rejectedPost(reader, pairingPath, 413, "frame_too_large", "{}".padEnd(pairingMax + 1));
  await rejectedPost(reader, syncPath, 413, "frame_too_large", sync.padEnd(syncMax + 1));
  await rejectedPost(reader, syncPath, 400, "invalid_message", "{}");
  await rejectedPost(reader, syncPath, 401, "session_expired", sync.padEnd(syncMax));

  const pending = await reader.request(pairingPath, {
    method: "POST", headers: jsonHeaders, body: "{}".padEnd(pairingMax),
  });
  assert.equal(pending.status, 200);
  assert.equal(pending.headers["cache-control"], "no-store");
  assert.equal(JSON.parse(pending.body).screen, "waiting");
  const cookies = pending.headers["set-cookie"] ?? [];
  assert.equal(cookies.length, 1, "Le lecteur ne reçoit que son cookie d’appairage.");
  const [cookie, ...attributes] = cookies[0].split(";").map(field => field.trim().toLowerCase());
  assert.ok(cookie.startsWith("__host-reader-pairing="));
  for (const attribute of ["secure", "httponly", "samesite=strict", "path=/"]) {
    assert.ok(attributes.includes(attribute), attribute);
  }
  assert.ok(attributes.every(attribute => !attribute.startsWith("domain=")));

  const accountWithReaderCookie = await admin.request("/account", {
    headers: { Cookie: reader.cookieHeader() },
  });
  assert.equal(accountWithReaderCookie.status, 302);
  assert.equal(accountWithReaderCookie.headers.location, "/login");
});
