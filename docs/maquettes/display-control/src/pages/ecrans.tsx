import { Button, DropdownMenu, InputGroup, LayerCard, LinkButton, Loader, Select, SkeletonLine, Table, Toolbar, cn } from "@cloudflare/kumo";
import {
  ArrowClockwiseIcon, ArrowRightIcon, CloudSlashIcon, DotsThreeIcon, EyeIcon, FunnelSimpleIcon, LinkBreakIcon, MagnifyingGlassIcon, MonitorIcon, PlusIcon, PowerIcon,
  ShareNetworkIcon, type Icon,
} from "@phosphor-icons/react";
import { useState } from "react";
import { BadgeEtat, Cadre, EnTete, Etape, Message, Page, VOIES, aVerifier, etatDe } from "../composants.tsx";
import { CommentCaMarche } from "../coquille.tsx";
import type { Detecte, Ecran } from "../donnees.ts";
import { nomContenu, useMaquette, useSituation } from "../magasin.ts";
import { aller, lien } from "../route.ts";
import { FenetreEcran, refusRafraichir, useCommandes, useFenetre } from "./actions.tsx";

type Filtre = "tous" | "verifier" | "local" | "distant" | "navigateur";
const FILTRES: Record<Filtre, string> = { tous: "Tous les écrans", verifier: "À vérifier", local: "Réseau local", distant: "Distants", navigateur: "Navigateurs" };

const simplifier = (t: string) => t.toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "");

export function Ecrans() {
  const { ecrans, detectes } = useMaquette();
  const [aide, setAide] = useState(false);
  const chargement = useSituation("chargement");
  const panne = useSituation("panne");
  const limite = useSituation("limite");
  const nouveaux = detectes.filter((d) => !d.dejaAppaire);

  if (!chargement && !panne && ecrans.length === 0) return <PremierEcran nouveaux={nouveaux} />;

  return (
    <Page>
      <EnTete
        titre="Écrans"
        etiquette={<Button size="xs" variant="outline" className="rounded-full! max-sm:h-11 max-sm:px-3.5" onClick={() => setAide(true)}>Comment ça marche ?</Button>}
        texte="Choisissez la page que chaque écran affiche."
        actions={!panne && <LinkButton href={lien("/ajouter")} variant="primary" icon={PlusIcon}>Ajouter un écran</LinkButton>}
      />
      <CommentCaMarche ouvert={aide} fermer={() => setAide(false)} />
      {panne ? (
        <Panne />
      ) : chargement ? (
        <Chargement />
      ) : (
        <div className="flex flex-col gap-4">
          {limite && (
            <Message
              ton="alert"
              titre="Limite d’écrans atteinte"
              texte="5 écrans distants sur 5. Vous pouvez encore remplacer un écran existant. Les écrans du réseau local ne comptent pas."
            />
          )}
          {nouveaux.map((d) => <EcranDetecte key={d.id} d={d} />)}
          <Liste />
        </div>
      )}
    </Page>
  );
}

function EcranDetecte({ d }: { d: Detecte }) {
  return (
    <div className="flex flex-wrap items-center gap-x-3.5 gap-y-3 rounded-xl bg-kumo-base px-4 py-3 ring ring-kumo-line">
      <Cadre><MonitorIcon size={18} /></Cadre>
      <div className="min-w-0 flex-1 basis-60">
        <div className="text-base font-medium text-kumo-default">{d.nom}</div>
        <div className="text-sm text-kumo-subtle">Nouvel écran détecté sur votre réseau. Son code est affiché dessus.</div>
      </div>
      <LinkButton size="sm" variant="secondary" href={lien(`/ajouter/local/${d.id}`)} aria-label={`Ajouter ${d.nom}`} className="max-sm:h-11 max-sm:w-full max-sm:justify-center">Ajouter cet écran</LinkButton>
    </div>
  );
}

/* --------------------------------------------------------------------------- Liste */

