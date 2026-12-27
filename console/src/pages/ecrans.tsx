// SPDX-License-Identifier: AGPL-3.0-only
import { Button, DropdownMenu, InputGroup, LayerCard, LinkButton, Loader, Select, Table, Toolbar, cn } from "@cloudflare/kumo";
import { ArrowClockwiseIcon, DotsThreeIcon, EyeIcon, FunnelSimpleIcon, LinkBreakIcon, MagnifyingGlassIcon, MonitorIcon, PlusIcon, PowerIcon } from "@phosphor-icons/react";
import { useState, type ReactNode } from "react";
import { aAppairer, type Detecte, type Etat } from "../api/etat.ts";
import { pageA } from "../calendrier.ts";
import { BadgeEtat, Cadre, EnTete, Etape, ICONES, Message, Page } from "../composants.tsx";
import { aVerifier, adresseCourte, cheminEcran, correspond, motsDe, trier, type Ecran } from "../ecrans.ts";
import { t } from "../langue.ts";
import { aller, lien } from "../route.ts";
import { FenetreEcran, useCommandes, useFenetre } from "./actions.tsx";

export const cheminDetecte = (detecte: Detecte): string => `/ajouter/local/${encodeURIComponent(detecte.service)}`;
export const cheminReassociation = (ecran: Ecran): string => `${cheminEcran(ecran)}/reassocier`;

export function Ecrans({ etat }: { etat: Etat }) {
  if (etat.displays.length === 0) return <PremierEcran etat={etat} />;
  return (
    <Page>
      <EnTete
        titre={t("Écrans", "Displays")}
        texte={t("Choisissez la page que chaque écran affiche.", "Choose the page each display shows.")}
        actions={<LinkButton href={lien("/ajouter")} variant="primary" icon={PlusIcon}>{t("Ajouter un écran", "Add a display")}</LinkButton>}
      />
      <div className="flex flex-col gap-4">
        <Avis etat={etat} />
        <Detectes etat={etat} />
        <Liste etat={etat} />
      </div>
    </Page>
  );
}

export function Avis({ etat }: { etat: Etat }) {
  return etat.quota.notices.map((avis) => <Message key={avis} ton="alert" texte={avis} />);
}

function Detectes({ etat }: { etat: Etat }) {
  const [premier, ...autres] = aAppairer(etat);
  if (!premier) return null;
  const nombre = autres.length + 1;
  return (
    <div className="flex flex-wrap items-center gap-x-3.5 gap-y-3 rounded-xl bg-kumo-base px-4 py-3 ring ring-kumo-line">
      <Cadre><MonitorIcon size={18} /></Cadre>
      <div className="min-w-0 flex-1 basis-60">
        <div className="text-base font-medium text-kumo-default">
          {nombre === 1 ? t("1 nouvel écran détecté sur votre réseau", "1 new display found on your network") : t(`${nombre} nouveaux écrans détectés sur votre réseau`, `${nombre} new displays found on your network`)}
        </div>
        <div className="text-sm text-kumo-subtle">
          {nombre === 1 ? t(`${premier.label}. Le code à saisir est affiché dessus.`, `${premier.label}. The code to enter is shown on it.`) : t("Chacun affiche le code à saisir.", "Each one shows the code to enter.")}
        </div>
      </div>
      <LinkButton size="sm" variant="secondary" href={lien(nombre === 1 ? cheminDetecte(premier) : "/ajouter/local")} className="max-sm:h-11 max-sm:w-full max-sm:justify-center">
        {nombre === 1 ? t("Saisir le code", "Enter the code") : t("Choisir un écran", "Choose a display")}
      </LinkButton>
    </div>
  );
}

/* --------------------------------------------------------------------------- Liste */

type Filtre = "tous" | "verifier" | Ecran["transport"];

