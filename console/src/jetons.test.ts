// SPDX-License-Identifier: AGPL-3.0-only
import { afterEach, expect, test } from "vitest";
import { aujourdhui, decrire, estExpire, finDeJournee, type JetonApi } from "./jetons.ts";
import { choisirLangue } from "./langue.ts";

const midi = (jour: number) => new Date(2027, 0, jour, 12).getTime() / 1000;
const jeton = (champs: Partial<JetonApi> = {}): JetonApi => ({ id: "1", name: "Tableau", created_at: midi(4), expires_at: null, last_used_at: null, ...champs });

afterEach(() => choisirLangue("fr"));

test("la date de fin couvre toute la journée choisie", () => {
  const fin = new Date(Number(finDeJournee("2027-01-31")) * 1000);
  expect([fin.getFullYear(), fin.getMonth(), fin.getDate(), fin.getHours(), fin.getMinutes(), fin.getSeconds()]).toEqual([2027, 0, 31, 23, 59, 59]);
  expect(finDeJournee("")).toBe("");
});

test("le jour d’aujourd’hui s’écrit comme dans un champ de date", () => {
  expect(aujourdhui(new Date(2027, 0, 4, 23, 30))).toBe("2027-01-04");
});

test("un jeton se termine à sa date de fin", () => {
  const limite = jeton({ expires_at: midi(5) });
  expect(estExpire(limite, midi(5) * 1000 - 1)).toBe(false);
  expect(estExpire(limite, midi(5) * 1000)).toBe(true);
  expect(estExpire(jeton(), midi(5) * 1000)).toBe(false);
});

test("un jeton est décrit dans la langue du contrôleur", () => {
  const avant = midi(4) * 1000;
  expect(decrire(jeton(), avant)).toMatch(/^Créé le 4 janv\. 2027 · jamais utilisé · sans date de fin$/);
  const limite = jeton({ last_used_at: midi(5), expires_at: midi(6) });
  expect(decrire(limite, avant)).toMatch(/dernière utilisation le 5 janv\. 2027.+ · valable jusqu’au 6 janv\. 2027$/);
  expect(decrire(limite, midi(7) * 1000)).toContain("terminé le 6 janv. 2027");
  choisirLangue("en");
  expect(decrire(jeton(), avant)).toBe("Created on 4 Jan 2027 · never used · no end date");
});
