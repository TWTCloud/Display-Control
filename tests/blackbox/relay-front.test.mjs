// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import test from "node:test";
import { createClient, startController } from "./support.mjs";

test("Façade TLS du relais et hôte de ressource isolé", { timeout: 25_000 }, async (t) => {
  const domain = "relay-front.example.test";
  const adminHost = "relay-admin.example.test";
  const host = "abcdefghijklmnop." + domain;
  const app = await startController(t, {
    env: { DISPLAY_PUBLIC_URL: "https://" + adminHost, DISPLAY_RELAY_DOMAIN: domain },
  });
  const relay = createClient({ port: app.relayPort, ca: app.ca, authority: host });
  const page = await relay.request("/_relay/enter");
  assert.equal(page.status, 200);
  assert.ok(page.body.includes("/_relay/session"));
  assert.ok(page.headers["content-security-policy"]?.includes("form-action 'self'"));
  assert.equal(page.headers["cache-control"], "private, no-store");
  assert.ok(!page.headers["set-cookie"], "L’ouverture ne crée pas de session sans capacité.");
  assert.equal((await relay.request("/_relay/enter?unused=1")).status, 400);
  assert.equal((await relay.request("/dashboard")).status, 403);
  const unknown = createClient({ port: app.relayPort, ca: app.ca, authority: adminHost });
  assert.equal((await unknown.request("/_relay/enter")).status, 403);
  assert.equal((await app.client(adminHost).request("/_relay/enter")).status, 404);
});
