// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "vitest";
import {
  ETEINT, aLaMain, adresseDePage, ajouterJours, comparer, enMots, jourDuPassage, joursDeLaSemaine, placeDuTexte, libelleFuseau, libelleJour, libelleSemaine, lignesDe, lundiDe, morceaux, nomDePageVue, ouSAffiche, jusqua, plageLibre, portees, proposer, propositions, resumer, resumerAlternance, resumerExtinction, resumerRafraichissement, suite,
  type Conflit, type Creneau, type Passage, type Programme,
} from "./calendrier.ts";

const LUNDI = "2027-01-11";

const creneau = (champs: Partial<Creneau> = {}): Creneau => ({ id: "midi", page: "p1", pages: [], off: false, weekdays: [1, 2, 3, 4, 5, 6], first: "2027-01-04", last: null, start: "11:30", end: "14:30", ...champs });
const programme = (champs: Partial<Programme> = {}): Programme => ({
  id: "salle",
  switches_off: true,
  usual: { id: null, url: "https://resto.example.org/accueil" },
  now: { page: { id: "p1", url: "https://resto.example.org/midi" }, off: false, source: "slot", slot: "midi", until: "2027-01-13T14:30", then: null },
  slots: [creneau()],
  runs: [],
  refreshes: [],
  ...champs,
});
const passage = (start: string, end: string, slot = "midi"): Passage => ({ slot, start, end });

test("une semaine commence le lundi, quel que soit le jour choisi", () => {
  expect(lundiDe("2027-01-11")).toBe(LUNDI);
  expect(lundiDe("2027-01-17")).toBe(LUNDI);
  expect(joursDeLaSemaine(LUNDI)).toEqual(["2027-01-11", "2027-01-12", "2027-01-13", "2027-01-14", "2027-01-15", "2027-01-16", "2027-01-17"]);
  // Le passage à l’heure d’été ne décale pas les jours.
  expect(ajouterJours("2027-03-27", 2)).toBe("2027-03-29");
});

test("les jours et les semaines s’écrivent en toutes lettres", () => {
  expect(libelleJour("2027-01-13", "court")).toBe("mer. 13");
  expect(libelleJour("2027-01-13", "long")).toBe("mercredi 13 janvier");
  expect(libelleJour("2027-01-13", "complet")).toBe("Mercredi 13 janvier 2027");
  expect(libelleJour("2027-02-01", "long")).toBe("lundi 1er février");
  expect(libelleSemaine(LUNDI)).toBe("11 – 17 janvier 2027");
  expect(libelleSemaine("2027-03-29")).toBe("29 mars – 4 avril 2027");
  expect(libelleFuseau("Europe/Paris")).toBe("Heure de Paris");
  expect(libelleFuseau("America/Port-au-Prince")).toBe("Heure de Port-au-Prince");
  expect(libelleFuseau("UTC")).toBe("Heure universelle (UTC)");
});

test("les jours d’un créneau se disent simplement", () => {
  expect(enMots(creneau())).toBe("du lundi au samedi");
  expect(enMots(creneau({ weekdays: [1, 2, 3, 4, 5, 6, 7] }))).toBe("tous les jours");
  expect(enMots(creneau({ weekdays: [3] }))).toBe("chaque mercredi");
  expect(enMots(creneau({ weekdays: [1, 2] }))).toBe("le lundi et le mardi");
  expect(enMots(creneau({ weekdays: [1, 3, 5] }))).toBe("le lundi, le mercredi et le vendredi");
  expect(enMots(creneau({ weekdays: [], first: "2027-01-15", last: "2027-01-15" }))).toBe("le vendredi 15 janvier");
});

test("un créneau qui passe minuit se dessine sur deux jours", () => {
  const soir = programme({ runs: [passage("2027-01-15T18:30", "2027-01-16T02:00")] });
  expect(morceaux(soir, "2027-01-15")).toMatchObject([{ debut: 1110, fin: 1440, heures: "18:30 – 2:00" }]);
  expect(morceaux(soir, "2027-01-16")).toMatchObject([{ debut: 0, fin: 120, heures: "jusqu’à 2:00" }]);
  expect(morceaux(soir, "2027-01-17")).toEqual([]);
});

