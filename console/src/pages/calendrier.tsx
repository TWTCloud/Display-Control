// SPDX-License-Identifier: AGPL-3.0-only
/** Le programme des écrans : la semaine d’un seul, ou la journée de tous. */
import { Button, LayerCard, LinkButton, Loader, Select, Tabs, cn } from "@cloudflare/kumo";
import { ArrowClockwiseIcon, CaretLeftIcon, CaretRightIcon, CopyIcon, MonitorIcon, PlusIcon, PowerIcon } from "@phosphor-icons/react";
import { useState, type MouseEvent, type ReactNode } from "react";
import type { Etat } from "../api/etat.ts";
import { lireCopie, useProgrammes } from "../api/programmes.ts";
import {
  ETEINT, aLaMain, adresseDePage, ajouterJours, enMinutes, heure, jourDe, jourDuPassage, joursDeLaSemaine, jusqua, libelleJour, libelleSemaine, lundiDe, morceaux, nomDePageVue, plageLibre, suite,
  type PageEnregistree, type Programme, type Rafraichissement,
} from "../calendrier.ts";
import { EnTete, Etape, Message, Page } from "../composants.tsx";
import { t } from "../langue.ts";
import { aller, lien } from "../route.ts";
import { NomPage, Pastille } from "./choix-page.tsx";
import { FenetreCalendrier, useFenetreCalendrier } from "./fenetres-calendrier.tsx";
import { EnCours, Journee, cheminSemaine } from "./journee.tsx";
import { BoutonCreneau, HeureDuCalendrier, LIEN, estEnCours, placer, type Ouvrir } from "./programme.tsx";

const TOUS = "/calendrier/tous";

