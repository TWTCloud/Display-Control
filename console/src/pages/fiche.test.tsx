// SPDX-License-Identifier: AGPL-3.0-only
import { renderToStaticMarkup } from "react-dom/server";
import { expect, test } from "vitest";
import type { Etat } from "../api/etat.ts";
import type { PageEnregistree, Programme } from "../calendrier.ts";
import type { Ecran } from "../ecrans.ts";
import { ChangeeALaMain, Fiche, ProgrammeDuJour } from "./fiche.tsx";

const ecran = (adresse: string): Ecran => ({
  id: "1",
  label: "Hall",
  output: "HDMI-1",
  transport: "lan",
  kind: "Écran du réseau local",
  agent_url: "https://192.0.2.11:8765",
  status: { code: "on", label: "", detail: "" },
  link: "",
  render: null,
  refresh_result: null,
  url: adresse,
  input_url: adresse,
  restore_pending: false,
  navigate: true,
  refresh: false,
  refresh_disabled: false,
  power: null,
  update_channel: null,
  revoke: null,
});

const pages: PageEnregistree[] = [
  { id: "accueil", name: "Accueil", url: "https://resto.example.org/accueil", color: "sage" },
  { id: "midi", name: "Menu du midi", url: "https://resto.example.org/midi", color: "ochre" },
];
// La fiche ne lit rien d’autre de l’état.
const etat = { displays: [], saved_pages: pages } as unknown as Etat;

const programme = (champs: Partial<Programme> = {}): Programme => ({
  id: "1",
  switches_off: true,
  usual: { id: "accueil", url: "https://resto.example.org/accueil" },
  now: { page: { id: "midi", url: "" }, off: false, source: "slot", slot: "c1", until: "2027-01-13T14:30", then: { id: "accueil", url: "" } },
  slots: [{ id: "c1", page: "midi", pages: [], off: false, weekdays: [3], first: "2027-01-04", last: null, start: "11:30", end: "14:30" }],
  runs: [{ slot: "c1", start: "2027-01-13T11:30", end: "2027-01-13T14:30" }],
  refreshes: [],
  ...champs,
});
const duJour = (champs: Partial<Programme>, maintenant: string) => renderToStaticMarkup(<ProgrammeDuJour programme={programme(champs)} pages={pages} maintenant={maintenant} changerHabituelle={() => {}} />);

test("une page enregistrée porte son nom sur la fiche", () => {
  expect(renderToStaticMarkup(<Fiche etat={etat} e={ecran("https://resto.example.org/midi")} />)).toContain("Menu du midi");
});

test("le programme du jour dit ce qui est terminé et ce qui est en cours", () => {
  const pendant = duJour({}, "2027-01-13T13:10");
  expect(pendant.match(/En ce moment/g)).toHaveLength(1);
  expect(pendant.match(/terminé/g)).toHaveLength(1);
  expect(pendant).toContain("Page habituelle");
  expect(pendant).toContain("/calendrier/ecran/1");
});

test("une page changée à la main suspend le programme, jusqu’à une heure connue", () => {
  const main = duJour({ now: { page: { id: null, url: "https://resto.example.org/prive" }, off: false, source: "manual", slot: "c1", until: "2027-01-13T14:30", then: { id: "accueil", url: "" } } }, "2027-01-13T13:10");
  expect(main).toContain("suspendu par votre changement");
  expect(main).not.toContain("En ce moment");
});

test("la fiche dit ce qui se passe après un écran éteint ou rallumé à la main", () => {
  const nuit = { id: "nuit", page: null, pages: [], off: true, weekdays: [3], first: "2027-01-04", last: null, start: "23:00", end: "07:00" };
  const main = (now: Partial<Programme["now"]>) =>
    renderToStaticMarkup(<ChangeeALaMain programme={programme({ slots: [...programme().slots, nuit], now: { ...programme().now, source: "manual", ...now } })} pages={pages} maintenant="2027-01-13T13:10" />);
  const eteint = main({ off: true });
  expect(eteint).toContain("Écran éteint à la main");
  expect(eteint).toContain("L’écran reste éteint jusqu’à 14:30, puis suit de nouveau son programme.");
  const rallume = main({ slot: "nuit", until: "2027-01-14T07:00" });
  expect(rallume).toContain("Écran rallumé à la main");
  expect(rallume).toContain("reste affichée jusqu’à 7:00 demain");
  const memePage = main({ slot: "nuit", until: "2027-01-14T07:00", then: { id: "midi", url: "" } });
  expect(memePage).toContain("L’écran reste allumé jusqu’à 7:00 demain, puis suit de nouveau son programme.");
  expect(memePage).not.toContain("prend le relais");
  expect(main({ then: { id: null, url: "", turns: 3 } })).toContain("puis 3 pages s’affichent à tour de rôle.");
  const avantLaNuit = main({ until: "2027-01-13T23:00", then: { id: null, url: "", off: true } });
  expect(avantLaNuit).toContain("reste affichée jusqu’à 23:00, puis l’écran s’éteint.");
});

test("sans créneau, la fiche propose seulement de programmer", () => {
  const vide = duJour({ slots: [], runs: [] }, "2027-01-13T13:10");
  expect(vide).toContain("Rien n’est programmé");
  expect(vide).not.toContain("Page habituelle");
});

test("seule une page web annoncée par l’agent devient un lien, l’adresse reste lisible", () => {
  for (const adresse of ["https://menu.example.com/a", "HTTP://192.0.2.10/"]) {
    expect(renderToStaticMarkup(<Fiche etat={etat} e={ecran(adresse)} />)).toContain(`href="${adresse}"`);
  }
  for (const adresse of ["vscode://file/a", "javascript:alert(1)", " https://menu.example.com/", "file:///a", "//menu.example.com"]) {
    const page = renderToStaticMarkup(<Fiche etat={etat} e={ecran(adresse)} />);
    expect(page).not.toContain(`href="${adresse}"`);
    expect(page).toContain(`>${adresse}</span>`);
  }
});
