// SPDX-License-Identifier: AGPL-3.0-only

/** Le code d’un écran du réseau local a six chiffres ; les autres ont huit lettres et chiffres. */
export type FormatCode = "chiffres" | "lettres";

export const LONGUEURS: Record<FormatCode, number> = { chiffres: 6, lettres: 8 };

export const nettoyerCode = (saisie: string, format: FormatCode): string =>
  saisie
    .toUpperCase()
    .replace(format === "chiffres" ? /\D/g : /[^A-Z0-9]/g, "")
    .slice(0, LONGUEURS[format]);

/** « ABCD EFGH », comme sur l’écran. */
export const montrerCode = (code: string, format: FormatCode): string => (format === "lettres" ? code.replace(/^(.{4})(?=.)/, "$1 ") : code);