export function Calendrier({ etat, segments }: { etat: Etat; segments: string[] }) {
  const tous = segments[1] === "tous";
  /** `null` suit le jour qu’il est. */
  const [choisi, setChoisi] = useState<string | null>(null);
  const { demande, ouvrir, fermer } = useFenetreCalendrier();
  const [prepare, setPrepare] = useState(false);
  const [refusCopie, setRefusCopie] = useState<string | null>(null);
  const { donnees, refus, attend, reessayer } = useProgrammes((aujourdhui) => {
    const jour = choisi ?? aujourdhui;
    return tous ? { du: jour, jours: 1 } : { du: lundiDe(jour), jours: 7 };
  });
  const pages = etat.saved_pages;

  const titre = t("Calendrier", "Calendar");
  const texte = t("Choisissez ce que chaque écran affiche, et quand.", "Choose what each display shows, and when.");
  if (etat.displays.length === 0)
    return (
      <Page>
        <EnTete titre={titre} texte={t("Ajoutez d’abord un écran : son programme se règle ensuite ici.", "Add a display first: its schedule is then set here.")} actions={<LinkButton href={lien("/ajouter")} variant="primary" icon={PlusIcon}>{t("Ajouter un écran", "Add a display")}</LinkButton>} />
      </Page>
    );
  if (!donnees)
    return (
      <Page>
        <EnTete titre={titre} texte={texte} />
        {refus ? <Message ton="error" texte={refus} action={<Button size="sm" variant="secondary" onClick={reessayer}>{t("Réessayer", "Try again")}</Button>} /> : <Loader aria-label={t("Chargement", "Loading")} />}
      </Page>
    );

  const { now: maintenant, displays: programmes } = donnees;
  const aujourdhui = jourDe(maintenant);
  const jour = choisi ?? aujourdhui;
  const lundi = lundiDe(jour);
  const ecrans = etat.displays.filter((e) => programmes.some((p) => p.id === e.id));
  const ecran = ecrans.find((e) => encodeURIComponent(e.id) === segments[2]) ?? ecrans[0];
  const programme = programmes.find((p) => p.id === ecran?.id);
  const ajouter = () => ecran && ouvrir({ nom: "ajout", depart: { ecran: ecran.id, jour } });
  const remplis = programmes.filter((p) => p.slots.length + p.refreshes.length > 0).map((p) => p.id);
  // Ce que la copie changerait se lit d’abord : la fenêtre s’ouvre en sachant quoi montrer.
  const copier = async (depart: { source: string; sources?: string[]; cible?: string }) => {
    setPrepare(true);
    setRefusCopie(null);
    try {
      ouvrir({ nom: "copie", depart: { ...depart, lundi, copie: await lireCopie(depart.source, lundi) } });
    } catch (erreur) {
      setRefusCopie((erreur as Error).message);
    }
    setPrepare(false);
  };
  const [premierRempli] = remplis;
  const raison = refus ?? refusCopie;
  const copierLaSemaine = () => {
    if (tous && premierRempli) void copier({ source: premierRempli, sources: remplis });
    else if (ecran) void copier({ source: ecran.id });
  };
  const pas = tous ? 1 : 7;
  const actuel = tous ? jour === aujourdhui : lundi === lundiDe(aujourdhui);
  const vide = !tous && programme !== undefined && programme.slots.length === 0 && programme.refreshes.length === 0;
  const sansCreneau = programmes.filter((p) => p.slots.length === 0).length;

  return (
    <Page>
      <EnTete
        titre={titre}
        texte={texte}
        actions={
          !vide && (
            <>
              {premierRempli && <Button variant="secondary" icon={CopyIcon} loading={prepare} onClick={copierLaSemaine}>{t("Copier la semaine", "Copy the week")}</Button>}
              <Button variant="primary" icon={PlusIcon} onClick={ajouter}>{t("Ajouter un créneau", "Add a slot")}</Button>
            </>
          )
        }
      />
      <div className="mb-4 flex flex-wrap items-center gap-3">
        {ecrans.length > 1 && (
          <>
            <Tabs
              aria-label={t("Affichage", "View")}
              className="max-sm:w-full max-[699px]:h-11"
              listClassName="max-sm:w-full"
              labels={{ scrollStart: t("Affichage précédent", "Previous view"), scrollEnd: t("Affichage suivant", "Next view") }}
              value={tous ? "tous" : "un"}
              onValueChange={(vue) => aller(vue === "tous" ? TOUS : "/calendrier")}
              tabs={[
                { value: "un", label: t("Un écran", "One display"), className: "max-sm:flex-1 max-sm:justify-center" },
                { value: "tous", label: t("Tous les écrans", "All displays"), className: "max-sm:flex-1 max-sm:justify-center" },
              ]}
            />
            {!tous && ecran && (
              <div className="w-56 max-sm:w-full">
                <Select
                  aria-label={t("Écran affiché", "Shown display")}
                  className="w-full"
                  value={ecran.id}
                  onValueChange={(id) => aller(cheminSemaine(String(id)))}
                  items={Object.fromEntries(ecrans.map((e) => [e.id, e.label]))}
                  renderValue={() => <span className="flex min-w-0 items-center gap-2"><MonitorIcon size={16} className="shrink-0 text-kumo-subtle" /><span className="truncate">{ecran.label}</span></span>}
                />
              </div>
            )}
          </>
        )}
        <div className="ml-auto flex items-center gap-2 max-sm:w-full">
          <Button variant="secondary" className={cn("max-sm:h-11", actuel && "max-sm:hidden")} disabled={actuel} onClick={() => setChoisi(null)}>{tous ? t("Aujourd’hui", "Today") : t("Cette semaine", "This week")}</Button>
          <Button variant="secondary" shape="square" className="max-sm:size-11" aria-label={tous ? t("Jour précédent", "Previous day") : t("Semaine précédente", "Previous week")} onClick={() => setChoisi(ajouterJours(jour, -pas))}><CaretLeftIcon size={16} /></Button>
          <h2 aria-live="polite" className="m-0 min-w-[190px] flex-1 text-center text-base font-medium text-kumo-default max-sm:min-w-0">{tous ? libelleJour(jour, "complet") : libelleSemaine(lundi)}</h2>
          <Button variant="secondary" shape="square" className="max-sm:size-11" aria-label={tous ? t("Jour suivant", "Next day") : t("Semaine suivante", "Next week")} onClick={() => setChoisi(ajouterJours(jour, pas))}><CaretRightIcon size={16} /></Button>
        </div>
      </div>

      {raison && <div className="mb-4"><Message ton="error" texte={raison} /></div>}
      {!tous && programme && ecran && vide && <RienDePrevu ecran={ecran.label} programme={programme} pages={pages} ajouter={ajouter} {...(premierRempli && { copier: () => void copier({ source: premierRempli, sources: remplis, cible: ecran.id }) })} />}
      {!tous && programme && !vide && (
        <Carte
          attend={attend}
          haut={
            <>
              <EnCeMoment programme={programme} pages={pages} maintenant={maintenant} />
              <span className="inline-flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                {t("En dehors des créneaux :", "Outside of slots:")}
                <NomPage vue={programme.usual} pages={pages} className="font-medium text-kumo-default" />
                <button type="button" className={LIEN} aria-label={t("Changer la page habituelle", "Change the usual page")} onClick={() => ouvrir({ nom: "habituelle", programme })}>{t("Changer", "Change")}</button>
              </span>
            </>
          }
          bas={
            <>
              <Legende eteint={programme.switches_off} />
              <HeureDuCalendrier fuseau={donnees.time_zone} ouvrir={ouvrir} />
            </>
          }
        >
          <div className="@max-[860px]:hidden"><Semaine programme={programme} pages={pages} lundi={lundi} maintenant={maintenant} ouvrir={ouvrir} /></div>
          <div className="@min-[860px]:hidden">
            <ChoixDuJour jour={jour} lundi={lundi} aujourdhui={aujourdhui} choisir={setChoisi} />
            <ListeDuJour programme={programme} pages={pages} jour={jour} maintenant={maintenant} ouvrir={ouvrir} />
          </div>
        </Carte>
      )}
      {tous && (
        <Carte
          attend={attend}
          haut={
            <span className="chiffres">
              {ecrans.length === 1 ? t("1 écran", "1 display") : t(`${ecrans.length} écrans`, `${ecrans.length} displays`)}
              {sansCreneau > 0 && t(` · ${sansCreneau} sans créneau`, ` · ${sansCreneau} without slots`)}
            </span>
          }
          bas={
            <>
              <span className="@max-[900px]:hidden">{t("Sans cadre : la page habituelle de l’écran", "Without a frame: the display’s usual page")}</span>
              <HeureDuCalendrier fuseau={donnees.time_zone} ouvrir={ouvrir} />
            </>
          }
        >
          <Journee ecrans={ecrans} programmes={programmes} pages={pages} jour={jour} maintenant={maintenant} ouvrir={ouvrir} />
        </Carte>
      )}
      <FenetreCalendrier demande={demande} ecrans={ecrans} programmes={programmes} pages={pages} maintenant={maintenant} fermer={fermer} />
    </Page>
  );
}

