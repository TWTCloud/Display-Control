// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import https from "node:https";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";
import { createClient, csrfToken } from "./support.mjs";

const run = promisify(execFile);
const qualification = process.env.DISPLAY_CONTROL_KEYCLOAK_FIXTURE === "1";
const port = 8780;
const controllerOrigin = `https://127.0.0.1:${port}`;
const keycloakOrigin = "https://127.0.0.2:8443";
const realmPath = "/realms/display-control-ci";
const issuer = keycloakOrigin + realmPath;
const authorizationPath = realmPath + "/protocol/openid-connect/auth";
const loginPath = "/login/oidc/keycloak";
const callbackPath = loginPath + "/callback";
const confirmPath = "/account/identity/confirm";
const passwordPath = "/account/password";
const logoutPath = "/logout";
const accountId = "646af7d4-0606-41ad-9c68-4f617ff6aa24";
const workspaceId = "bdbccc80-5005-47e1-a066-bac95a3431ab";

function clientOfKeycloak(ca) {
  const cookies = new Map();
  return async function request(url, form) {
    assert.ok(url.origin === keycloakOrigin && url.pathname.startsWith(realmPath + "/"),
      "La requête de recette reste dans le realm Keycloak isolé.");
    const body = form && new URLSearchParams(form).toString();
    const headers = {};
    if (cookies.size) {
      headers.cookie = [...cookies].map(([name, value]) => `${name}=${value}`).join("; ");
    }
    if (body !== undefined) {
      headers["content-type"] = "application/x-www-form-urlencoded";
      headers["content-length"] = Buffer.byteLength(body);
    }
    return new Promise((resolve, reject) => {
      const request = https.request(url, {
        ca,
        rejectUnauthorized: true,
        agent: false,
        method: form ? "POST" : "GET",
        headers,
        signal: AbortSignal.timeout(5_000),
      }, async response => {
        try {
          let size = 0;
          const chunks = [];
          for await (const chunk of response) {
            size += chunk.length;
            assert.ok(size <= 1024 * 1024, "La réponse Keycloak dépasse le budget de la recette.");
            chunks.push(chunk);
          }
          for (const cookie of response.headers["set-cookie"] ?? []) {
            const [pair, ...attributes] = cookie.split(";");
            const separator = pair.indexOf("=");
            if (separator <= 0) continue;
            const name = pair.slice(0, separator);
            const value = pair.slice(separator + 1);
            if (!value || attributes.some(attribute => /^\s*max-age\s*=\s*0\s*$/i.test(attribute))) {
              cookies.delete(name);
            } else {
              cookies.set(name, value);
            }
          }
          resolve({ status: response.statusCode, headers: response.headers,
            body: Buffer.concat(chunks).toString("utf8") });
        } catch (error) {
          reject(error);
        }
      });
      request.once("error", reject);
      request.end(body);
    });
  };
}

async function waitReady(label, milliseconds, check) {
  const deadline = performance.now() + milliseconds;
  let reason = "aucune réponse prête";
  while (performance.now() < deadline) {
    try {
      const ready = await check();
      if (ready) return ready;
    } catch (error) {
      reason = error.code ?? "réponse non disponible";
    }
    await delay(200);
  }
  throw new Error(`${label} indisponible après le délai de démarrage (${reason}).`);
}

async function startController(t, clientId, clientSecret) {
  const directory = await mkdtemp(join(tmpdir(), "display-control-keycloak-"));
  const child = spawn("display-control", [], {
    env: {
      PATH: process.env.PATH,
      HOME: directory,
      TMPDIR: directory,
      LANG: "C.UTF-8",
      DISPLAY_ROLE: "server",
      DISPLAY_DATA_DIR: directory,
      DISPLAY_PUBLIC_HOST: "127.0.0.1",
      DISPLAY_SERVER_PORT: String(port),
      DISPLAY_PUBLIC_URL: controllerOrigin,
      AUTH_LOCAL_ENABLED: "false",
      AUTH_OIDC_PROVIDERS: "keycloak",
      AUTH_OIDC_KEYCLOAK_ISSUER: issuer,
      AUTH_OIDC_KEYCLOAK_CLIENT_ID: clientId,
      AUTH_OIDC_KEYCLOAK_CLIENT_SECRET: clientSecret,
      SSL_CERT_FILE: process.env.SSL_CERT_FILE,
    },
    stdio: "ignore",
  });
  let result;
  const exited = new Promise(resolve => {
    child.once("error", error => { result = error.code ?? "échec de lancement"; });
    child.once("close", (code, signal) => {
      result ??= `arrêt ${signal ?? code}`;
      resolve();
    });
  });
  t.after(async () => {
    if (!result) child.kill("SIGTERM");
    const deadline = setTimeout(() => child.kill("SIGKILL"), 2_000);
    try {
      await exited;
    } finally {
      clearTimeout(deadline);
      await rm(directory, { recursive: true, force: true });
    }
  });

  const ca = await waitReady("Contrôleur", 15_000, async () => {
    if (result) throw Object.assign(new Error("Contrôleur arrêté"), { code: result });
    const certificate = await readFile(join(directory, "server.pem"));
    const health = await createClient({ port, ca: certificate }).request("/v1/health", { timeout: 1_000 });
    return health.status === 200 && certificate;
  });
  return { client: () => createClient({ port, ca }), database: join(directory, "controller.sqlite3") };
}

