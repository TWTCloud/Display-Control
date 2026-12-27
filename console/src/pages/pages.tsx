// SPDX-License-Identifier: AGPL-3.0-only
/** Les liens que l’on garde sous un nom, pour les choisir dans le calendrier. */
import { Button, DropdownMenu, InputGroup, LayerCard, LayerDialog, Table, Toolbar, cn } from "@cloudflare/kumo";
import { BrowsersIcon, CheckIcon, DotsThreeIcon, MagnifyingGlassIcon, PlusIcon, TrashIcon } from "@phosphor-icons/react";
import { useState } from "react";
import { executer, type Etat } from "../api/etat.ts";
import { useProgrammes } from "../api/programmes.ts";
import { COULEURS, montre, ouSAffiche, type Couleur, type PageEnregistree } from "../calendrier.ts";
import { Confirmation, EnTete, Message, Page } from "../composants.tsx";
import { adresseCourte, completer, correspond } from "../ecrans.ts";
import { t } from "../langue.ts";
import { aller } from "../route.ts";
import { ChampsPage, Pastille } from "./choix-page.tsx";

type Sujet = { nom: "ajouter" } | { nom: "modifier" | "supprimer"; page: PageEnregistree };
interface Demande {
  sujet: Sujet;
  ouvert: boolean;
  /** Change à chaque ouverture : la fenêtre repart d’un formulaire neuf. */
  numero: number;
}

export function PagesEnregistrees({ etat }: { etat: Etat }) {
  const [texte, setTexte] = useState("");
  const [demande, setDemande] = useState<Demande | null>(null);
  const { donnees } = useProgrammes(() => ({ du: "", jours: 1 }));
  const ouvrir = (sujet: Sujet) => setDemande((d) => ({ sujet, ouvert: true, numero: (d?.numero ?? 0) + 1 }));
  const fermer = () => setDemande((d) => d && { ...d, ouvert: false });
  const pages = etat.saved_pages;
  const noms = Object.fromEntries(etat.displays.map((e) => [e.id, e.label]));
  const ou = donnees && ((id: string) => ouSAffiche(id, donnees.displays, noms));
  const employee = (id: string) => donnees?.displays.some((p) => p.usual.id === id || p.slots.some((c) => montre(c, id))) ?? false;

  return (
    <Page>
      <EnTete
        titre={t("Pages enregistrées", "Saved pages")}
        texte={t("Donnez un nom à chaque lien, puis choisissez-le dans le calendrier.", "Give each link a name, then choose it in the calendar.")}
        actions={<Button variant="primary" icon={PlusIcon} onClick={() => ouvrir({ nom: "ajouter" })}>{t("Ajouter une page", "Add a page")}</Button>}
      />
      <div className="flex flex-col gap-4">
        {pages.length > 0 && (
          <div className="double-bordure">
            <Toolbar className="w-full">
              <Toolbar.InputGroup aria-label={t("Rechercher une page", "Search for a page")} className="min-w-0 flex-1">
                <InputGroup.Addon><MagnifyingGlassIcon /></InputGroup.Addon>
                <InputGroup.Input placeholder={t("Nom de la page ou lien", "Page name or link")} value={texte} onChange={(e) => setTexte(e.target.value)} />
              </Toolbar.InputGroup>
            </Toolbar>
          </div>
        )}
        <ListePages pages={pages} texte={texte} ou={ou} ouvrir={ouvrir} toutAfficher={() => setTexte("")} />
      </div>
      {demande && <Fenetre key={demande.numero} {...demande} ou={ou} employee={employee} fermer={fermer} />}
    </Page>
  );
}

/* --------------------------------------------------------------------------- Liste */

interface PropsListe {
  pages: readonly PageEnregistree[];
  texte: string;
  /** `null` tant que le programme n’est pas lu. */
  ou: ((id: string) => string) | null;
  ouvrir: (sujet: Sujet) => void;
  toutAfficher: () => void;
}