function Carte({ haut, bas, attend, children }: { haut: ReactNode; bas: ReactNode; attend: boolean; children: ReactNode }) {
  const bandeau = "flex min-h-[52px] flex-wrap items-center justify-between gap-x-6 gap-y-1.5 py-3 text-sm font-normal text-kumo-subtle";
  return (
    <LayerCard className="calendrier @container">
      <LayerCard.Secondary className={bandeau}>{haut}</LayerCard.Secondary>
      <LayerCard.Primary aria-busy={attend} className={cn("overflow-hidden p-0 transition-opacity", attend && "opacity-60")}>{children}</LayerCard.Primary>
      <LayerCard.Secondary className={bandeau}>{bas}</LayerCard.Secondary>
    </LayerCard>
  );
}

export function EnCeMoment({ programme, pages, maintenant }: { programme: Programme; pages: readonly PageEnregistree[]; maintenant: string }) {
  const { page, off, until } = programme.now;
  const change = aLaMain(programme);
  const aChange = {
    page: off ? null : t("changée à la main", "changed by hand"),
    eteint: t("à la main", "by hand"),
    rallume: t("écran rallumé à la main", "display turned back on by hand"),
  };
  const suite = [change && aChange[change], until && jusqua(until, maintenant)].filter(Boolean).join(", ");
  return (
    <span className="inline-flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
      <i aria-hidden="true" className="size-[7px] rounded-full bg-kumo-brand" />
      {t("En ce moment :", "Right now:")}
      <NomPage vue={off ? ETEINT : page} pages={pages} className="font-medium text-kumo-default" />
      {suite}
    </span>
  );
}