test("un créneau de minuit à minuit remplit un jour, sans déborder", () => {
  const jour = programme({ runs: [passage("2027-01-15T00:00", "2027-01-16T00:00")] });
  expect(morceaux(jour, "2027-01-15")).toMatchObject([{ debut: 0, fin: 1440 }]);
  expect(morceaux(jour, "2027-01-16")).toEqual([]);
});

test("la fin d’un créneau se dit avec son jour quand il change", () => {
  const maintenant = "2027-01-13T13:10";
  expect(jusqua("2027-01-13T14:30", maintenant)).toBe("jusqu’à 14:30");
  expect(jusqua("2027-01-14T00:00", maintenant)).toBe("jusqu’à minuit");
  expect(jusqua("2027-01-14T07:00", maintenant)).toBe("jusqu’à 7:00 demain");
  expect(jusqua("2027-01-15T18:30", maintenant)).toBe("jusqu’au vendredi 15 janvier à 18:30");
});

test("la page habituelle remplit les trous de la journée", () => {
  const p = programme({ runs: [passage("2027-01-13T11:30", "2027-01-13T14:30"), passage("2027-01-13T14:30", "2027-01-13T17:00", "gouter")], slots: [creneau(), creneau({ id: "gouter" })] });
  expect(suite(p, "2027-01-13").map((m) => [m.creneau?.id ?? null, m.debut, m.fin])).toEqual([
    [null, 0, 690],
    ["midi", 690, 870],
    ["gouter", 870, 1020],
    [null, 1020, 1440],
  ]);
  expect(suite(p, "2027-01-14").map((m) => [m.debut, m.fin])).toEqual([[0, 1440]]);
});

test("une heure libre se propose sans déborder sur les créneaux voisins", () => {
  const p = programme({ runs: [passage("2027-01-13T11:30", "2027-01-13T14:30")] });
  expect(plageLibre(p, "2027-01-13", 8 * 60 + 40)).toEqual({ debut: 510, fin: 630 });
  expect(plageLibre(p, "2027-01-13", 10 * 60 + 40)).toEqual({ debut: 630, fin: 690 });
  expect(plageLibre(p, "2027-01-13", 23 * 60 + 10)).toEqual({ debut: 1380, fin: 1440 });
  expect(plageLibre(p, "2027-01-13", 12 * 60)).toBeUndefined();
});

test("une page se nomme, sinon son adresse la désigne", () => {
  const pages = [{ id: "p1", name: "Menu du midi", url: "https://resto.example.org/midi", color: "ochre" as const }];
  expect(nomDePageVue({ id: "p1", url: "https://resto.example.org/midi" }, pages)).toBe("Menu du midi");
  expect(nomDePageVue({ id: null, url: "https://resto.example.org/" }, pages)).toBe("resto.example.org");
  expect(nomDePageVue({ id: null, url: "" }, pages)).toBe("Aucune page choisie");
  expect(adresseDePage(creneau({ page: null }), programme(), pages)).toEqual({ id: null, url: "https://resto.example.org/accueil" });
  expect(adresseDePage(creneau(), programme(), pages)).toEqual({ id: "p1", url: "https://resto.example.org/midi" });
});

test("un écran éteint se nomme comme une page", () => {
  const nuit = creneau({ id: "nuit", page: null, off: true, weekdays: [1, 2, 3, 4, 5, 6, 7], start: "23:00", end: "07:00" });
  expect(adresseDePage(nuit, programme(), [])).toEqual(ETEINT);
  expect(nomDePageVue(ETEINT, [])).toBe("Écran éteint");
  expect(lignesDe({ slots: [nuit], refreshes: [] }, [])).toEqual([{ id: "nuit", titre: "Écran éteint", texte: "Tous les jours, de 23:00 à 7:00" }]);
  const horaires = { weekdays: nuit.weekdays, first: nuit.first, last: "", start: nuit.start, end: nuit.end };
  expect(resumerExtinction("Salle", horaires, "2027-01-13")).toBe("«\u00a0Salle\u00a0» s’éteindra tous les jours, de 23:00 à 7:00 le lendemain, puis se rallumera.");
});

