// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react";
import { choisirLangue, type Langue } from "../langue.ts";
import { SessionTerminee, lire } from "./client.ts";

/** Réponse de `GET /app/api/state`, écrite par `rust/src/web/console.rs`. */
export interface Etat {
  csrf: string;
  language: Langue;
  version: string;
  /** Faux quand le contrôleur n’a qu’un mot de passe partagé. */
  accounts: boolean;
  email: string | null;
  controller: { url: string; fingerprint: string };
  features: { reader: boolean; relay: boolean; local_pairing: boolean };
}

export type Chargement = { phase: "attente" } | { phase: "pret"; etat: Etat } | { phase: "echec"; message: string };

let chargement: Chargement = { phase: "attente" };
const abonnes = new Set<() => void>();

function publier(suivant: Chargement) {
  chargement = suivant;
  abonnes.forEach((prevenir) => prevenir());
}

export async function chargerEtat() {
  publier({ phase: "attente" });
  try {
    const etat = await lire<Etat>("/app/api/state");
    choisirLangue(etat.language);
    publier({ phase: "pret", etat });
  } catch (erreur) {
    if (!(erreur instanceof SessionTerminee)) publier({ phase: "echec", message: (erreur as Error).message });
  }
}

export const useChargement = (): Chargement =>
  useSyncExternalStore(
    (prevenir) => {
      abonnes.add(prevenir);
      return () => abonnes.delete(prevenir);
    },
    () => chargement,
  );
