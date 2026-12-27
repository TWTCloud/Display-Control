// SPDX-License-Identifier: AGPL-3.0-only
/** Les fenêtres du calendrier, partagées avec la fiche d’un écran. */
import { LayerDialog, Select } from "@cloudflare/kumo";
import { useState } from "react";
import { executer } from "../api/etat.ts";
import {
  enMots, heure, jourDe, periode,
  type Creneau, type PageEnregistree, type Programme, type Rafraichissement,
} from "../calendrier.ts";
import { Confirmation, Message } from "../composants.tsx";
import type { Ecran } from "../ecrans.ts";
import { t } from "../langue.ts";
import { useChoixPageEnregistree } from "./choix-page.tsx";
import { CopierSemaine, type DepartCopie } from "./copier-semaine.tsx";
import { FenetreCreneau, type Depart } from "./creneau.tsx";

export type Sujet =
  | { nom: "ajout"; depart: Depart }
  | { nom: "creneau"; programme: Programme; creneau: Creneau; /** Celui du passage que l’on a touché. */ jour: string }
  | { nom: "rafraichissement"; programme: Programme; rafraichissement: Rafraichissement }
  | { nom: "habituelle"; programme: Programme }
  | { nom: "copie"; depart: DepartCopie }
  | { nom: "fuseau"; actuel: string };

interface Demande {
  /** Pris à l’ouverture : une relecture ne change pas la saisie. */
  sujet: Sujet;
  ouvert: boolean;
  /** Change à chaque ouverture : la fenêtre repart d’un formulaire neuf. */
  numero: number;
}

export function useFenetreCalendrier() {
  const [demande, setDemande] = useState<Demande | null>(null);
  return {
    demande,
    ouvrir: (sujet: Sujet) => setDemande((d) => ({ sujet, ouvert: true, numero: (d?.numero ?? 0) + 1 })),
    fermer: () => setDemande((d) => d && { ...d, ouvert: false }),
  };
}

interface Contexte {
  ecrans: readonly Ecran[];
  programmes: readonly Programme[];
  pages: readonly PageEnregistree[];
  maintenant: string;
  fermer: () => void;
}

export function FenetreCalendrier({ demande, ...contexte }: Contexte & { demande: Demande | null }) {
  return demande && <Fenetre key={demande.numero} {...contexte} sujet={demande.sujet} ouvert={demande.ouvert} />;
}

function Fenetre({ sujet, ecrans, programmes, pages, maintenant, ouvert, fermer }: Contexte & { sujet: Sujet; ouvert: boolean }) {
  const cadre = { ouvert, fermer };
  const eteignables = programmes.filter((p) => p.switches_off).map((p) => p.id);
  const commun = { ...cadre, ecrans, eteignables, pages, maintenant };
  if (sujet.nom === "ajout") return <FenetreCreneau {...commun} depart={sujet.depart} />;
  if (sujet.nom === "creneau") return <FenetreCreneau {...commun} depart={{ ecran: sujet.programme.id, jour: sujet.jour }} existant={sujet} />;
  if (sujet.nom === "copie") return <CopierSemaine {...commun} depart={sujet.depart} />;
  if (sujet.nom === "fuseau") return <Fuseau {...cadre} actuel={sujet.actuel} />;

  const { programme } = sujet;
  const ecran = ecrans.find((e) => e.id === programme.id)?.label ?? "";
  const chemin = `/app/api/displays/${encodeURIComponent(programme.id)}`;
  if (sujet.nom === "habituelle") return <PageHabituelle {...cadre} ecran={ecran} chemin={chemin} actuelle={programme.usual.id} pages={pages} />;
  const { rafraichissement } = sujet;
  const a = heure(rafraichissement.time);
  const quand = `${enMots(rafraichissement)}, ${t(`à ${a}`, `at ${a}`)}.${periode(rafraichissement, jourDe(maintenant))}`;
  return (
    <Confirmation
      {...cadre}
      titre={t("Rafraîchissement de la page", "Page refresh")}
      action={t("Supprimer le rafraîchissement", "Delete the refresh")}
      texte={
        <>
          <p className="m-0">{t(`Sur « ${ecran} », ${quand}`, `On “${ecran}”, ${quand}`)}</p>
          <p className="mt-3 mb-0 text-kumo-subtle">{t("Si vous le supprimez, l’écran gardera sa page sans la recharger à cette heure-là.", "If you delete it, the display will keep its page without reloading it at that time.")}</p>
        </>
      }
      surAction={() => executer(`${chemin}/refreshes/${encodeURIComponent(rafraichissement.id)}/delete`)}
    />
  );
}

