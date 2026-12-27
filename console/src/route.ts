// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react";
import { cheminEcran, type Ecran } from "./ecrans.ts";

/** Navigation par ancre : `#/compte` donne `["compte"]`. */
export const analyser = (ancre: string): string[] => ancre.replace(/^#/, "").split("/").filter(Boolean);

function abonner(prevenir: () => void) {
  window.addEventListener("hashchange", prevenir);
  return () => window.removeEventListener("hashchange", prevenir);
}

export const useSegments = (): string[] => analyser(useSyncExternalStore(abonner, () => window.location.hash));

export const lien = (chemin: string): string => `#${chemin}`;

export const aller = (chemin: string): void => {
  window.location.hash = chemin;
};

/** Comme `aller`, sans que « Précédent » ramène à une étape dont le code a servi. */
export const remplacer = (chemin: string): void => window.location.replace(lien(chemin));

/** La semaine d’un écran, choisi ou non, ou la journée de tous. */
export const estCalendrier = ([section, vue, ecran, ...reste]: string[]): boolean =>
  section === "calendrier" && reste.length === 0 && (vue === undefined || (vue === "tous" && ecran === undefined) || (vue === "ecran" && ecran !== undefined));

export const trouverEcran = (ecrans: readonly Ecran[], segments: string[]): Ecran | undefined =>
  ecrans.find((ecran) => cheminEcran(ecran) === `/${segments.join("/")}`);
