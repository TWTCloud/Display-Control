import { Breadcrumbs, Button, DropdownMenu, LayerDialog, Sidebar, useSidebar } from "@cloudflare/kumo";
import {
  BookOpenIcon, CaretUpDownIcon, FingerprintIcon, KeyboardIcon, LifebuoyIcon, ListIcon, LockKeyIcon, MagnifyingGlassIcon, MonitorIcon, MoonIcon,
  PlugsConnectedIcon, ShareNetworkIcon, SignOutIcon, SunIcon, UserCircleIcon,
} from "@phosphor-icons/react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Copiable, Details, Empreinte, Marque, Touche, VOIES } from "./composants.tsx";
import { CONTROLEUR, COURRIEL } from "./donnees.ts";
import { annoncer, choisirTheme, modifier, useMaquette, useSituation, type ChoixTheme } from "./magasin.ts";
import { Outils } from "./plan.tsx";
import { aller, lien, useRoute } from "./route.ts";

export const ouvrirRecherche = () => modifier({ rechercheOuverte: true });

/* -------------------------------------------------------------------- Menu latéral */

function MenuLateral() {
  const { chemin, segments } = useRoute();
  const { isMobile, setOpenMobile, state, toggleSidebar } = useSidebar();
  const { ressources } = useMaquette();
  const relais = !useSituation("sans-relais");
  const motDePassePartage = useSituation("partage");
  const aApprouver = ressources.filter((r) => r.etat !== "activee").length;
  const reduit = state === "collapsed" && !isMobile;

  // Le volet mobile appartient à Kumo, et l’ancre au navigateur : sans cet effet, le menu resterait ouvert sur la page choisie.
  const fermerMobile = useRef(setOpenMobile);
  fermerMobile.current = setOpenMobile;
  useEffect(() => fermerMobile.current(false), [chemin]);

  // Raccourci clavier global : écouteur posé sur la fenêtre, hors de React.
  useEffect(() => {
    const basculer = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "b") {
        e.preventDefault();
        toggleSidebar();
      }
    };
    window.addEventListener("keydown", basculer);
    return () => window.removeEventListener("keydown", basculer);
  }, [toggleSidebar]);

  return (
    <Sidebar aria-label="Menu principal">
      <Sidebar.Header>
        <a href={lien("/")} aria-label="Display Control, vos écrans" className="flex min-w-0 items-center gap-2.5 rounded-lg px-1.5 py-1 text-kumo-default no-underline focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">
          <Marque />
          <span className="truncate text-[15px] font-semibold tracking-[-0.01em] transition-opacity duration-(--sidebar-animation-duration) group-data-[state=collapsed]/sidebar:opacity-0">Display Control</span>
        </a>
        {isMobile && <Sidebar.Close aria-label="Fermer le menu" className="ml-auto" />}
      </Sidebar.Header>
      <Sidebar.Content>
        <Sidebar.Group>
          <Sidebar.Menu>
            <Sidebar.MenuButton
              icon={MagnifyingGlassIcon}
              tooltip="Recherche rapide"
              onClick={ouvrirRecherche}
              className="mb-3 ring ring-kumo-line transition-[margin] duration-(--sidebar-animation-duration) group-data-[state=collapsed]/sidebar:mb-0 group-data-[state=collapsed]/sidebar:ring-transparent"
            >
              <span className="flex-1 truncate font-normal text-kumo-subtle">Recherche rapide</span>
              <span className="text-xs font-normal text-kumo-subtle">⌘K</span>
            </Sidebar.MenuButton>
            <Sidebar.MenuButton icon={MonitorIcon} tooltip="Écrans" href={lien("/")} active={segments.length === 0 || segments[0] === "ecrans"}>
              Écrans
            </Sidebar.MenuButton>
            {relais && (
              <Sidebar.MenuButton icon={ShareNetworkIcon} tooltip="Ressources partagées" href={lien("/ressources")} active={segments[0] === "ressources"}>
                <span className="flex-1 truncate">Ressources partagées</span>
                {aApprouver > 0 && (
                  <span title={`${aApprouver} à approuver`} className="chiffres inline-flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full bg-kumo-warning-tint px-1.5 text-xs font-medium text-kumo-warning">
                    {aApprouver}
                    <span className="sr-only"> à approuver</span>
                  </span>
                )}
              </Sidebar.MenuButton>
            )}
            {!motDePassePartage && (
              <Sidebar.MenuButton icon={LockKeyIcon} tooltip="Compte et accès" href={lien("/compte")} active={segments[0] === "compte"}>
                Compte et accès
              </Sidebar.MenuButton>
            )}
          </Sidebar.Menu>
        </Sidebar.Group>
      </Sidebar.Content>
      {!isMobile && (
        <Sidebar.Footer>
          <Sidebar.Trigger aria-label={reduit ? "Ouvrir le menu" : "Réduire le menu"} />
        </Sidebar.Footer>
      )}
    </Sidebar>
  );
}