export function ListePages({ pages, texte, ou, ouvrir, toutAfficher }: PropsListe) {
  const visibles = pages.filter((page) => correspond(`${page.name} ${page.url}`, texte));
  return (
    <LayerCard>
      <LayerCard.Secondary className="chiffres flex min-h-[52px] items-center py-3 text-sm font-normal text-kumo-subtle">
        {pages.length === 1 ? t("1 page", "1 page") : t(`${pages.length} pages`, `${pages.length} pages`)}
      </LayerCard.Secondary>
      <LayerCard.Primary className="@container overflow-hidden p-0">
        {visibles.length === 0 ? (
          <div className="flex flex-col items-center gap-3 px-6 py-14 text-center">
            <p className="m-0 max-w-[440px] text-base text-pretty text-kumo-subtle">
              {pages.length === 0
                ? t("Aucune page enregistrée. Un nom et un lien suffisent : « Menu du midi » se choisit ensuite d’un clic.", "No saved page. A name and a link are enough: “Lunch menu” can then be chosen in one click.")
                : t(`Aucune page ne correspond à « ${texte} ».`, `No page matches “${texte}”.`)}
            </p>
            {pages.length > 0 && <Button size="sm" onClick={toutAfficher}>{t("Tout afficher", "Show all")}</Button>}
          </div>
        ) : (
          <>
            <div className="@max-[820px]:hidden">
              <Table className="tableau">
                <Table.Header variant="compact">
                  <Table.Row>
                    <Table.Head>{t("Page", "Page")}</Table.Head>
                    <Table.Head>{t("Lien", "Link")}</Table.Head>
                    <Table.Head>{t("Où elle s’affiche", "Where it is shown")}</Table.Head>
                    <Table.Head><span className="sr-only">Actions</span></Table.Head>
                  </Table.Row>
                </Table.Header>
                <Table.Body>
                  {visibles.map((page) => (
                    <Table.Row key={page.id}>
                      <Table.Cell className="w-[28%] max-w-0">
                        <span className="flex min-w-0 items-center gap-3.5"><CadrePage couleur={page.color} /><span className="truncate text-base font-medium text-kumo-default" title={page.name}>{page.name}</span></span>
                      </Table.Cell>
                      <Table.Cell className="w-[28%] max-w-0"><Lien page={page} /></Table.Cell>
                      <Table.Cell><span className="text-sm text-pretty text-kumo-subtle">{ou?.(page.id)}</span></Table.Cell>
                      <Table.Cell className="w-px"><Actions page={page} ouvrir={ouvrir} /></Table.Cell>
                    </Table.Row>
                  ))}
                </Table.Body>
              </Table>
            </div>
            <ul className="m-0 list-none p-0 @min-[820px]:hidden">
              {visibles.map((page) => (
                <li key={page.id} className="flex flex-col gap-3 border-t border-kumo-hairline px-4 py-4 first:border-t-0">
                  <span className="flex min-w-0 items-center gap-3.5">
                    <CadrePage couleur={page.color} />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-base font-medium text-kumo-default">{page.name}</span>
                      <span className="block text-sm text-pretty text-kumo-subtle">{ou?.(page.id)}</span>
                    </span>
                  </span>
                  <span className="flex items-center justify-between gap-3">
                    <span className="min-w-0 flex-1"><Lien page={page} /></span>
                    <Actions page={page} ouvrir={ouvrir} />
                  </span>
                </li>
              ))}
            </ul>
          </>
        )}
      </LayerCard.Primary>
    </LayerCard>
  );
}

function CadrePage({ couleur }: { couleur: Couleur }) {
  return <span aria-hidden="true" className={cn("inline-flex size-9 shrink-0 items-center justify-center rounded-lg bg-(--fond-page) text-(--repere)", `page-${couleur}`)}><BrowsersIcon size={18} /></span>;
}

function Lien({ page }: { page: PageEnregistree }) {
  return <a href={page.url} target="_blank" rel="noopener noreferrer" title={page.url} className="donnee cible flex min-w-0 items-center text-kumo-default no-underline hover:underline"><span className="truncate">{adresseCourte(page.url)}</span></a>;
}

function Actions({ page, ouvrir }: { page: PageEnregistree; ouvrir: (sujet: Sujet) => void }) {
  return (
    <span className="flex shrink-0 items-center justify-end gap-1.5">
      <Button size="sm" variant="secondary" className="max-sm:h-11" aria-label={t(`Modifier ${page.name}`, `Edit ${page.name}`)} onClick={() => ouvrir({ nom: "modifier", page })}>{t("Modifier", "Edit")}</Button>
      <DropdownMenu>
        <DropdownMenu.Trigger render={<Button variant="ghost" size="sm" shape="square" className="max-sm:size-11" aria-label={t(`Autres actions pour ${page.name}`, `More actions for ${page.name}`)}><DotsThreeIcon size={18} weight="bold" /></Button>} />
        <DropdownMenu.Content align="end" className="min-w-44">
          <DropdownMenu.Item icon={TrashIcon} variant="danger" onClick={() => ouvrir({ nom: "supprimer", page })}>{t("Supprimer…", "Delete…")}</DropdownMenu.Item>
        </DropdownMenu.Content>
      </DropdownMenu>
    </span>
  );
}

/* ------------------------------------------------------------------------ Fenêtres */

