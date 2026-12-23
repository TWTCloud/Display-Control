// SPDX-License-Identifier: AGPL-3.0-only
import { t } from "../langue.ts";

export class ErreurApi extends Error {
  constructor(
    message: string,
    readonly statut?: number,
    readonly code?: string,
  ) {
    super(message);
    this.name = "ErreurApi";
  }
}

/** La page de connexion est en route : il n’y a rien à afficher. */
export class SessionTerminee extends Error {}

export interface Navigateur {
  fetch: typeof fetch;
  quitter: (adresse: string) => void;
}

const DELAI_LECTURE = 8000;

const navigateur: Navigateur = {
  fetch: (entree, options) => fetch(entree, options),
  quitter: (adresse) => window.location.replace(adresse),
};

export async function lire<T>(chemin: string, { fetch, quitter }: Navigateur = navigateur): Promise<T> {
  let reponse: Response;
  let texte: string;
  try {
    reponse = await fetch(chemin, {
      cache: "no-store",
      // Un proxy de connexion redirige vers un autre site : suivie, la redirection passerait pour une panne.
      redirect: "manual",
      headers: { Accept: "application/json" },
      signal: AbortSignal.timeout(DELAI_LECTURE),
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
    quitter("/login");
    throw new SessionTerminee();
  }
  throw new ErreurApi(message ?? t("La demande a échoué.", "The request failed."), reponse.status, error);
}
