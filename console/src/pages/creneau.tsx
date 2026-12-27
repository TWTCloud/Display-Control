// SPDX-License-Identifier: AGPL-3.0-only
/** Ajouter ou modifier un créneau, ajouter un rafraîchissement, et régler le conflit que le contrôleur signale. */
import { Button, Input, LayerDialog, Radio, Select, cn } from "@cloudflare/kumo";
import { ArrowClockwiseIcon, BrowserIcon, CheckIcon, PowerIcon, SwapIcon, type Icon } from "@phosphor-icons/react";
import { useState, type CSSProperties, type ReactNode } from "react";
import { ErreurApi } from "../api/client.ts";
import { executer, relire, soumettre } from "../api/etat.ts";
import { relireProgrammes } from "../api/programmes.ts";
import {
  ETEINT, adresseDePage, comparer, depuisMinutes, enAlternance, enMots, estUnique, heure, jourDe, libelleJour, nomDePageVue, nomDuCreneau, nomDuJour, pageDe, periode, placeDuTexte, plage, portees, proposer, propositions, resumer, resumerAlternance, resumerExtinction, resumerRafraichissement,
  type ChoixPortee, type Conflit, type Creneau, type Horaires, type PageEnregistree, type Portee, type Programme,
} from "../calendrier.ts";
import { Message } from "../composants.tsx";
import type { Ecran } from "../ecrans.ts";
import { t } from "../langue.ts";
import { annoncer } from "../messages.ts";
import { useAlternance } from "./alternance.tsx";
import { useChoixPageEnregistree } from "./choix-page.tsx";

/** Ce que l’on sait déjà en ouvrant la fenêtre. */
export interface Depart {
  ecran: string;
  jour: string;
  /** Les heures d’une plage libre que l’on vient de toucher, en minutes. */
  plage?: { debut: number; fin: number };
}

interface Props {
  ecrans: readonly Ecran[];
  /** Ceux que TWT Cast peut éteindre et rallumer. */
  eteignables: readonly string[];
  pages: readonly PageEnregistree[];
  maintenant: string;
  depart: Depart;
  /** Le créneau que l’on a touché. Sans lui, on en ajoute un. */
  existant?: { programme: Programme; creneau: Creneau };
  ouvert: boolean;
  fermer: () => void;
}

type Action = "page" | "rotation" | "off" | "refresh";

const actionDe = (creneau: Creneau | undefined): Action => (creneau?.off ? "off" : creneau?.pages.length ? "rotation" : "page");

const JOURS = [1, 2, 3, 4, 5, 6, 7];

