// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Le programme des écrans, tel que le contrôleur le calcule : `rust/src/web/schedules.rs`.
 * Les heures sont déjà celles du fuseau choisi. Rien ici ne les convertit : le navigateur peut être ailleurs.
 */
import { adresseCourte } from "./ecrans.ts";
import { t } from "./langue.ts";

export const COULEURS = ["sage", "ochre", "violet", "brown", "olive", "raspberry", "mauve"] as const;
export type Couleur = (typeof COULEURS)[number];

export interface PageEnregistree {
  id: string;
  name: string;
  url: string;
  color: Couleur;
}

/** `id` est `null` pour une adresse sans page enregistrée. `url` est vide quand aucune page n’est choisie. */
export interface PageVue {
  id: string | null;
  url: string;
  /** L’écran est éteint : il ne montre aucune page. */
  off?: boolean;
  /** Combien de pages alternent. Celle du moment change trop vite pour être nommée. */
  turns?: number;
}

export const ETEINT: PageVue = { id: null, url: "", off: true };

export interface Jours {
  /** 1 pour lundi. Vide pour un seul jour, `first`. */
  weekdays: number[];
  first: string;
  last: string | null;
}

/** Le tour d’une page, quand plusieurs alternent. */
export interface Tour {
  page: string;
  seconds: number;
}

export interface Creneau extends Jours {
  id: string;
  /** `null` pour la page habituelle. */
  page: string | null;
  /** Celles qui alternent, dans l’ordre. Vide pour une seule page. */
  pages: Tour[];
  /** L’écran s’éteint, puis se rallume à la fin. */
  off: boolean;
  start: string;
  end: string;
}

/** Une fois où un créneau est suivi : `2027-01-15T18:30`. */
export interface Passage {
  slot: string;
  start: string;
  end: string;
}

export interface Rafraichissement extends Jours {
  id: string;
  time: string;
  at: string[];
}

export interface Programme {
  id: string;
  /** Vrai si TWT Cast peut l’éteindre et le rallumer. */
  switches_off: boolean;
  usual: PageVue;
  now: {
    /** Celle qu’il garde pendant qu’il est éteint. */
    page: PageVue;
    off: boolean;
    source: "manual" | "slot" | "usual";
    slot: string | null;
    /** `null` quand plus rien n’est prévu, ou qu’il ne se rallumera pas seul. */
    until: string | null;
    then: PageVue | null;
  };
  slots: Creneau[];
  runs: Passage[];
  refreshes: Rafraichissement[];
}

export interface Programmes {
  time_zone: string;
  now: string;
  displays: Programme[];
}

/* --------------------------------------------------------------------------- Dates */

/** Midi en temps universel : aucun changement d’heure ne fait glisser le jour. */
const enDate = (jour: string) => new Date(`${jour}T12:00:00Z`);
const enJour = (date: Date) => date.toISOString().slice(0, 10);

export function ajouterJours(jour: string, nombre: number): string {
  const date = enDate(jour);
  date.setUTCDate(date.getUTCDate() + nombre);
  return enJour(date);
}

/** 1 pour lundi, 7 pour dimanche. */
export const rangDuJour = (jour: string): number => enDate(jour).getUTCDay() || 7;

export const lundiDe = (jour: string): string => ajouterJours(jour, 1 - rangDuJour(jour));

export const joursDeLaSemaine = (lundi: string): string[] => Array.from({ length: 7 }, (_, i) => ajouterJours(lundi, i));

