// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { startController } from "./support.mjs";
import { connectWire } from "./wire.mjs";

test("Docker v2 reports the documented errors for invalid hello messages", { timeout: 30_000 }, async t => {
  const { port, ca } = await startController(t);
  const fixtures = new URL("../fixtures/reader/invalid/", import.meta.url);
  const expected = JSON.parse(await readFile(new URL("expected_errors.json", fixtures), "utf8"));
  const cases = [
    "hello_major_unknown.json",
    "hello_client_kind_unknown.json",
    "hello_applied_revision_boolean.json",
  ];
  for (const name of cases) {
    await t.test(name, async scenario => {
      const wire = await connectWire(scenario, { port, ca, path: "/v2/readers/ws" });
      wire.send(JSON.parse(await readFile(new URL(name, fixtures), "utf8")));
      const error = await wire.read("error");
      assert.equal(error.protocol_version, 2);
      assert.equal(error.code, expected[name].code);
      const { reason } = await wire.closed();
      assert.equal(reason, "protocol_error");
    });
  }
});
