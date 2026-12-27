// SPDX-License-Identifier: AGPL-3.0-only
import { Breadcrumbs, Button, DropdownMenu, LayerDialog, Sidebar, useSidebar } from "@cloudflare/kumo";
import {
  ArrowUUpLeftIcon, BookOpenIcon, BrowsersIcon, CalendarBlankIcon, CaretUpDownIcon, FingerprintIcon, KeyboardIcon, LifebuoyIcon, ListIcon, LockKeyIcon, MagnifyingGlassIcon, MonitorIcon, MoonIcon,
  PlugsConnectedIcon, ShareNetworkIcon, SignOutIcon, SunIcon, UserCircleIcon,
} from "@phosphor-icons/react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { Etat } from "./api/etat.ts";
import { Copiable, Details, Empreinte, ICONES, Marque, Mention, Message, Touche } from "./composants.tsx";
import { cheminEcran } from "./ecrans.ts";
import { t } from "./langue.ts";
import { RechercheRapide } from "./recherche.tsx";
import { aller, estCalendrier, lien, trouverEcran, useSegments } from "./route.ts";
import { choisirTheme, useTheme, type ChoixTheme } from "./theme.ts";

const DOCUMENTATION = "https://github.com/TWTCloud/twt-cast/tree/main/docs";

/* -------------------------------------------------------------------- Menu latéral */

function MenuLateral({ etat, rechercher }: { etat: Etat; rechercher: () => void }) {
  const [section] = useSegments();
  const { isMobile, setOpenMobile, state, toggleSidebar } = useSidebar();
  const reduit = state === "collapsed" && !isMobile;
  const fermerVolet = () => setOpenMobile(false);

  // Raccourci clavier global : l’écouteur est posé sur la fenêtre, hors de React.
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

  const recherche = t("Recherche rapide", "Quick search");
  const ecrans = t("Écrans", "Displays");
  const calendrier = t("Calendrier", "Calendar");
  const pages = t("Pages enregistrées", "Saved pages");
  const ressources = t("Ressources partagées", "Shared resources");
  const compte = t("Compte et accès", "Account and access");
  const actuelle = t("Interface actuelle", "Current interface");
  return (
    <Sidebar aria-label={t("Menu principal", "Main menu")}>
      <Sidebar.Header>
        <a href={lien("/")} onClick={fermerVolet} aria-label={t("TWT Cast, vos écrans", "TWT Cast, your displays")} className="cible flex min-w-0 items-center gap-2.5 rounded-lg px-1.5 py-1 text-kumo-default no-underline focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">
          <Marque />
          <span className="truncate text-[15px] font-semibold tracking-[-0.01em] transition-opacity duration-(--sidebar-animation-duration) group-data-[state=collapsed]/sidebar:opacity-0">TWT Cast</span>
        </a>
        {isMobile && <Sidebar.Close aria-label={t("Fermer le menu", "Close the menu")} className="ml-auto" />}
      </Sidebar.Header>
      <Sidebar.Content>
        <Sidebar.Group>
          <Sidebar.Menu>
            <Sidebar.MenuButton
              icon={MagnifyingGlassIcon}
              tooltip={recherche}
              onClick={() => {
                fermerVolet();
                rechercher();
              }}
              className="mb-3 ring ring-kumo-line transition-[margin] duration-(--sidebar-animation-duration) group-data-[state=collapsed]/sidebar:mb-0 group-data-[state=collapsed]/sidebar:ring-transparent"
            >
              <span className="flex-1 truncate font-normal text-kumo-subtle">{recherche}</span>
              <span className="text-xs font-normal text-kumo-subtle">⌘K</span>
            </Sidebar.MenuButton>
            <Sidebar.MenuButton icon={MonitorIcon} tooltip={ecrans} href={lien("/")} onClick={fermerVolet} active={!section || section === "ecrans"}>{ecrans}</Sidebar.MenuButton>
            <Sidebar.MenuButton icon={CalendarBlankIcon} tooltip={calendrier} href={lien("/calendrier")} onClick={fermerVolet} active={section === "calendrier"}>{calendrier}</Sidebar.MenuButton>
            <Sidebar.MenuButton icon={BrowsersIcon} tooltip={pages} href={lien("/pages")} onClick={fermerVolet} active={section === "pages"}>{pages}</Sidebar.MenuButton>
            {etat.features.relay && (
              <Sidebar.MenuButton icon={ShareNetworkIcon} tooltip={ressources} href={lien("/ressources")} onClick={fermerVolet} active={section === "ressources"}>{ressources}</Sidebar.MenuButton>
            )}
            {etat.accounts && (
              <Sidebar.MenuButton icon={LockKeyIcon} tooltip={compte} href={lien("/compte")} onClick={fermerVolet} active={section === "compte"}>{compte}</Sidebar.MenuButton>
            )}
          </Sidebar.Menu>
        </Sidebar.Group>
        <Sidebar.Separator />
        <Sidebar.Group>
          <Sidebar.Menu>
            <Sidebar.MenuButton icon={ArrowUUpLeftIcon} tooltip={actuelle} href="/">{actuelle}</Sidebar.MenuButton>
          </Sidebar.Menu>
        </Sidebar.Group>
      </Sidebar.Content>
      {!isMobile && (
        <Sidebar.Footer>
          <Sidebar.Trigger aria-label={reduit ? t("Ouvrir le menu", "Open the menu") : t("Réduire le menu", "Collapse the menu")} />
        </Sidebar.Footer>
      )}
    </Sidebar>
  );
}