const ecrire = (options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(t("fr-FR", "en-GB"), { timeZone: "UTC", ...options });

const FORMATS = {
  court: { weekday: "short", day: "numeric" },
  sansJour: { day: "numeric", month: "long", year: "numeric" },
  long: { weekday: "long", day: "numeric", month: "long" },
  complet: { weekday: "long", day: "numeric", month: "long", year: "numeric" },
} as const;

export function libelleJour(jour: string, format: keyof typeof FORMATS): string {
  const texte = ecrire(FORMATS[format])
    .format(enDate(jour))
    .replace(/(^|\s)1(?= \p{L})/u, t("$11er", "$11"));
  return format === "complet" ? texte.charAt(0).toUpperCase() + texte.slice(1) : texte;
}

export const libelleSemaine = (lundi: string): string =>
  ecrire(FORMATS.sansJour)
    .formatRange(enDate(lundi), enDate(ajouterJours(lundi, 6)))
    .replace(/\s*–\s*/, " – ");

/** `1` donne « lundi ». Le 4 janvier 2027 est un lundi. */
export const nomDuJour = (rang: number, format: "long" | "short" = "long"): string =>
  ecrire({ weekday: format })
    .format(enDate(ajouterJours("2027-01-04", rang - 1)))
    .replace(".", "");

export const libelleFuseau = (fuseau: string): string => {
  const ville = fuseau.split("/").slice(1).at(-1)?.replaceAll("_", " ");
  return ville ? t(`Heure de ${ville}`, `${ville} time`) : t("Heure universelle (UTC)", "Universal time (UTC)");
};

/* -------------------------------------------------------------------------- Heures */

const JOURNEE = 24 * 60;

/** « 09:05 » s’écrit « 9:05 ». */
export const heure = (valeur: string): string => valeur.slice(-5).replace(/^0/, "");

export const enMinutes = (valeur: string): number => {
  const [heures = 0, minutes = 0] = valeur.slice(-5).split(":").map(Number);
  return heures * 60 + minutes;
};

export const depuisMinutes = (minutes: number): string => {
  const dansLaJournee = minutes % JOURNEE;
  return [Math.floor(dansLaJournee / 60), dansLaJournee % 60].map((n) => String(n).padStart(2, "0")).join(":");
};

export const jourDe = (instant: string): string => instant.slice(0, 10);

/** Après « Menu du midi » : « jusqu’à 14:30 », « jusqu’à 7:00 demain », « jusqu’au vendredi 15 janvier à 18:30 ». */
export function jusqua(instant: string, maintenant: string): string {
  const [jour, fin] = [jourDe(instant), heure(instant)];
  if (jour === jourDe(maintenant)) return t(`jusqu’à ${fin}`, `until ${fin}`);
  if (jour !== ajouterJours(jourDe(maintenant), 1)) return t(`jusqu’au ${libelleJour(jour, "long")} à ${fin}`, `until ${libelleJour(jour, "long")} at ${fin}`);
  return enMinutes(instant) === 0 ? t("jusqu’à minuit", "until midnight") : t(`jusqu’à ${fin} demain`, `until ${fin} tomorrow`);
}

/* ------------------------------------------------------------------------ Créneaux */

export const estUnique = (jours: Pick<Jours, "weekdays">): boolean => jours.weekdays.length === 0;

const enumerer = (mots: string[]): string => new Intl.ListFormat(t("fr-FR", "en-GB")).format(mots);

/** « du lundi au samedi », « chaque mercredi », « le vendredi 15 janvier ». */
export function enMots(jours: Pick<Jours, "weekdays" | "first">): string {
  if (estUnique(jours)) return t(`le ${libelleJour(jours.first, "long")}`, `on ${libelleJour(jours.first, "long")}`);
  const rangs = jours.weekdays;
  const [premier = 1] = rangs;
  const dernier = rangs.at(-1) ?? premier;
  if (rangs.length === 7) return t("tous les jours", "every day");
  if (rangs.length === 1) return t(`chaque ${nomDuJour(premier)}`, `every ${nomDuJour(premier)}`);
  if (rangs.length > 2 && dernier - premier === rangs.length - 1)
    return t(`du ${nomDuJour(premier)} au ${nomDuJour(dernier)}`, `${nomDuJour(premier)} to ${nomDuJour(dernier)}`);
  return enumerer(rangs.map((rang) => t(`le ${nomDuJour(rang)}`, nomDuJour(rang))));
}

/** « de 11:30 à 14:30 ». */
export const plage = (debut: string, fin: string): string => t(`de ${heure(debut)} à ${heure(fin)}`, `from ${heure(debut)} to ${heure(fin)}`);

/** La partie d’un passage qui tombe un jour donné, en minutes depuis minuit. */
export interface Morceau {
  creneau: Creneau;
  passage: Passage;
  debut: number;
  fin: number;
  heures: string;
}

export function morceaux(programme: Programme, jour: string): Morceau[] {
  return programme.runs.flatMap((passage) => {
    const debut = jourDe(passage.start) < jour ? 0 : enMinutes(passage.start);
    const fin = jourDe(passage.end) > jour ? JOURNEE : enMinutes(passage.end);
    const creneau = programme.slots.find((c) => c.id === passage.slot);
    if (!creneau || jourDe(passage.start) > jour || jourDe(passage.end) < jour || fin <= debut) return [];
    const heures = jourDe(passage.start) < jour ? t(`jusqu’à ${heure(passage.end)}`, `until ${heure(passage.end)}`) : `${heure(passage.start)} – ${heure(passage.end)}`;
    return [{ creneau, passage, debut, fin, heures }];
  });
}

/** La page habituelle, entre deux créneaux. */
export interface Libre {
  creneau: null;
  debut: number;
  fin: number;
}

/** Toute la journée, page habituelle comprise. */
export function suite(programme: Programme, jour: string): (Morceau | Libre)[] {
  const parties: (Morceau | Libre)[] = [];
  let libre = 0;
  for (const morceau of morceaux(programme, jour)) {
    if (morceau.debut > libre) parties.push({ creneau: null, debut: libre, fin: morceau.debut });
    parties.push(morceau);
    libre = Math.max(libre, morceau.fin);
  }
  if (libre < JOURNEE) parties.push({ creneau: null, debut: libre, fin: JOURNEE });
  return parties;
}

/** Deux heures libres autour d’une heure donnée, sans déborder sur les créneaux voisins. */
export function plageLibre(programme: Programme, jour: string, minute: number): Pick<Libre, "debut" | "fin"> | undefined {
  const libre = suite(programme, jour).find((partie) => partie.creneau === null && partie.debut <= minute && minute < partie.fin);
  if (!libre) return undefined;
  const debut = Math.max(libre.debut, Math.floor(minute / 30) * 30);
  return { debut, fin: Math.min(debut + 120, libre.fin) };
}

export const plageDe = ({ debut, fin }: Pick<Morceau, "debut" | "fin">): string => `${heure(depuisMinutes(debut))} – ${heure(depuisMinutes(fin))}`;

/* --------------------------------------------------------------------------- Pages */

/** La page d’un créneau, habituelle ou enregistrée. */
export function adresseDePage(creneau: Pick<Creneau, "page" | "pages" | "off">, programme: Programme, pages: readonly PageEnregistree[]): PageVue {
  if (creneau.off) return ETEINT;
  if (creneau.pages.length > 0) return enAlternance(creneau.pages);
  if (creneau.page === null) return programme.usual;
  return { id: creneau.page, url: pages.find((page) => page.id === creneau.page)?.url ?? "" };
}

export const pageDe = (vue: PageVue, pages: readonly PageEnregistree[]): PageEnregistree | undefined => pages.find((page) => page.id === vue.id);

export const enAlternance = (tours: readonly Tour[]): PageVue => ({ id: null, url: "", turns: tours.length });

export function nomDePageVue(vue: PageVue, pages: readonly PageEnregistree[]): string {
  if (vue.off) return t("Écran éteint", "Display off");
  if (vue.turns) return t(`${vue.turns} pages en alternance`, `${vue.turns} pages taking turns`);
  return pageDe(vue, pages)?.name ?? (adresseCourte(vue.url) || t("Aucune page choisie", "No page chosen"));
}

/** Le nom d’un créneau, quel que soit l’écran : la page habituelle n’y est pas la même. */
export function nomDuCreneau(creneau: Pick<Creneau, "page" | "pages" | "off">, pages: readonly PageEnregistree[]): string {
  if (creneau.off) return nomDePageVue(ETEINT, pages);
  if (creneau.pages.length > 0) return nomDePageVue(enAlternance(creneau.pages), pages);
  return pages.find((page) => page.id === creneau.page)?.name ?? t("Page habituelle", "Usual page");
}

export const montre = (creneau: Pick<Creneau, "page" | "pages">, id: string): boolean => creneau.page === id || creneau.pages.some((tour) => tour.page === id);

/** Ce que quelqu’un a changé à la main. `null` quand l’écran suit son programme. */
export function aLaMain({ now, slots }: Pick<Programme, "now" | "slots">): "page" | "eteint" | "rallume" | null {
  if (now.source !== "manual") return null;
  const prevuEteint = slots.some((creneau) => creneau.id === now.slot && creneau.off);
  if (now.off === prevuEteint) return "page";
  return now.off ? "eteint" : "rallume";
}

/** La page enregistrée qui a cette adresse. */
export const pageA = (url: string, pages: readonly PageEnregistree[]): PageEnregistree | undefined => pages.find((page) => page.url === url);

/** Où une page s’affiche, en une ligne : « Page habituelle de Vitrine · Salle, du lundi au samedi ». */
export function ouSAffiche(id: string, programmes: readonly Programme[], noms: Record<string, string>): string {
  const nommer = (liste: readonly Programme[]) => enumerer(liste.map((p) => noms[p.id] ?? ""));
  const habituelles = programmes.filter((p) => p.usual.id === id);
  const prevues = programmes.filter((p) => p.slots.some((c) => montre(c, id)));
  const jours = new Set(prevues.flatMap((p) => p.slots.filter((c) => montre(c, id)).map(enMots)));
  const [unique] = jours;
  const parties = [
    ...(habituelles.length > 0 ? [t(`Page habituelle de ${nommer(habituelles)}`, `Usual page of ${nommer(habituelles)}`)] : []),
    ...(prevues.length > 0 ? [jours.size === 1 ? `${nommer(prevues)}, ${unique}` : nommer(prevues)] : []),
  ];
  return parties.join(" · ") || t("Nulle part pour l’instant", "Nowhere for now");
}

/* ------------------------------------------------------------------- Ajout, conflit */

export interface Horaires {
  weekdays: number[];
  first: string;
  /** Vide sans dernier jour. */
  last: string;
  start: string;
  end: string;
}

/** Ce qu’un ajout propose, d’après le jour affiché ou la plage que l’on vient de toucher, en minutes. */
export function proposer({ jour, plage }: { jour: string; plage?: { debut: number; fin: number } | undefined }, maintenant: string) {
  const aujourdhui = jourDe(maintenant);
  const auPlusTot = (date: string) => (date < aujourdhui ? aujourdhui : date);
  // La prochaine heure ronde, ou midi un autre jour.
  const debut = plage?.debut ?? (jour === aujourdhui ? Math.min(Math.floor(enMinutes(maintenant) / 60) + 1, 22) : 12) * 60;
  return {
    weekdays: [rangDuJour(jour)],
    // Le lundi, pour que le créneau se voie dans la semaine affichée quel que soit le jour choisi.
    first: auPlusTot(lundiDe(jour)),
    jour: auPlusTot(jour),
    start: depuisMinutes(debut),
    end: depuisMinutes(plage?.fin ?? debut + 120),
  };
}

/** Le jour où commence un passage, même quand il n’en reste que la fin, après minuit. */
export const jourDuPassage = ({ creneau, passage }: Pick<Morceau, "creneau" | "passage">): string => {
  const jour = jourDe(passage.start);
  return enMinutes(passage.start) < enMinutes(creneau.start) ? ajouterJours(jour, -1) : jour;
};

/** Les jours qu’un changement concerne, tels que le contrôleur les nomme. */
export type Portee = "day" | "following" | "always";

export interface ChoixPortee {
  portee: Portee;
  /** Le premier jour concerné. */
  jour: string;
  titre: string;
  texte: string;
}

export function portees(creneau: Creneau, jour: string, aujourdhui: string): ChoixPortee[] {
  const depart = jour < aujourdhui ? aujourdhui : jour;
  const [ceJour, repete] = [libelleJour(jour, "long"), !estUnique(creneau)];
  return [
    ...(repete && jour === depart
      ? [{ portee: "day" as const, jour, titre: t(`Seulement le ${ceJour}`, `Only on ${ceJour}`), texte: t("Pour un jour férié, une fermeture, un menu spécial.", "For a public holiday, a closure, a special menu.") }]
      : []),
    ...(repete && creneau.first < depart && (creneau.last === null || depart <= creneau.last)
      ? [{
          portee: "following" as const,
          jour: depart,
          titre: jour === depart ? t(`À partir du ${ceJour}`, `From ${ceJour} on`) : t("À partir d’aujourd’hui", "From today on"),
          texte: t("Pour de nouveaux tarifs : les jours d’avant ne changent pas.", "For new prices: the days before do not change."),
        }]
      : []),
    { portee: "always", jour: creneau.first, titre: t("Toutes les semaines", "Every week"), texte: t("Pour corriger une erreur partout.", "To fix a mistake everywhere.") },
  ];
}

/** Une partie du programme d’un écran, sans les dates de la semaine affichée. */
export interface Extrait {
  slots: Creneau[];
  refreshes: Omit<Rafraichissement, "at">[];
}

export function lignesDe({ slots, refreshes }: Extrait, pages: readonly PageEnregistree[]): { id: string; titre: string; texte: string }[] {
  const enPhrase = (texte: string) => texte.charAt(0).toUpperCase() + texte.slice(1);
  return [
    ...slots.map((creneau) => ({
      id: creneau.id,
      titre: nomDuCreneau(creneau, pages),
      texte: enPhrase(`${enMots(creneau)}, ${plage(creneau.start, creneau.end)}`),
    })),
    ...refreshes.map((rafraichissement) => ({
      id: rafraichissement.id,
      titre: t("Rafraîchissement de la page", "Page refresh"),
      texte: enPhrase(`${enMots(rafraichissement)}, ${t(`à ${heure(rafraichissement.time)}`, `at ${heure(rafraichissement.time)}`)}`),
    })),
  ];
}

/** Ce qui borne une répétition, à la suite d’une phrase. Rien pour un seul jour. */
export const periode = ({ weekdays, first, last }: { weekdays: number[]; first: string; last: string | null }, aujourdhui: string): string =>
  [
    ...(weekdays.length > 0 && first > aujourdhui ? [t(` À partir du ${libelleJour(first, "sansJour")}.`, ` Starting ${libelleJour(first, "sansJour")}.`)] : []),
    ...(weekdays.length > 0 && last ? [t(` Jusqu’au ${libelleJour(last, "sansJour")}.`, ` Until ${libelleJour(last, "sansJour")}.`)] : []),
  ].join("");

const quandEnMots = (horaires: Horaires): string => {
  const { start, end } = horaires;
  return `${enMots(horaires)}, ${plage(start, end)}${enMinutes(end) <= enMinutes(start) ? t(" le lendemain", " the next day") : ""}`;
};

export const resumer = (page: string, ecran: string, horaires: Horaires, aujourdhui: string): string =>
  t(`« ${page} » s’affichera sur « ${ecran} » ${quandEnMots(horaires)}.`, `“${page}” will be shown on “${ecran}” ${quandEnMots(horaires)}.`) + periode(horaires, aujourdhui);

/** « 1 minute 30 secondes ». */
export const dureeEnMots = (secondes: number): string =>
  ([[Math.floor(secondes / 3600), "hour"], [Math.floor(secondes / 60) % 60, "minute"], [secondes % 60, "second"]] as const)
    .filter(([nombre]) => nombre > 0)
    .map(([nombre, unit]) => new Intl.NumberFormat(t("fr-FR", "en-GB"), { style: "unit", unit, unitDisplay: "long" }).format(nombre))
    .join(" ");

export function resumerAlternance(tours: readonly Tour[], ecran: string, horaires: Horaires, aujourdhui: string): string {
  const tour = dureeEnMots(tours.reduce((somme, { seconds }) => somme + seconds, 0));
  return (
    t(`${tours.length} pages alterneront sur « ${ecran} » ${quandEnMots(horaires)}. Le tour complet dure ${tour}.`, `${tours.length} pages will take turns on “${ecran}” ${quandEnMots(horaires)}. A full round lasts ${tour}.`) +
    periode(horaires, aujourdhui)
  );
}

export const resumerExtinction = (ecran: string, horaires: Horaires, aujourdhui: string): string =>
  t(`« ${ecran} » s’éteindra ${quandEnMots(horaires)}, puis se rallumera.`, `“${ecran}” will turn off ${quandEnMots(horaires)}, then back on.`) + periode(horaires, aujourdhui);

export function resumerRafraichissement(ecran: string, horaires: Omit<Horaires, "end">, aujourdhui: string): string {
  const [quand, a] = [enMots(horaires), heure(horaires.start)];
  return t(`« ${ecran} » rechargera sa page ${quand}, à ${a}.`, `“${ecran}” will reload its page ${quand}, at ${a}.`) + periode(horaires, aujourdhui);
}

/** Rendu avec le refus `slot_conflict` : la première fois où les deux créneaux se gênent. */
export interface Conflit {
  slot: Creneau;
  start: string;
  end: string;
  /** Les heures que le nouveau pourrait prendre sans gêner l’ancien. */
  move_to: [string, string] | null;
  /** Si l’ancien garde quelque chose avant, puis après. */
  before: boolean;
  after: boolean;
}

export interface Proposition {
  titre: string;
  texte: string;
  /** Les nouvelles heures du créneau à ajouter… */
  champs?: { start: string; end: string };
  /** … ou l’ancien créneau qui laisse sa place. */
  cede?: string;
}

export function propositions(conflit: Conflit, nouveau: Pick<Horaires, "weekdays" | "first" | "start" | "end">, nomNouveau: string, nomAncien: string): Proposition[] {
  const deplacer: Proposition[] = [];
  if (conflit.move_to) {
    const [start, end] = conflit.move_to;
    const apres = enMinutes(start) !== enMinutes(nouveau.start);
    deplacer.push({
      champs: { start, end },
      titre: apres ? t(`Commencer « ${nomNouveau} » à ${heure(start)}`, `Start “${nomNouveau}” at ${heure(start)}`) : t(`Terminer « ${nomNouveau} » à ${heure(end)}`, `End “${nomNouveau}” at ${heure(end)}`),
      texte: apres ? t(`Juste après « ${nomAncien} », qui ne change pas.`, `Right after “${nomAncien}”, which does not change.`) : t(`Juste avant « ${nomAncien} », qui ne change pas.`, `Right before “${nomAncien}”, which does not change.`),
    });
  }
  const { before, after } = conflit;
  const [debut, fin] = [heure(nouveau.start), heure(nouveau.end)];
  const ceder =
    before && after
      ? t(`Interrompre « ${nomAncien} » de ${debut} à ${fin}`, `Interrupt “${nomAncien}” from ${debut} to ${fin}`)
      : before
        ? t(`Terminer « ${nomAncien} » à ${debut}`, `End “${nomAncien}” at ${debut}`)
        : after
          ? t(`Commencer « ${nomAncien} » à ${fin}`, `Start “${nomAncien}” at ${fin}`)
          : t(`Remplacer « ${nomAncien} »`, `Replace “${nomAncien}”`);
  return [
    ...deplacer,
    {
      cede: conflit.slot.id,
      titre: `${ceder}, ${enMots(nouveau)}`,
      texte: t("Le reste du temps, il ne change pas.", "The rest of the time, it does not change."),
    },
  ];
}

interface Intervalle {
  debut: number;
  fin: number;
}

/** Les deux créneaux du conflit, en minutes depuis le minuit du jour où ils se gênent. */
export function comparer(ancien: Pick<Creneau, "start" | "end">, nouveau: Pick<Creneau, "start" | "end">, conflit: Pick<Conflit, "start" | "end">) {
  const instant = enMinutes(conflit.start);
  const placer = (debut: number, fin: string, avant: number): Intervalle => {
    const depart = debut <= avant ? debut : debut - JOURNEE;
    // Une fin égale au début veut dire vingt-quatre heures.
    return { debut: depart, fin: depart + ((enMinutes(fin) - debut + JOURNEE - 1) % JOURNEE) + 1 };
  };
  const [a, n] = [ancien, nouveau].map((c) => placer(enMinutes(c.start), c.end, instant)) as [Intervalle, Intervalle];
  const debut = Math.floor(Math.min(a.debut, n.debut) / 60 - 0.5) * 60;
  const fin = Math.ceil(Math.max(a.fin, n.fin) / 60 + 0.5) * 60;
  const pas = [60, 120, 180, 240, 360].find((p) => (fin - debut) / p <= 8) ?? 480;
  return { ancien: a, nouveau: n, commun: placer(instant, conflit.end, instant), regle: { debut, fin, pas } };
}

/** Où écrire dans un créneau sans que le bord du chevauchement traverse le texte : avant, pendant ou après, au plus large. */
export const placeDuTexte = ({ debut, fin }: Intervalle, commun: Intervalle): Intervalle =>
  [commun, { debut: commun.fin, fin }].reduce((large, zone) => (zone.fin - zone.debut > large.fin - large.debut ? zone : large), { debut, fin: commun.debut });