function Legende({ eteint }: { eteint: boolean }) {
  return (
    <ul className="m-0 flex list-none flex-wrap gap-x-4.5 gap-y-1.5 p-0 @max-[860px]:hidden">
      <li className="flex items-center gap-2"><i aria-hidden="true" className="h-3.5 w-4.5 rounded bg-kumo-tint ring ring-kumo-line ring-inset" />{t("Chaque semaine", "Every week")}</li>
      <li className="flex items-center gap-2"><i aria-hidden="true" className="h-3.5 w-4.5 rounded bg-kumo-tint ring-[1.5px] ring-kumo-contrast ring-inset" />{t("Un seul jour", "One day only")}</li>
      {eteint && <li className="flex items-center gap-2"><PowerIcon size={14} aria-hidden="true" />{t("Écran éteint", "Display off")}</li>}
      <li className="flex items-center gap-2"><ArrowClockwiseIcon size={14} aria-hidden="true" />{t("Page rafraîchie", "Page refreshed")}</li>
      <li className="flex items-center gap-2"><span aria-hidden="true" className="flex gap-0.5"><Pastille couleur="sage" /><Pastille couleur="ochre" /></span>{t("Une couleur par page", "One color per page")}</li>
    </ul>
  );
}

/* ------------------------------------------------------------------------- Semaine */

interface PropsSemaine {
  programme: Programme;
  pages: readonly PageEnregistree[];
  maintenant: string;
  ouvrir: Ouvrir;
}

const rafraichissementsDu = (programme: Programme, jour: string): { rafraichissement: Rafraichissement; debut: number }[] =>
  programme.refreshes.flatMap((rafraichissement) => rafraichissement.at.filter((instant) => jourDe(instant) === jour).map((instant) => ({ rafraichissement, debut: enMinutes(instant) })));

const lignesPour = (duree: number) => (duree < 90 ? 1 : duree < 130 ? 2 : 3);

const HEURES = Array.from({ length: 11 }, (_, i) => (i + 1) * 120);

export function Semaine({ programme, pages, lundi, maintenant, ouvrir }: PropsSemaine & { lundi: string }) {
  const jours = joursDeLaSemaine(lundi);
  const aujourdhui = jourDe(maintenant);
  const minute = jours.includes(aujourdhui) ? enMinutes(maintenant) : null;
  const surVide = (jour: string) => (e: MouseEvent<HTMLOListElement>) => {
    if (e.target !== e.currentTarget) return;
    const { top, height } = e.currentTarget.getBoundingClientRect();
    const plage = plageLibre(programme, jour, ((e.clientY - top) / height) * 1440);
    if (plage) ouvrir({ nom: "ajout", depart: { ecran: programme.id, jour, plage } });
  };
  return (
    <div className="grid grid-cols-[52px_repeat(7,minmax(0,1fr))]">
      <div aria-hidden="true" className="chiffres relative mt-[41px] text-xs text-kumo-subtle">
        {HEURES.filter((repere) => minute === null || Math.abs(repere - minute) > 40).map((repere) => (
          <span key={repere} style={{ top: `calc(${repere / 60} * var(--heure))` }} className="absolute right-2 -translate-y-1/2 leading-4">{repere / 60}:00</span>
        ))}
        {minute !== null && <span style={{ top: `calc(${minute / 60} * var(--heure))` }} className="etiquette-heure right-0 -translate-y-1/2 leading-4">{heure(maintenant)}</span>}
      </div>
      {jours.map((jour) => (
        <section key={jour} aria-label={libelleJour(jour, "long")} className="min-w-0 border-l border-kumo-hairline">
          <h3 aria-hidden="true" className="m-0 flex h-[41px] items-center justify-center border-b border-kumo-hairline text-sm font-medium text-kumo-default">
            <span className={cn(jour === aujourdhui && "rounded-lg bg-(--maintenant-fond) px-2 py-0.5 text-white")}>{libelleJour(jour, "court")}</span>
          </h3>
          <ol className="colonne m-0 list-none p-0" onClick={surVide(jour)}>
            {morceaux(programme, jour).map((morceau) => (
              <li key={morceau.debut} style={placer(morceau.debut, morceau.fin)}>
                <BoutonCreneau morceau={morceau} programme={programme} pages={pages} enCours={estEnCours(morceau, programme, jour, maintenant)} lignes={lignesPour(morceau.fin - morceau.debut)} ouvrir={ouvrir} />
              </li>
            ))}
            {rafraichissementsDu(programme, jour).map(({ rafraichissement, debut }) => (
              <li key={rafraichissement.id} className="repere" style={placer(debut)}>
                <button type="button" title={t("Page rafraîchie", "Page refreshed")} onClick={() => ouvrir({ nom: "rafraichissement", programme, rafraichissement })} className="chiffres flex h-full cursor-pointer items-center gap-1 rounded-md bg-kumo-base px-1.5 text-xs whitespace-nowrap text-kumo-subtle ring ring-kumo-line hover:text-kumo-default focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">
                  <ArrowClockwiseIcon size={12} aria-hidden="true" />
                  {heure(rafraichissement.time)}
                  <span className="sr-only">{t(", page rafraîchie", ", page refreshed")}</span>
                </button>
              </li>
            ))}
            {jour === aujourdhui && minute !== null && <li aria-hidden="true" className="trait" style={placer(minute)} />}
          </ol>
        </section>
      ))}
    </div>
  );
}

