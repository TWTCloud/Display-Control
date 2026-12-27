// SPDX-License-Identifier: AGPL-3.0-only
import { renderToStaticMarkup } from "react-dom/server";
import { expect, test } from "vitest";
import type { PageEnregistree, Tour } from "../calendrier.ts";
import { useAlternance } from "./alternance.tsx";

const pages: PageEnregistree[] = [{ id: "midi", name: "Menu du midi", url: "https://resto.example.org/midi", color: "ochre" }];
const Champ = ({ tours }: { tours: readonly Tour[] }) => useAlternance(pages, tours).champ;
const avec = (remplies: number, vides = 0) =>
  renderToStaticMarkup(<Champ tours={[...Array(remplies).fill({ page: "midi", seconds: 30 }), ...Array(vides).fill({ page: "", seconds: 30 })]} />);

test("rien ne propose une vingt et unième page", () => {
  expect(avec(19)).toContain("Ajouter une page");
  expect(avec(19)).toContain("Enregistrez-la");
  expect(avec(20)).not.toContain("Ajouter une page");
  expect(avec(20)).not.toContain("Enregistrez-la");
  // Une ligne vide attend encore sa page.
  expect(avec(19, 1)).toContain("Enregistrez-la");
});