/* ------------------------------------------------------------------- Barre du haut */

function MenuCompte({ etat }: { etat: Etat }) {
  const theme = useTheme();
  const deconnexion = useRef<HTMLFormElement>(null);
  const themes: { valeur: ChoixTheme; libelle: string; icone: typeof SunIcon }[] = [
    { valeur: "systeme", libelle: t("Comme l’ordinateur", "Same as this computer"), icone: MonitorIcon },
    { valeur: "clair", libelle: t("Clair", "Light"), icone: SunIcon },
    { valeur: "sombre", libelle: t("Sombre", "Dark"), icone: MoonIcon },
  ];
  return (
    <>
      {/* Hors du menu, qui disparaît de la page dès qu’il se ferme. */}
      <form ref={deconnexion} method="post" action="/logout" hidden>
        <input type="hidden" name="csrf" value={etat.csrf} />
      </form>
      <DropdownMenu>
        <DropdownMenu.Trigger render={<Button variant="ghost" shape="square" aria-label={t("Mon compte", "My account")}><UserCircleIcon size={20} /></Button>} />
        <DropdownMenu.Content className="min-w-60">
          <div className="px-2 pt-1.5 pb-2">
            <div className="text-sm font-medium break-all text-kumo-default">{etat.email ?? t("Mot de passe partagé", "Shared password")}</div>
            {!etat.accounts && <div className="text-xs text-kumo-subtle">{t("Ce contrôleur n’a pas de comptes", "This controller has no accounts")}</div>}
          </div>
          <DropdownMenu.Separator />
          {etat.accounts && <DropdownMenu.LinkItem href={lien("/compte")} icon={LockKeyIcon}>{t("Compte et accès", "Account and access")}</DropdownMenu.LinkItem>}
          {etat.accounts && <DropdownMenu.Separator />}
          <DropdownMenu.Group>
            <DropdownMenu.Label>{t("Apparence", "Appearance")}</DropdownMenu.Label>
            {themes.map((choix) => (
              <DropdownMenu.Item key={choix.valeur} icon={choix.icone} selected={theme === choix.valeur} closeOnClick={false} onClick={() => choisirTheme(choix.valeur)}>
                {choix.libelle}
              </DropdownMenu.Item>
            ))}
          </DropdownMenu.Group>
          <DropdownMenu.Separator />
          <DropdownMenu.Item icon={SignOutIcon} onClick={() => deconnexion.current?.requestSubmit()}>{t("Se déconnecter", "Sign out")}</DropdownMenu.Item>
        </DropdownMenu.Content>
      </DropdownMenu>
    </>
  );
}