/* ----------------------------------------------------------------------- Téléphone */

function ChoixDuJour({ jour, lundi, aujourdhui, choisir }: { jour: string; lundi: string; aujourdhui: string; choisir: (jour: string) => void }) {
  return (
    <fieldset className="m-0 grid min-w-0 grid-cols-7 gap-1 border-0 border-b border-kumo-hairline p-3">
      <legend className="sr-only">{t("Jour affiché", "Shown day")}</legend>
      {joursDeLaSemaine(lundi).map((candidat) => {
        const [nom, nombre] = libelleJour(candidat, "court").split(" ");
        return (
          <label key={candidat} className={cn("jour-choix haut", candidat === aujourdhui && "aujourdhui")}>
            <input type="radio" name="jour-affiche" aria-label={libelleJour(candidat, "long")} checked={candidat === jour} onChange={() => choisir(candidat)} />
            {nom}
            <b>{nombre}</b>
          </label>
        );
      })}
    </fieldset>
  );
}

export function ListeDuJour({ programme, pages, jour, maintenant, ouvrir }: PropsSemaine & { jour: string }) {
  const lignes = [
    ...suite(programme, jour).map((partie) => ({ debut: partie.debut, partie, rafraichissement: null })),
    ...rafraichissementsDu(programme, jour).map(({ rafraichissement, debut }) => ({ debut, partie: null, rafraichissement })),
  ].toSorted((a, b) => a.debut - b.debut);
  const ligne = "grid min-h-[60px] w-full cursor-pointer grid-cols-[46px_minmax(0,1fr)_auto] items-center gap-x-3 px-4 py-2.5 text-left hover:bg-kumo-tint focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none focus-visible:ring-inset";
  const rendre = (debut: number, titre: ReactNode, texte: ReactNode, icone: ReactNode, action: () => void) => (
    <button type="button" className={ligne} onClick={action}>
      <time className="chiffres self-start pt-0.5 text-sm font-medium text-kumo-default">{Math.floor(debut / 60)}:{String(debut % 60).padStart(2, "0")}</time>
      <span className="min-w-0">
        <span className="flex min-w-0 text-base">{titre}</span>
        <span className="flex flex-wrap items-center gap-x-2.5 text-sm text-kumo-subtle">{texte}</span>
      </span>
      <span className="text-kumo-subtle">{icone}</span>
    </button>
  );
  const page = t("Page habituelle", "Usual page");
  return (
    <ol className="m-0 list-none p-0" aria-label={libelleJour(jour, "long")}>
      {lignes.map(({ debut, partie, rafraichissement }) => (
        <li key={`${debut} ${rafraichissement?.id ?? ""}`} className="border-t border-kumo-hairline first:border-t-0">
          {rafraichissement &&
            rendre(debut, <span className="inline-flex items-center gap-1.5 text-kumo-default"><ArrowClockwiseIcon size={14} aria-hidden="true" />{t("Page rafraîchie", "Page refreshed")}</span>, null, <CaretRightIcon size={14} />, () => ouvrir({ nom: "rafraichissement", programme, rafraichissement }))}
          {partie?.creneau &&
            rendre(
              debut,
              <NomPage vue={adresseDePage(partie.creneau, programme, pages)} pages={pages} className="font-medium text-kumo-default" />,
              <>
                {jusqua(partie.passage.end, jour)}
                {estEnCours(partie, programme, jour, maintenant) && <EnCours />}
              </>,
              <CaretRightIcon size={14} />,
              () => ouvrir({ nom: "creneau", programme, creneau: partie.creneau, jour: jourDuPassage(partie) }),
            )}
          {partie && !partie.creneau &&
            rendre(
              debut,
              <NomPage vue={programme.usual} pages={pages} className="text-kumo-subtle" />,
              <>
                {page}
                {estEnCours(partie, programme, jour, maintenant) && <EnCours />}
              </>,
              <><PlusIcon size={16} /><span className="sr-only">{t("Ajouter un créneau", "Add a slot")}</span></>,
              () => ouvrir({ nom: "ajout", depart: { ecran: programme.id, jour, plage: { debut: partie.debut, fin: partie.fin } } }),
            )}
        </li>
      ))}
    </ol>
  );
}

