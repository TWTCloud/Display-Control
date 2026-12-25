// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "vitest";
import { aVerifier, completer, correspond, estAdresse, tonDe, trier, type Ecran } from "./ecrans.ts";

const ecran = (label: string, code: Ecran["status"]["code"]): Ecran => ({
  id: label,
  label,
  output: "HDMI-1",
  transport: "remote",
  kind: "Écran distant",
  agent_url: "",
  status: { code, label: "", detail: "" },
  link: "",
  render: null,
  refresh_result: null,
  url: "",
  input_url: "",
  restore_pending: false,
  navigate: true,
  refresh: true,
  refresh_disabled: false,
  power: null,
  update_channel: null,
  revoke: null,
});

test("chaque état du contrôleur a son ton, et seul un écran joint est vert", () => {
  const tons = (["restore", "offline", "waiting", "off", "on", "error", "online"] as const).map((code) => [code, tonDe(ecran("", code)), aVerifier(ecran("", code))]);
  expect(tons).toEqual([
    ["restore", "warning", true],
    ["offline", "error", true],
    ["waiting", "neutral", false],
    ["off", "neutral", false],
    ["on", "neutral", false],
    ["error", "warning", true],
    ["online", "success", false],
  ]);
});

test("les écrans à vérifier passent devant, sans changer l’ordre reçu", () => {
  const recus = [ecran("Accueil", "online"), ecran("Bar", "offline"), ecran("Cour", "on"), ecran("Dépôt", "error"), ecran("Étage", "restore")];
  expect(trier(recus).map((e) => e.label)).toEqual(["Bar", "Dépôt", "Étage", "Accueil", "Cour"]);
  expect(recus[0]?.label).toBe("Accueil");
});

test("la recherche ignore les accents, l’ordre des mots et le type d’apostrophe", () => {
  expect(correspond("Écran de l’entrée menu.example.com", "entree ECRAN")).toBe(true);
  expect(correspond("Écran de l’entrée", "l'entree")).toBe(true);
  expect(correspond("Écran de l’entrée", "sortie")).toBe(false);
  expect(correspond("Écran", "  ")).toBe(true);
});

test("une adresse sans protocole est complétée, le reste est laissé au contrôleur", () => {
  expect(completer(" menu.example.com/a ")).toBe("https://menu.example.com/a");
  expect(completer("192.0.2.10:8080/a")).toBe("https://192.0.2.10:8080/a");
  expect(completer("localhost:8080")).toBe("https://localhost:8080");
  expect(completer("http://menu.example.com")).toBe("http://menu.example.com");
  expect(completer("ftp://menu.example.com")).toBe("ftp://menu.example.com");
  expect(completer("  ")).toBe("");
});

test("une saisie qui n’est pas une adresse est refusée avant l’envoi", () => {
  for (const saisie of ["menu.example.com/a b", "écran.example", "192.0.2.10:8080", "http://localhost"]) expect(estAdresse(completer(saisie)), saisie).toBe(true);
  for (const saisie of ["mon écran", "192.0.2.10:99999", "https://"]) expect(estAdresse(completer(saisie)), saisie).toBe(false);
});
