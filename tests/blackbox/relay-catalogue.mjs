// SPDX-License-Identifier: AGPL-3.0-only

// La ressource annoncée par l’agent de test, et son annonce telle que le relais l’attend.

import { createHash } from "node:crypto";

export const resource = {
  id: "fixture",
  label: "Panneau de qualification",
  scheme: "http",
  host: "192.0.2.33",
  port: 18080,
  start: "/dashboard?screen=fixture",
  paths: ["/dashboard"],
  methods: ["GET", "HEAD"],
  networks: ["192.0.2.0/24"],
  allow_loopback: false,
};

function digest(fields) {
  const sorted = Object.fromEntries(Object.keys(fields).sort().map((key) => [key, fields[key]]));
  return createHash("sha256").update(JSON.stringify(sorted), "utf8").digest("hex");
}

export function announcement() {
  const projection = {
    ...resource,
    tls_pinned: false,
    definition_digest: digest({ ...resource, tls_fingerprint: "" }),
  };
  return { ...projection, digest: digest(projection) };
}