async function sql(database, statement) {
  const { stdout } = await run("sqlite3", [
    "-batch", "-bail", "-init", "/dev/null", "-cmd", ".timeout 3000", database, statement,
  ], { timeout: 5_000, killSignal: "SIGKILL" });
  return stdout.trim();
}

function quote(value) {
  return `'${value.replaceAll("'", "''")}'`;
}

async function seedIdentity(database, identity) {
  await sql(database, `
    PRAGMA foreign_keys=ON;
    BEGIN IMMEDIATE;
    INSERT INTO workspaces (id,created_at,lan_access) VALUES (${quote(workspaceId)},unixepoch(),0);
    INSERT INTO users (id,email,password_hash,created_at,workspace_id,config_managed)
      VALUES (${quote(accountId)},${quote(identity.email)},'',unixepoch(),${quote(workspaceId)},0);
    INSERT INTO user_identities (user_id,issuer,subject,created_at)
      VALUES (${quote(accountId)},${quote(issuer)},${quote(identity.id)},unixepoch());
    COMMIT;`);
}

function status(response, expected, message) {
  assert.equal(response.status, expected, message);
}

function appRedirect(response, expectedStatus, path, message) {
  status(response, expectedStatus, message);
  assert.ok(response.headers.location === path, `${message}, destination attendue.`);
}

function authorizationResponse(response, { clientId, confirmation = false }) {
  status(response, confirmation ? 200 : 302, "Départ de la tentative OIDC");
  const location = confirmation ? nextOidcLocation(response) : response.headers.location;
  assert.ok(location, "Destination de connexion Keycloak attendue.");
  const url = new URL(location);
  assert.ok(url.origin === keycloakOrigin && url.pathname === authorizationPath,
    "La destination d’autorisation correspond au realm.");
  assert.ok(url.searchParams.get("client_id") === clientId);
  assert.ok(url.searchParams.get("redirect_uri") === controllerOrigin + callbackPath);
  assert.ok(url.searchParams.get("response_type") === "code");
  assert.ok(url.searchParams.get("code_challenge_method") === "S256");
  assert.ok(url.searchParams.get("state") && url.searchParams.get("nonce"));
  if (confirmation) {
    assert.ok(url.searchParams.get("prompt") === "login");
    assert.ok(url.searchParams.get("max_age") === "60");
  }
  const cookie = (response.headers["set-cookie"] ?? []).find(value => value.startsWith("__Host-oidc="));
  assert.ok(cookie, "Le retour OIDC est lié à un cookie de navigateur.");
  const [pair, ...parts] = cookie.split(";");
  const attributes = parts.map(value => value.trim().toLowerCase());
  for (const expected of ["secure", "httponly", "samesite=lax", "path=/", "max-age=600"]) {
    assert.ok(attributes.includes(expected), `Attribut attendu du cookie OIDC (${expected}).`);
  }
  assert.ok(!attributes.some(value => value.startsWith("domain=")));
  return { url, cookie: pair };
}