test("des pages en alternance se nomment par leur nombre", () => {
  const soir = creneau({ id: "soir", page: null, pages: [{ page: "p1", seconds: 30 }, { page: "p2", seconds: 15 }, { page: "p3", seconds: 15 }], weekdays: [2, 3, 4, 5, 6], start: "17:30", end: "23:00" });
  const vue = adresseDePage(soir, programme(), []);
  expect(vue).toEqual({ id: null, url: "", turns: 3 });
  expect(nomDePageVue(vue, [])).toBe("3 pages en alternance");
  expect(lignesDe({ slots: [soir], refreshes: [] }, [])).toEqual([{ id: "soir", titre: "3 pages en alternance", texte: "Du mardi au samedi, de 17:30 à 23:00" }]);
  expect(ouSAffiche("p2", [programme({ slots: [creneau(), soir] })], { salle: "Salle" })).toBe("Salle, du mardi au samedi");
  const horaires = { weekdays: soir.weekdays, first: soir.first, last: "", start: soir.start, end: soir.end };
  expect(resumerAlternance(soir.pages, "Salle", horaires, "2027-01-13").replaceAll("\u00a0", " ")).toBe("3 pages alterneront sur « Salle » du mardi au samedi, de 17:30 à 23:00. Le tour complet dure 1 minute.");
  const [premiere] = soir.pages;
  expect(resumerAlternance([premiere!, { page: "p2", seconds: 60 }], "Salle", horaires, "2027-01-13").replaceAll("\u00a0", " ")).toContain("Le tour complet dure 1 minute 30 secondes.");
});

test("un changement à la main dit ce qui a changé", () => {
  const nuit = creneau({ id: "nuit", page: null, off: true });
  const main = (off: boolean, slot: string | null) => aLaMain(programme({ slots: [creneau(), nuit], now: { ...programme().now, source: "manual", off, slot } }));
  expect(main(false, "midi")).toBe("page");
  expect(main(true, "midi")).toBe("eteint");
  expect(main(true, null)).toBe("eteint");
  expect(main(false, "nuit")).toBe("rallume");
  // Une page envoyée la nuit ne rallume pas l’écran.
  expect(main(true, "nuit")).toBe("page");
  expect(aLaMain(programme())).toBeNull();
});

test("on voit où une page s’affiche avant de la changer", () => {
  const noms = { salle: "Salle", vitrine: "Vitrine" };
  const vitrine = programme({ id: "vitrine", usual: { id: "p1", url: "" }, slots: [] });
  expect(ouSAffiche("p1", [programme()], noms)).toBe("Salle, du lundi au samedi");
  expect(ouSAffiche("p1", [programme(), { ...programme(), id: "vitrine" }], noms)).toBe("Salle et Vitrine, du lundi au samedi");
  expect(ouSAffiche("p1", [vitrine], noms)).toBe("Page habituelle de Vitrine");
  expect(ouSAffiche("p1", [programme(), vitrine], noms)).toBe("Page habituelle de Vitrine · Salle, du lundi au samedi");
  expect(ouSAffiche("p2", [programme(), vitrine], noms)).toBe("Nulle part pour l’instant");
  // Des jours différents ne tiennent pas en une ligne : seuls les écrans restent.
  expect(ouSAffiche("p1", [programme({ slots: [creneau(), creneau({ weekdays: [7] })] })], noms)).toBe("Salle");
});

test("un ajout part de la semaine affichée : le créneau s’y voit aussitôt", () => {
  const maintenant = "2027-01-13T13:10";
  // Dimanche de la semaine suivante : un créneau du mercredi y commence dès ce mercredi-là.
  expect(proposer({ jour: "2027-01-24" }, maintenant)).toEqual({ weekdays: [7], first: "2027-01-18", jour: "2027-01-24", start: "12:00", end: "14:00" });
  expect(proposer({ jour: "2027-01-13" }, maintenant)).toEqual({ weekdays: [3], first: "2027-01-13", jour: "2027-01-13", start: "14:00", end: "16:00" });
  // Un jour déjà passé garde son jour de la semaine, mais rien ne commence avant aujourd’hui.
  expect(proposer({ jour: "2027-01-11", plage: { debut: 870, fin: 1440 } }, maintenant)).toEqual({ weekdays: [1], first: "2027-01-13", jour: "2027-01-13", start: "14:30", end: "00:00" });
  expect(proposer({ jour: "2027-01-13" }, "2027-01-13T23:10")).toMatchObject({ start: "22:00", end: "00:00" });
});