/** Les étapes partagent un seul cadre : la fenêtre ne se referme pas de l’une à l’autre. */
export function FenetreCreneau({ ecrans, eteignables, pages, maintenant, depart, existant, ouvert, fermer }: Props) {
  const aujourdhui = jourDe(maintenant);
  const choix = existant ? portees(existant.creneau, depart.jour, aujourdhui) : [];
  const [portee, setPortee] = useState(choix[0]?.portee);
  const choisi = choix.find((c) => c.portee === portee);
  const [etape, setEtape] = useState<"jours" | "formulaire">(existant ? "jours" : "formulaire");
  const [ecran, setEcran] = useState(depart.ecran);
  const [demandee, setDemandee] = useState<Action>(actionDe(existant?.creneau));
  const eteignable = eteignables.includes(ecran);
  // L’écran choisi ensuite ne sait pas forcément s’éteindre.
  const action = demandee === "off" && !eteignable ? "page" : demandee;
  const [{ jour: jourPropose, ...proposes }] = useState(() => proposer(depart, maintenant));
  const [horaires, setHoraires] = useState<Horaires>({ ...proposes, last: "" });
  const [uneFois, setUneFois] = useState(false);
  const [jour, setJour] = useState(jourPropose);
  const pageHabituelle = existant?.creneau.page === null && actionDe(existant.creneau) === "page";
  const page = useChoixPageEnregistree(pages, t("Page", "Page"), existant?.creneau.page, pageHabituelle ? existant.programme.usual : undefined);
  const alternance = useAlternance(pages, existant?.creneau.pages);
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  /** Une ligne vide n’est signalée qu’après un premier envoi, puis tant qu’elle le reste. */
  const [essaye, setEssaye] = useState(false);
  const [conflit, setConflit] = useState<Conflit | null>(null);
  const [cedent, setCedent] = useState<string[]>([]);

  const nomEcran = ecrans.find((e) => e.id === ecran)?.label ?? "";
  const changer = (champs: Partial<Horaires>) => setHoraires((h) => ({ ...h, ...champs }));
  const demandes: Horaires = uneFois ? { ...horaires, weekdays: [], first: jour, last: "" } : horaires;
  const { weekdays, first, last, start, end } = demandes;
  const complet = (uneFois || weekdays.length > 0) && first && start && (action === "refresh" || (end && { page: page.nom, rotation: alternance.complet, off: true }[action]));

  const ajouter = async (heures: Pick<Horaires, "start" | "end">, places: string[]) => {
    setEssaye(true);
    if (action === "rotation" && !alternance.complet) return setRefus(null);
    setEnCours(true);
    setRefus(null);
    try {
      const jours = { weekdays: weekdays.join(","), first, last };
      const chemin = `/app/api/displays/${encodeURIComponent(ecran)}`;
      const { message } =
        action === "refresh"
          ? await soumettre(`${chemin}/refreshes`, { ...jours, time: start })
          : await soumettre(existant ? `${chemin}/slots/${encodeURIComponent(existant.creneau.id)}` : `${chemin}/slots`, {
              ...jours,
              ...heures,
              ...(action === "page" ? { page: await page.obtenir() } : { action }),
              ...(action === "rotation" && { pages: alternance.tours.map((tour) => `${tour.page}:${tour.seconds}`).join(",") }),
              giving_way: places.join(","),
              ...(choisi && { reach: choisi.portee }),
            });
      annoncer(message);
      void relire();
      relireProgrammes();
      fermer();
    } catch (erreur) {
      const gene = erreur instanceof ErreurApi && erreur.code === "slot_conflict" ? (erreur.corps as { conflict: Conflit }).conflict : null;
      if (gene) {
        changer(heures);
        setCedent(places);
      }
      setConflit(gene);
      setRefus(gene ? null : (erreur as Error).message);
    } finally {
      setEnCours(false);
    }
  };

  const cadre = (titre: string, texte: string, corps: ReactNode, actions: ReactNode) => (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content>
        <LayerDialog.Title>{titre}</LayerDialog.Title>
        <LayerDialog.Description>{texte}</LayerDialog.Description>
        <LayerDialog.Body>{corps}</LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={t("Annuler", "Cancel")}>{actions}</LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );

  const nomModifie = existant && nomDePageVue(adresseDePage(existant.creneau, existant.programme, pages), pages);
  if (existant && nomModifie && choisi && etape === "jours") {
    const { creneau, programme } = existant;
    const modifier = () => {
      const { weekdays, last, start, end } = creneau;
      setHoraires({ weekdays, first: choisi.jour, last: last ?? "", start, end });
      setUneFois(choisi.portee === "day" || estUnique(creneau));
      setJour(choisi.jour);
      setRefus(null);
      setEtape("formulaire");
    };
    const supprimer = async () => {
      setEnCours(true);
      const raison = await executer(`/app/api/displays/${encodeURIComponent(programme.id)}/slots/${encodeURIComponent(creneau.id)}/delete`, { reach: choisi.portee, first: choisi.jour });
      setEnCours(false);
      setRefus(raison);
      if (raison === null) fermer();
    };
    const quand = `${enMots(creneau)}, ${plage(creneau.start, creneau.end)}.${periode(creneau, aujourdhui)}`;
    return cadre(
      nomModifie,
      t(`Sur « ${nomEcran} », ${quand}`, `On “${nomEcran}”, ${quand}`),
      <JoursConcernes {...{ choix, choisi, enCours, refus }} choisir={setPortee} unique={estUnique(creneau)} habituelle={nomDePageVue(programme.usual, pages)} supprimer={() => void supprimer()} />,
      // Une clé à part : devenu le bouton d’envoi pendant le clic, il enverrait aussitôt le formulaire.
      <LayerDialog.Action key="modifier" disabled={enCours} onClick={modifier}>{t("Modifier", "Change")}</LayerDialog.Action>,
    );
  }

  if (conflit)
    return cadre(
      t("Deux créneaux se chevauchent", "Two slots overlap"),
      ouSeGenent(conflit, nomEcran),
      <Conflits
        // Un autre conflit repart de son propre choix.
        key={`${conflit.slot.id} ${conflit.start}`}
        conflit={conflit}
        nouveau={{ ...demandes, off: action === "off", pages: action === "rotation" ? alternance.tours : [] }}
        noms={[{ page: page.nom, rotation: nomDePageVue(enAlternance(alternance.tours), pages), off: nomDePageVue(ETEINT, pages) }[action as Exclude<Action, "refresh">], nomDuCreneau(conflit.slot, pages)]}
        pages={pages}
        revenir={() => {
          setConflit(null);
          setCedent([]);
        }}
        choisir={(heures, cede) => void ajouter(heures ?? { start, end }, cede ? [...cedent, cede] : cedent)}
      />,
      <LayerDialog.Action type="submit" form="corriger" loading={enCours}>{existant ? t("Corriger et enregistrer", "Fix and save") : t("Corriger et ajouter", "Fix and add")}</LayerDialog.Action>,
    );

  const raison = refus ?? (essaye && action === "rotation" && !alternance.complet ? t("Choisissez une page à chaque ligne.", "Choose a page on each line.") : null);
  const surEcran = t(`Sur « ${nomEcran} »`, `On “${nomEcran}”`);
  return cadre(
    existant ? t(`Modifier « ${nomModifie} »`, `Change “${nomModifie}”`) : t("Ajouter un créneau", "Add a slot"),
    !existant ? t("Ce que l’écran affiche, puis quand.", "What the display shows, then when.") : choix.length > 1 && choisi ? `${surEcran} · ${choisi.titre}` : surEcran,
    <form
      id="ajouter-creneau"
      noValidate
      className="flex flex-col gap-5"
      onSubmit={(e) => {
        e.preventDefault();
        void ajouter({ start, end }, []);
      }}
    >
      {!existant && ecrans.length > 1 && <Select label={t("Écran", "Display")} className="w-full" value={ecran} onValueChange={(v) => setEcran(String(v))} items={Object.fromEntries(ecrans.map((e) => [e.id, e.label]))} />}
      <Radio.Group legend={t("Que doit faire l’écran ?", "What should the display do?")} appearance="card" orientation="horizontal" controlPosition="start" value={action} onValueChange={(v) => setDemandee(v as Action)}>
        <Radio.Item value="page" label={<Choix icone={BrowserIcon} texte={t("Afficher une page", "Show a page")} />} />
        <Radio.Item value="rotation" label={<Choix icone={SwapIcon} texte={t("Alterner des pages", "Alternate pages")} />} />
        {eteignable && <Radio.Item value="off" label={<Choix icone={PowerIcon} texte={t("S’éteindre", "Turn off")} />} />}
        {!existant && <Radio.Item value="refresh" label={<Choix icone={ArrowClockwiseIcon} texte={t("Rafraîchir la page", "Refresh the page")} />} />}
      </Radio.Group>
      {action === "page" && page.champ}
      {action === "rotation" && alternance.champ}
      {action === "off" && <p className="m-0 text-sm text-pretty text-kumo-subtle">{t("L’écran se rallume tout seul à la fin du créneau.", "The display turns back on by itself at the end of the slot.")}</p>}
      {action === "refresh" && (
        <p className="m-0 text-sm text-pretty text-kumo-subtle">
          {t("Recharge la page affichée à cette heure-là, sans changer de lien. Utile quand vous venez de corriger un prix.", "Reloads the page shown at that time, without changing its link. Useful after fixing a price.")}
        </p>
      )}
      {!existant && (
        <Radio.Group legend={t("Quand ?", "When?")} appearance="segmented" value={uneFois ? "fois" : "semaine"} onValueChange={(v) => setUneFois(v === "fois")}>
          <Radio.Item value="semaine" label={t("Chaque semaine", "Every week")} />
          <Radio.Item value="fois" label={t("Une seule fois", "Only once")} />
        </Radio.Group>
      )}
      {uneFois ? (
        choisi?.portee !== "day" && <Input type="date" label={t("Jour", "Day")} value={jour} min={aujourdhui} onChange={(e) => setJour(e.target.value)} />
      ) : (
        <JoursDeSemaine choisis={weekdays} changer={(rangs) => changer({ weekdays: rangs })} />
      )}
      <div className="grid grid-cols-2 gap-3">
        <Input type="time" label={action === "refresh" ? t("À", "At") : t("À partir de", "From")} value={start} onChange={(e) => changer({ start: e.target.value })} />
        {action !== "refresh" && <Input type="time" label={t("Jusqu’à", "Until")} value={end} onChange={(e) => changer({ end: e.target.value })} />}
      </div>
      {!uneFois && (
        <div className="grid grid-cols-2 gap-3">
          <Input type="date" label={t("Premier jour", "First day")} value={first} onChange={(e) => changer({ first: e.target.value })} />
          <Input type="date" label={t("Dernier jour", "Last day")} required={false} value={last} min={first} onChange={(e) => changer({ last: e.target.value })} />
        </div>
      )}
      {raison && <Message ton="error" texte={raison} />}
      {!raison && complet && (
        <p aria-live="polite" className="m-0 flex gap-2.5 rounded-lg bg-kumo-canvas px-3.5 py-3 text-sm text-pretty text-kumo-default ring ring-kumo-hairline">
          <CheckIcon size={16} className="mt-0.5 shrink-0 text-kumo-subtle" />
          {action === "page" && resumer(page.nom, nomEcran, demandes, aujourdhui)}
          {action === "rotation" && resumerAlternance(alternance.tours, nomEcran, demandes, aujourdhui)}
          {action === "off" && resumerExtinction(nomEcran, demandes, aujourdhui)}
          {action === "refresh" && resumerRafraichissement(nomEcran, demandes, aujourdhui)}
        </p>
      )}
    </form>,
    <LayerDialog.Action key="envoyer" type="submit" form="ajouter-creneau" loading={enCours}>
      {existant ? t("Enregistrer", "Save") : action === "refresh" ? t("Ajouter le rafraîchissement", "Add the refresh") : t("Ajouter le créneau", "Add the slot")}
    </LayerDialog.Action>,
  );
}