function Liste({ etat }: { etat: Etat }) {
  const [texte, setTexte] = useState("");
  const [filtre, setFiltre] = useState<Filtre>("tous");
  const { lancer, attend, refusDe } = useCommandes();
  const { demande, ouvrir, fermer } = useFenetre();
  const filtres: Record<Filtre, string> = {
    tous: t("Tous les écrans", "All displays"),
    verifier: t("À vérifier", "Needs attention"),
    lan: t("Réseau local", "Local network"),
    remote: t("Distants", "Remote"),
    web: t("Lecteurs web", "Web players"),
  };

  const visibles = trier(etat.displays)
    .filter((e) => filtre === "tous" || (filtre === "verifier" ? aVerifier(e) : e.transport === filtre))
    .filter((e) => correspond(`${motsDe(e)} ${pageA(e.url, etat.saved_pages)?.name ?? ""}`, texte));
  const total = etat.displays.length;
  const nombreAVerifier = etat.displays.filter(aVerifier).length;

  const commun = (e: Ecran) => ({
    e,
    nom: pageA(e.url, etat.saved_pages)?.name,
    refus: refusDe(e),
    changer: () => ouvrir("page", e),
    menu: <MenuLigne e={e} lancer={(commande) => void lancer(e, commande)} dissocier={() => ouvrir("dissocier", e)} occupe={attend(e, "power") || attend(e, "refresh")} />,
  });

  return (
    <>
      <div className="double-bordure">
        <Toolbar className="w-full">
          <Toolbar.InputGroup aria-label={t("Rechercher un écran", "Search for a display")} className="min-w-0 flex-1">
            <InputGroup.Addon><MagnifyingGlassIcon /></InputGroup.Addon>
            <InputGroup.Input placeholder={t("Nom de l’écran ou page affichée", "Display name or displayed page")} value={texte} onChange={(e) => setTexte(e.target.value)} />
          </Toolbar.InputGroup>
          <Select aria-label={t("Filtrer les écrans", "Filter displays")} value={filtre} onValueChange={(v) => setFiltre(v as Filtre)} items={filtres} render={<Toolbar.Button icon={FunnelSimpleIcon} className="max-sm:[&>span]:hidden" />} />
        </Toolbar>
      </div>

      <LayerCard>
        <LayerCard.Secondary className="flex min-h-[52px] flex-wrap items-center gap-x-1.5 gap-y-1 py-3 text-sm font-normal text-kumo-subtle">
          <span className="chiffres">{total === 1 ? t("1 écran", "1 display") : t(`${total} écrans`, `${total} displays`)}</span>
          {nombreAVerifier > 0 && (
            <>
              <span aria-hidden="true">·</span>
              <button type="button" aria-pressed={filtre === "verifier"} onClick={() => setFiltre(filtre === "verifier" ? "tous" : "verifier")} className={cn("chiffres cible cursor-pointer rounded hover:text-kumo-default hover:underline focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none", filtre === "verifier" && "font-medium text-kumo-default underline")}>
                {t(`${nombreAVerifier} à vérifier`, nombreAVerifier === 1 ? "1 needs attention" : `${nombreAVerifier} need attention`)}
              </button>
            </>
          )}
        </LayerCard.Secondary>
        <LayerCard.Primary className="@container overflow-hidden p-0">
          {visibles.length === 0 ? (
            <div className="flex flex-col items-center gap-3 px-6 py-14 text-center">
              <p className="m-0 text-base text-kumo-subtle">{texte ? t(`Aucun écran ne correspond à « ${texte} ».`, `No display matches “${texte}”.`) : t("Aucun écran dans ce filtre.", "No display in this filter.")}</p>
              <Button size="sm" onClick={() => { setTexte(""); setFiltre("tous"); }}>{t("Tout afficher", "Show all")}</Button>
            </div>
          ) : (
            <>
              <div className="@max-[820px]:hidden">
                <Table className="tableau">
                  <Table.Header variant="compact">
                    <Table.Row>
                      <Table.Head>{t("Écran", "Display")}</Table.Head>
                      <Table.Head>{t("État", "Status")}</Table.Head>
                      <Table.Head>{t("Page affichée", "Displayed page")}</Table.Head>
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
        {etat.quota.caption && <LayerCard.Secondary className="py-5 text-sm font-normal text-pretty text-kumo-subtle">{etat.quota.caption}</LayerCard.Secondary>}
      </LayerCard>
      <FenetreEcran demande={demande} fermer={fermer} />
    </>
  );
}

interface PropsLigne {
  e: Ecran;
  /** Le nom de la page affichée, si elle est enregistrée. */
  nom: string | undefined;
  refus: string | null;
  changer: () => void;
  menu: ReactNode;
}

function LigneTableau({ e, nom, refus, changer, menu }: PropsLigne) {
  return (
    <Table.Row className="cursor-pointer" onClick={(clic) => { if (!(clic.target as HTMLElement).closest("a, button, [role=menu]")) aller(cheminEcran(e)); }}>
      <Table.Cell className="w-[30%] max-w-0"><NomEcran e={e} /></Table.Cell>
      <Table.Cell className="w-[27%]">
        <BadgeEtat ecran={e} />
        <span className="mt-1 block text-sm text-kumo-subtle">{e.status.detail}</span>
        <Refus raison={refus} />
      </Table.Cell>
      <Table.Cell className="max-w-0"><PageAffichee e={e} nom={nom} /></Table.Cell>
      <Table.Cell className="w-px">
        <span className="flex items-center justify-end gap-1.5">
          <ActionPrincipale e={e} changer={changer} />
          {menu}
        </span>
      </Table.Cell>
    </Table.Row>
  );
}

function LigneMobile({ e, nom, refus, changer, menu }: PropsLigne) {
  return (
    <li className="flex flex-col gap-3 border-t border-kumo-hairline px-4 py-4 first:border-t-0">
      <div className="flex items-start justify-between gap-2">
        <NomEcran e={e} />
        {menu}
      </div>
      <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
        <BadgeEtat ecran={e} />
        <span className="text-sm text-kumo-subtle">{e.status.detail}</span>
        <Refus raison={refus} />
      </div>
      <div className="flex items-center justify-between gap-3">
        <div className="min-w-0 flex-1"><PageAffichee e={e} nom={nom} /></div>
        <ActionPrincipale e={e} changer={changer} />
      </div>
    </li>
  );
}

function Refus({ raison }: { raison: string | null }) {
  return raison && <span role="alert" className="mt-1 block w-full text-sm text-pretty text-kumo-danger">{raison}</span>;
}

function NomEcran({ e }: { e: Ecran }) {
  const Icone = ICONES[e.transport];
  return (
    <div className="relative flex min-w-0 items-center gap-3.5">
      <Cadre><Icone size={18} /></Cadre>
      <div className="min-w-0">
        <a href={lien(cheminEcran(e))} className="block truncate rounded text-base font-medium text-kumo-default no-underline after:absolute after:inset-0 hover:underline focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">{e.label}</a>
        <span className="block text-sm text-kumo-subtle">{e.kind}</span>
      </div>
    </div>
  );
}

function PageAffichee({ e, nom }: Pick<PropsLigne, "e" | "nom">) {
  if (!e.url)
    return (
      <>
        <span className="block text-base text-kumo-default">{t("Aucune page choisie", "No page chosen")}</span>
        <span className="block text-sm text-kumo-subtle">{t("L’écran affiche la page de confirmation", "The display shows the confirmation page")}</span>
      </>
    );
  return (
    <>
      <span className="block truncate text-base text-kumo-default" title={e.url}>{nom ?? adresseCourte(e.url)}</span>
      {nom && <span className="block truncate text-sm text-kumo-subtle">{adresseCourte(e.url)}</span>}
    </>
  );
}

function ActionPrincipale({ e, changer }: { e: Ecran; changer: () => void }) {
  if (e.restore_pending)
    return e.revoke && <LinkButton size="sm" variant="secondary" href={lien(cheminReassociation(e))} aria-label={t(`Réassocier ${e.label}`, `Pair ${e.label} again`)} className="max-sm:h-11">{t("Réassocier", "Pair again")}</LinkButton>;
  if (!e.navigate) return null;
  return (
    <Button size="sm" variant="secondary" aria-label={t(`Changer la page de ${e.label}`, `Change the page on ${e.label}`)} className="max-sm:h-11" onClick={changer}>
      {e.url ? t("Changer la page", "Change page") : t("Choisir une page", "Choose a page")}
    </Button>
  );
}

function MenuLigne({ e, lancer, dissocier, occupe }: { e: Ecran; lancer: (commande: "refresh" | "power") => void; dissocier: () => void; occupe: boolean }) {
  return (
    <DropdownMenu>
      <DropdownMenu.Trigger render={<Button variant="ghost" size="sm" shape="square" className="max-sm:size-11" aria-label={t(`Autres actions pour ${e.label}`, `More actions for ${e.label}`)}>{occupe ? <Loader size={16} /> : <DotsThreeIcon size={18} weight="bold" />}</Button>} />
      <DropdownMenu.Content align="end" className="min-w-56">
        <DropdownMenu.LinkItem href={lien(cheminEcran(e))} icon={EyeIcon}>{t("Voir l’écran", "View display")}</DropdownMenu.LinkItem>
        {(e.refresh || e.power) && <DropdownMenu.Separator />}
        {e.refresh && <DropdownMenu.Item icon={ArrowClockwiseIcon} disabled={e.refresh_disabled} onClick={() => lancer("refresh")}>{t("Rafraîchir", "Refresh")}</DropdownMenu.Item>}
        {e.power && <DropdownMenu.Item icon={PowerIcon} onClick={() => lancer("power")}>{e.power.label}</DropdownMenu.Item>}
        {e.revoke && <DropdownMenu.Separator />}
        {e.revoke && <DropdownMenu.Item icon={LinkBreakIcon} variant="danger" onClick={dissocier}>{t("Dissocier…", "Unpair…")}</DropdownMenu.Item>}
      </DropdownMenu.Content>
    </DropdownMenu>
  );
}

/* ------------------------------------------------------------------- Premier écran */

function PremierEcran({ etat }: { etat: Etat }) {
  return (
    <div className="mx-auto flex w-full max-w-[720px] flex-col gap-4 px-4 py-10 md:py-16">
      <header className="mb-6 text-center">
        <h1 className="m-0 text-[32px] leading-[1.15] font-semibold tracking-[-0.025em] text-balance text-kumo-default md:text-[40px]">{t("Ajoutez votre premier écran", "Add your first display")}</h1>
        <p className="mx-auto mt-3 mb-0 max-w-[500px] text-lg text-balance text-kumo-subtle">
          {t("TWT Cast affiche une page web en plein écran, et vous laisse la changer d’ici.", "TWT Cast shows a web page full screen, and lets you change it from here.")}
        </p>
      </header>
      <Avis etat={etat} />
      <Detectes etat={etat} />
      <section className="rounded-[18px] bg-kumo-canvas p-1 ring ring-kumo-hairline">
        <ol className="m-0 flex list-none flex-col gap-6 rounded-[14px] bg-kumo-base p-5 ring ring-kumo-line md:p-7">
          <Etape numero={1} titre={t("Préparez l’appareil qui servira d’écran", "Prepare the device that will act as a display")}>
            {etat.features.reader
              ? t("Un ordinateur Linux branché à l’écran, avec l’agent TWT Cast. Ou, plus simple pour essayer, le navigateur d’une tablette ou d’un téléviseur.", "A Linux computer connected to the display, with the TWT Cast agent. Or, simpler for a first try, the browser of a tablet or TV.")
              : t("Un ordinateur Linux branché à l’écran, avec l’agent TWT Cast.", "A Linux computer connected to the display, with the TWT Cast agent.")}
          </Etape>
          <Etape numero={2} titre={t("Lisez le code qu’il affiche", "Read the code it shows")}>
            {t("Dès qu’il est prêt, l’appareil affiche un code court et un QR code.", "As soon as it is ready, the device shows a short code and a QR code.")}
          </Etape>
          <Etape numero={3} titre={t("Saisissez ce code", "Enter that code")}>
            {t("Vous choisirez ensuite la page à afficher.", "You will then choose the page to show.")}
            <div className="mt-4">
              <LinkButton href={lien("/ajouter")} variant="primary" icon={PlusIcon} className="max-sm:h-11">{t("Ajouter un écran", "Add a display")}</LinkButton>
            </div>
          </Etape>
        </ol>
      </section>
      {etat.quota.caption && <p className="m-0 text-center text-sm text-pretty text-kumo-subtle">{etat.quota.caption}</p>}
    </div>
  );
}