test("un passage se rattache au jour où son créneau commence", () => {
  const nuit = creneau({ start: "18:30", end: "02:00" });
  expect(jourDuPassage({ creneau: nuit, passage: passage("2027-01-15T18:30", "2027-01-16T02:00") })).toBe("2027-01-15");
  // Il n’en reste que la fin, après un créneau d’un seul jour.
  expect(jourDuPassage({ creneau: nuit, passage: passage("2027-01-16T01:00", "2027-01-16T02:00") })).toBe("2027-01-15");
  expect(jourDuPassage({ creneau: creneau(), passage: passage("2027-01-15T12:00", "2027-01-15T14:30") })).toBe("2027-01-15");
});

test("un créneau répété se modifie pour un jour, à partir d’un jour ou partout", () => {
  const choix = (jour: string, champs: Partial<Creneau> = {}) => portees(creneau(champs), jour, "2027-01-13").map(({ portee, jour, titre }) => [portee, jour, titre]);
  const partout = ["always", "2027-01-04", "Toutes les semaines"];
  expect(choix("2027-01-15")).toEqual([
    ["day", "2027-01-15", "Seulement le vendredi 15 janvier"],
    ["following", "2027-01-15", "À partir du vendredi 15 janvier"],
    partout,
  ]);
  // Le passé ne se réécrit pas.
  expect(choix("2027-01-12")).toEqual([["following", "2027-01-13", "À partir d’aujourd’hui"], partout]);
  // Rien n’existe avant ce jour-là : « à partir de » voudrait dire « partout ».
  expect(choix("2027-01-15", { first: "2027-01-15" }).map(([portee]) => portee)).toEqual(["day", "always"]);
  expect(choix("2027-01-12", { last: "2027-01-12" }).map(([portee]) => portee)).toEqual(["always"]);
  expect(choix("2027-01-15", { weekdays: [], first: "2027-01-15" }).map(([portee]) => portee)).toEqual(["always"]);
});

test("ce qui sera copié ou remplacé se lit ligne par ligne", () => {
  const pages = [{ id: "p1", name: "Menu du midi", url: "https://resto.example.org/midi", color: "ochre" as const }];
  const soiree = creneau({ id: "jazz", page: null, weekdays: [], first: "2027-01-22", start: "18:30", end: "02:00" });
  const rafraichissement = { id: "r1", weekdays: [1, 2, 3, 4, 5, 6, 7], first: "2027-01-04", last: null, time: "09:00" };
  expect(lignesDe({ slots: [creneau(), soiree], refreshes: [rafraichissement] }, pages)).toEqual([
    { id: "midi", titre: "Menu du midi", texte: "Du lundi au samedi, de 11:30 à 14:30" },
    { id: "jazz", titre: "Page habituelle", texte: "Le vendredi 22 janvier, de 18:30 à 2:00" },
    { id: "r1", titre: "Rafraîchissement de la page", texte: "Tous les jours, à 9:00" },
  ]);
});

