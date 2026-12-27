// SPDX-License-Identifier: AGPL-3.0-only
import { renderToStaticMarkup } from "react-dom/server";
import { expect, test } from "vitest";
import type { PageEnregistree } from "../calendrier.ts";
import { ListePages } from "./pages.tsx";

const pages: PageEnregistree[] = [
  { id: "accueil", name: "Accueil", url: "https://resto.example.org/accueil", color: "sage" },
  { id: "midi", name: "Menu du midi", url: "https://resto.example.org/midi", color: "ochre" },
];
const rendre = (texte = "", ou: ((id: string) => string) | null = (id) => (id === "midi" ? "Salle, du lundi au samedi" : "Nulle part pour l’instant")) =>
  renderToStaticMarkup(<ListePages pages={pages} texte={texte} ou={ou} ouvrir={() => {}} toutAfficher={() => {}} />);

test("chaque page se lit avec son lien et les écrans où elle s’affiche", () => {
  const rendu = rendre();
  expect(rendu).toContain("resto.example.org/midi");
  expect(rendu).toContain("Salle, du lundi au samedi");
  expect(rendu).toContain('aria-label="Modifier Menu du midi"');
  expect(rendu).toContain("2 pages");
});

test("la recherche regarde le nom et le lien", () => {
  expect(rendre("midi")).not.toContain("Modifier Accueil");
  expect(rendre("resto")).toContain("Modifier Accueil");
  expect(rendre("zzz")).toContain("Aucune page ne correspond");
});

test("tant que le programme n’est pas lu, rien n’est affirmé", () => {
  expect(rendre("", null)).not.toContain("Nulle part");
});
