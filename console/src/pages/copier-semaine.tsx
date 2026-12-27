// SPDX-License-Identifier: AGPL-3.0-only
/** Copier un programme vers d’autres écrans, ou une semaine vers la suivante. */
import { Checkbox, LayerDialog, Radio, Select } from "@cloudflare/kumo";
import { useState, type ReactNode } from "react";
import { executer } from "../api/etat.ts";
import { lireCopie, type Copie } from "../api/programmes.ts";
import { ajouterJours, libelleJour, libelleSemaine, lignesDe, type Extrait, type PageEnregistree } from "../calendrier.ts";
import { Message } from "../composants.tsx";
import type { Ecran } from "../ecrans.ts";
import { t } from "../langue.ts";

export interface DepartCopie {
  source: string;
  lundi: string;
  /** Lue avant d’ouvrir la fenêtre. */
  copie: Copie;
  /** Les écrans que l’on peut copier, quand la page affichée n’en désigne pas un. */
  sources?: readonly string[];
  /** L’écran à remplir, quand on part d’un calendrier vide. */
  cible?: string;
}

interface Props {
  ecrans: readonly Ecran[];
  /** Ceux que TWT Cast peut éteindre et rallumer. */
  eteignables: readonly string[];
  pages: readonly PageEnregistree[];
  depart: DepartCopie;
  ouvert: boolean;
  fermer: () => void;
}

const nombre = ({ slots, refreshes }: Extrait) => slots.length + refreshes.length;

export function CopierSemaine({ ecrans, eteignables, pages, depart, ouvert, fermer }: Props) {
  const { lundi, sources, cible } = depart;
  const [source, setSource] = useState(depart.source);
  const [copie, setCopie] = useState(depart.copie);
  const [vers, setVers] = useState<"ecrans" | "suivante">(copie.displays.length > 0 ? "ecrans" : "suivante");
  const [choisis, setChoisis] = useState<string[]>(() => (cible ? [cible] : copie.displays.length === 1 ? copie.displays.filter((e) => e.showable).map((e) => e.id) : []));
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);

  const nomDe = (id: string) => ecrans.find((e) => e.id === id)?.label ?? "";
  const nomSource = nomDe(source);
  const cibles = copie.displays.filter((e) => choisis.includes(e.id));
  const remplaces = cibles.filter((e) => nombre(e.replaced) > 0);
  const toujoursAllumes = copie.program.slots.some((creneau) => creneau.off) ? cibles.filter((e) => !eteignables.includes(e.id)) : [];
  const aCopier = vers === "ecrans" ? copie.program : copie.next_week;
  const possible = nombre(aCopier) > 0 && (vers === "suivante" || (cibles.length > 0 && cibles.every((e) => e.showable)));

  const relire = async (id: string) => {
    setEnCours(true);
    try {
      setCopie(await lireCopie(id, lundi));
      setSource(id);
      setChoisis((avant) => avant.filter((e) => e !== id));
    } catch (erreur) {
      setRefus((erreur as Error).message);
    }
    setEnCours(false);
  };
  const changerSource = (id: string) => {
    setRefus(null);
    void relire(id);
  };
  const copier = async () => {
    setEnCours(true);
    const remplace = cibles.flatMap(({ replaced }) => [...replaced.slots, ...replaced.refreshes].map((element) => element.id));
    const raison = await executer(`/app/api/displays/${encodeURIComponent(source)}/copy`, {
      first: lundi,
      ...(vers === "ecrans" && { displays: choisis.join(","), replaced: remplace.join(",") }),
    });
    setEnCours(false);
    if (raison === null) return fermer();
    setRefus(raison);
    // Le programme a pu changer : la fenêtre montre alors ce qu’il est devenu.
    await relire(source);
  };

  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content>
        <LayerDialog.Title>{cible ? t("Copier un autre écran", "Copy another display") : t("Copier la semaine", "Copy the week")}</LayerDialog.Title>
        <LayerDialog.Description>
          {cible ? t(`Vers « ${nomDe(cible)} ».`, `To “${nomDe(cible)}”.`) : t(`De « ${nomSource} », semaine du ${libelleSemaine(lundi)}.`, `From “${nomSource}”, week of ${libelleSemaine(lundi)}.`)}
        </LayerDialog.Description>
        <LayerDialog.Body>
          <form
            id="copier-semaine"
            className="flex flex-col gap-5"
            onSubmit={(e) => {
              e.preventDefault();
              void copier();
            }}
          >
            {refus && <Message ton="error" texte={refus} />}
            {sources && sources.length > 1 && <Select label={t("Écran à copier", "Display to copy")} className="w-full" value={source} onValueChange={(id) => changerSource(String(id))} items={Object.fromEntries(sources.map((id) => [id, nomDe(id)]))} />}
            {!cible && copie.displays.length > 0 && (
              <Radio.Group legend={t("Où la copier ?", "Copy it where?")} appearance="segmented" value={vers} onValueChange={(v) => setVers(v as typeof vers)}>
                <Radio.Item value="ecrans" label={t("Vers un autre écran", "To another display")} />
                <Radio.Item value="suivante" label={t("Vers la semaine suivante", "To the next week")} />
              </Radio.Group>
            )}
            {vers === "ecrans" ? (
              <>
                {!cible && (
                  <Checkbox.Group legend={t("Quels écrans ?", "Which displays?")} appearance="card" controlFirst value={choisis} onValueChange={setChoisis}>
                    {copie.displays.map(({ id, replaced, showable }) => (
                      <Checkbox.Item key={id} value={id} disabled={!showable} label={nomDe(id)} description={showable ? dejaPrevus(nombre(replaced)) : t("Une page de ce programme ne peut pas s’y afficher.", "A page of this schedule cannot be shown there.")} />
                    ))}
                  </Checkbox.Group>
                )}
                {nombre(copie.program) === 0 ? (
                  <Note>{t(`« ${nomSource} » n’a aucun créneau à copier à partir de cette semaine.`, `“${nomSource}” has no slot to copy from this week on.`)}</Note>
                ) : (
                  cibles.length > 0 && (
                    <Note>
                      {t(
                        `À partir du ${libelleJour(copie.first, "long")}, ${noms(cibles.map((e) => nomDe(e.id)))} ${cibles.length > 1 ? "suivront" : "suivra"} le même programme que « ${nomSource} ». La page habituelle ne change pas.`,
                        `From ${libelleJour(copie.first, "long")} on, ${noms(cibles.map((e) => nomDe(e.id)))} will follow the same schedule as “${nomSource}”. The usual page does not change.`,
                      )}
                    </Note>
                  )
                )}
                {toujoursAllumes.length > 0 && (
                  <Message
                    ton="alert"
                    titre={t("« Écran éteint » ne sera pas copié", "“Display off” will not be copied")}
                    texte={t(
                      `${noms(toujoursAllumes.map((e) => nomDe(e.id)))} ne ${toujoursAllumes.length > 1 ? "peuvent" : "peut"} pas s’éteindre depuis TWT Cast. À ces heures-là, la page habituelle s’affichera.`,
                      `${noms(toujoursAllumes.map((e) => nomDe(e.id)))} cannot be turned off from TWT Cast. At those times, the usual page will be shown.`,
                    )}
                  />
                )}
                {remplaces.map(({ id, replaced }) => (
                  <Lignes key={id} titre={seraRemplace(nombre(replaced), nomDe(id))} extrait={replaced} pages={pages} />
                ))}
              </>
            ) : (
              <>
                {nombre(copie.next_week) > 0 && <Lignes titre={seraCopie(nombre(copie.next_week))} extrait={copie.next_week} pages={pages} />}
                <Note>
                  {nombre(copie.next_week) === 0 && t(`Aucun créneau d’un seul jour à copier vers la semaine du ${libelleSemaine(ajouterJours(lundi, 7))}. `, `No single-day slot to copy to the week of ${libelleSemaine(ajouterJours(lundi, 7))}. `)}
                  {t("Les créneaux de chaque semaine s’y répètent déjà. Aucun créneau ne sera supprimé.", "Weekly slots already repeat there. No slot will be deleted.")}
                </Note>
              </>
            )}
          </form>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={t("Annuler", "Cancel")}>
          <LayerDialog.Action type="submit" form="copier-semaine" disabled={!possible} loading={enCours}>{cible ? t("Copier le programme", "Copy the schedule") : t("Copier la semaine", "Copy the week")}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

