// SPDX-License-Identifier: AGPL-3.0-only
import { t } from "./langue.ts";

/** Écrit par `describe`, dans `rust/src/web/api_tokens.rs`. Les dates sont en secondes depuis 1970. */
export interface JetonApi {
  id: string;
  name: string;
  created_at: number;
  /** `null` pour un jeton sans date de fin. */
  expires_at: number | null;
  /** `null` tant qu’il n’a pas servi. */
  last_used_at: number | null;
}

/** Un jeton sert encore le jour choisi, jusqu’à minuit là où se trouve son propriétaire. Vide sans date. */
export const finDeJournee = (jour: string): string => {
  const [annee, mois, date] = jour.split("-").map(Number);
  if (!annee || !mois || !date) return "";
  return String(Math.floor(new Date(annee, mois - 1, date, 23, 59, 59).getTime() / 1000));
};

/** Le jour d’aujourd’hui, écrit comme le lit un champ de date. */
export const aujourdhui = (maintenant = new Date()): string =>
  [maintenant.getFullYear(), maintenant.getMonth() + 1, maintenant.getDate()].map((n) => String(n).padStart(2, "0")).join("-");

export const estExpire = (jeton: JetonApi, maintenant = Date.now()): boolean => jeton.expires_at !== null && jeton.expires_at * 1000 <= maintenant;

const ecrire = (secondes: number, format: Intl.DateTimeFormatOptions) =>
  new Intl.DateTimeFormat(t("fr-FR", "en-GB"), format).format(new Date(secondes * 1000));

/** Création, dernière utilisation et fin, en une ligne. */
export const decrire = (jeton: JetonApi, maintenant = Date.now()): string => {
  const jour = (secondes: number) => ecrire(secondes, { dateStyle: "medium" });
  const { created_at, last_used_at, expires_at } = jeton;
  const utilisation =
    last_used_at === null
      ? t("jamais utilisé", "never used")
      : `${t("dernière utilisation le", "last used on")} ${ecrire(last_used_at, { dateStyle: "medium", timeStyle: "short" })}`;
  const fin =
    expires_at === null
      ? t("sans date de fin", "no end date")
      : `${estExpire(jeton, maintenant) ? t("terminé le", "ended on") : t("valable jusqu’au", "valid until")} ${jour(expires_at)}`;
  return `${t("Créé le", "Created on")} ${jour(created_at)} · ${utilisation} · ${fin}`;
};
