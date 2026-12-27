// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "vitest";
import { adresseDe, cheminRessource, trouverRessource, type Partage, type Ressource } from "./ressources.ts";

const ressource: Ressource = {
  action: "/relay/a%20b",
  label: "Suivi",
  digest: "ab",
  status: { code: "pending", label: "À approuver" },
  identifier: "suivi",
  scheme: "http",
  host: "192.0.2.33",
  port: "8080",
  start: "/ecran?vue=1",
  paths: "/ecran",
  methods: "GET",
  networks: "192.0.2.0/24",
  allow_loopback: false,
  tls_pinned: false,
  broader_networks: true,
  grants: [],
};

test("écrit l’adresse de départ, sans le port habituel du protocole", () => {
  expect(adresseDe(ressource)).toBe("http://192.0.2.33:8080/ecran?vue=1");
  expect(adresseDe({ ...ressource, port: "80" })).toBe("http://192.0.2.33/ecran?vue=1");
  expect(adresseDe({ ...ressource, scheme: "https", port: "80" })).toBe("https://192.0.2.33:80/ecran?vue=1");
  expect(adresseDe({ ...ressource, scheme: "https", port: "443" })).toBe("https://192.0.2.33/ecran?vue=1");
});

test("retrouve une ressource et son agent depuis l’adresse de la page", () => {
  const partage: Partage = { owners: [{ label: null, status: { code: "ready", label: "" }, resources: [ressource] }], eligible: [] };
  expect(cheminRessource(ressource)).toBe("/ressources/a%20b");
  expect(trouverRessource(partage, ["ressources", "a%20b"])?.proprietaire).toBe(partage.owners[0]);
  expect(trouverRessource(partage, ["ressources"])).toBeUndefined();
  expect(trouverRessource(partage, ["ressources", "autre"])).toBeUndefined();
});