/* ------------------------------------------------------------------- Barre du haut */

const TITRES: Record<string, string> = { ressources: "Ressources partagées", compte: "Compte et accès", plan: "Plan de la maquette" };

function FilAriane() {
  const { segments } = useRoute();
  const { ecrans } = useMaquette();
  if (segments[0] !== "ecrans") return <span className="text-sm font-medium text-kumo-default">{segments.length === 0 ? "Écrans" : (TITRES[segments[0] ?? ""] ?? "Page introuvable")}</span>;

  const courant = ecrans.find((e) => e.id === segments[1]);
  return (
    <Breadcrumbs>
      <span className="contents max-md:hidden">
        <Breadcrumbs.Link href={lien("/")}>Écrans</Breadcrumbs.Link>
        <Breadcrumbs.Separator />
      </span>
      <span className="flex min-w-0 items-center gap-0.5">
        <Breadcrumbs.Current>{courant?.nom ?? "Écran introuvable"}</Breadcrumbs.Current>
        {ecrans.length > 1 && (
          <DropdownMenu>
            <DropdownMenu.Trigger render={<Button variant="ghost" size="xs" shape="square" className="max-sm:h-11 max-sm:w-8" icon={CaretUpDownIcon} aria-label="Changer d’écran" />} />
            <DropdownMenu.Content align="start" className="max-h-96 min-w-60 overflow-y-auto">
              {ecrans.map((e) => (
                <DropdownMenu.Item key={e.id} icon={VOIES[e.voie].icone} selected={e.id === segments[1]} onClick={() => aller(`/ecrans/${e.id}`)}>
                  {e.nom}
                </DropdownMenu.Item>
              ))}
            </DropdownMenu.Content>
          </DropdownMenu>
        )}
      </span>
    </Breadcrumbs>
  );
}

const THEMES: { valeur: ChoixTheme; libelle: string; icone: typeof SunIcon }[] = [
  { valeur: "systeme", libelle: "Comme l’ordinateur", icone: MonitorIcon },
  { valeur: "clair", libelle: "Clair", icone: SunIcon },
  { valeur: "sombre", libelle: "Sombre", icone: MoonIcon },
];

function MenuCompte() {
  const { theme } = useMaquette();
  const partage = useSituation("partage");
  return (
    <DropdownMenu>
      <DropdownMenu.Trigger render={<Button variant="ghost" shape="square" aria-label="Mon compte"><UserCircleIcon size={20} /></Button>} />
      <DropdownMenu.Content className="min-w-60">
        <div className="px-2 pt-1.5 pb-2">
          <div className="text-sm font-medium text-kumo-default">{partage ? "Mot de passe partagé" : COURRIEL}</div>
          {partage && <div className="text-xs text-kumo-subtle">Ce contrôleur n’a pas de comptes</div>}
        </div>
        <DropdownMenu.Separator />
        {!partage && <DropdownMenu.LinkItem href={lien("/compte")} icon={LockKeyIcon}>Compte et accès</DropdownMenu.LinkItem>}
        {!partage && <DropdownMenu.Separator />}
        <DropdownMenu.Group>
          <DropdownMenu.Label>Apparence</DropdownMenu.Label>
          {THEMES.map((t) => (
            <DropdownMenu.Item key={t.valeur} icon={t.icone} selected={theme === t.valeur} closeOnClick={false} onClick={() => choisirTheme(t.valeur)}>
              {t.libelle}
            </DropdownMenu.Item>
          ))}
        </DropdownMenu.Group>
        <DropdownMenu.Separator />
        <DropdownMenu.LinkItem href={lien("/connexion")} icon={SignOutIcon}>Se déconnecter</DropdownMenu.LinkItem>
      </DropdownMenu.Content>
    </DropdownMenu>
  );
}