function Choix({ icone: Icone, texte }: { icone: Icon; texte: string }) {
  return <span className="flex items-center gap-2.5"><Icone size={18} aria-hidden="true" className="shrink-0 text-kumo-subtle max-[420px]:hidden" />{texte}</span>;
}

interface PropsJours {
  choix: readonly ChoixPortee[];
  choisi: ChoixPortee;
  choisir: (portee: Portee) => void;
  unique: boolean;
  habituelle: string;
  enCours: boolean;
  refus: string | null;
  supprimer: () => void;
}

/** Avant de modifier ou de supprimer : un seul jour, la suite, ou toutes les semaines. */
function JoursConcernes({ choix, choisi, choisir, unique, habituelle, enCours, refus, supprimer }: PropsJours) {
  const suppression = {
    day: t("Supprimer ce jour-là", "Delete on that day"),
    following: t("Supprimer à partir de ce jour", "Delete from that day on"),
    always: unique ? t("Supprimer le créneau", "Delete the slot") : t("Supprimer toutes les semaines", "Delete every week"),
  }[choisi.portee];
  return (
    <div className="flex flex-col gap-5">
      {refus && <Message ton="error" texte={refus} />}
      {choix.length > 1 && (
        <Radio.Group legend={t("Quels jours voulez-vous changer ?", "Which days would you like to change?")} appearance="card" controlPosition="start" value={choisi.portee} onValueChange={(v) => choisir(v as Portee)}>
          {choix.map((c) => (
            <Radio.Item key={c.portee} value={c.portee} label={c.titre} description={c.texte} />
          ))}
        </Radio.Group>
      )}
      <div className="flex flex-col gap-2">
        <Button variant="secondary-destructive" className="self-start max-sm:h-11" loading={enCours} onClick={supprimer}>{suppression}</Button>
        <p className="m-0 text-sm text-pretty text-kumo-subtle">
          {unique
            ? t("Si vous le supprimez, le programme de la semaine reprend sa place ce jour-là.", "If you delete it, the weekly schedule takes over again on that day.")
            : t(`Si vous le supprimez, « ${habituelle} », la page habituelle, s’affichera à sa place.`, `If you delete it, “${habituelle}”, the usual page, will be shown instead.`)}
        </p>
      </div>
    </div>
  );
}

