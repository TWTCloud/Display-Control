// SPDX-License-Identifier: AGPL-3.0-only
/** Une journée de tous les écrans, les heures de gauche à droite. */
import { LinkButton, cn } from "@cloudflare/kumo";
import { Fragment } from "react";
import { adresseDePage, enMinutes, heure, jourDe, nomDePageVue, plageDe, suite, type PageEnregistree, type Programme } from "../calendrier.ts";
import { BadgeEtat, Cadre, ICONES } from "../composants.tsx";
import type { Ecran } from "../ecrans.ts";
import { t } from "../langue.ts";
import { lien } from "../route.ts";
import { NomPage } from "./choix-page.tsx";
import { BoutonCreneau, estEnCours, placer, type Ouvrir } from "./programme.tsx";

export const cheminSemaine = (id: string): string => `/calendrier/ecran/${encodeURIComponent(id)}`;

const REPERES = Array.from({ length: 12 }, (_, i) => i * 120);

interface Props {
  ecrans: readonly Ecran[];
  programmes: readonly Programme[];
  pages: readonly PageEnregistree[];
  jour: string;
  maintenant: string;
  ouvrir: Ouvrir;
}

export function Journee({ ecrans, programmes, pages, jour, maintenant, ouvrir }: Props) {
  const minute = jourDe(maintenant) === jour ? enMinutes(maintenant) : null;
  const lignes = ecrans.flatMap((ecran) => {
    const programme = programmes.find((p) => p.id === ecran.id);
    return programme ? [{ ecran, programme }] : [];
  });
  const commun = { pages, jour, maintenant };
  return (
    <>
      <div className="hidden grid-cols-[200px_minmax(0,1fr)] @min-[900px]:grid">
        <div />
        <div aria-hidden="true" className="chiffres relative mr-3 h-10 text-xs text-kumo-subtle">
          {REPERES.filter((repere) => minute === null || Math.abs(repere - minute) > 50).map((repere) => (
            <span key={repere} style={{ left: `${(repere / 1440) * 100}%` }} className={cn("absolute bottom-2 leading-4", repere > 0 && "-translate-x-1/2")}>{repere / 60}:00</span>
          ))}
          {minute !== null && <span style={{ left: `${(minute / 1440) * 100}%` }} className="etiquette-heure bottom-2 -translate-x-1/2 leading-4">{heure(maintenant)}</span>}
        </div>
        {lignes.map(({ ecran, programme }) => (
          <Fragment key={ecran.id}>
            <div className="flex min-w-0 items-center border-t border-kumo-hairline px-4"><NomEcran ecran={ecran} /></div>
            <div className="border-t border-kumo-hairline"><Piste {...commun} ecran={ecran} programme={programme} minute={minute} ouvrir={ouvrir} /></div>
          </Fragment>
        ))}
      </div>
      <div className="@min-[900px]:hidden">{lignes.map(({ ecran, programme }) => <MiniJour key={ecran.id} {...commun} ecran={ecran} programme={programme} />)}</div>
    </>
  );
}

function NomEcran({ ecran }: { ecran: Ecran }) {
  const Icone = ICONES[ecran.transport];
  return (
    <div className="flex min-w-0 items-center gap-3.5">
      <Cadre><Icone size={18} /></Cadre>
      <div className="relative min-w-0">
        <a href={lien(cheminSemaine(ecran.id))} className="block truncate rounded text-base font-medium text-kumo-default no-underline after:absolute after:inset-0 hover:underline focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">{ecran.label}</a>
        <BadgeEtat ecran={ecran} />
      </div>
    </div>
  );
}

interface PropsJour {
  ecran: Ecran;
  programme: Programme;
  pages: readonly PageEnregistree[];
  jour: string;
  maintenant: string;
}

function Piste({ ecran, programme, pages, jour, maintenant, minute, ouvrir }: PropsJour & { minute: number | null; ouvrir: Ouvrir }) {
  return (
    <ol className="piste m-0 list-none p-0" aria-label={t(`Programme de ${ecran.label}`, `Schedule of ${ecran.label}`)}>
      {suite(programme, jour).map((partie) => (
        <li key={partie.debut} style={placer(partie.debut, partie.fin)}>
          {partie.creneau ? (
            <BoutonCreneau morceau={partie} programme={programme} pages={pages} enCours={estEnCours(partie, programme, jour, maintenant)} lignes={partie.fin - partie.debut < 120 ? 1 : 3} ouvrir={ouvrir} />
          ) : (
            <span className="flex h-full items-center justify-center text-xs text-kumo-subtle" title={nomDePageVue(programme.usual, pages)}>
              <span className={cn("max-w-full truncate rounded bg-kumo-base px-1 py-0.5", partie.fin - partie.debut < 90 && "sr-only")}>
                {nomDePageVue(programme.usual, pages)}
                {partie.fin - partie.debut === 1440 && t(", toute la journée", ", all day")}
              </span>
            </span>
          )}
        </li>
      ))}
      {minute !== null && <li aria-hidden="true" className="trait" style={placer(minute)} />}
    </ol>
  );
}

function MiniJour({ ecran, programme, pages, jour, maintenant }: PropsJour) {
  return (
    <section className="border-t border-kumo-hairline p-4 first:border-t-0">
      <div className="mb-3 flex items-center justify-between gap-3">
        <NomEcran ecran={ecran} />
        <LinkButton size="sm" variant="secondary" className="max-sm:h-11" href={lien(cheminSemaine(ecran.id))} aria-label={t(`Voir la semaine de ${ecran.label}`, `View the week of ${ecran.label}`)}>{t("Sa semaine", "Its week")}</LinkButton>
      </div>
      <ol className="m-0 grid list-none gap-2 p-0 text-sm">
        {suite(programme, jour).map((partie) => (
          <li key={partie.debut} className="grid grid-cols-[96px_minmax(0,1fr)] gap-3">
            <span className="chiffres text-kumo-subtle">{partie.fin - partie.debut === 1440 ? t("Toute la journée", "All day") : plageDe(partie)}</span>
            <span className="flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-1">
              <NomPage vue={partie.creneau ? adresseDePage(partie.creneau, programme, pages) : programme.usual} pages={pages} className={partie.creneau ? "font-medium text-kumo-default" : "text-kumo-subtle"} />
              {!partie.creneau && <span className="sr-only">{t("page habituelle", "usual page")}</span>}
              {estEnCours(partie, programme, jour, maintenant) && <EnCours />}
            </span>
          </li>
        ))}
      </ol>
    </section>
  );
}

export function EnCours() {
  return (
    <span className="inline-flex items-center gap-1.5 text-sm font-medium whitespace-nowrap text-kumo-default">
      <i aria-hidden="true" className="size-[7px] rounded-full bg-kumo-brand" />
      {t("En ce moment", "Right now")}
    </span>
  );
}