type Fenetre = "marche" | "raccourcis" | "controleur";

function MenuAide({ etat }: { etat: Etat }) {
  const [fenetre, setFenetre] = useState<Fenetre | null>(null);
  const cadre = (nom: Fenetre) => ({ ouvert: fenetre === nom, fermer: () => setFenetre(null) });
  return (
    <>
      <DropdownMenu>
        <DropdownMenu.Trigger
          render={
            <Button variant="ghost" aria-label={t("Aide", "Help")} className="max-sm:px-2.5">
              <LifebuoyIcon size={18} />
              <span className="max-sm:hidden">{t("Aide", "Help")}</span>
            </Button>
          }
        />
        <DropdownMenu.Content className="min-w-64">
          <DropdownMenu.Item icon={PlugsConnectedIcon} onClick={() => setFenetre("marche")}>{t("Comment ça marche ?", "How does it work?")}</DropdownMenu.Item>
          <DropdownMenu.LinkItem icon={BookOpenIcon} href={DOCUMENTATION} target="_blank" rel="noopener noreferrer">Documentation</DropdownMenu.LinkItem>
          <DropdownMenu.Item icon={KeyboardIcon} onClick={() => setFenetre("raccourcis")}>{t("Raccourcis clavier", "Keyboard shortcuts")}</DropdownMenu.Item>
          <DropdownMenu.Separator />
          <DropdownMenu.Item icon={FingerprintIcon} onClick={() => setFenetre("controleur")}>{t("À propos de ce contrôleur", "About this controller")}</DropdownMenu.Item>
        </DropdownMenu.Content>
      </DropdownMenu>
      <CommentCaMarche {...cadre("marche")} />
      <Raccourcis {...cadre("raccourcis")} />
      <APropos {...cadre("controleur")} etat={etat} />
    </>
  );
}