test("un conflit propose de déplacer l’un ou l’autre créneau", () => {
  const nouveau = { weekdays: [3], first: LUNDI, last: null, start: "14:00", end: "17:30" };
  const conflit: Conflit = { slot: creneau(), start: "2027-01-13T14:00", end: "2027-01-13T14:30", move_to: ["14:30", "17:30"], before: true, after: false };
  const titres = (c: Conflit, n = nouveau) => propositions(c, n, "Goûter", "Menu du midi").map((p) => p.titre);
  expect(propositions(conflit, nouveau, "Goûter", "Menu du midi")).toEqual([
    { champs: { start: "14:30", end: "17:30" }, titre: "Commencer «\u00a0Goûter\u00a0» à 14:30", texte: "Juste après «\u00a0Menu du midi\u00a0», qui ne change pas." },
    { cede: "midi", titre: "Terminer «\u00a0Menu du midi\u00a0» à 14:00, chaque mercredi", texte: "Le reste du temps, il ne change pas." },
  ]);
  expect(titres({ ...conflit, move_to: ["10:00", "11:30"], before: false, after: true }, { ...nouveau, start: "10:00", end: "12:00" })).toEqual([
    "Terminer «\u00a0Goûter\u00a0» à 11:30",
    "Commencer «\u00a0Menu du midi\u00a0» à 12:00, chaque mercredi",
  ]);
  // Au milieu de l’autre : aucune heure libre à proposer.
  expect(titres({ ...conflit, move_to: null, after: true }, { ...nouveau, start: "12:00", end: "13:00" })).toEqual(["Interrompre «\u00a0Menu du midi\u00a0» de 12:00 à 13:00, chaque mercredi"]);
  expect(titres({ ...conflit, move_to: null, before: false })).toEqual(["Remplacer «\u00a0Menu du midi\u00a0», chaque mercredi"]);
});

test("deux créneaux se comparent sur la même règle, même après minuit", () => {
  const surMinuit = { start: "2027-01-14T01:00", end: "2027-01-14T02:00" };
  expect(comparer({ start: "22:00", end: "02:00" }, { start: "01:00", end: "05:00" }, surMinuit)).toEqual({
    ancien: { debut: -120, fin: 120 },
    nouveau: { debut: 60, fin: 300 },
    commun: { debut: 60, fin: 120 },
    regle: { debut: -180, fin: 360, pas: 120 },
  });
  // Début et fin égaux : vingt-quatre heures.
  expect(comparer({ start: "08:00", end: "08:00" }, { start: "10:00", end: "11:00" }, { start: "2027-01-14T10:00", end: "2027-01-14T11:00" }).ancien).toEqual({ debut: 480, fin: 1920 });
});

test("le résumé dit ce qui va se passer avant d’ajouter", () => {
  const horaires = { weekdays: [3], first: "2027-01-13", last: "", start: "18:30", end: "02:00" };
  expect(resumer("Goûter", "Salle", horaires, "2027-01-13")).toBe("«\u00a0Goûter\u00a0» s’affichera sur «\u00a0Salle\u00a0» chaque mercredi, de 18:30 à 2:00 le lendemain.");
  expect(resumer("Goûter", "Salle", { ...horaires, first: "2027-02-01", last: "2027-06-30", end: "20:00" }, "2027-01-13")).toBe(
    "«\u00a0Goûter\u00a0» s’affichera sur «\u00a0Salle\u00a0» chaque mercredi, de 18:30 à 20:00. À partir du 1er février 2027. Jusqu’au 30 juin 2027.",
  );
  expect(resumerRafraichissement("Salle", horaires, "2027-01-13")).toBe("«\u00a0Salle\u00a0» rechargera sa page chaque mercredi, à 18:30.");
  expect(resumer("Goûter", "Salle", { ...horaires, weekdays: [], end: "20:00" }, "2027-01-01")).toBe("«\u00a0Goûter\u00a0» s’affichera sur «\u00a0Salle\u00a0» le mercredi 13 janvier, de 18:30 à 20:00.");
});

test("le texte d’un créneau tient d’un seul côté du chevauchement", () => {
  const commun = { debut: 720, fin: 840 };
  // Le nouveau commence pendant l’ancien, finit pendant lui, l’entoure, puis tient dedans.
  expect(placeDuTexte({ debut: 720, fin: 1080 }, commun)).toEqual({ debut: 840, fin: 1080 });
  expect(placeDuTexte({ debut: 480, fin: 840 }, commun)).toEqual({ debut: 480, fin: 720 });
  expect(placeDuTexte({ debut: 660, fin: 1080 }, commun)).toEqual({ debut: 840, fin: 1080 });
  expect(placeDuTexte({ debut: 690, fin: 860 }, commun)).toEqual(commun);
  expect(placeDuTexte(commun, commun)).toEqual(commun);
});