function MenuAide() {
  const [fenetre, setFenetre] = useState<"marche" | "controleur" | "raccourcis" | null>(null);
  const fermer = () => setFenetre(null);
  return (
    <>
      <DropdownMenu>
        <DropdownMenu.Trigger
          render={
            <Button variant="ghost" aria-label="Aide" className="max-sm:px-2.5">
              <LifebuoyIcon size={18} />
              <span className="max-sm:hidden">Aide</span>
            </Button>
          }
        />
        <DropdownMenu.Content className="min-w-64">
          <DropdownMenu.Item icon={PlugsConnectedIcon} onClick={() => setFenetre("marche")}>Comment ça marche ?</DropdownMenu.Item>
          <DropdownMenu.Item icon={BookOpenIcon} onClick={() => annoncer("Maquette", "La documentation s’ouvrirait dans un nouvel onglet.", "info")}>Documentation</DropdownMenu.Item>
          <DropdownMenu.Item icon={KeyboardIcon} onClick={() => setFenetre("raccourcis")}>Raccourcis clavier</DropdownMenu.Item>
          <DropdownMenu.Separator />
          <DropdownMenu.Item icon={FingerprintIcon} onClick={() => setFenetre("controleur")}>À propos de ce contrôleur</DropdownMenu.Item>
        </DropdownMenu.Content>
      </DropdownMenu>
      <CommentCaMarche ouvert={fenetre === "marche"} fermer={fermer} />
      <APropos ouvert={fenetre === "controleur"} fermer={fermer} />
      <Raccourcis ouvert={fenetre === "raccourcis"} fermer={fermer} />
    </>
  );
}

