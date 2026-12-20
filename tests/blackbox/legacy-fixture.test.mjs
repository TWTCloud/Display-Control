// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { copyFile, cp, mkdir, mkdtemp, readFile, readdir, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { csrfToken, legacyController, login, runCli, startController } from "./support.mjs";
import { connectWire } from "./wire.mjs";

const run = promisify(execFile);
const storageExecutable = process.env.DISPLAY_CONTROL_STORAGE_COMMAND;
const expectedSchema = process.env.DISPLAY_CONTROL_EXPECTED_SCHEMA;
const dbName = "controller.sqlite3";
const fixtureUrl = "https://content.example.invalid/avant-portage";
const account = { email: "migration@example.invalid", password: "synthetic-migration-password" };

function parseJson(text, operation) {
  try {
    return JSON.parse(text);
  } catch {
    assert.fail(`${operation} doit fournir du JSON valide.`);
  }
}

async function cli(args, options, stderr = "") {
  const result = await runCli(args, options);
  assert.equal(result.status, 0, args[0]);
  assert.ok(result.stderr === stderr, `${args[0]} doit fournir le diagnostic attendu.`);
  return parseJson(result.stdout, args[0]);
}

async function sendForm(client, pagePath, action, fields, status = 302) {
  const page = await client.request(pagePath);
  assert.equal(page.status, 200, pagePath);
  const response = await client.request(action, {
    method: "POST", form: { ...fields, csrf: csrfToken(page.body, action) },
  });
  assert.equal(response.status, status, action);
  return response.body;
}

async function sqliteJson(file, query) {
  const { stdout } = await run("sqlite3", ["-batch", "-bail", "-init", "/dev/null", "-readonly", file, query], {
    timeout: 5_000, killSignal: "SIGKILL", maxBuffer: 128 * 1024,
  });
  return parseJson(stdout, "Lecture SQLite");
}

function readDatabase(file) {
  return sqliteJson(file, `SELECT json_object(
    'version', (SELECT user_version FROM pragma_user_version),
    'integrity', (SELECT integrity_check FROM pragma_integrity_check),
    'foreign_key_errors', (SELECT count(*) FROM pragma_foreign_key_check),
    'counts', json_object('accounts', (SELECT count(*) FROM users), 'screens', (SELECT count(*) FROM displays),
      'commands', (SELECT count(*) FROM commands), 'plans', (SELECT count(*) FROM workspace_plans)),
    'auth_sessions', (SELECT count(*) FROM auth_sessions),
    'enrolment_tokens', (SELECT count(*) FROM enrolment_tokens),
    'account', json((SELECT json_object('id', id, 'email', email, 'workspace', workspace_id) FROM users)),
    'screen', json((SELECT json_object(
      'id', id, 'workspace', workspace_id, 'output', display_id, 'label', label, 'transport', transport, 'state', state,
      'url', url, 'power', power, 'revision', revision, 'generation', generation,
      'restore_pending', restore_pending) FROM displays)),
    'command', json((SELECT json_object(
      'screen', surface_id, 'action', action, 'revision', target_revision, 'status', status) FROM commands)),
    'plan', json((SELECT json_object(
      'workspace', workspace_id, 'limit', max_screens, 'source', source) FROM workspace_plans))
  );`);
}

function schemaObjects(file) {
  return sqliteJson(file, `SELECT json_group_array(json_array(type, name, tbl_name))
    FROM (SELECT type, name, tbl_name FROM sqlite_master ORDER BY type, name);`);
}

function verifyTargetSchema(version) {
  if (expectedSchema !== undefined) {
    assert.equal(String(version), expectedSchema, "La base utilise le schéma livré par la candidate Rust.");
  }
}

async function verifyHistoricalBackup(file, expected) {
  assert.ok(/^controller\.sqlite3\.v8-\d{8}T\d{6}Z\.bak$/.test(basename(file)));
  assert.equal((await stat(file)).mode & 0o777, 0o600);
  assert.deepEqual(await readDatabase(file), expected);
}

