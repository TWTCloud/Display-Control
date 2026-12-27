// SPDX-License-Identifier: AGPL-3.0-only
export type Langue = "fr" | "en";

/** Avant la réponse du serveur seulement : ensuite, la langue qu’il a retenue fait foi. */
export const deviner = (preferences: readonly string[]): Langue =>
  preferences.map((p) => p.slice(0, 2).toLowerCase()).find((p): p is Langue => p === "fr" || p === "en") ?? "fr";

let langue: Langue = "fr";

export function choisirLangue(nouvelle: Langue) {
  langue = nouvelle;
  if (typeof document !== "undefined") document.documentElement.lang = nouvelle;
}

/** Une espace ordinaire laisserait la ligne se couper entre un guillemet et son mot. */
export const tenirLesGuillemets = (texte: string) => texte.replaceAll("« ", "«\u00a0").replaceAll(" »", "\u00a0»");

/** À appeler pendant le rendu, jamais au chargement d’un module : la langue n’y est pas encore connue. */
export const t = <T,>(fr: T, en: T): T => {
  const texte = langue === "fr" ? fr : en;
  return typeof texte === "string" ? (tenirLesGuillemets(texte) as T) : texte;
};