function Fenetre({ sujet, ouvert, ou, employee, fermer }: Demande & { ou: PropsListe["ou"]; employee: (id: string) => boolean; fermer: () => void }) {
  if (sujet.nom === "ajouter") return <EditerPage ouvert={ouvert} fermer={fermer} />;
  const { page } = sujet;
  if (sujet.nom === "modifier") return <EditerPage page={page} ou={ou?.(page.id)} ouvert={ouvert} fermer={fermer} />;
  if (employee(page.id))
    return (
      <LayerDialog.Root open={ouvert} onOpenChange={(o) => !o && fermer()}>
        <LayerDialog.Content>
          <LayerDialog.Title>{t(`« ${page.name} » sert encore`, `“${page.name}” is still in use`)}</LayerDialog.Title>
          <LayerDialog.Body>
            <p className="m-0 text-base text-kumo-default">{ou?.(page.id)}.</p>
            <p className="mt-3 mb-0 text-base text-pretty text-kumo-subtle">{t("Choisissez une autre page à cet endroit du calendrier. Vous pourrez ensuite supprimer celle-ci.", "Choose another page there in the calendar. You can then delete this one.")}</p>
          </LayerDialog.Body>
          <LayerDialog.Actions dismissLabel={t("Fermer", "Close")}>
            <LayerDialog.Action onClick={() => aller("/calendrier")}>{t("Ouvrir le calendrier", "Open the calendar")}</LayerDialog.Action>
          </LayerDialog.Actions>
        </LayerDialog.Content>
      </LayerDialog.Root>
    );
  return (
    <Confirmation
      ouvert={ouvert}
      fermer={fermer}
      titre={t(`Supprimer « ${page.name} » ?`, `Delete “${page.name}”?`)}
      texte={t("Elle disparaît de la liste des pages à choisir. La page elle-même reste en ligne.", "It disappears from the list of pages to choose from. The page itself stays online.")}
      action={t("Supprimer la page", "Delete the page")}
      surAction={() => executer(`/app/api/pages/${encodeURIComponent(page.id)}/delete`)}
    />
  );
}

const nomDeCouleur = (couleur: Couleur): string =>
  ({
    sage: t("Sauge", "Sage"),
    ochre: t("Ocre", "Ochre"),
    violet: t("Violet", "Violet"),
    brown: t("Brun", "Brown"),
    olive: t("Olive", "Olive"),
    raspberry: t("Framboise", "Raspberry"),
    mauve: t("Mauve", "Mauve"),
  })[couleur];

function EditerPage({ page, ou, ouvert, fermer }: { page?: PageEnregistree; ou?: string | undefined; ouvert: boolean; fermer: () => void }) {
  const [nom, setNom] = useState(page?.name ?? "");
  const [lien, setLien] = useState(page?.url ?? "");
  const [couleur, setCouleur] = useState(page?.color);
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const envoyer = async () => {
    setEnCours(true);
    const champs = { name: nom, url: completer(lien) };
    const raison = page && couleur ? await executer(`/app/api/pages/${encodeURIComponent(page.id)}`, { ...champs, color: couleur }) : await executer("/app/api/pages", champs);
    setEnCours(false);
    setRefus(raison);
    if (raison === null) fermer();
  };
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content>
        <LayerDialog.Title>{page ? t(`Modifier « ${page.name} »`, `Edit “${page.name}”`) : t("Ajouter une page", "Add a page")}</LayerDialog.Title>
        <LayerDialog.Description>{page ? ou : t("Elle se choisit ensuite dans le calendrier, par son nom.", "It can then be chosen in the calendar, by its name.")}</LayerDialog.Description>
        <LayerDialog.Body>
          <form
            id="page-enregistree"
            noValidate
            className="flex flex-col gap-5"
            onSubmit={(e) => {
              e.preventDefault();
              void envoyer();
            }}
          >
            <ChampsPage nom={nom} lien={lien} surNom={setNom} surLien={setLien} />
            {page && (
              <fieldset className="m-0 min-w-0 border-0 p-0">
                <legend className="mb-2 p-0 text-base font-medium text-kumo-default">{t("Couleur dans le calendrier", "Color in the calendar")}</legend>
                <div className="grid grid-cols-3 gap-2 max-sm:grid-cols-2">
                  {COULEURS.map((valeur) => (
                    <label key={valeur} className={cn("nuance", `page-${valeur}`)}>
                      <input type="radio" name="couleur" value={valeur} checked={couleur === valeur} onChange={() => setCouleur(valeur)} />
                      <Pastille couleur={valeur} />
                      {nomDeCouleur(valeur)}
                      <CheckIcon size={14} weight="bold" aria-hidden="true" />
                    </label>
                  ))}
                </div>
              </fieldset>
            )}
            {refus && <Message ton="error" texte={refus} />}
          </form>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={t("Annuler", "Cancel")}>
          <LayerDialog.Action type="submit" form="page-enregistree" loading={enCours}>{t("Enregistrer", "Save")}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}