async function enrolScreen(t, app, client) {
  const helloPath = new URL("../fixtures/reader/valid/hello_docker_enrolment_token.json", import.meta.url);
  const hello = parseJson(await readFile(helloPath, "utf8"), "Fixture hello Docker");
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

async function createHistoricalFixture(t) {
  const directory = await mkdtemp(join(tmpdir(), "display-control-legacy-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const original = join(directory, "original");
  const invalidated = join(directory, "invalidated-by-python");
  await mkdir(original, { mode: 0o700 });
  const legacy = legacyController({ directory: original });
  const app = await startController(t, legacy);
  let cookie;
  let screen;
  try {
    const client = app.client();
    const setupCode = (await readFile(join(original, "setup.code"), "utf8")).trim();
    await sendForm(client, "/setup?manual", "/setup", {
      ...account, confirmation: account.password, setup_code: setupCode,
    });
    await login(client, account);
    screen = await enrolScreen(t, app, client);
    cookie = client.cookieHeader();
    assert.ok(cookie.startsWith("__Host-session="), "La session historique est ouverte.");
  } finally {
    await app.stop();
  }

  const usage = await cli(["usage-report"], legacy);
  assert.equal(usage.workspaces.length, 1);
  const [{ workspace_id: workspace }] = usage.workspaces;
  const planEvent = `entitlement event=plan_set workspace=${workspace} max_screens=4 period_end=none source=migration-fixture used=1 over=0\n`;
  const plan = await cli(["set-plan", workspace, "--max-screens", "4", "--source", "migration-fixture"], legacy, planEvent);
  assert.equal(plan.max_screens, 4);

  const originalState = await readDatabase(join(original, dbName));
  assert.equal(originalState.version, 8);
  assert.equal(originalState.integrity, "ok");
  assert.equal(originalState.foreign_key_errors, 0);
  assert.deepEqual(originalState.counts, { accounts: 1, screens: 1, commands: 1, plans: 1 });
  assert.equal(originalState.account.email, account.email);
  assert.equal(originalState.account.workspace, workspace);
  assert.equal(originalState.auth_sessions, 1);
  assert.equal(originalState.enrolment_tokens, 1);
  assert.deepEqual(originalState.plan, { workspace, limit: 4, source: "migration-fixture" });
  assert.equal(originalState.screen.id, screen.binding.surface_id);
  assert.equal(originalState.screen.workspace, workspace);
  assert.equal(originalState.screen.transport, "remote");
  assert.equal(originalState.screen.state, "paired");
  assert.equal(originalState.screen.url, fixtureUrl);
  assert.equal(originalState.screen.revision, screen.revision);
  assert.deepEqual(originalState.command, {
    screen: screen.binding.surface_id, action: "reload_content", revision: screen.revision, status: "applied",
  });

  await cp(original, invalidated, { recursive: true });
  const report = await cli(["restore-invalidate"], { ...legacy, directory: invalidated });
  assert.equal(report.schema_version, originalState.version);
  assert.equal(report.surfaces, 1);
  assert.equal(report.invalidated.auth_sessions, 1);
  assert.equal(report.invalidated.enrolment_tokens, 1);
  assert.deepEqual(report.commands, { expired: 0, unknown: 0 });
  assert.ok(/^controller\.sqlite3\.v8-\d{8}T\d{6}Z\.bak$/.test(report.backup), "Nom de sauvegarde Python attendu.");
  const backup = join(invalidated, report.backup);
  assert.equal((await stat(backup)).mode & 0o777, 0o600);
  assert.deepEqual(await readDatabase(backup), originalState);
  const restoredState = { ...originalState, auth_sessions: 0, enrolment_tokens: 0, screen: {
    ...originalState.screen, generation: originalState.screen.generation + 1, restore_pending: 1,
  } };
  assert.deepEqual(await readDatabase(join(invalidated, dbName)), restoredState);
  assert.deepEqual(await readDatabase(join(original, dbName)), originalState);
  return { directory, original, backup, originalState, restoredState, cookie, screen, workspace, ca: app.ca };
}

test("Base et sauvegarde réelles de v0.8.3-beta1, reprise du compte et de l’écran", { timeout: 85_000 }, async (t) => {
  const fixture = await createHistoricalFixture(t);
  const opened = join(fixture.directory, "opened");
  await cp(fixture.original, opened, { recursive: true });
  if (storageExecutable) {
    const database = join(opened, dbName);
    const options = { command: [storageExecutable], directory: opened };
    const report = await cli(["migrate", database], options);
    assert.ok(report.schema_version >= fixture.originalState.version);
    if (report.schema_version > fixture.originalState.version) {
      assert.ok(/^controller\.sqlite3\.v8-\d{8}T\d{6}Z\.bak$/.test(report.backup));
      const sourceBackup = join(opened, report.backup);
      assert.equal((await stat(sourceBackup)).mode & 0o777, 0o600);
      assert.deepEqual(await readDatabase(sourceBackup), fixture.originalState);
    } else {
      assert.equal(report.backup, null);
    }
    assert.deepEqual(await readDatabase(database), { ...fixture.originalState, version: report.schema_version });
    const fresh = join(fixture.directory, "rust-initialized.sqlite3");
    const created = await cli(["migrate", fresh], options);
    assert.deepEqual(created, { schema_version: report.schema_version, backup: null });
    assert.deepEqual(await schemaObjects(fresh), await schemaObjects(database));
    t.diagnostic("Le stockage Rust ouvre la base v0.8.3-beta1 et conserve ses données.");
  }
  const untouched = await startController(t, { directory: opened });
  try {
    assert.ok(untouched.ca.equals(fixture.ca), "Le certificat du contrôleur est conservé.");
    const response = await untouched.client().request("/", { headers: { Cookie: fixture.cookie } });
    assert.equal(response.status, 200, "La session reste valide sur l’ouverture de la base d’origine.");
    assert.ok(response.body.includes(fixtureUrl), "La page affectée est conservée.");
  } finally {
    await untouched.stop();
  }
  const openedDatabase = join(opened, dbName);
  const actual = await readDatabase(openedDatabase);
  verifyTargetSchema(actual.version);
  assert.deepEqual(actual, { ...fixture.originalState, version: actual.version });
  if (actual.version > fixture.originalState.version) {
    const backups = (await readdir(opened)).filter((name) => /^controller\.sqlite3\.v8-.*\.bak$/.test(name));
    assert.equal(backups.length, 1, "L’ouverture ordinaire sauvegarde une fois la base historique.");
    await verifyHistoricalBackup(join(opened, backups[0]), fixture.originalState);
  }
  if (!storageExecutable) {
    const fresh = await startController(t);
    await fresh.stop();
    assert.deepEqual(await schemaObjects(openedDatabase), await schemaObjects(join(fresh.directory, dbName)));
  }

  const restored = join(fixture.directory, "restored-from-backup");
  await cp(fixture.original, restored, { recursive: true, filter: (source) => {
    const name = basename(source);
    return name !== dbName && !name.startsWith(`${dbName}-`) && !name.startsWith(`${dbName}.`);
  } });
  await copyFile(fixture.backup, join(restored, dbName));
  const report = await cli(["restore-invalidate"], {
    directory: restored, command: storageExecutable ? [storageExecutable] : undefined,
  });
  assert.equal(report.invalidated.auth_sessions, 1);
  assert.equal(report.invalidated.enrolment_tokens, 1);
  const { version, ...data } = await readDatabase(join(restored, dbName));
  assert.equal(version, report.schema_version);
  assert.ok(version >= fixture.restoredState.version);
  verifyTargetSchema(version);
  assert.deepEqual({ ...data, version: fixture.restoredState.version }, fixture.restoredState);
  await verifyHistoricalBackup(join(restored, report.backup), fixture.originalState);
  t.diagnostic("La candidate a restauré la sauvegarde Python et produit une copie privée vérifiée.");
  const plan = await cli(["show-plan", fixture.workspace], { directory: restored });
  assert.equal(plan.max_screens, 4);
  assert.equal(plan.used, 1);

  const app = await startController(t, { directory: restored });
  try {
    assert.ok(app.ca.equals(fixture.ca), "Le certificat du contrôleur restauré est conservé.");
    const response = await app.client().request("/", { headers: { Cookie: fixture.cookie } });
    assert.equal(response.status, 302);
    assert.equal(response.headers.location, "/login");
    const client = app.client();
    await login(client, account);
    const dashboard = await client.request("/");
    assert.equal(dashboard.status, 200);
    assert.ok(dashboard.body.includes(fixtureUrl), "La restauration retrouve le compte et l’affectation.");

    const wire = await connectWire(t, { port: app.port, ca: app.ca, path: "/v2/readers/ws" });
    wire.send(fixture.screen.resume);
    const [binding] = (await wire.read("welcome")).surfaces;
    const [state] = (await wire.read("snapshot")).surfaces;
    assert.equal(binding.surface_id, fixture.screen.binding.surface_id);
    assert.equal(binding.generation, fixture.restoredState.screen.generation + 1);
    assert.equal(state.generation, binding.generation);
    assert.equal(state.revision, fixture.screen.revision + 1);
    assert.deepEqual(state.content, { kind: "web_url", url: fixtureUrl });
  } finally {
    await app.stop();
  }
});
