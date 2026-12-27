// SPDX-License-Identifier: AGPL-3.0-only
import { renderToStaticMarkup } from "react-dom/server";
import { expect, test } from "vitest";
import { ListeSessions, activite, nomAppareil, type Lecture, type SessionOuverte } from "./sessions.tsx";

const session = (change: Partial<SessionOuverte> = {}): SessionOuverte => ({
  reference: "a1",
  browser: "Firefox",
  system: "Linux",
  idle_seconds: 0,
  current: false,
  ...change,
});

const rendre = (lecture: Lecture, modifiable = true) =>
  renderToStaticMarkup(<ListeSessions lecture={lecture} modifiable={modifiable} reessayer={() => {}} choisir={() => {}} />);

test("la lecture en cours et son échec se disent, avec de quoi réessayer", () => {
  expect(rendre({ phase: "attente" })).toContain("Lecture des sessions…");
  const echec = rendre({ phase: "echec", message: "Le contrôleur ne répond pas." });
  expect(echec).toContain("Le contrôleur ne répond pas.");
  expect(echec).toContain("Réessayer");
});

test("une session seule est signalée, sans rien à fermer", () => {
  const page = rendre({ phase: "pret", sessions: [session({ current: true })] });
  expect(page).toContain("Firefox sur Linux");
  expect(page).toContain("Cette session");
  expect(page).toContain("Aucun autre appareil");
  expect(page).not.toContain("<button");
});

test("seules les autres sessions se ferment, une par une ou ensemble", () => {
  const sessions = [session({ current: true }), session({ reference: "b2", browser: "Safari", system: "iPhone" })];
  const page = rendre({ phase: "pret", sessions });
  expect(page).toContain('aria-label="Fermer la session : Safari sur iPhone"');
  expect(page).not.toContain("Fermer la session : Firefox");
  expect(page).toContain("Tout fermer…");

  const refusee = rendre({ phase: "pret", sessions }, false);
  expect(refusee).not.toContain("<button");
  expect(refusee).toContain("confirmez d’abord votre identité");
});

test("un appareil garde un nom quand son navigateur n’annonce rien", () => {
  expect(nomAppareil(session({ browser: "", system: "" }))).toBe("Appareil inconnu");
  expect(nomAppareil(session({ system: "" }))).toBe("Firefox");
});

test("la dernière activité s’arrondit à l’unité lisible", () => {
  const lisible = (secondes: number) => activite(secondes).replace(/\s/g, " ");
  expect(lisible(119)).toBe("Active à l’instant");
  expect(lisible(300)).toBe("Dernière activité il y a 5 minutes");
  expect(lisible(7_300)).toBe("Dernière activité il y a 2 heures");
  expect(lisible(3 * 86_400)).toBe("Dernière activité il y a 3 jours");
});