function PageHabituelle({ ecran, chemin, actuelle, pages, ouvert, fermer }: { ecran: string; chemin: string; actuelle: string | null; pages: readonly PageEnregistree[]; ouvert: boolean; fermer: () => void }) {
  const page = useChoixPageEnregistree(pages, t("Page", "Page"), actuelle);
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const envoyer = async () => {
    setEnCours(true);
    const raison = await page.obtenir().then((id) => executer(`${chemin}/usual-page`, { page: id }), (erreur: Error) => erreur.message);
    setEnCours(false);
    setRefus(raison);
    if (raison === null) fermer();
  };
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content>
        <LayerDialog.Title>{t("Changer la page habituelle", "Change the usual page")}</LayerDialog.Title>
        <LayerDialog.Description>{t(`« ${ecran} » l’affiche en dehors des créneaux.`, `“${ecran}” shows it outside of slots.`)}</LayerDialog.Description>
        <LayerDialog.Body>
          <form
            id="page-habituelle"
            noValidate
            className="flex flex-col gap-5"
            onSubmit={(e) => {
              e.preventDefault();
              void envoyer();
            }}
          >
            {page.champ}
            {refus && <Message ton="error" texte={refus} />}
          </form>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={t("Annuler", "Cancel")}>
          <LayerDialog.Action type="submit" form="page-habituelle" loading={enCours}>{t("Enregistrer", "Save")}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

/** « Europe/Paris » se cherche par sa ville. */
const enVille = (fuseau: string): string => {
  const [region, ...ville] = fuseau.replaceAll("_", " ").split("/");
  return ville.length > 0 ? `${ville.toReversed().join(", ")} (${region})` : fuseau;
};

function Fuseau({ actuel, ouvert, fermer }: { actuel: string; ouvert: boolean; fermer: () => void }) {
  const [choisi, setChoisi] = useState(actuel);
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const [fuseaux] = useState(() => [...new Set([actuel, "UTC", ...Intl.supportedValuesOf("timeZone")])].map((value) => ({ value, label: enVille(value) })).toSorted((a, b) => a.label.localeCompare(b.label)));
  const envoyer = async () => {
    setEnCours(true);
    const raison = await executer("/app/api/schedule/time-zone", { time_zone: choisi });
    setEnCours(false);
    setRefus(raison);
    if (raison === null) fermer();
  };
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content>
        <LayerDialog.Title>{t("Heure du calendrier", "Calendar time")}</LayerDialog.Title>
        <LayerDialog.Description>{t("Les créneaux de tous les écrans suivent l’heure de cette ville, y compris l’heure d’été.", "The slots of every display follow the time of this city, including daylight saving time.")}</LayerDialog.Description>
        <LayerDialog.Body>
          <div className="flex flex-col gap-5">
            <Select label={t("Ville", "City")} className="w-full" value={choisi} onValueChange={(v) => setChoisi(String(v))} items={fuseaux} />
            {refus && <Message ton="error" texte={refus} />}
          </div>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={t("Annuler", "Cancel")}>
          <LayerDialog.Action loading={enCours} onClick={() => void envoyer()}>{t("Enregistrer", "Save")}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}
