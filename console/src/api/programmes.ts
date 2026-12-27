// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useSyncExternalStore } from "react";
import { jourDe, type Extrait, type Programmes } from "../calendrier.ts";
import { SessionTerminee, lire } from "./client.ts";

/** Des jours, d’un écran ou de tous. */
export interface Demande {
  /** Vide pour aujourd’hui, à l’heure du calendrier. */
  du: string;
  jours: number;
  ecran?: string | undefined;
}

interface Lecture {
  adresse: string;
  ecran: string | undefined;
  donnees: Programmes | null;
  refus: string | null;
}

const RIEN: Lecture = { adresse: "", ecran: undefined, donnees: null, refus: null };
/** L’heure avance et les créneaux commencent sans que personne ne touche à rien. */
const INTERVALLE = 15_000;

let lecture = RIEN;
let numero = 0;
const abonnes = new Set<() => void>();
const abonner = (prevenir: () => void) => {
  abonnes.add(prevenir);
  return () => abonnes.delete(prevenir);
};

async function charger(adresse: string, ecran: string | undefined, periodique: boolean) {
  const ceNumero = ++numero;
  let suivante: Lecture;
  try {
    suivante = { adresse, ecran, donnees: await lire<Programmes>(`${adresse}${periodique ? "&background=true" : ""}`), refus: null };
  } catch (erreur) {
    if (erreur instanceof SessionTerminee) return;
    // Une lecture périodique manquée laisse en place ce qui est affiché : la console signale déjà la coupure.
    if (periodique && lecture.adresse === adresse && lecture.donnees) return;
    suivante = { adresse, ecran, donnees: null, refus: (erreur as Error).message };
  }
  if (ceNumero !== numero || JSON.stringify(suivante) === JSON.stringify(lecture)) return;
  lecture = suivante;
  abonnes.forEach((prevenir) => prevenir());
}

let relecture = () => {};
/** À appeler après chaque changement : la page affichée montre aussitôt le nouveau programme. */
export const relireProgrammes = () => relecture();

const adresseDe = ({ du, jours, ecran }: Demande) => {
  const champs = new URLSearchParams({ from: du, days: String(jours), ...(ecran && { display: ecran }) });
  return `/app/api/schedule?${champs}`;
};

/** Ce qu’une copie ajouterait, et ce qu’elle remplacerait sur chaque écran. */
export interface Copie {
  /** Le premier jour copié vers un autre écran : jamais avant aujourd’hui. */
  first: string;
  program: Extrait;
  next_week: Extrait;
  displays: { id: string; replaced: Extrait; showable: boolean }[];
}

export const lireCopie = (ecran: string, lundi: string) => lire<Copie>(`/app/api/displays/${encodeURIComponent(ecran)}/copy?${new URLSearchParams({ from: lundi })}`);

const jourDuNavigateur = () => {
  const date = new Date();
  return new Date(date.getTime() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 10);
};

/**
 * `demander` reçoit le jour qu’il est, à l’heure du calendrier dès qu’elle est connue.
 * `attend` est vrai tant que les données sont celles d’une demande précédente : elles restent affichées, pour
 * que la page ne clignote pas en changeant de semaine.
 */
export function useProgrammes(demander: (aujourdhui: string) => Demande): { donnees: Programmes | null; refus: string | null; attend: boolean; reessayer: () => void } {
  const actuelle = useSyncExternalStore(abonner, () => lecture, () => lecture);
  const demande = demander(actuelle.donnees ? jourDe(actuelle.donnees.now) : jourDuNavigateur());
  const { ecran } = demande;
  const adresse = adresseDe(demande);
  // Le programme est chez le contrôleur, hors de React : on le lit à l’ouverture, puis tant que la page est là.
  useEffect(() => {
    relecture = () => void charger(adresse, ecran, false);
    relecture();
    const minuterie = setInterval(() => document.hidden || void charger(adresse, ecran, true), INTERVALLE);
    return () => {
      clearInterval(minuterie);
      relecture = () => {};
    };
  }, [adresse, ecran]);
  // Le programme d’un seul écran ne dit rien des autres.
  return { donnees: actuelle.ecran === ecran ? actuelle.donnees : null, refus: actuelle.adresse === adresse ? actuelle.refus : null, attend: actuelle.adresse !== adresse, reessayer: relireProgrammes };
}