function nextOidcLocation(response) {
  assert.ok(/^text\/html\b/i.test(response.headers["content-type"] ?? ""));
  assert.ok(!response.headers.location, "Le POST aboutit à une page de navigation.");
  const anchor = [...response.body.matchAll(/<a\b([^>]*)>/gi)]
    .find(([, attrs]) => /(?:^|\s)id\s*=\s*(["'])oidc-next\1(?=\s|$)/i.test(attrs));
  const href = anchor?.[1].match(/(?:^|\s)href\s*=\s*(["'])(.*?)\1/i)?.[2];
  assert.ok(href, "La page intermédiaire fournit le lien vers Keycloak.");

  const policy = (response.headers["content-security-policy"] ?? "").split(";").map(part => part.trim());
  assert.ok(policy.includes("form-action 'self'"), "La politique des formulaires reste limitée à l’origine du contrôleur.");
  const script = [...response.body.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script\s*>/gi)]
    .find(([, , code]) => code.includes("oidc-next"));
  const nonce = script?.[1].match(/(?:^|\s)nonce\s*=\s*(["'])(.*?)\1/i)?.[2];
  const sources = policy.find(part => /^script-src\s/.test(part))?.split(/\s+/) ?? [];
  assert.ok(nonce && sources.includes(`'nonce-${decodeAttribute(nonce)}'`),
    "Le script de navigation porte le nonce autorisé par la page.");
  return decodeAttribute(href);
}

function decodeAttribute(value) {
  const entities = { amp: "&", quot: '"', apos: "'", lt: "<", gt: ">" };
  return value.replace(/&(#x[\da-f]+|#\d+|amp|quot|apos|lt|gt);/gi, (_, entity) => {
    entity = entity.toLowerCase();
    if (entity.startsWith("#x")) return String.fromCodePoint(Number.parseInt(entity.slice(2), 16));
    if (entity.startsWith("#")) return String.fromCodePoint(Number.parseInt(entity.slice(1), 10));
    return entities[entity];
  });
}

async function finishAtKeycloak(start, keycloak, identity) {
  let pageUrl = start.url;
  let page = await keycloak(pageUrl);
  for (let redirects = 0; redirects < 3 && [302, 303].includes(page.status); redirects++) {
    assert.ok(page.headers.location, "Keycloak retourne une destination de formulaire.");
    pageUrl = new URL(page.headers.location, pageUrl);
    assert.ok(pageUrl.origin === keycloakOrigin && pageUrl.pathname.startsWith(realmPath + "/login-actions/"),
      "Keycloak demande une authentification dans son realm avant de retourner au contrôleur.");
    page = await keycloak(pageUrl);
  }
  status(page, 200, "Keycloak présente un formulaire d’authentification");
  const form = page.body.match(/<form\b[^>]*\bid=(["'])kc-form-login\1[^>]*>/i)?.[0];
  const action = form?.match(/\baction=(["'])(.*?)\1/i)?.[2];
  assert.ok(action, "Le formulaire d’identifiants Keycloak est présent.");
  const destination = new URL(decodeAttribute(action), pageUrl);
  assert.ok(destination.origin === keycloakOrigin &&
    destination.pathname === realmPath + "/login-actions/authenticate",
    "Les identifiants fictifs sont envoyés au seul formulaire du realm.");
  const sent = await keycloak(destination, {
    username: identity.username,
    password: identity.credentials[0].value,
  });
  assert.ok([302, 303].includes(sent.status), "Keycloak retourne le navigateur vers le contrôleur.");
  assert.ok(sent.headers.location, "Keycloak retourne une destination.");
  const callback = new URL(sent.headers.location, destination);
  assert.ok(callback.origin === controllerOrigin && callback.pathname === callbackPath,
    "Le rappel reste sur l’origine et le chemin enregistrés.");
  assert.ok(callback.searchParams.get("code") &&
    callback.searchParams.get("state") === start.url.searchParams.get("state"));
  return callback;
}

function callbackRequest(browser, url, options) {
  return browser.request(url.pathname + url.search, options);
}

async function postAccountForm(browser, path, fields = {}, csrfAction = path) {
  const page = await browser.request("/account");
  status(page, 200, "Compte du navigateur authentifié");
  return browser.request(path, {
    method: "POST",
    form: { ...fields, csrf: csrfToken(page.body, csrfAction) },
  });
}

test("Keycloak OIDC, état à usage unique, confirmation du compte et déconnexion", {
  timeout: 165_000,
  skip: !qualification,
}, async t => {
  const fixture = JSON.parse(await readFile(new URL(
    "./fixtures/keycloak/display-control-ci-realm.json", import.meta.url,
  ), "utf8"));
  const [{ clientId, secret }] = fixture.clients;
  const [linked, unknown] = fixture.users;
  const ca = await readFile(process.env.DISPLAY_CONTROL_KEYCLOAK_CA);
  const discovery = await waitReady("Keycloak", 90_000, async () => {
    const response = await clientOfKeycloak(ca)(new URL(issuer + "/.well-known/openid-configuration"));
    return response.status === 200 && JSON.parse(response.body);
  });
  assert.ok(discovery.issuer === issuer, "L’émetteur TLS annoncé correspond au realm de recette.");

  const app = await startController(t, clientId, secret);
  await seedIdentity(app.database, linked);

  const loginPage = await app.client().request("/login");
  status(loginPage, 200, "La page de connexion propose le fournisseur");
  assert.ok(loginPage.body.includes(loginPath));

  const unlinked = app.client();
  const unknownStart = authorizationResponse(await unlinked.request(loginPath), { clientId });
  const unknownReturn = await finishAtKeycloak(unknownStart, clientOfKeycloak(ca), unknown);
  status(await callbackRequest(unlinked, unknownReturn), 403, "Identité Keycloak sans liaison");
  appRedirect(await unlinked.request("/"), 302, "/login", "Identité inconnue sans session");

  const wrong = app.client();
  const wrongStart = authorizationResponse(await wrong.request(loginPath), { clientId });
  const wrongReturn = await finishAtKeycloak(wrongStart, clientOfKeycloak(ca), linked);
  wrongReturn.searchParams.set("state", "synthetic-invalid-state");
  status(await callbackRequest(wrong, wrongReturn), 400, "Retour avec état différent");
  appRedirect(await wrong.request("/"), 302, "/login", "Retour invalide sans session");

  const browser = app.client();
  const keycloakSession = clientOfKeycloak(ca);
  const start = authorizationResponse(await browser.request(loginPath), { clientId });
  const callback = await finishAtKeycloak(start, keycloakSession, linked);
  status(await callbackRequest(app.client(), callback), 400, "Retour sans cookie de tentative");
  appRedirect(await callbackRequest(browser, callback), 302, "/", "Connexion du compte lié");
  status(await browser.request("/"), 200, "Tableau de bord avec la nouvelle session");
  assert.ok(!browser.cookieHeader().includes("__Host-oidc="), "Le cookie de tentative est effacé.");

  const duplicate = app.client();
  status(await callbackRequest(duplicate, callback, { headers: { cookie: start.cookie } }),
    400, "Retour et cookie de tentative déjà consommés");
  appRedirect(await duplicate.request("/"), 302, "/login", "Retour rejoué sans session");

  const password = "synthetic-confirmed-replacement-password";
  const change = { password, confirmation: password };
  status(await postAccountForm(browser, passwordPath, change, logoutPath), 403,
    "Changement sans preuve fraîche ni mot de passe local");
  assert.equal(await sql(app.database,
    `SELECT length(password_hash)=0 FROM users WHERE id=${quote(accountId)};`), "1");
  status(await browser.request(confirmPath, { method: "POST", form: {} }),
    403, "La demande de confirmation exige un CSRF");

  const otherConfirmation = authorizationResponse(await postAccountForm(browser, confirmPath),
    { clientId, confirmation: true });
  const otherReturn = await finishAtKeycloak(otherConfirmation, clientOfKeycloak(ca), unknown);
  status(await callbackRequest(browser, otherReturn), 403, "Confirmation avec un autre sujet");
  status(await postAccountForm(browser, passwordPath, change, logoutPath), 403,
    "Un autre sujet ne donne aucune autorisation de mutation");

  const confirmation = authorizationResponse(await postAccountForm(browser, confirmPath),
    { clientId, confirmation: true });
  const confirmed = await finishAtKeycloak(confirmation, keycloakSession, linked);
  appRedirect(await callbackRequest(browser, confirmed), 303, "/account", "Preuve fraîche du même sujet");
  appRedirect(await postAccountForm(browser, passwordPath, change), 302, "/account",
    "Mutation confirmée sans mot de passe local précédent");
  assert.equal(await sql(app.database,
    `SELECT length(password_hash)>0 FROM users WHERE id=${quote(accountId)};`), "1");
  status(await postAccountForm(browser, passwordPath, change, logoutPath),
    403, "La preuve consommée par la mutation ne suffit pas pour la suivante");

  const closedCookie = browser.cookieHeader();
  assert.ok(closedCookie.includes("__Host-session="), "Une session applicative doit être active.");
  appRedirect(await postAccountForm(browser, logoutPath), 302, "/login", "Déconnexion applicative");
  appRedirect(await browser.request("/"), 302, "/login", "Le tableau de bord demande une connexion");
  appRedirect(await app.client().request("/", { headers: { cookie: closedCookie } }),
    302, "/login", "La session révoquée est refusée par le serveur");
});
