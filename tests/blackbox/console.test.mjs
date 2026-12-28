// SPDX-License-Identifier: AGPL-3.0-only
// La console est embarquée à la compilation : seul le binaire livré prouve qu’elle y est.
import assert from "node:assert/strict";
import test from "node:test";
import { formerPages, login, startController } from "./support.mjs";

const account = { email: "console-owner@example.invalid", password: "synthetic-console-owner" };
const credentials = { DISPLAY_ADMIN_EMAIL: account.email, DISPLAY_ADMIN_PASSWORD: account.password };
const mediaTypes = {
  css: "text/css; charset=utf-8",
  js: "text/javascript; charset=utf-8",
  svg: "image/svg+xml",
  woff2: "font/woff2",
};

async function embeddedFile(client, path) {
  const extension = /^\/app\/assets\/[\w.-]+\.(\w+)$/.exec(path)?.[1];
  assert.ok(extension in mediaTypes, "Fichier attendu sous /app/assets/ : " + path);
  const reply = await client.request(path);
  assert.equal(reply.status, 200, path);
  assert.equal(reply.headers["content-type"], mediaTypes[extension], path);
  assert.equal(reply.headers["cache-control"], "public, max-age=31536000, immutable", path);
  assert.equal(reply.headers["x-content-type-options"], "nosniff", path);
  assert.ok(!reply.headers["set-cookie"], path);
  return reply.body;
}

test("Console web embarquée, page et fichiers servis sous /app", { timeout: 35_000 }, async (t) => {
  const former = await startController(t, { env: { ...credentials, ...formerPages } });
  const kept = former.client();
  assert.equal((await kept.request("/app/")).status, 404, "Le réglage retire la console.");
  await login(kept, account);
  const dashboard = await kept.request("/");
  assert.equal(dashboard.status, 200, "L’ancien tableau de bord reste en place.");
  assert.ok(dashboard.body.includes("Tableau de bord"));
  await former.stop();

  const controller = await startController(t, { env: credentials });
  const browser = controller.client();
  const anonymous = await browser.request("/app/");
  assert.equal(anonymous.status, 302);
  assert.equal(anonymous.headers.location, "/login");

  await login(browser, account);
  for (const [path, place] of [["/", "/app/"], ["/account", "/app/#/compte"]]) {
    const sent = await browser.request(path);
    assert.equal(sent.status, 302, path);
    assert.equal(sent.headers.location, place, path);
  }
  const page = await browser.request("/app/");
  assert.equal(page.status, 200);
  assert.equal(page.headers["content-type"], "text/html; charset=utf-8");
  assert.equal(page.headers["cache-control"], "no-store");
  assert.ok(page.headers["content-security-policy"]?.includes("script-src 'self'"));
  assert.doesNotMatch(page.body, /<script(?![^>]*\ssrc=)/, "La politique de contenu refuse un script en ligne.");

  const referenced = [...page.body.matchAll(/<(?:script|link)\b[^>]*?\s(?:src|href)="([^"]+)"/g)]
    .map(([, path]) => path);
  for (const extension of ["js", "css"]) {
    assert.ok(referenced.some((path) => path.endsWith("." + extension)), "La page charge un fichier " + extension);
  }

  // Sans session : le code de la console est public.
  const visitor = controller.client();
  const fonts = [];
  for (const path of referenced) {
    const body = await embeddedFile(visitor, path);
    if (!path.endsWith(".css")) continue;
    assert.doesNotMatch(body, /url\(["']?data:(?:font|application)\//, "La politique refuse une police en data:.");
    fonts.push(...[...body.matchAll(/url\(\s*["']?(\/app\/[^"')\s]+\.woff2)/g)].map(([, font]) => font));
  }
  assert.ok(fonts.length > 0, "La feuille de style charge ses polices depuis le contrôleur.");
  for (const font of new Set(fonts)) await embeddedFile(visitor, font);

  const state = await browser.request("/app/api/state");
  assert.equal(state.status, 200);
  assert.match(state.headers["content-type"], /^application\/json\b/);
  const { TWT_CAST_EXPECTED_COMMIT: commit } = process.env;
  assert.equal(JSON.parse(state.body).source_url, "https://github.com/TWTCloud/twt-cast" + (commit ? `/tree/${commit}` : ""));
});
