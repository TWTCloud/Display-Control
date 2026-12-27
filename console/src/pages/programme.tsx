// SPDX-License-Identifier: AGPL-3.0-only
/** Ce que la semaine, la journée et la fiche ont en commun. */
import { cn } from "@cloudflare/kumo";
import { ClockIcon, PowerIcon, SwapIcon } from "@phosphor-icons/react";
import type { CSSProperties } from "react";
import { adresseDePage, enMinutes, estUnique, jourDe, jourDuPassage, libelleFuseau, nomDePageVue, pageDe, type Libre, type Morceau, type PageEnregistree, type Programme } from "../calendrier.ts";
import { t } from "../langue.ts";
import type { Sujet } from "./fenetres-calendrier.tsx";

export type Ouvrir = (sujet: Sujet) => void;

export const placer = (debut: number, fin?: number): CSSProperties => ({ "--d": debut / 60, ...(fin !== undefined && { "--f": fin / 60 }) }) as CSSProperties;

/** Une page changée à la main remplace le programme : aucun créneau n’est alors en cours. */
export function estEnCours(partie: Morceau | Libre, programme: Programme, jour: string, maintenant: string): boolean {
  if (jourDe(maintenant) !== jour || programme.now.source === "manual") return false;
  const minute = enMinutes(maintenant);
  return partie.debut <= minute && minute < partie.fin;
}

interface PropsBouton {
  morceau: Morceau;
  programme: Programme;
  pages: readonly PageEnregistree[];
  enCours: boolean;
  /** Ce que sa hauteur laisse voir : le nom, puis les heures, puis « En ce moment ». */
  lignes: 1 | 2 | 3;
  ouvrir: Ouvrir;
}

export function BoutonCreneau({ morceau, programme, pages, enCours, lignes, ouvrir }: PropsBouton) {
  const { creneau, heures } = morceau;
  const vue = adresseDePage(creneau, programme, pages);
  const nom = nomDePageVue(vue, pages);
  const couleur = pageDe(vue, pages)?.color;
  const Icone = vue.off ? PowerIcon : vue.turns ? SwapIcon : null;
  return (
    <button
      type="button"
      title={`${nom}, ${heures}`}
      className={cn("creneau", vue.off && "eteint", vue.turns && "alterne", couleur && `page-${couleur}`, estUnique(creneau) && "unique", enCours && "actuel", lignes === 1 && "court")}
      onClick={() => ouvrir({ nom: "creneau", programme, creneau, jour: jourDuPassage(morceau) })}
    >
      <b>{Icone && <Icone size={13} aria-hidden="true" className="mr-1 inline align-[-2px]" />}{nom}</b>
      <span className={cn(lignes < 2 && "sr-only")}>{heures}</span>
      {enCours && <span className={cn("block font-medium text-kumo-default", lignes < 3 && "sr-only")}>{t("En ce moment", "Right now")}</span>}
    </button>
  );
}

export function HeureDuCalendrier({ fuseau, ouvrir }: { fuseau: string; ouvrir: Ouvrir }) {
  return (
    <span className="inline-flex items-center gap-2">
      <ClockIcon size={14} aria-hidden="true" />
      {libelleFuseau(fuseau)}
      <button type="button" className={LIEN} onClick={() => ouvrir({ nom: "fuseau", actuel: fuseau })} aria-label={t("Changer l’heure du calendrier", "Change the calendar time")}>
        {t("Changer", "Change")}
      </button>
    </span>
  );
}

export const LIEN = "cible-etendue cursor-pointer rounded text-kumo-link underline underline-offset-2 focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none";
