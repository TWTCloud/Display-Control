// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { cp, mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { isDeepStrictEqual } from "node:util";
import { createClient, csrfToken, legacyController, login, runCli, startController } from "./support.mjs";

const email = "fixture-owner@example.invalid";
const password = "violet-kite-fixture-password";
const workspaceId = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;

function parseJson(text, operation) {
  try {
    return JSON.parse(text);
  } catch {
    assert.fail(operation + " did not return valid JSON");
  }
}

function expectRedirect(response, location, operation) {
  assert.equal(response.status, 302, operation + " status");
  assert.ok(response.headers.location === location, operation + " destination");
}

function expectCli(result, operation, status, stdout, stderr = "") {
  assert.equal(result.status, status, operation + " exit status");
  assert.ok(result.stdout === stdout, operation + " stdout did not match");
  assert.ok(result.stderr === stderr, operation + " stderr did not match");
}

function cliJson(result, operation, stderr = "") {
  assert.equal(result.status, 0, operation + " exit status");
  assert.ok(result.stderr === stderr, operation + " stderr did not match");
  return parseJson(result.stdout, operation);
}

async function accountFixture(t) {
  const seed = await startController(t);
  const { directory } = seed;
  await seed.stop();
  const run = (args, input = "") => runCli(args, { directory, input, env: { DISPLAY_ROLE: "invalid" } });
  expectCli(await run(["create-account", email], password + "\n"), "Create account", 0,
    "Compte créé : il se connecte avec cette adresse et ce mot de passe.\n" +
    "Le contrôleur attendait sa première installation : redémarrez-le pour qu’il propose la connexion.\n");
  return { directory, run };
}

test("HTTPS health, first account, session cookie, CSRF, metrics and logout", { timeout: 35_000 }, async (t) => {
  const app = await startController(t);
  const browser = app.client();

  const health = await browser.request("/v1/health");
  assert.equal(health.status, 200);
  assert.ok(/^application\/json\b/i.test(health.headers["content-type"] ?? ""));
  assert.ok(isDeepStrictEqual(parseJson(health.body, "Health"), { ok: true, api_version: 1 }));

  const metrics = await createClient({ port: app.metricsPort }).request("/metrics");
  assert.equal(metrics.status, 200);
  assert.ok(metrics.body === [
    "# TYPE display_controller_up gauge",
    "display_controller_up 1",
    "# TYPE display_controller_displays gauge",
    "display_controller_displays 0",
    "",
  ].join("\n"), "Controller metrics did not match");

  expectRedirect(await browser.request("/"), "/login", "Anonymous dashboard");
  expectRedirect(await browser.request("/login"), "/setup", "Unconfigured login");
  const setup = await browser.request("/setup?manual");
  assert.equal(setup.status, 200);
  assert.ok(setup.body.includes("Première installation"), "French first-account title");
  assert.ok(setup.headers["cache-control"] === "no-store");
  assert.ok(setup.headers["strict-transport-security"] === "max-age=31536000");
  assert.ok(setup.headers["x-content-type-options"] === "nosniff");
  assert.ok(setup.headers["x-frame-options"] === "DENY");
  assert.ok(setup.headers["referrer-policy"] === "no-referrer");
  assert.ok(setup.headers["content-security-policy"]?.includes("frame-ancestors 'none'"));
  const setupCookie = setup.headers["set-cookie"]?.find((cookie) => cookie.startsWith("__Host-session="));
  assert.ok(setupCookie, "Expected __Host-session cookie");
  const cookieAttributes = setupCookie.split(";").slice(1).map((field) => field.trim().toLowerCase());
  for (const required of ["secure", "httponly", "samesite=lax", "path=/"]) {
    assert.ok(cookieAttributes.includes(required), "Missing session cookie attribute " + required);
  }
  assert.ok(cookieAttributes.every((field) => !field.startsWith("domain=")), "Session cookie must be host-only");

  const codeFile = join(app.directory, "setup.code");
  assert.equal((await stat(codeFile)).mode & 0o777, 0o600, "Setup code file mode");
  const setupCode = (await readFile(codeFile, "utf8")).trim();
  assert.ok(/^[a-f0-9]{4}(?:-[a-f0-9]{4}){3}$/.test(setupCode), "Setup code format");
  const setupForm = { setup_code: setupCode, email, password, confirmation: password };
  assert.equal((await browser.request("/setup", { method: "POST", form: setupForm })).status, 403);
  const created = await browser.request("/setup", {
    method: "POST",
    form: { ...setupForm, csrf: csrfToken(setup.body, "/setup") },
  });
  expectRedirect(created, "/login", "First account");
  await assert.rejects(stat(codeFile), { code: "ENOENT" });
  expectRedirect(await browser.request("/"), "/login", "Setup does not sign in");

  expectRedirect(await login(browser, { email, password }), "/", "Sign in");
  const dashboard = await browser.request("/");
  assert.equal(dashboard.status, 200);
  assert.ok(dashboard.body.includes("Tableau de bord"), "French dashboard title");
  const account = await browser.request("/account");
  assert.equal(account.status, 200);
  assert.ok(account.body.includes("Second facteur (TOTP)"), "Account security controls");
  assert.equal((await browser.request("/logout", { method: "POST" })).status, 403);
  assert.equal((await browser.request("/account")).status, 200);
  expectRedirect(await browser.request("/logout", {
    method: "POST",
    form: { csrf: csrfToken(dashboard.body, "/logout") },
  }), "/login", "Sign out");
  assert.ok(!browser.cookieHeader().includes("__Host-session="), "Sign out clears the session cookie");
  expectRedirect(await browser.request("/account"), "/login", "Signed-out account route");
});

