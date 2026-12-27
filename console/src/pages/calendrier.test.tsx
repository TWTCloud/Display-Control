// SPDX-License-Identifier: AGPL-3.0-only
import { renderToStaticMarkup } from "react-dom/server";
import { expect, test } from "vitest";
import type { Creneau, PageEnregistree, Programme } from "../calendrier.ts";
import type { Ecran } from "../ecrans.ts";
import { EnCeMoment, ListeDuJour, RienDePrevu, Semaine } from "./calendrier.tsx";
import { Journee } from "./journee.tsx";

const LUNDI = "2027-01-11";
const MERCREDI = "2027-01-13";
const MAINTENANT = "2027-01-13T13:10";

const pages: PageEnregistree[] = [
  { id: "accueil", name: "Accueil", url: "https://resto.example.org/accueil", color: "sage" },
  { id: "midi", name: "Menu du midi", url: "https://resto.example.org/midi", color: "ochre" },
];
const midi: Creneau = { id: "c1", page: "midi", pages: [], off: false, weekdays: [1, 2, 3, 4, 5, 6], first: "2027-01-04", last: null, start: "11:30", end: "14:30" };
const programme = (champs: Partial<Programme> = {}): Programme => ({
  id: "salle",
  switches_off: true,
  usual: { id: "accueil", url: "https://resto.example.org/accueil" },
  now: { page: { id: "midi", url: "https://resto.example.org/midi" }, off: false, source: "slot", slot: "c1", until: "2027-01-13T14:30", then: { id: "accueil", url: "" } },
  slots: [midi],
  runs: [
    { slot: "c1", start: "2027-01-12T11:30", end: "2027-01-12T14:30" },
    { slot: "c1", start: "2027-01-13T11:30", end: "2027-01-13T14:30" },
  ],
  refreshes: [{ id: "r1", weekdays: [3], first: "2027-01-04", last: null, time: "09:00", at: ["2027-01-13T09:00"] }],
  ...champs,
});
const ecran = (champs: Partial<Ecran> = {}) => ({ id: "salle", label: "Salle", transport: "remote", status: { code: "online", label: "En ligne", detail: "" }, ...champs }) as Ecran;
const rien = () => {};
const compter = (texte: string, motif: RegExp) => texte.match(motif)?.length ?? 0;