export function CommentCaMarche({ ouvert, fermer }: { ouvert: boolean; fermer: () => void }) {
  return (
    <LayerDialog.Root open={ouvert} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content closeLabel="Fermer">
        <LayerDialog.Title>Comment ça marche ?</LayerDialog.Title>
        <LayerDialog.Description>Un écran affiche une page web à la fois. Vous choisissez laquelle, d’ici.</LayerDialog.Description>
        <LayerDialog.Body>
          <dl className="m-0 flex flex-col gap-4 text-base">
            <Terme mot="Le contrôleur">C’est ce site. Il garde la liste de vos écrans et leur envoie vos demandes.</Terme>
            <Terme mot="L’agent">C’est le programme installé sur l’ordinateur Linux branché à l’écran. Il ouvre la page en plein écran, éteint ou rallume l’affichage.</Terme>
            <Terme mot="Le code">Un écran neuf affiche un code. Le saisir ici prouve que vous êtes devant lui : sans ce code, personne ne peut en prendre la main.</Terme>
            <Terme mot="Le lecteur web">Sans ordinateur Linux, une tablette ou un téléviseur peut servir d’écran avec son navigateur. Il n’est ni éteint ni rallumé d’ici.</Terme>
          </dl>
        </LayerDialog.Body>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

const Terme = ({ mot, children }: { mot: string; children: ReactNode }) => (
  <div>
    <dt className="font-medium text-kumo-default">{mot}</dt>
    <dd className="m-0 mt-0.5 text-pretty text-kumo-subtle">{children}</dd>
  </div>
);

function APropos({ ouvert, fermer }: { ouvert: boolean; fermer: () => void }) {
  return (
    <LayerDialog.Root open={ouvert} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content closeLabel="Fermer">
        <LayerDialog.Title>À propos de ce contrôleur</LayerDialog.Title>
        <LayerDialog.Description>Ces informations servent à vérifier qu’un écran parle au bon contrôleur.</LayerDialog.Description>
        <LayerDialog.Body>
          <Details
            className="sm:grid-cols-[180px_minmax(0,1fr)]"
            lignes={[
              { libelle: "Adresse", valeur: <Copiable valeur={CONTROLEUR.adresse} /> },
              { libelle: "Version", valeur: CONTROLEUR.version },
              { libelle: "Empreinte du certificat", valeur: <Empreinte valeur={CONTROLEUR.empreinte} /> },
            ]}
          />
        </LayerDialog.Body>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

function Raccourcis({ ouvert, fermer }: { ouvert: boolean; fermer: () => void }) {
  const lignes = [
    { touches: ["⌘", "K"], effet: "Ouvrir la recherche rapide" },
    { touches: ["⌘", "B"], effet: "Réduire ou ouvrir le menu" },
    { touches: ["Échap"], effet: "Fermer une fenêtre ou un menu" },
  ];
  return (
    <LayerDialog.Root open={ouvert} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content size="sm" closeLabel="Fermer">
        <LayerDialog.Title>Raccourcis clavier</LayerDialog.Title>
        <LayerDialog.Description>Sous Windows et Linux, remplacez ⌘ par Ctrl.</LayerDialog.Description>
        <LayerDialog.Body>
          <ul className="m-0 flex list-none flex-col gap-3 p-0 text-base">
            {lignes.map((l) => (
              <li key={l.effet} className="flex items-center justify-between gap-4">
                {l.effet}
                <span className="flex gap-1">{l.touches.map((t) => <Touche key={t}>{t}</Touche>)}</span>
              </li>
            ))}
          </ul>
        </LayerDialog.Body>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

function BarreHaut() {
  const { isMobile, setOpenMobile } = useSidebar();
  return (
    <div className="flex h-[58px] shrink-0 items-center gap-2 border-b border-kumo-hairline bg-kumo-base pr-3 pl-4 md:pr-5 md:pl-8">
      {isMobile && (
        <Button variant="ghost" shape="square" aria-label="Ouvrir le menu" className="-ml-2" onClick={() => setOpenMobile(true)}>
          <ListIcon size={18} />
        </Button>
      )}
      <div className="min-w-0 flex-1 overflow-hidden">
        <FilAriane />
      </div>
      {isMobile && (
        <Button variant="ghost" shape="square" aria-label="Recherche rapide" onClick={ouvrirRecherche}>
          <MagnifyingGlassIcon size={18} />
        </Button>
      )}
      <MenuAide />
      <MenuCompte />
    </div>
  );
}

/* ------------------------------------------------------------------------ Coquille */

export function Coquille({ children }: { children: ReactNode }) {
  const { chemin, parametres } = useRoute();

  // La position de défilement appartient au DOM : une nouvelle page repart du haut.
  useEffect(() => {
    document.getElementById("contenu")?.scrollTo({ top: 0 });
  }, [chemin]);

  return (
    <Sidebar.Provider defaultOpen={parametres.get("menu") !== "reduit"} collapsible="icon" className="h-dvh min-h-0!">
      <a href="#contenu" onClick={(e) => { e.preventDefault(); document.getElementById("contenu")?.focus(); }} className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-50 focus:rounded-lg focus:bg-kumo-base focus:px-3 focus:py-2 focus:text-sm focus:ring-2 focus:ring-kumo-brand">
        Aller au contenu
      </a>
      <MenuLateral />
      <div className="flex min-w-0 flex-1 flex-col">
        <BarreHaut />
        <main id="contenu" tabIndex={-1} className="relative flex min-h-0 flex-1 flex-col overflow-x-clip overflow-y-auto outline-none">
          {children}
          <footer className="mt-auto flex min-h-12 shrink-0 flex-wrap items-center gap-x-4 gap-y-1 border-t border-kumo-hairline px-4 py-2 text-sm text-kumo-subtle md:px-8">
            <span>Version {CONTROLEUR.version}</span>
            <span aria-hidden="true" className="h-3.5 w-px bg-kumo-line" />
            <a className="text-kumo-subtle no-underline hover:text-kumo-default hover:underline" href={lien("/")} onClick={(e) => { e.preventDefault(); annoncer("Maquette", "La documentation s’ouvrirait dans un nouvel onglet.", "info"); }}>Documentation</a>
            <span className="ml-auto"><Outils /></span>
          </footer>
        </main>
      </div>
    </Sidebar.Provider>
  );
}