function JoursDeSemaine({ choisis, changer }: { choisis: number[]; changer: (rangs: number[]) => void }) {
  return (
    <fieldset className="m-0 grid min-w-0 grid-cols-7 gap-1 border-0 p-0 sm:gap-1.5">
      <legend className="sr-only">{t("Jours de la semaine", "Days of the week")}</legend>
      {JOURS.map((rang) => (
        <label key={rang} className="jour-choix">
          <input type="checkbox" aria-label={nomDuJour(rang)} checked={choisis.includes(rang)} onChange={(e) => changer(JOURS.filter((r) => (r === rang ? e.target.checked : choisis.includes(r))))} />
          {nomDuJour(rang, "short")}
        </label>
      ))}
    </fieldset>
  );
}

/* ------------------------------------------------------------------------- Conflit */

function ouSeGenent({ start, end }: Conflit, ecran: string): string {
  const jour = libelleJour(jourDe(start), "long");
  return t(
    `Sur « ${ecran} », le ${jour}, de ${heure(start)} à ${heure(end)}. Un écran ne peut suivre qu’un créneau à la fois.`,
    `On “${ecran}”, on ${jour}, from ${heure(start)} to ${heure(end)}. A display can only follow one slot at a time.`,
  );
}

interface PropsConflits {
  conflit: Conflit;
  nouveau: Horaires & Pick<Creneau, "off" | "pages">;
  /** Le nouveau, puis l’ancien. */
  noms: [string, string];
  pages: readonly PageEnregistree[];
  revenir: () => void;
  choisir: (heures: Pick<Horaires, "start" | "end"> | undefined, cede: string | undefined) => void;
}