function FenetreAide({ ouvert, fermer, titre, texte, children }: { ouvert: boolean; fermer: () => void; titre: string; texte: string; children: ReactNode }) {
  return (
    <LayerDialog.Root open={ouvert} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content closeLabel={t("Fermer", "Close")}>
        <LayerDialog.Title>{titre}</LayerDialog.Title>
        <LayerDialog.Description>{texte}</LayerDialog.Description>
        <LayerDialog.Body>{children}</LayerDialog.Body>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

type Cadre = { ouvert: boolean; fermer: () => void };

function CommentCaMarche(cadre: Cadre) {
  const termes = [
    { mot: t("Le contrôleur", "The controller"), texte: t("C’est ce site. Il garde la liste de vos écrans et leur envoie vos demandes.", "This site. It keeps the list of your displays and sends them your requests.") },
    { mot: t("L’agent", "The agent"), texte: t("C’est le programme installé sur l’ordinateur Linux branché à l’écran. Il ouvre la page en plein écran, éteint ou rallume l’affichage.", "The program installed on the Linux computer connected to the display. It opens the page full screen and turns the display off or on.") },
    { mot: t("Le code", "The code"), texte: t("Un écran neuf affiche un code. Le saisir ici prouve que vous êtes devant lui : sans ce code, personne ne peut en prendre la main.", "A new display shows a code. Entering it here proves that you are in front of it: without this code, nobody can take control of it.") },
    { mot: t("Le lecteur web", "The web player"), texte: t("Sans ordinateur Linux, une tablette ou un téléviseur peut servir d’écran avec son navigateur. Il n’est ni éteint ni rallumé d’ici.", "Without a Linux computer, a tablet or TV can act as a display with its browser. It cannot be turned off or on from here.") },
  ];
  return (
    <FenetreAide {...cadre} titre={t("Comment ça marche ?", "How does it work?")} texte={t("Un écran affiche une page web à la fois. Vous choisissez laquelle, d’ici.", "A display shows one web page at a time. You choose which one from here.")}>
      <dl className="m-0 flex flex-col gap-4 text-base">
        {termes.map((terme) => (
          <div key={terme.mot}>
            <dt className="font-medium text-kumo-default">{terme.mot}</dt>
            <dd className="m-0 mt-0.5 text-pretty text-kumo-subtle">{terme.texte}</dd>
          </div>
        ))}
      </dl>
    </FenetreAide>
  );
}

function Raccourcis(cadre: Cadre) {
  const lignes = [
    { touches: ["⌘", "K"], effet: t("Recherche rapide", "Quick search") },
    { touches: ["⌘", "B"], effet: t("Réduire ou ouvrir le menu", "Collapse or open the menu") },
    { touches: [t("Échap", "Esc")], effet: t("Fermer une fenêtre ou un menu", "Close a window or a menu") },
  ];
  return (
    <FenetreAide {...cadre} titre={t("Raccourcis clavier", "Keyboard shortcuts")} texte={t("Sous Windows et Linux, remplacez ⌘ par Ctrl.", "On Windows and Linux, use Ctrl instead of ⌘.")}>
      <ul className="m-0 flex list-none flex-col gap-3 p-0 text-base">
        {lignes.map((ligne) => (
          <li key={ligne.effet} className="flex items-center justify-between gap-4">
            {ligne.effet}
            <span className="flex gap-1">{ligne.touches.map((touche) => <Touche key={touche}>{touche}</Touche>)}</span>
          </li>
        ))}
      </ul>
    </FenetreAide>
  );
}

function APropos({ etat, ...cadre }: Cadre & { etat: Etat }) {
  return (
    <FenetreAide {...cadre} titre={t("À propos de ce contrôleur", "About this controller")} texte={t("Ces informations servent à vérifier qu’un écran parle au bon contrôleur.", "Use this information to check that a display is talking to the right controller.")}>
      <Details
        className="sm:grid-cols-[180px_minmax(0,1fr)]"
        lignes={[
          { libelle: t("Adresse", "Address"), valeur: <Copiable valeur={etat.controller.url} /> },
          { libelle: "Version", valeur: etat.version },
          { libelle: t("Empreinte du certificat", "Certificate fingerprint"), valeur: <Empreinte valeur={etat.controller.fingerprint} /> },
        ]}
      />
    </FenetreAide>
  );
}

/** Le nom de la page affichée, pour l’onglet du navigateur et la barre du haut. */
export function nomDePage(etat: Etat, segments: string[]): string {
  const [section] = segments;
  const ecran = section === "ecrans" ? trouverEcran(etat.displays, segments.slice(0, 2)) : undefined;
  if (ecran) return ecran.label;
  if (!section || section === "ecrans") return t("Écrans", "Displays");
  const titres: Record<string, string> = {
    ajouter: t("Ajouter un écran", "Add a display"),
    ...(estCalendrier(segments) && { calendrier: t("Calendrier", "Calendar") }),
    pages: t("Pages enregistrées", "Saved pages"),
    ...(etat.relay && { ressources: t("Ressources partagées", "Shared resources") }),
    ...(etat.account && { compte: t("Compte et accès", "Account and access") }),
  };
  return titres[section] ?? t("Page introuvable", "Page not found");
}

function FilAriane({ etat }: { etat: Etat }) {
  const segments = useSegments();
  const ecran = trouverEcran(etat.displays, segments);
  if (!ecran)
    return <span className="min-w-0 flex-1 truncate text-sm font-medium text-kumo-default">{nomDePage(etat, segments)}</span>;
  return (
    <div className="min-w-0 flex-1 overflow-hidden">
      <Breadcrumbs>
        <span className="contents max-md:hidden">
          <Breadcrumbs.Link href={lien("/")}>{t("Écrans", "Displays")}</Breadcrumbs.Link>
          <Breadcrumbs.Separator />
        </span>
        <span className="flex min-w-0 items-center gap-0.5">
          <Breadcrumbs.Current>{ecran.label}</Breadcrumbs.Current>
          {etat.displays.length > 1 && (
            <DropdownMenu>
              <DropdownMenu.Trigger render={<Button variant="ghost" size="xs" shape="square" className="max-[700px]:h-11 max-[700px]:w-8" icon={CaretUpDownIcon} aria-label={t("Changer d’écran", "Switch display")} />} />
              <DropdownMenu.Content align="start" className="max-h-96 min-w-60 overflow-y-auto">
                {etat.displays.map((e) => (
                  <DropdownMenu.Item key={e.id} icon={ICONES[e.transport]} selected={e === ecran} onClick={() => aller(cheminEcran(e))}>
                    {e.label}
                  </DropdownMenu.Item>
                ))}
              </DropdownMenu.Content>
            </DropdownMenu>
          )}
        </span>
      </Breadcrumbs>
    </div>
  );
}

function BarreHaut({ etat, rechercher }: { etat: Etat; rechercher: () => void }) {
  const { isMobile, setOpenMobile } = useSidebar();
  return (
    <div className="flex h-[58px] shrink-0 items-center gap-2 border-b border-kumo-hairline bg-kumo-base pr-3 pl-4 md:pr-5 md:pl-8">
      {isMobile && (
        <Button variant="ghost" shape="square" aria-label={t("Ouvrir le menu", "Open the menu")} className="-ml-2" onClick={() => setOpenMobile(true)}>
          <ListIcon size={18} />
        </Button>
      )}
      <FilAriane etat={etat} />
      {isMobile && (
        <Button variant="ghost" shape="square" aria-label={t("Recherche rapide", "Quick search")} onClick={rechercher}>
          <MagnifyingGlassIcon size={18} />
        </Button>
      )}
      <MenuAide etat={etat} />
      <MenuCompte etat={etat} />
    </div>
  );
}

/* ------------------------------------------------------------------------ Coquille */

export function Coupure({ raison }: { raison: string | null }) {
  return (
    raison && (
      <div className="shrink-0 px-4 pt-3 md:px-8">
        <Message ton="alert" titre={raison} texte={t("Les informations affichées datent de la dernière réponse. Une nouvelle tentative a lieu toutes les quelques secondes.", "The information shown is from the last response. A new attempt is made every few seconds.")} />
      </div>
    )
  );
}

export function Coquille({ etat, coupure, children }: { etat: Etat; coupure: string | null; children: ReactNode }) {
  const contenu = useRef<HTMLElement>(null);
  const segments = useSegments();
  const [recherche, setRecherche] = useState(false);
  const rechercher = () => setRecherche(true);
  return (
    <Sidebar.Provider defaultOpen collapsible="icon" className="h-dvh min-h-0!">
      {/* Un bouton, pas un lien : l’ancre de l’adresse désigne déjà la section affichée. */}
      <button type="button" onClick={() => contenu.current?.focus()} className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-50 focus:rounded-lg focus:bg-kumo-base focus:px-3 focus:py-2 focus:text-sm focus:ring-2 focus:ring-kumo-brand">
        {t("Aller au contenu", "Skip to content")}
      </button>
      <MenuLateral etat={etat} rechercher={rechercher} />
      <div className="flex min-w-0 flex-1 flex-col">
        <BarreHaut etat={etat} rechercher={rechercher} />
        <Coupure raison={coupure} />
        {/* Une autre page est un autre contenu : il repart du haut, sans la saisie de la précédente. Le calendrier garde sa date d’un écran à l’autre. */}
        <main key={estCalendrier(segments) ? "calendrier" : segments.join("/")} ref={contenu} id="contenu" tabIndex={-1} className="relative flex min-h-0 flex-1 flex-col overflow-x-clip overflow-y-auto outline-none">
          {children}
          <footer className="mt-auto flex min-h-12 shrink-0 flex-wrap items-center gap-x-4 gap-y-1 border-t border-kumo-hairline px-4 py-2 text-sm text-kumo-subtle md:px-8">
            <Mention version={etat.version} />
            <span aria-hidden="true" className="h-3.5 w-px bg-kumo-line max-sm:hidden" />
            <a className="cible inline-flex items-center text-kumo-subtle no-underline hover:text-kumo-default hover:underline" href={DOCUMENTATION} target="_blank" rel="noopener noreferrer">Documentation</a>
          </footer>
        </main>
      </div>
      <RechercheRapide etat={etat} ouverte={recherche} changer={setRecherche} />
    </Sidebar.Provider>
  );
}
