// SPDX-License-Identifier: AGPL-3.0-only
import { renderToStaticMarkup } from "react-dom/server";
import { expect, test } from "vitest";
import type { Compte, Etat } from "../api/etat.ts";
import { Jetons } from "./jetons.tsx";

const compte = (champs: Partial<Compte> = {}): Compte => ({
  password_managed: false,
  config_managed: false,
  minimum_password_length: 12,
  recovery: null,
  identity: null,
  require_local_proof: true,
  can_submit_change: true,
  can_start_totp: true,
  api_tokens: [
    { id: "a1", name: "Tableau", created_at: 1_800_000_000, expires_at: null, last_used_at: null },
    { id: "b2", name: "Ancien", created_at: 1_600_000_000, expires_at: 1_600_000_100, last_used_at: null },
  ],
  ...champs,
});
// La liste ne lit rien d’autre de l’état : seules les fenêtres s’en servent.
const rendre = (c: Compte) => renderToStaticMarkup(<Jetons etat={{} as Etat} compte={c} />);

test("chaque jeton est listé avec sa révocation, et l’expiré est signalé", () => {
  const page = rendre(compte());
  expect(page).toContain("Créer un jeton");
  expect(page).toContain('aria-label="Révoquer Tableau"');
  expect(page).toContain('aria-label="Révoquer Ancien"');
  expect(page.match(/Expiré/g)).toHaveLength(1);
});

test("sans identité confirmée, les jetons se lisent mais ne changent pas", () => {
  const page = rendre(compte({ can_submit_change: false }));
  expect(page).toContain("Tableau");
  expect(page).toContain("Confirmez d’abord votre identité.");
  expect(page).not.toContain("<button");
});
