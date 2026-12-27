// SPDX-License-Identifier: AGPL-3.0-only
/** Choisir plusieurs pages, leur ordre et la durée de chacune. */
import { Button, Select } from "@cloudflare/kumo";
import { ArrowUpIcon, PlusIcon, XIcon } from "@phosphor-icons/react";
import { useState, type ReactNode } from "react";
import { relire } from "../api/etat.ts";
import { dureeEnMots, type PageEnregistree, type Tour } from "../calendrier.ts";
import { Message } from "../composants.tsx";
import { t } from "../langue.ts";
import { ChampsPage, NomPage, enregistrerPage } from "./choix-page.tsx";
import { LIEN } from "./programme.tsx";

/** Les bornes du contrôleur : `rust/src/web/schedules.rs`. */
const PAGES = { min: 2, max: 20 };
const DUREES = [10, 15, 30, 60, 300];

/** La clé suit la ligne quand elle change de place. `page` est vide tant que rien n’est choisi. */
interface Ligne extends Tour {
  cle: number;
}

const VIDE: Tour = { page: "", seconds: 30 };

export function useAlternance(pages: readonly PageEnregistree[], initiales: readonly Tour[] = []): { champ: ReactNode; tours: Tour[]; complet: boolean } {
  const [lignes, setLignes] = useState<Ligne[]>(() => (initiales.length > 0 ? initiales : [VIDE, VIDE]).map((tour, cle) => ({ ...tour, cle })));
  const [enregistre, setEnregistre] = useState(pages.length === 0);

  const changer = (cle: number, champs: Partial<Tour>) => setLignes((l) => l.map((ligne) => (ligne.cle === cle ? { ...ligne, ...champs } : ligne)));
  const ajouter = (page: string) =>
    setLignes((l) => {
      const libre = page && l.find((ligne) => !ligne.page);
      if (libre) return l.map((ligne) => (ligne === libre ? { ...ligne, page } : ligne));
      return [...l, { ...VIDE, page, cle: Math.max(...l.map(({ cle }) => cle)) + 1 }];
    });
  const monter = (rang: number) => setLignes((l) => [...l.slice(0, rang - 1), ...l.slice(rang, rang + 1), ...l.slice(rang - 1, rang), ...l.slice(rang + 1)]);

  const reste = lignes.length < PAGES.max;
  const champ = (
    <div className="flex flex-col gap-3">
      <span id="pages-dans-l-ordre" className="text-base font-medium text-kumo-default">{t("Pages, dans l’ordre", "Pages, in order")}</span>
      <ol aria-labelledby="pages-dans-l-ordre" className="m-0 flex list-none flex-col gap-2 p-0 max-sm:gap-3">
        {lignes.map(({ cle, page, seconds }, rang) => {
          const numero = rang + 1;
          const nom = pages.find((p) => p.id === page)?.name ?? t(`la page ${numero}`, `page ${numero}`);
          return (
            <li key={cle} className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-2 sm:grid-cols-[minmax(0,1fr)_140px_auto]">
              <div className="min-w-0 max-sm:col-span-2">
                <Select
                  aria-label={t(`Page ${numero}`, `Page ${numero}`)}
                  className="w-full"
                  value={page}
                  placeholder={t("Choisissez une page", "Choose a page")}
                  onValueChange={(valeur) => changer(cle, { page: String(valeur) })}
                  renderValue={() => {
                    const choisie = pages.find((p) => p.id === page);
                    return choisie ? <NomPage vue={choisie} pages={pages} /> : t("Choisissez une page", "Choose a page");
                  }}
                >
                  {pages.map((p) => (
                    <Select.Option key={p.id} value={p.id}>
                      <NomPage vue={p} pages={pages} />
                    </Select.Option>
                  ))}
                </Select>
              </div>
              <Select
                aria-label={t(`Durée de la page ${numero}`, `Duration of page ${numero}`)}
                className="w-full"
                value={String(seconds)}
                onValueChange={(valeur) => changer(cle, { seconds: Number(valeur) })}
                // Une durée fixée ailleurs que dans cette liste y reste.
                items={Object.fromEntries([...DUREES, seconds].map((duree) => [duree, dureeEnMots(duree)]))}
              />
              <span className="flex gap-0.5">
                <Button variant="ghost" shape="square" className="max-sm:size-11" disabled={rang === 0} aria-label={t(`Monter ${nom}`, `Move ${nom} up`)} onClick={() => monter(rang)}><ArrowUpIcon size={16} /></Button>
                <Button variant="ghost" shape="square" className="max-sm:size-11" disabled={lignes.length <= PAGES.min} aria-label={t(`Retirer ${nom}`, `Remove ${nom}`)} onClick={() => setLignes((l) => l.filter((ligne) => ligne.cle !== cle))}><XIcon size={16} /></Button>
              </span>
            </li>
          );
        })}
      </ol>
      {enregistre ? (
        <NouvellePage
          renoncer={pages.length > 0 ? () => setEnregistre(false) : undefined}
          ajouter={(page) => {
            ajouter(page);
            setEnregistre(false);
          }}
        />
      ) : (
        <>
          {reste && <Button variant="secondary" icon={PlusIcon} className="self-start max-sm:h-11" onClick={() => ajouter("")}>{t("Ajouter une page", "Add a page")}</Button>}
          {(reste || lignes.some(({ page }) => !page)) && (
            <p className="m-0 text-sm text-pretty text-kumo-subtle">
              {t("Une page n’est pas dans la liste ?", "A page is not in the list?")}{" "}
              <button type="button" className={LIEN} onClick={() => setEnregistre(true)}>{t("Enregistrez-la", "Save it")}</button>.
            </p>
          )}
        </>
      )}
    </div>
  );
  return { champ, tours: lignes.map(({ page, seconds }) => ({ page, seconds })), complet: lignes.every(({ page }) => page !== "") };
}

/** Sans page enregistrée, il n’y a rien d’autre à faire : `renoncer` manque. */
function NouvellePage({ ajouter, renoncer }: { ajouter: (page: string) => void; renoncer: (() => void) | undefined }) {
  const [nom, setNom] = useState("");
  const [lien, setLien] = useState("");
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const enregistrer = async () => {
    setEnCours(true);
    setRefus(null);
    try {
      const { place } = await enregistrerPage(nom, lien);
      // La liste doit la contenir avant de la montrer choisie.
      await relire();
      ajouter(place.replace("page:", ""));
    } catch (erreur) {
      setRefus((erreur as Error).message);
      setEnCours(false);
    }
  };
  return (
    <div
      className="flex flex-col gap-4 rounded-lg p-3.5 ring ring-kumo-line"
      onKeyDown={(e) => {
        if (e.key !== "Enter" || !(e.target instanceof HTMLInputElement)) return;
        // Sinon « Entrée » enverrait tout le créneau.
        e.preventDefault();
        void enregistrer();
      }}
    >
      <ChampsPage nom={nom} lien={lien} surNom={setNom} surLien={setLien} />
      {refus && <Message ton="error" texte={refus} />}
      <div className="flex flex-wrap gap-2">
        <Button variant="secondary" className="max-sm:h-11" loading={enCours} onClick={() => void enregistrer()}>{t("Enregistrer la page", "Save the page")}</Button>
        {renoncer && <Button variant="ghost" className="max-sm:h-11" disabled={enCours} onClick={renoncer}>{t("Choisir dans la liste", "Choose from the list")}</Button>}
      </div>
    </div>
  );
}