function Liste() {
  const { ecrans } = useMaquette();
  const limite = useSituation("limite");
  const [texte, setTexte] = useState("");
  const [filtre, setFiltre] = useState<Filtre>("tous");
  const { lancer, attend } = useCommandes();
  const { demande, ouvrir, fermer } = useFenetre();

  const cherche = simplifier(texte.trim());
  const visibles = ecrans
    .filter((e) => filtre === "tous" || (filtre === "verifier" ? aVerifier(e) : e.voie === filtre))
    .filter((e) => !cherche || simplifier(`${e.nom} ${nomContenu(e.contenu)} ${VOIES[e.voie].libelle} ${etatDe(e).libelle} ${e.adresseAgent ?? ""}`).includes(cherche))
    .toSorted((a, b) => Number(aVerifier(b)) - Number(aVerifier(a)));
  const nombreAVerifier = ecrans.filter(aVerifier).length;
  const distants = ecrans.filter((e) => e.voie !== "local").length;

  const commun = (e: Ecran) => ({
    e,
    changer: () => ouvrir("page", e),
    menu: <MenuLigne e={e} rafraichir={() => void lancer(e, "rafraichir")} alimenter={() => void lancer(e, "alimenter")} dissocier={() => ouvrir("dissocier", e)} occupe={attend(e, "alimenter") || attend(e, "rafraichir")} />,
  });

  return (
    <>
      <div className="double-bordure">
        <Toolbar className="w-full">
          <Toolbar.InputGroup aria-label="Rechercher un écran" className="min-w-0 flex-1">
            <InputGroup.Addon><MagnifyingGlassIcon /></InputGroup.Addon>
            <InputGroup.Input placeholder="Nom de l’écran ou page affichée" value={texte} onChange={(e) => setTexte(e.target.value)} />
          </Toolbar.InputGroup>
          <Select aria-label="Filtrer les écrans" value={filtre} onValueChange={(v) => setFiltre(v as Filtre)} items={FILTRES} render={<Toolbar.Button icon={FunnelSimpleIcon} className="max-sm:[&>span]:hidden" />} />
        </Toolbar>
      </div>

      <LayerCard>
        <LayerCard.Secondary className="flex min-h-[52px] flex-wrap items-center gap-x-1.5 gap-y-1 py-3 text-sm font-normal text-kumo-subtle">
          <span className="chiffres">{ecrans.length} {ecrans.length > 1 ? "écrans" : "écran"}</span>
          {nombreAVerifier > 0 && (
            <>
              <span aria-hidden="true">·</span>
              <button type="button" aria-pressed={filtre === "verifier"} onClick={() => setFiltre(filtre === "verifier" ? "tous" : "verifier")} className={cn("chiffres cursor-pointer rounded max-sm:py-2.5 hover:text-kumo-default hover:underline focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none", filtre === "verifier" && "font-medium text-kumo-default underline")}>
                {nombreAVerifier} à vérifier
              </button>
            </>
          )}
          {limite && <><span aria-hidden="true">·</span><span className="chiffres">{distants} écrans distants sur 5</span></>}
        </LayerCard.Secondary>
        <LayerCard.Primary className="@container overflow-hidden p-0">
          {visibles.length === 0 ? (
            <div className="flex flex-col items-center gap-3 px-6 py-14 text-center">
              <p className="m-0 text-base text-kumo-subtle">{texte ? `Aucun écran ne correspond à « ${texte} ».` : "Aucun écran dans ce filtre."}</p>
              <Button size="sm" onClick={() => { setTexte(""); setFiltre("tous"); }}>Tout afficher</Button>
            </div>
          ) : (
            <>
              <div className="@max-[820px]:hidden">
                <Table className="tableau">
                  <Table.Header variant="compact">
                    <Table.Row>
                      <Table.Head>Écran</Table.Head>
                      <Table.Head>État</Table.Head>
                      <Table.Head>Page affichée</Table.Head>
                      <Table.Head><span className="sr-only">Actions</span></Table.Head>
                    </Table.Row>
                  </Table.Header>
                  <Table.Body>{visibles.map((e) => <LigneTableau key={e.id} {...commun(e)} />)}</Table.Body>
                </Table>
              </div>
              <ul className="m-0 list-none p-0 @min-[820px]:hidden">{visibles.map((e) => <LigneMobile key={e.id} {...commun(e)} />)}</ul>
            </>
          )}
        </LayerCard.Primary>
      </LayerCard>
      <FenetreEcran demande={demande} fermer={fermer} />
    </>
  );
}

interface PropsLigne {
  e: Ecran;
  changer: () => void;
  menu: React.ReactNode;
}

const iconeEcran = (e: Ecran): Icon => VOIES[e.voie].icone;

function PageAffichee({ e }: { e: Ecran }) {
  if (e.contenu === null)
    return (
      <>
        <span className="block text-base text-kumo-default">Aucune page choisie</span>
        <span className="block text-sm text-kumo-subtle">L’écran affiche « Prêt à diffuser »</span>
      </>
    );
  if (e.contenu.type === "ressource")
    return (
      <>
        <span className="flex items-center gap-1.5 text-base text-kumo-default"><ShareNetworkIcon size={15} className="shrink-0 text-kumo-subtle" /><span className="truncate">{nomContenu(e.contenu)}</span></span>
        <span className="block text-sm text-kumo-subtle">Ressource partagée</span>
      </>
    );
  return <span className="block truncate text-base text-kumo-default" title={e.contenu.adresse}>{nomContenu(e.contenu)}</span>;
}

