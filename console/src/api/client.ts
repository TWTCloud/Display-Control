// SPDX-License-Identifier: AGPL-3.0-only
import { t } from "../langue.ts";

export class ErreurApi extends Error {
  constructor(
    message: string,
    readonly statut?: number,
    readonly code?: string,
    /** Ce que le contrôleur ajoute à certains refus. */
    readonly corps?: unknown,
  ) {
    super(message);
    this.name = "ErreurApi";
  }
}

/** La page de connexion est en route : il n’y a rien d’autre à faire. */
export class SessionTerminee extends Error {}

export interface Navigateur {
  fetch: typeof fetch;
  quitter: (adresse: string) => void;
}

const DELAI_LECTURE = 8000;
/** Le contrôleur attend lui-même l’écran, plusieurs fois cinq secondes pour un écran du réseau local. */
const DELAI_ENVOI = 40_000;

const navigateur: Navigateur = {
  fetch: (entree, options) => fetch(entree, options),
  quitter: (adresse) => window.location.replace(adresse),
};

async function demander<T>(chemin: string, delai: number, options: RequestInit, { fetch, quitter }: Navigateur): Promise<T> {
  let reponse: Response;
  let texte: string;
  try {
    reponse = await fetch(chemin, {
      ...options,
      cache: "no-store",
      // Un proxy de connexion redirige vers un autre site : suivie, la redirection passerait pour une panne.
      redirect: "manual",
      headers: { Accept: "application/json" },
      signal: AbortSignal.timeout(delai),
    });
    texte = await reponse.text();
  } catch {
    throw new ErreurApi(t("Le contrôleur ne répond pas.", "The controller is not responding."));
  }
  if (reponse.type === "opaqueredirect")
    throw new ErreurApi(t("La connexion doit être renouvelée. Rechargez la page.", "You need to sign in again. Reload the page."));
  let corps: unknown;
  try {
    corps = JSON.parse(texte);
  } catch {
    // Un relais ou une erreur interne répond en texte ou en HTML : ce n’est pas une phrase à afficher.
    throw new ErreurApi(t("Le contrôleur a renvoyé une réponse illisible.", "The controller sent an unreadable response."), reponse.status);
  }
  if (reponse.ok) return corps as T;
  const { error, message } = corps as { error?: string; message?: string };
  // Le code, pas le statut : un mot de passe refusé répond aussi 401, sans que la session soit finie.
  if (error === "login_required") {
    // La console renvoie à la connexion, et le contrôleur retient d’où l’on venait.
    quitter("/app/");
    throw new SessionTerminee(t("Votre session est terminée.", "Your session has ended."));
  }
  throw new ErreurApi(message ?? t("La demande a échoué.", "The request failed."), reponse.status, error, corps);
}

export const lire = <T,>(chemin: string, avec = navigateur) => demander<T>(chemin, DELAI_LECTURE, {}, avec);

export interface Reponse {
  /** La phrase que la page actuelle afficherait. */
  message: string;
  /** Ce qu’elle concerne : `display:<identifiant>` pour un écran. */
  place: string;
}

/** Envoie le formulaire d’une page actuelle. */
export const envoyer = <T = Reponse,>(chemin: string, champs: Record<string, string>, avec = navigateur) =>
  demander<T>(chemin, DELAI_ENVOI, { method: "POST", body: new URLSearchParams(champs) }, avec);
