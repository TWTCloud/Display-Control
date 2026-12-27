// SPDX-License-Identifier: AGPL-3.0-only
/** Désigner une page enregistrée, ou en enregistrer une nouvelle au passage. */
import { Button, Input, Select, cn } from "@cloudflare/kumo";
import { PowerIcon } from "@phosphor-icons/react";
import { useState, type ReactNode } from "react";
import { relire, soumettre } from "../api/etat.ts";
import { nomDePageVue, pageDe, type Couleur, type PageEnregistree, type PageVue } from "../calendrier.ts";
import { completer } from "../ecrans.ts";
import { t } from "../langue.ts";

export function Pastille({ couleur }: { couleur: Couleur | "plusieurs" | undefined }) {
  return <i aria-hidden="true" className={cn("pastille", couleur && (couleur === "plusieurs" ? couleur : `page-${couleur}`))} />;
}

/** Le nom d’une page, avec sa couleur, celui d’un écran éteint ou d’une alternance. */
export function NomPage({ vue, pages, suite, className }: { vue: PageVue; pages: readonly PageEnregistree[]; suite?: string; className?: string }) {
  return (
    <span className={cn("inline-flex min-w-0 items-center gap-1.5", className)}>
      {vue.off ? <PowerIcon size={14} aria-hidden="true" className="shrink-0" /> : <Pastille couleur={vue.turns ? "plusieurs" : pageDe(vue, pages)?.color} />}
      <span className="min-w-0 truncate">{nomDePageVue(vue, pages)}</span>
      {suite && <span className="shrink-0 text-kumo-subtle">{suite}</span>}
    </span>
  );
}

export function ChampsPage({ nom, lien, surNom, surLien }: { nom: string; lien: string; surNom: (nom: string) => void; surLien: (lien: string) => void }) {
  return (
    <>
      <Input label={t("Nom", "Name")} value={nom} onChange={(e) => surNom(e.target.value)} autoComplete="off" maxLength={80} placeholder={t("Menu du midi", "Lunch menu")} />
      <Input
        label={t("Lien", "Link")}
        value={lien}
        onChange={(e) => surLien(e.target.value)}
        inputMode="url"
        autoComplete="off"
        autoCapitalize="none"
        spellCheck={false}
        placeholder="https://menu.example.com"
      />
    </>
  );
}

export const enregistrerPage = (nom: string, lien: string) => soumettre("/app/api/pages", { name: nom, url: completer(lien) });

interface ChoixPage {
  champ: ReactNode;
  /** Vide tant que rien n’est choisi. */
  nom: string;
  /** Rend l’identifiant de la page, enregistrée d’abord si elle est nouvelle. */
  obtenir: () => Promise<string>;
}

/** Dans la liste seulement : le contrôleur désigne la page habituelle par l’absence de page. */
const HABITUELLE = "habituelle";

/** `habituelle` propose aussi la page habituelle de l’écran. */
export function useChoixPageEnregistree(pages: readonly PageEnregistree[], libelle: string, initiale?: string | null, habituelle?: PageVue): ChoixPage {
  const [unique] = pages.length === 1 ? pages : [];
  const [id, setId] = useState(initiale ?? (habituelle ? HABITUELLE : (unique?.id ?? "")));
  const [nouvelle, setNouvelle] = useState(pages.length === 0 && !habituelle);
  const [nom, setNom] = useState("");
  const [lien, setLien] = useState("");
  const choisie = pages.find((page) => page.id === id);
  const garde = id === HABITUELLE && habituelle;
  const montrerHabituelle = habituelle && <NomPage vue={habituelle} pages={pages} suite={t("page habituelle", "usual page")} />;

  const obtenir = async () => {
    if (!nouvelle) {
      if (garde) return "";
      if (!choisie) throw new Error(t("Choisissez une page.", "Choose a page."));
      return id;
    }
    const { place } = await enregistrerPage(nom, lien);
    const creee = place.replace("page:", "");
    // La liste doit la contenir avant de la montrer choisie.
    await relire();
    setId(creee);
    setNouvelle(false);
    return creee;
  };

  const champ = nouvelle ? (
    <div className="flex flex-col gap-4">
      <ChampsPage nom={nom} lien={lien} surNom={setNom} surLien={setLien} />
      {pages.length > 0 && (
        <Button size="sm" variant="secondary" className="self-start max-sm:h-11" onClick={() => setNouvelle(false)}>
          {t("Choisir dans la liste", "Choose from the list")}
        </Button>
      )}
    </div>
  ) : (
    <div className="flex flex-col gap-1.5">
      <Select
        label={libelle}
        className="w-full"
        value={id}
        placeholder={t("Choisissez une page", "Choose a page")}
        onValueChange={(valeur) => setId(String(valeur))}
        renderValue={() => garde ? montrerHabituelle : (choisie ? <NomPage vue={choisie} pages={pages} /> : t("Choisissez une page", "Choose a page"))}
      >
        {habituelle && <Select.Option value={HABITUELLE}>{montrerHabituelle}</Select.Option>}
        {pages.map((page) => (
          <Select.Option key={page.id} value={page.id}>
            <NomPage vue={page} pages={pages} />
          </Select.Option>
        ))}
      </Select>
      <p className="m-0 text-sm text-pretty text-kumo-subtle">
        {t("Elle n’est pas dans la liste ?", "Not in the list?")}{" "}
        <button type="button" onClick={() => setNouvelle(true)} className="cible-etendue cursor-pointer rounded text-kumo-link underline underline-offset-2 focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">
          {t("Enregistrez-la", "Save it")}
        </button>
        {t(", il suffit d’un nom et d’un lien.", ", all it takes is a name and a link.")}
      </p>
    </div>
  );
  return { champ, nom: nouvelle ? nom.trim() : garde ? nomDePageVue(garde, pages) : (choisie?.name ?? ""), obtenir };
}