function NomEcran({ e }: { e: Ecran }) {
  const Icone = iconeEcran(e);
  return (
    <div className="flex min-w-0 items-center gap-3.5">
      <Cadre><Icone size={18} /></Cadre>
      <div className="min-w-0">
        <a href={lien(`/ecrans/${e.id}`)} className="block truncate rounded text-base font-medium text-kumo-default no-underline max-sm:py-1 hover:underline focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">{e.nom}</a>
        <span className="block text-sm text-kumo-subtle">{VOIES[e.voie].libelle}</span>
      </div>
    </div>
  );
}

function LigneTableau({ e, changer, menu }: PropsLigne) {
  return (
    <Table.Row className="cursor-pointer" onClick={(clic) => { if (!(clic.target as HTMLElement).closest("a, button, [role=menu]")) aller(`/ecrans/${e.id}`); }}>
      <Table.Cell className="w-[30%] max-w-0"><NomEcran e={e} /></Table.Cell>
      <Table.Cell className="w-[27%]">
        <BadgeEtat ecran={e} />
        <span className="mt-1 block text-sm text-kumo-subtle">{etatDe(e).precision}</span>
      </Table.Cell>
      <Table.Cell className="max-w-0"><PageAffichee e={e} /></Table.Cell>
      <Table.Cell className="w-px">
        <span className="flex items-center justify-end gap-1.5">
          <ActionPrincipale e={e} changer={changer} />
          {menu}
        </span>
      </Table.Cell>
    </Table.Row>
  );
}

function LigneMobile({ e, changer, menu }: PropsLigne) {
  return (
    <li className="flex flex-col gap-3 border-t border-kumo-hairline px-4 py-4 first:border-t-0">
      <div className="flex items-start justify-between gap-2">
        <NomEcran e={e} />
        {menu}
      </div>
      <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
        <BadgeEtat ecran={e} />
        <span className="text-sm text-kumo-subtle">{etatDe(e).precision}</span>
      </div>
      <div className="flex items-center justify-between gap-3">
        <div className="min-w-0 flex-1"><PageAffichee e={e} /></div>
        <ActionPrincipale e={e} changer={changer} />
      </div>
    </li>
  );
}

function ActionPrincipale({ e, changer }: { e: Ecran; changer: () => void }) {
  if (e.aReassocier) return <LinkButton size="sm" variant="secondary" href={lien(`/ajouter/navigateur?remplace=${e.id}`)} aria-label={`Réassocier ${e.nom}`} className="max-sm:h-11">Réassocier</LinkButton>;
  return <Button size="sm" variant="secondary" aria-label={`Changer la page de ${e.nom}`} className="max-sm:h-11" onClick={changer}>{e.contenu ? "Changer la page" : "Choisir une page"}</Button>;
}

function MenuLigne({ e, rafraichir, alimenter, dissocier, occupe }: { e: Ecran; rafraichir: () => void; alimenter: () => void; dissocier: () => void; occupe: boolean }) {
  return (
    <DropdownMenu>
      <DropdownMenu.Trigger render={<Button variant="ghost" size="sm" shape="square" className="max-sm:size-11" aria-label={`Autres actions pour ${e.nom}`}>{occupe ? <Loader size={16} /> : <DotsThreeIcon size={18} weight="bold" />}</Button>} />
      <DropdownMenu.Content align="end" className="min-w-56">
        <DropdownMenu.LinkItem href={lien(`/ecrans/${e.id}`)} icon={EyeIcon}>Voir l’écran</DropdownMenu.LinkItem>
        <DropdownMenu.Separator />
        <DropdownMenu.Item icon={ArrowClockwiseIcon} disabled={Boolean(refusRafraichir(e))} onClick={rafraichir}>Rafraîchir la page</DropdownMenu.Item>
        {e.voie !== "navigateur" && <DropdownMenu.Item icon={PowerIcon} onClick={alimenter}>{e.allume ? "Éteindre l’écran" : "Allumer l’écran"}</DropdownMenu.Item>}
        <DropdownMenu.Separator />
        <DropdownMenu.Item icon={LinkBreakIcon} variant="danger" onClick={dissocier}>Dissocier…</DropdownMenu.Item>
      </DropdownMenu.Content>
    </DropdownMenu>
  );
}

/* ------------------------------------------------------------- Chargement et panne */