test("la semaine montre chaque créneau à son heure, et celui en cours", () => {
  const rendu = renderToStaticMarkup(<Semaine programme={programme()} pages={pages} lundi={LUNDI} maintenant={MAINTENANT} ouvrir={rien} />);
  expect(compter(rendu, /class="creneau/g)).toBe(2);
  expect(rendu).toContain("--d:11.5;--f:14.5");
  expect(rendu).toContain("page-ochre");
  expect(compter(rendu, /En ce moment/g)).toBe(1);
  expect(rendu).toContain("9:00");
  expect(rendu).toContain("13:10");
});

test("une autre semaine n’a ni heure actuelle ni créneau en cours", () => {
  const ailleurs = programme({ runs: [{ slot: "c1", start: "2027-01-20T11:30", end: "2027-01-20T14:30" }] });
  const rendu = renderToStaticMarkup(<Semaine programme={ailleurs} pages={pages} lundi="2027-01-18" maintenant={MAINTENANT} ouvrir={rien} />);
  expect(rendu).toContain("Menu du midi");
  expect(rendu).not.toContain("En ce moment");
  expect(rendu).not.toContain("13:10");
});

test("une page changée à la main n’est pas annoncée comme le créneau prévu", () => {
  const main = programme({ now: { ...programme().now, page: { id: null, url: "https://resto.example.org/prive" }, source: "manual" } });
  expect(renderToStaticMarkup(<Semaine programme={main} pages={pages} lundi={LUNDI} maintenant={MAINTENANT} ouvrir={rien} />)).not.toContain("En ce moment");
  const bandeau = renderToStaticMarkup(<EnCeMoment programme={main} pages={pages} maintenant={MAINTENANT} />);
  expect(bandeau).toContain("resto.example.org/prive");
  expect(bandeau).toContain("changée à la main");
  expect(bandeau).toContain("jusqu’à 14:30");
});

const nuit: Creneau = { id: "nuit", page: null, pages: [], off: true, weekdays: [1, 2, 3, 4, 5, 6, 7], first: "2027-01-04", last: null, start: "23:00", end: "07:00" };

test("un écran éteint se reconnaît sans la couleur, et dit quand il se rallume", () => {
  const eteint = programme({
    slots: [midi, nuit],
    runs: [{ slot: "nuit", start: "2027-01-12T23:00", end: "2027-01-13T07:00" }],
    now: { ...programme().now, off: true, slot: "nuit", until: "2027-01-13T07:00" },
  });
  const rendu = renderToStaticMarkup(<Semaine programme={eteint} pages={pages} lundi={LUNDI} maintenant="2027-01-13T02:00" ouvrir={rien} />);
  expect(compter(rendu, /class="creneau eteint/g)).toBe(2);
  expect(rendu).toContain("<svg");
  expect(rendu).toContain("Écran éteint");
  const bandeau = renderToStaticMarkup(<EnCeMoment programme={eteint} pages={pages} maintenant="2027-01-13T02:00" />);
  expect(bandeau).toContain("Écran éteint");
  expect(bandeau).toContain("jusqu’à 7:00");
  expect(bandeau).not.toContain("Menu du midi");
});

test("des pages en alternance se reconnaissent sans la couleur", () => {
  const tour: Creneau = { ...midi, page: null, pages: [{ page: "accueil", seconds: 30 }, { page: "midi", seconds: 15 }] };
  const alterne = programme({ slots: [tour], now: { ...programme().now, page: { id: null, url: "", turns: 2 } } });
  const semaine = renderToStaticMarkup(<Semaine programme={alterne} pages={pages} lundi={LUNDI} maintenant={MAINTENANT} ouvrir={rien} />);
  expect(semaine).toContain("creneau alterne");
  expect(semaine).toMatch(/<svg[^>]*>.*<\/svg>2 pages en alternance/);
  expect(renderToStaticMarkup(<EnCeMoment programme={alterne} pages={pages} maintenant={MAINTENANT} />)).toContain("2 pages en alternance");
});

test("un écran éteint à la main ne promet pas de se rallumer", () => {
  const main = programme({ now: { ...programme().now, off: true, source: "manual", slot: null, until: null, then: null } });
  const bandeau = renderToStaticMarkup(<EnCeMoment programme={main} pages={pages} maintenant={MAINTENANT} />);
  expect(bandeau).toContain("Écran éteint");
  expect(bandeau).toContain("à la main");
  expect(bandeau).not.toContain("jusqu’à");
});

test("la liste d’un jour remplit les trous et place les rafraîchissements à leur heure", () => {
  const rendu = renderToStaticMarkup(<ListeDuJour programme={programme()} pages={pages} jour={MERCREDI} maintenant={MAINTENANT} ouvrir={rien} />);
  const heures = [...rendu.matchAll(/<time[^>]*>([^<]*)<\/time>/g)].map(([, heure]) => heure);
  expect(heures).toEqual(["0:00", "9:00", "11:30", "14:30"]);
  expect(compter(rendu, /Ajouter un créneau/g)).toBe(2);
  expect(rendu).toContain("Page rafraîchie");
});

test("la journée aligne les écrans et dit ce qui reste de la page habituelle", () => {
  const vide = programme({ id: "terrasse", slots: [], runs: [], refreshes: [] });
  const rendu = renderToStaticMarkup(
    <Journee ecrans={[ecran(), ecran({ id: "terrasse", label: "Terrasse" })]} programmes={[programme(), vide]} pages={pages} jour={MERCREDI} maintenant={MAINTENANT} ouvrir={rien} />,
  );
  expect(rendu).toContain('aria-label="Programme de Salle"');
  expect(rendu).toContain('aria-label="Programme de Terrasse"');
  expect(rendu).toContain("Accueil, toute la journée");
  expect(rendu).toContain("#/calendrier/ecran/salle");
});

test("un calendrier vide explique quoi faire, avec la page de l’écran", () => {
  const rendu = renderToStaticMarkup(<RienDePrevu ecran="Terrasse" programme={programme({ slots: [], runs: [] })} pages={pages} ajouter={rien} />);
  expect(rendu).toContain("Rien n’est programmé sur «\u00a0Terrasse\u00a0»");
  expect(rendu).toContain("«\u00a0Accueil\u00a0» toute la journée");
  const sansPage = renderToStaticMarkup(<RienDePrevu ecran="Terrasse" programme={programme({ slots: [], runs: [], usual: { id: null, url: "" } })} pages={pages} ajouter={rien} />);
  expect(sansPage).not.toContain("Aucune page choisie »");
});