test("Base64 configuration enables the shared password mode", { timeout: 50_000 }, async (t) => {
  const sharedPassword = "shared-fixture-password-élan";
  const configured = (value) => ({
    env: { DISPLAY_ADMIN_PASSWORD_B64: Buffer.from(value).toString("base64") },
  });
  const app = await startController(t, configured(sharedPassword));
  const browser = app.client();
  assert.equal((await browser.request("/setup")).status, 404);
  const form = await browser.request("/login");
  assert.equal(form.status, 200);
  const wrongPassword = await browser.request("/login", {
    method: "POST",
    form: { csrf: csrfToken(form.body, "/login"), password: "wrong-fixture-password" },
  });
  assert.equal(wrongPassword.status, 401);
  expectRedirect(await login(browser, { password: sharedPassword }), "/", "Shared password sign in");
  assert.equal((await browser.request("/")).status, 200);
  assert.equal((await browser.request("/account")).status, 404);

  const cookie = browser.cookieHeader();
  await app.stop();
  const restart = async (value) => {
    const restarted = await startController(t, { directory: app.directory, ...configured(value) });
    const reply = await restarted.client().request("/", { headers: { cookie } });
    await restarted.stop();
    return reply;
  };
  assert.equal((await restart(sharedPassword)).status, 200, "The session survives a restart");
  expectRedirect(await restart("another-fixture-password"), "/login", "New shared password");
});

test("Configured account sessions survive a controller swap", { timeout: 40_000 }, async (t) => {
  const env = { DISPLAY_ADMIN_EMAIL: email, DISPLAY_ADMIN_PASSWORD: password };
  const first = await startController(t, legacyController({ env }));
  const browser = first.client();
  let pythonCookie;
  try {
    expectRedirect(await login(browser, { email, password }), "/", "Configured account sign in");
    pythonCookie = browser.cookieHeader();
  } finally {
    await first.stop();
  }
  const migratedDirectory = await mkdtemp(join(tmpdir(), "twt-cast-cookie-migration-"));
  t.after(() => rm(migratedDirectory, { recursive: true, force: true }));
  // The archived controller reads its original schema when verifying the cookie Rust renewed.
  await cp(first.directory, migratedDirectory, { recursive: true });
  const candidate = await startController(t, { directory: migratedDirectory, env });
  let candidateCookie;
  try {
    const client = candidate.client();
    const account = await client.request("/account", { headers: { cookie: pythonCookie } });
    assert.equal(account.status, 200, "The session issued by Python is accepted");
    assert.ok(account.body.includes("Le mot de passe est défini par la configuration"));
    candidateCookie = client.cookieHeader();
    assert.ok(candidateCookie.startsWith("__Host-session="));
  } finally {
    await candidate.stop();
  }
  const restarted = await startController(t, { directory: candidate.directory, env });
  try {
    const account = await restarted.client().request("/account", { headers: { cookie: candidateCookie } });
    assert.equal(account.status, 200, "The session renewed by the candidate survives a restart");
  } finally {
    await restarted.stop();
  }
  const again = await startController(t, legacyController({ directory: first.directory, env }));
  try {
    const account = await again.client().request("/account", { headers: { cookie: candidateCookie } });
    assert.equal(account.status, 200, "Python accepts the cookie issued by the other controller");
  } finally {
    await again.stop();
  }
});