function Chargement() {
  return (
    <div role="status" aria-label="Chargement des écrans">
      <LayerCard>
        <LayerCard.Secondary className="flex min-h-[52px] items-center gap-2.5 py-3 text-sm font-normal text-kumo-subtle"><Loader size={14} />Chargement des écrans…</LayerCard.Secondary>
        <LayerCard.Primary className="gap-0 p-0">
          {[0, 1, 2, 3, 4].map((i) => (
            <div key={i} className="grid grid-cols-[36px_1fr] items-center gap-3.5 border-t border-kumo-hairline px-4 py-4 first:border-t-0 md:grid-cols-[36px_2fr_2fr_3fr]">
              <span className="size-9 rounded-lg bg-kumo-tint" />
              <SkeletonLine minWidth={45} maxWidth={75} />
              <span className="max-md:hidden"><SkeletonLine minWidth={30} maxWidth={55} /></span>
              <span className="max-md:hidden"><SkeletonLine minWidth={40} maxWidth={80} /></span>
            </div>
          ))}
        </LayerCard.Primary>
      </LayerCard>
    </div>
  );
}

function Panne() {
  return (
    <LayerCard>
      <LayerCard.Primary className="flex flex-col items-center px-6 py-16 text-center">
        <span className="flex size-12 items-center justify-center rounded-xl bg-kumo-danger-tint text-kumo-danger"><CloudSlashIcon size={24} /></span>
        <h2 className="mt-5 mb-0 text-lg font-semibold text-kumo-default">Le contrôleur ne répond pas</h2>
        <p className="mt-1.5 mb-0 max-w-md text-base text-pretty text-kumo-subtle">La liste des écrans n’a pas pu être chargée. Vérifiez votre connexion, puis que l’ordinateur du contrôleur est allumé.</p>
        <Button className="mt-6" icon={ArrowClockwiseIcon} onClick={() => aller("/?montrer=normal")}>Réessayer</Button>
      </LayerCard.Primary>
    </LayerCard>
  );
}

/* ------------------------------------------------------------------- Premier écran */

function PremierEcran({ nouveaux }: { nouveaux: Detecte[] }) {
  const sansLocal = useSituation("sans-local");
  return (
    <div className="mx-auto w-full max-w-[720px] px-4 py-10 md:py-16">
      <header className="text-center">
        <h1 className="m-0 text-[32px] leading-[1.15] font-semibold tracking-[-0.025em] text-balance text-kumo-default md:text-[40px]">Ajoutez votre premier écran</h1>
        <p className="mx-auto mt-3 mb-0 max-w-[500px] text-lg text-balance text-kumo-subtle">Display Control affiche une page web en plein écran, et vous laisse la changer d’ici.</p>
      </header>

      <section className="mt-10 rounded-[18px] bg-kumo-canvas p-1 ring ring-kumo-hairline">
        <div className="overflow-hidden rounded-[14px] bg-kumo-base ring ring-kumo-line">
          <ol className="m-0 flex list-none flex-col gap-6 p-5 md:p-7">
            <Etape numero={1} titre="Préparez l’appareil qui servira d’écran">
              Un ordinateur Linux branché à l’écran, avec l’agent Display Control. Ou, plus simple pour essayer, le navigateur d’une tablette ou d’un téléviseur.
            </Etape>
            <Etape numero={2} titre="Lisez le code qu’il affiche">Dès qu’il est prêt, l’appareil affiche un code court et un QR code.</Etape>
            <Etape numero={3} titre="Saisissez ce code ici">
              Vous choisirez ensuite la page à afficher.
              <div className="mt-4"><LinkButton href={lien("/ajouter")} variant="primary" icon={PlusIcon} className="max-sm:h-11">Ajouter un écran</LinkButton></div>
            </Etape>
          </ol>
          {!sansLocal && (
            <div className="border-t border-kumo-hairline bg-kumo-elevated px-5 py-4 md:px-7">
              {nouveaux.length > 0 ? (
                nouveaux.map((d) => (
                  <div key={d.id} className="flex flex-wrap items-center gap-x-3.5 gap-y-3">
                    <Cadre><MonitorIcon size={18} /></Cadre>
                    <div className="min-w-0 flex-1 basis-52">
                      <div className="text-base font-medium text-kumo-default">{d.nom}</div>
                      <div className="text-sm text-kumo-subtle">Détecté sur votre réseau, prêt à être ajouté</div>
                    </div>
                    <LinkButton href={lien(`/ajouter/local/${d.id}`)} size="sm" variant="secondary" className="max-sm:h-11">Saisir son code<ArrowRightIcon size={14} /></LinkButton>
                  </div>
                ))
              ) : (
                <div className="flex items-center gap-3 text-base text-kumo-subtle"><Loader size={16} />Recherche d’écrans sur votre réseau…</div>
              )}
            </div>
          )}
        </div>
      </section>
    </div>
  );
}