const noms = (liste: string[]) => new Intl.ListFormat(t("fr-FR", "en-GB")).format(liste.map((nom) => t(`« ${nom} »`, `“${nom}”`)));
const dejaPrevus = (n: number) => (n === 0 ? t("Aucun créneau", "No slot") : n === 1 ? t("1 créneau déjà prévu", "1 slot already planned") : t(`${n} créneaux déjà prévus`, `${n} slots already planned`));
const seraRemplace = (n: number, ecran: string) => (n === 1 ? t(`1 créneau de « ${ecran} » sera remplacé`, `1 slot of “${ecran}” will be replaced`) : t(`${n} créneaux de « ${ecran} » seront remplacés`, `${n} slots of “${ecran}” will be replaced`));
const seraCopie = (n: number) => (n === 1 ? t("1 créneau sera copié", "1 slot will be copied") : t(`${n} créneaux seront copiés`, `${n} slots will be copied`));

function Note({ children }: { children: ReactNode }) {
  return <p aria-live="polite" className="m-0 text-sm text-pretty text-kumo-subtle">{children}</p>;
}

function Lignes({ titre, extrait, pages }: { titre: string; extrait: Extrait; pages: readonly PageEnregistree[] }) {
  return (
    <div className="flex flex-col gap-2">
      <h3 className="m-0 text-base font-medium text-kumo-default">{titre}</h3>
      <ul className="m-0 list-none divide-y divide-kumo-hairline rounded-lg p-0 ring ring-kumo-line">
        {lignesDe(extrait, pages).map((ligne) => (
          <li key={ligne.id} className="px-3.5 py-2.5 text-base text-kumo-default">
            {ligne.titre}
            <span className="chiffres block text-sm text-kumo-subtle">{ligne.texte}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}