function currentTotp(secret) {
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
  counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000)));
  const mac = createHmac("sha1", Buffer.from(bytes)).update(counter).digest();
  const truncated = mac.readUInt32BE(mac[mac.length - 1] & 15) & 0x7fff_ffff;
  return String(truncated % 1_000_000).padStart(6, "0");
}

test("TOTP challenge and one-time recovery codes", { timeout: 40_000 }, async (t) => {
  const env = { DISPLAY_ADMIN_EMAIL: email, DISPLAY_ADMIN_PASSWORD: password };
  const app = await startController(t, { env });
  const browser = app.client();
  await login(browser, { email, password });
  let page = await browser.request("/account");
  const start = "/account/totp/start";
  expectRedirect(await browser.request(start, {
    method: "POST", form: { csrf: csrfToken(page.body, start) },
  }), "/account", "Start TOTP setup");
  page = await browser.request("/account");
  const secret = /<code class="totp-secret">([A-Z2-7]+)<\/code>/.exec(page.body)?.[1];
  assert.ok(secret, "The setup displays the test secret");
  const enable = "/account/totp/enable";
  expectRedirect(await browser.request(enable, {
    method: "POST", form: { csrf: csrfToken(page.body, enable), code: currentTotp(secret) },
  }), "/account", "Enable TOTP");

  page = await browser.request("/account");
  const recovery = [...page.body.matchAll(/<code class="recovery-code">([A-Z2-9-]+)<\/code>/g)].map((match) => match[1]);
  assert.equal(recovery.length, 10, "One batch is disclosed");
  const refreshed = await browser.request("/account");
  assert.ok(!refreshed.body.includes('class="recovery-code"'), "Recovery codes are disclosed once");

  const verify = "/login/totp";
  const newBrowser = app.client();
  expectRedirect(await login(newBrowser, { email, password }), verify, "Password prompts for TOTP");
  expectRedirect(await newBrowser.request("/"), "/login", "The challenge is not an authenticated session");
  page = await newBrowser.request(verify);
  expectRedirect(await newBrowser.request(verify, {
    method: "POST", form: { csrf: csrfToken(page.body, verify), code: recovery[0] },
  }), "/", "Recovery code completes the challenge");
  assert.equal((await newBrowser.request("/account")).status, 200);

  const another = app.client();
  expectRedirect(await login(another, { email, password }), verify, "Another device gets a challenge");
  page = await another.request(verify);
  const repeated = await another.request(verify, {
    method: "POST", form: { csrf: csrfToken(page.body, verify), code: recovery[0] },
  });
  assert.equal(repeated.status, 401, "A consumed recovery code is refused");
});