/* ---------------------------------------------------------------------------- Vide */

export function RienDePrevu({ ecran, programme, pages, ajouter, copier }: { ecran: string; programme: Programme; pages: readonly PageEnregistree[]; ajouter: () => void; copier?: () => void }) {
  const page = programme.usual.url || programme.usual.id ? nomDePageVue(programme.usual, pages) : null;
  return (
    <div className="mx-auto mt-6 max-w-[640px]">
      <h2 className="m-0 text-center font-heading text-xl font-semibold tracking-[-0.01em] text-kumo-default">{t(`Rien n’est programmé sur « ${ecran} »`, `Nothing is scheduled on “${ecran}”`)}</h2>
      <p className="mt-2 mb-6 text-center text-base text-balance text-kumo-subtle">
        {page
          ? t(`L’écran affiche « ${page} » toute la journée. Ajoutez un créneau pour changer de page à une heure précise.`, `The display shows “${page}” all day. Add a slot to change the page at a set time.`)
          : t("Ajoutez un créneau pour afficher une page à une heure précise.", "Add a slot to show a page at a set time.")}
      </p>
      <div className="double-bordure">
        <ol className="m-0 flex list-none flex-col gap-5 rounded-[10px] bg-kumo-base p-6 ring ring-kumo-line">
          <Etape numero={1} titre={t("Choisissez une page", "Choose a page")}>{t("Par exemple « Menu du midi ». Un nom et un lien suffisent pour en enregistrer une nouvelle.", "For example “Lunch menu”. A name and a link are enough to save a new one.")}</Etape>
          <Etape numero={2} titre={t("Choisissez les jours et les heures", "Choose the days and times")}>{t("Du lundi au samedi, de 11:30 à 14:30.", "Monday to Saturday, from 11:30 to 14:30.")}</Etape>
          <Etape numero={3} titre={t("L’écran suit le programme", "The display follows the schedule")}>
            {page ? t(`À 14:30, « ${page} » revient tout seul.`, `At 14:30, “${page}” comes back by itself.`) : t("À 14:30, il revient tout seul à sa page habituelle.", "At 14:30, it goes back to its usual page by itself.")}
            <div className="mt-4 flex flex-wrap gap-2 max-sm:[&>*]:h-11 max-sm:[&>*]:w-full max-sm:[&>*]:justify-center">
              <Button variant="primary" icon={PlusIcon} onClick={ajouter}>{t("Ajouter un créneau", "Add a slot")}</Button>
              {copier && <Button variant="secondary" icon={CopyIcon} onClick={copier}>{t("Copier un autre écran", "Copy another display")}</Button>}
            </div>
          </Etape>
        </ol>
      </div>
    </div>
  );
}