export function Conflits({ conflit, nouveau, noms, pages, revenir, choisir }: PropsConflits) {
  const [nomNouveau, nomAncien] = noms;
  const possibles = propositions(conflit, nouveau, nomNouveau, nomAncien);
  const [choix, setChoix] = useState("0");
  return (
    <form
      id="corriger"
      className="flex flex-col gap-5"
      onSubmit={(e) => {
        e.preventDefault();
        const proposition = possibles[Number(choix)];
        choisir(proposition?.champs, proposition?.cede);
      }}
    >
      <Comparaison conflit={conflit} nouveau={nouveau} noms={noms} pages={pages} />
      <Radio.Group legend={t("Que voulez-vous faire ?", "What would you like to do?")} appearance="card" controlPosition="start" value={choix} onValueChange={(v) => setChoix(String(v))}>
        {possibles.map((p, rang) => (
          <Radio.Item key={p.titre} value={String(rang)} label={p.titre} description={p.texte} />
        ))}
      </Radio.Group>
      <Button variant="secondary" className="self-start" onClick={revenir}>{t("Changer les heures", "Change the times")}</Button>
    </form>
  );
}

function Comparaison({ conflit, nouveau, noms: [nomNouveau, nomAncien], pages }: Pick<PropsConflits, "conflit" | "nouveau" | "noms" | "pages">) {
  const { ancien, nouveau: ajoute, commun, regle } = comparer(conflit.slot, nouveau, conflit);
  const etendue = regle.fin - regle.debut;
  const place = (debut: number, fin: number): CSSProperties => ({ marginLeft: `${((debut - regle.debut) / etendue) * 100}%`, width: `${((fin - debut) / etendue) * 100}%` });
  const retrait = (creneau: typeof ancien): CSSProperties => {
    const texte = placeDuTexte(creneau, commun);
    const part = (minutes: number) => `${(minutes / (creneau.fin - creneau.debut)) * 100}%`;
    return {
      ...(texte.debut > creneau.debut && { paddingLeft: `calc(${part(texte.debut - creneau.debut)} + 8px)` }),
      ...(texte.fin < creneau.fin && { paddingRight: `calc(${part(creneau.fin - texte.fin)} + 4px)` }),
    };
  };
  const reperes = Array.from({ length: Math.floor(etendue / regle.pas) + 1 }, (_, i) => regle.debut + i * regle.pas);
  const couleur = (creneau: Pick<Creneau, "page">) => pageDe({ id: creneau.page, url: "" }, pages)?.color;
  const nouvelle = pages.find((page) => page.name === nomNouveau)?.color;
  const heures = ({ start, end }: { start: string; end: string }) => `${heure(start)} – ${heure(end)}`;
  return (
    <div className="calendrier rounded-lg px-3.5 pt-3 pb-3.5 ring ring-kumo-line">
      <div aria-hidden="true" className="chiffres relative mb-1.5 h-4 text-xs text-kumo-subtle">
        {reperes.map((minute, rang) => (
          <span key={minute} style={{ left: `${((minute - regle.debut) / etendue) * 100}%` }} className={cn("absolute", rang === reperes.length - 1 ? "-translate-x-full" : rang > 0 && "-translate-x-1/2", rang % 2 === 1 && "max-sm:hidden")}>
            {heure(depuisMinutes((minute + 1440) % 1440))}
          </span>
        ))}
      </div>
      <ol className="relative m-0 flex list-none flex-col gap-1.5 p-0">
        <li className="h-14 max-sm:h-19" style={place(ancien.debut, ancien.fin)}>
          <div style={retrait(ancien)} className={cn("creneau", conflit.slot.off && "eteint", conflit.slot.pages.length > 0 && "alterne", estUnique(conflit.slot) && "unique", couleur(conflit.slot) && `page-${couleur(conflit.slot)}`)}>
            <b className="truncate">{nomAncien}</b>
            <span>{t("Déjà prévu", "Already planned")} <span className="inline-block max-w-full">{heures(conflit.slot)}</span></span>
          </div>
        </li>
        <li className="h-14 max-sm:h-19" style={place(ajoute.debut, ajoute.fin)}>
          <div style={retrait(ajoute)} className={cn("creneau", nouveau.off && "eteint", nouveau.pages.length > 0 && "alterne", estUnique(nouveau) && "unique", nouvelle && `page-${nouvelle}`)}>
            <b className="truncate">{nomNouveau}</b>
            <span>{t("Nouveau", "New")} <span className="inline-block max-w-full">{heures(nouveau)}</span></span>
          </div>
        </li>
        <li aria-hidden="true" style={place(commun.debut, commun.fin)} className="pointer-events-none absolute -inset-y-1 left-0 rounded border-2 border-dashed border-kumo-warning" />
      </ol>
    </div>
  );
}