test("CLI account setup, create, reset and deletion", { timeout: 65_000 }, async (t) => {
  const { directory, run } = await accountFixture(t);

  expectCli(await run([]), "Invalid role", 1, "", "DISPLAY_ROLE must be client, server, or both\n");
  expectCli(await run(["create-account", email], password + "\n"), "Duplicate account", 1,
    "Aucun compte créé : cette adresse a déjà un compte.\n");
  expectCli(await run(["reset-totp", email]), "Reset TOTP", 0,
    "TOTP réinitialisé : la connexion ne demande plus que le mot de passe.\n");

  let originalSession;
  const created = await startController(t, { directory });
  try {
    const browser = created.client();
    expectRedirect(await login(browser, { email, password }), "/", "Sign in with CLI-created account");
    originalSession = browser.cookieHeader();
  } finally {
    await created.stop();
  }

  const newPassword = "fixture-password-rotated";
  expectCli(await run(["reset-password", email], newPassword + "\n"), "Reset password", 0,
    "Mot de passe réinitialisé. Les sessions sont fermées ; le second facteur est conservé.\n");
  const reset = await startController(t, { directory });
  try {
    const browser = reset.client();
    expectRedirect(await browser.request("/", { headers: { cookie: originalSession } }),
      "/login", "Invalidated session after password reset");
    expectRedirect(await login(browser, { email, password: newPassword }), "/", "Sign in after password reset");
  } finally {
    await reset.stop();
  }
  expectCli(await run(["delete-account", email]), "Delete account", 0,
    "Compte supprimé. Un redémarrage du contrôleur ferme les liens encore ouverts dans son autre processus.\n");
  expectCli(await run(["delete-account", email]), "Missing account", 1, "",
    "Compte introuvable : aucun compte supprimé.\n");

  const deleted = await startController(t, { directory });
  try {
    expectRedirect(await deleted.client().request("/login"), "/setup", "Onboarding after deleting the last account");
  } finally {
    await deleted.stop();
  }
});

test("CLI plan reporting and backup invalidation", { timeout: 65_000 }, async (t) => {
  const { directory, run } = await accountFixture(t);
  expectCli(await run(["show-plan", "unrecognised-workspace"]), "Invalid workspace", 2, "",
    "L'espace de travail doit être un UUID valide, sans adresse e-mail.\n");

  const usage = cliJson(await run(["usage-report"]), "Usage report");
  assert.ok(Number.isInteger(usage.generated_at));
  assert.ok(usage.mode === "allow_all");
  assert.equal(usage.workspaces.length, 1);
  const workspace = usage.workspaces[0].workspace_id;
  assert.ok(workspaceId.test(workspace), "Usage report workspace identifier");
  assert.ok(isDeepStrictEqual(usage.workspaces[0], {
    workspace_id: workspace, remote_screens: 0, web_screens: 0, used: 0,
    plan_present: false, stored_max_screens: null, effective_max_screens: null,
    state: "unlimited", period_end: null, over_limit: false,
  }), "Initial usage report workspace");
  const plan = {
    workspace_id: workspace, mode: "allow_all", max_screens: 2, effective_max_screens: null,
    used: 0, state: "active", period_end: null, code: "",
  };
  const planEvent = `entitlement event=plan_set workspace=${workspace} max_screens=2 period_end=none source=manual used=0 over=0\n`;
  assert.ok(isDeepStrictEqual(
    cliJson(await run(["set-plan", workspace, "--max-screens", "2"]), "Set plan", planEvent), plan
  ), "Set plan response");
  assert.ok(isDeepStrictEqual(cliJson(await run(["show-plan", workspace]), "Show plan"), plan),
    "Stored plan response");

  let originalSession;
  const before = await startController(t, { directory });
  try {
    const browser = before.client();
    await login(browser, { email, password });
    originalSession = browser.cookieHeader();
  } finally {
    await before.stop();
  }

  const restore = cliJson(await run(["restore-invalidate"]), "Restore invalidate");
  assert.ok(Number.isInteger(restore.schema_version));
  assert.equal(restore.invalidated.auth_sessions, 1);
  assert.equal(restore.surfaces, 0);
  assert.ok(/^controller\.sqlite3\.v\d+-\d{8}T\d{6}Z\.bak$/.test(restore.backup), "Backup filename format");
  assert.equal((await stat(join(directory, restore.backup))).mode & 0o777, 0o600);
  assert.ok(isDeepStrictEqual(cliJson(await run(["show-plan", workspace]), "Restored plan"), plan),
    "Restore invalidation keeps the plan");

  const restored = await startController(t, { directory });
  try {
    const browser = restored.client();
    expectRedirect(await browser.request("/", { headers: { cookie: originalSession } }),
      "/login", "Invalidated session after restore");
    await login(browser, { email, password });
  } finally {
    await restored.stop();
  }
});
