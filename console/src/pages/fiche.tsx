// SPDX-License-Identifier: AGPL-3.0-only
import { Button, LinkButton, Loader, Select, cn } from "@cloudflare/kumo";
import { ArrowClockwiseIcon, ArrowSquareOutIcon, CloudSlashIcon, GlobeSimpleIcon, LinkBreakIcon, PencilSimpleIcon, PowerIcon, WarningCircleIcon } from "@phosphor-icons/react";
import { useState, type ReactNode } from "react";
import { commander, executer, type Etat } from "../api/etat.ts";
import { useProgrammes } from "../api/programmes.ts";
import { aLaMain, adresseDePage, enMinutes, jourDe, jusqua, libelleJour, nomDePageVue, pageA, plageDe, suite, type PageEnregistree, type Programme } from "../calendrier.ts";
import { Aide, BadgeEtat, Copiable, Depliable, Details, EnTete, ICONES, Ligne, Message, Page } from "../composants.tsx";
import { adresseCourte, estPageWeb, tonDe, type Ecran } from "../ecrans.ts";
import { t } from "../langue.ts";
import { lien } from "../route.ts";
import { FenetreEcran, useCommandes, useFenetre } from "./actions.tsx";
import { NomPage } from "./choix-page.tsx";
import { cheminReassociation } from "./ecrans.tsx";
import { FenetreCalendrier, useFenetreCalendrier } from "./fenetres-calendrier.tsx";
import { EnCours, cheminSemaine } from "./journee.tsx";
import { estEnCours } from "./programme.tsx";
import { RemiseAZero } from "./remise-a-zero.tsx";

export function EcranIntrouvable() {
  return (
    <Page>
      <EnTete
        titre={t("Écran introuvable", "Display not found")}
        texte={t("Il a été dissocié, ou l’adresse est incomplète.", "It was unpaired, or the address is incomplete.")}
        actions={<LinkButton href={lien("/")} variant="primary">{t("Voir les écrans", "View displays")}</LinkButton>}
      />
    </Page>
  );
}

const absent = (e: Ecran) => e.status.code === "offline" || e.status.code === "restore";

export function Fiche({ etat, e }: { etat: Etat; e: Ecran }) {
  const { lancer, attend, refusDe } = useCommandes();
  const { demande, ouvrir, fermer } = useFenetre();
  const calendrier = useFenetreCalendrier();
  const { donnees } = useProgrammes(() => ({ du: "", jours: 1, ecran: e.id }));
  const programme = donnees?.displays.find((p) => p.id === e.id);
  const pages = etat.saved_pages;
  const refus = refusDe(e);
  const changer = e.navigate ? () => ouvrir("page", e) : undefined;
  return (
    <>
      <div className="sticky top-0 z-10 flex shrink-0 flex-wrap items-center gap-x-4 gap-y-3 border-b border-kumo-hairline bg-kumo-canvas px-4 py-2.5 md:px-8">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
          <h1 className="m-0 truncate text-lg font-semibold tracking-[-0.01em] text-kumo-default">{e.label}</h1>
          <BadgeEtat ecran={e} />
        </div>
        <div className="ml-auto flex gap-2.5 whitespace-nowrap max-sm:grid max-sm:w-full max-sm:grid-cols-2 max-sm:[&>*]:w-full max-sm:[&>*]:justify-center max-sm:[&>*:last-child:nth-child(odd)]:col-span-2">
          {e.refresh && <Button variant="secondary" icon={ArrowClockwiseIcon} loading={attend(e, "refresh")} disabled={e.refresh_disabled} onClick={() => void lancer(e, "refresh")}>{t("Rafraîchir", "Refresh")}</Button>}
          {e.power && <Button variant="secondary" icon={PowerIcon} loading={attend(e, "power")} onClick={() => void lancer(e, "power")}>{e.power.label}</Button>}
          {changer && <Button variant="primary" icon={PencilSimpleIcon} onClick={changer}>{e.url ? t("Changer la page", "Change page") : t("Choisir une page", "Choose a page")}</Button>}
        </div>
      </div>

      <Page className="flex flex-col gap-6">
        {refus && <Message ton="error" texte={refus} />}
        <Situation e={e} changer={changer} />
        {donnees && programme && <ChangeeALaMain programme={programme} pages={pages} maintenant={donnees.now} />}
        <Schema e={e} nom={pageA(e.url, pages)?.name} />
        {donnees && programme && <ProgrammeDuJour programme={programme} pages={pages} maintenant={donnees.now} changerHabituelle={() => calendrier.ouvrir({ nom: "habituelle", programme })} />}
        <Avance e={e} />
        {e.navigate && <RemiseAZero e={e} />}
        {e.revoke && (
          <section className="rounded-xl bg-kumo-base ring ring-kumo-line">
            <Ligne titre={t("Dissocier cet écran", "Unpair this display")} texte={t("Le retire de votre liste. L’appareil affiche alors un nouveau code.", "Removes it from your list. The device then shows a new code.")}>
              <Button variant="secondary-destructive" icon={LinkBreakIcon} className="max-sm:w-full max-sm:justify-center" onClick={() => ouvrir("dissocier", e)}>{t("Dissocier…", "Unpair…")}</Button>
            </Ligne>
          </section>
        )}
      </Page>
      <FenetreEcran demande={demande} fermer={fermer} />
      <FenetreCalendrier demande={calendrier.demande} ecrans={[e]} programmes={donnees?.displays ?? []} pages={pages} maintenant={donnees?.now ?? ""} fermer={calendrier.fermer} />
    </>
  );
}

/* ----------------------------------------------------------------------- Situation */

function Situation({ e, changer }: { e: Ecran; changer: (() => void) | undefined }) {
  if (e.status.code === "restore")
    return (
      <Message
        ton="alert"
        titre={t("Ce lecteur doit être associé de nouveau", "This player must be paired again")}
        texte={t(
          "Le contrôleur a été restauré depuis une sauvegarde : par sécurité, les lecteurs déjà associés ne sont plus acceptés.",
          "The controller was restored from a backup: for safety, players paired before are no longer accepted.",
        )}
        action={e.revoke && <LinkButton size="sm" variant="secondary" className="max-sm:h-11" href={lien(cheminReassociation(e))}>{t("Réassocier ce lecteur", "Pair this player again")}</LinkButton>}
      />
    );
  if (e.status.code === "offline")
    return (
      <Message
        ton="error"
        titre={e.link}
        texte={
          <>
            {e.transport === "web"
              ? t("Vérifiez que la page du lecteur est toujours ouverte sur l’appareil.", "Check that the player page is still open on the device.")
              : t("Vérifiez que l’ordinateur de l’écran est allumé et relié à Internet.", "Check that the display’s computer is powered on and connected to the internet.")}
            {changer && ` ${t("Vous pouvez déjà changer sa page : elle s’affichera à son retour.", "You can already change its page: it will appear when the display comes back.")}`}
          </>
        }
      />
    );
  if (e.status.code === "error")
    return (
      <Message
        ton="alert"
        titre={e.status.detail}
        texte={t(
          "Le plus souvent, la page refuse d’être affichée dans une autre page, ou son serveur ne répond pas. Essayez une autre adresse.",
          "Most often, the page refuses to be shown inside another page, or its server is not responding. Try another address.",
        )}
        action={changer && <Button size="sm" variant="secondary" className="max-sm:h-11" onClick={changer}>{t("Changer la page", "Change page")}</Button>}
      />
    );
  return null;
}

/* ----------------------------------------------------------------------- Programme */

export function ChangeeALaMain({ programme, pages, maintenant }: { programme: Programme; pages: readonly PageEnregistree[]; maintenant: string }) {
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const { page, off, until, then } = programme.now;
  const change = aLaMain(programme);
  if (!change || !until || !then) return null;
  const reprendre = async () => {
    setEnCours(true);
    setRefus(await executer(`/app/api/displays/${encodeURIComponent(programme.id)}/resume`));
    setEnCours(false);
  };
  const titres = {
    page: t("Page changée à la main", "Page changed by hand"),
    eteint: t("Écran éteint à la main", "Display turned off by hand"),
    rallume: t("Écran rallumé à la main", "Display turned back on by hand"),
  };
  const [actuelle, suivante, fin] = [nomDePageVue(page, pages), nomDePageVue(then, pages), jusqua(until, maintenant)];
  const texte = off
    ? t(`L’écran reste éteint ${fin}, puis suit de nouveau son programme.`, `The display stays off ${fin}, then follows its schedule again.`)
    : then.off
      ? t(`« ${actuelle} » reste affichée ${fin}, puis l’écran s’éteint.`, `“${actuelle}” stays on ${fin}, then the display turns off.`)
      : then.turns
        ? t(`« ${actuelle} » reste affichée ${fin}, puis ${then.turns} pages s’affichent à tour de rôle.`, `“${actuelle}” stays on ${fin}, then ${then.turns} pages take turns.`)
        : actuelle === suivante
          ? t(`L’écran reste allumé ${fin}, puis suit de nouveau son programme.`, `The display stays on ${fin}, then follows its schedule again.`)
          : t(`« ${actuelle} » reste affichée ${fin}, puis « ${suivante} » prend le relais.`, `“${actuelle}” stays on ${fin}, then “${suivante}” takes over.`);
  return (
    <>
      {refus && <Message ton="error" texte={refus} />}
      <Message
        ton="alert"
        titre={titres[change]}
        texte={texte}
        action={<Button size="sm" variant="secondary" className="max-sm:h-11" loading={enCours} onClick={() => void reprendre()}>{t("Reprendre le programme", "Resume the schedule")}</Button>}
      />
    </>
  );
}

export function ProgrammeDuJour({ programme, pages, maintenant, changerHabituelle }: { programme: Programme; pages: readonly PageEnregistree[]; maintenant: string; changerHabituelle: () => void }) {
  const semaine = lien(cheminSemaine(programme.id));
  const cadre = "rounded-xl bg-kumo-base ring ring-kumo-line";
  if (programme.slots.length === 0)
    return (
      <section className={cadre}>
        <Ligne titre={t("Rien n’est programmé", "Nothing is scheduled")} texte={t("L’écran garde la même page toute la journée. Le calendrier peut en changer à des heures précises.", "The display keeps the same page all day. The calendar can change it at set times.")}>
          <LinkButton href={semaine} variant="secondary" className="max-sm:w-full max-sm:justify-center">{t("Ouvrir le calendrier", "Open the calendar")}</LinkButton>
        </Ligne>
      </section>
    );
  const jour = jourDe(maintenant);
  const minute = enMinutes(maintenant);
  const aLaMain = programme.now.source === "manual";
  return (
    <section aria-label={t("Programme d’aujourd’hui", "Today’s schedule")} className={cadre}>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 border-b border-kumo-hairline px-4 py-3">
        <h2 className="m-0 text-base font-medium text-kumo-default">
          {t("Programme d’aujourd’hui", "Today’s schedule")} <span className="ml-1 text-sm font-normal text-kumo-subtle">{libelleJour(jour, "long")}</span>
        </h2>
        <a href={semaine} className="cible inline-flex items-center text-sm text-kumo-link">{t("Voir la semaine", "View the week")}</a>
      </div>
      <ol className="m-0 list-none p-0">
        {suite(programme, jour).map((partie) => {
          const passe = partie.fin <= minute;
          const actuelle = partie.debut <= minute && !passe;
          return (
            <li key={partie.debut} className="grid grid-cols-[112px_minmax(0,1fr)] items-baseline gap-x-4 gap-y-0.5 border-t border-kumo-hairline px-4 py-2.5 text-sm first:border-t-0 max-sm:grid-cols-1">
              <span className="chiffres text-kumo-subtle">{partie.creneau ? partie.heures : plageDe(partie)}</span>
              <span className="flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-1">
                <NomPage vue={partie.creneau ? adresseDePage(partie.creneau, programme, pages) : programme.usual} pages={pages} className={cn("text-base", passe || (actuelle && aLaMain) ? "text-kumo-subtle" : "font-medium text-kumo-default")} />
                {!partie.creneau && <span className="text-kumo-subtle">{t("page habituelle", "usual page")}</span>}
                {passe && <span className="text-kumo-subtle">{t("terminé", "over")}</span>}
                {actuelle && aLaMain && <span className="text-kumo-subtle">{t("suspendu par votre changement", "on hold because of your change")}</span>}
                {estEnCours(partie, programme, jour, maintenant) && <EnCours />}
              </span>
            </li>
          );
        })}
      </ol>
      <div className="border-t border-kumo-hairline">
        <Ligne titre={<span className="flex min-w-0 flex-wrap items-center gap-x-2">{t("Page habituelle :", "Usual page:")} <NomPage vue={programme.usual} pages={pages} /></span>} texte={t("Affichée en dehors des créneaux.", "Shown outside of slots.")}>
          <Button variant="secondary" className="max-sm:w-full max-sm:justify-center" onClick={changerHabituelle}>{t("Changer…", "Change…")}</Button>
        </Ligne>
      </div>
    </section>
  );
}

/* -------------------------------------------------------------------------- Schéma */

/** Ce que l’écran affiche et par où passent les ordres. Ce n’est pas une miniature : le contrôleur n’en reçoit pas. */
function Schema({ e, nom }: { e: Ecran; nom: string | undefined }) {
  return (
    <section aria-label={t("Ce que l’écran affiche", "What the display shows")} className="trame @container rounded-xl bg-kumo-canvas ring ring-kumo-hairline">
      <div className="flex flex-col gap-4 p-4 @min-[900px]:grid @min-[900px]:grid-cols-[340px_64px_minmax(0,1fr)] @min-[900px]:items-center @min-[900px]:gap-0 @min-[900px]:px-8 @min-[900px]:py-9">
        <div className="@min-[900px]:order-3"><Dessin e={e} nom={nom} /></div>
        <svg viewBox="0 0 64 100" preserveAspectRatio="none" aria-hidden="true" className="hidden h-full w-16 fill-none stroke-kumo-line @min-[900px]:order-2 @min-[900px]:block">
          <path d="M0 25H20Q32 25 32 35V50H64" vectorEffect="non-scaling-stroke" strokeWidth="1.5" />
          <path d="M0 75H20Q32 75 32 65V50" vectorEffect="non-scaling-stroke" strokeWidth="1.5" className={cn(absent(e) && "[stroke-dasharray:4_4]")} />
        </svg>
        <div className="flex flex-col gap-4 @min-[900px]:order-1">
          <NoeudPage e={e} nom={nom} />
          <NoeudLiaison e={e} />
        </div>
      </div>
    </section>
  );
}

function Noeud({ titre, icone, children }: { titre: string; icone: ReactNode; children: ReactNode }) {
  return (
    <div className="rounded-xl bg-kumo-canvas p-[3px] ring ring-kumo-hairline">
      <div className="rounded-[9px] bg-kumo-base ring ring-kumo-line">
        <div className="flex h-10 items-center gap-2.5 border-b border-kumo-hairline px-3.5 text-sm font-medium text-kumo-default">
          <span className="text-kumo-subtle">{icone}</span>
          {titre}
        </div>
        <div className="flex flex-col gap-1.5 px-3.5 py-3 text-sm">{children}</div>
      </div>
    </div>
  );
}

function Paire({ nom, children }: { nom: string; children: ReactNode }) {
  return (
    <div className="flex items-baseline gap-2">
      <span className="shrink-0 text-kumo-subtle">{nom}</span>
      <span aria-hidden="true" className="h-px min-w-3 flex-1 self-center bg-kumo-hairline" />
      <span className="min-w-0 text-right text-kumo-default">{children}</span>
    </div>
  );
}

function NoeudPage({ e, nom }: { e: Ecran; nom: string | undefined }) {
  return (
    <Noeud titre={t("Page affichée", "Displayed page")} icone={<GlobeSimpleIcon size={16} />}>
      {!e.url && <p className="m-0 text-pretty text-kumo-subtle">{t("Aucune page choisie. En attendant, l’écran affiche la page de confirmation.", "No page chosen. Meanwhile, the display shows the confirmation page.")}</p>}
      {nom && <span className="text-base font-medium text-kumo-default">{nom}</span>}
      {e.url && !e.input_url && <span className="text-kumo-default">{e.url}</span>}
      {e.input_url && (
        <>
          <span className="donnee block leading-6 break-all text-kumo-default">{e.input_url}</span>
          {estPageWeb(e.input_url) && <a href={e.input_url} target="_blank" rel="noopener noreferrer" className="cible inline-flex items-center gap-1.5 text-kumo-link">{t("Ouvrir dans un nouvel onglet", "Open in a new tab")}<ArrowSquareOutIcon size={14} /></a>}
        </>
      )}
    </Noeud>
  );
}

function NoeudLiaison({ e }: { e: Ecran }) {
  const Icone = ICONES[e.transport];
  return (
    <Noeud titre={e.kind} icone={<Icone size={16} />}>
      {e.transport === "lan" ? (
        <>
          <Paire nom={t("Adresse", "Address")}><Copiable valeur={e.agent_url} montre={adresseCourte(e.agent_url)} /></Paire>
          <p className="m-0 text-pretty text-kumo-subtle">{e.link}</p>
        </>
      ) : (
        <Paire nom={t("Connexion", "Connection")}>{e.link}</Paire>
      )}
      {e.render && <p className="m-0 text-pretty text-kumo-subtle">{e.render}</p>}
      {e.refresh_result && <p className="m-0 text-pretty text-kumo-subtle">{e.refresh_result}</p>}
    </Noeud>
  );
}

function Dessin({ e, nom }: { e: Ecran; nom: string | undefined }) {
  const eteint = e.status.code === "off";
  const adresse = e.url ? adresseCourte(e.url) : t("Aucune page choisie", "No page chosen");
  const page = nom ?? adresse;
  const [domaine, ...reste] = e.input_url ? adresse.split("/") : [adresse];
  const detail = nom ? adresse : reste.length > 0 && `/${reste.join("/")}`;
  return (
    <div>
      <div className={cn("rounded-[22px] border-[3px] border-kumo-interact bg-kumo-base p-2", absent(e) && "border-dashed")}>
        <div className={cn("flex aspect-video flex-col items-center justify-center overflow-hidden rounded-[13px] px-6 text-center", eteint ? "bg-[#030303] text-[#f5f5f5]" : absent(e) ? "bg-kumo-canvas" : "bg-kumo-tint")}>
          {eteint || absent(e) ? (
            <>
              {eteint ? <PowerIcon size={26} className="text-[#a1a1a1]" /> : <CloudSlashIcon size={26} className="text-kumo-subtle" />}
              <span className={cn("mt-3 text-lg font-medium", !eteint && "text-kumo-default")}>{e.status.label}</span>
              <span className={cn("mt-1 max-w-full truncate text-sm", eteint ? "text-[#a1a1a1]" : "text-kumo-subtle")}>{page}</span>
            </>
          ) : (
            <>
              <span className="max-w-full truncate text-[22px] leading-8 font-semibold tracking-[-0.02em] text-kumo-default @min-[900px]:text-[26px] @min-[900px]:leading-9">{nom ?? domaine}</span>
              {detail && <span className="donnee mt-0.5 max-w-full truncate text-base text-kumo-subtle">{detail}</span>}
              <span className="mt-4 inline-flex min-h-6 items-center gap-2 text-sm text-kumo-subtle"><Temoin e={e} /></span>
            </>
          )}
        </div>
      </div>
      <div aria-hidden="true" className="mx-auto mt-3 h-[3px] w-1/3 rounded-full bg-kumo-interact" />
    </div>
  );
}

function Temoin({ e }: { e: Ecran }) {
  return (
    <>
      {e.status.code === "waiting" && <Loader size={14} aria-hidden="true" />}
      {tonDe(e) === "warning" && <WarningCircleIcon size={16} weight="fill" className="text-kumo-warning" />}
      {e.status.detail}
      {e.status.code === "online" && e.render && (
        <Aide sujet={t("affichage de la page", "page rendering")}>
          {t(
            "Le contrôleur sait que l’écran est en ligne, pas ce qui s’y voit. Seules les pages conçues pour TWT Cast confirment leur affichage.",
            "The controller knows that the display is online, not what it looks like. Only pages made for TWT Cast confirm that they are shown.",
          )}
        </Aide>
      )}
    </>
  );
}

/* ------------------------------------------------------------------ Réglages avancés */

function Avance({ e }: { e: Ecran }) {
  const [enCours, setEnCours] = useState<string | null>(null);
  const [refus, setRefus] = useState<string | null>(null);
  const choisir = async (canal: string) => {
    setEnCours(canal);
    setRefus(null);
    setRefus(await commander(e, "update-channel", canal));
    setEnCours(null);
  };
  return (
    <section className="rounded-xl bg-kumo-base px-4 py-3 ring ring-kumo-line">
      <Depliable titre={t("Réglages avancés et informations techniques", "Advanced settings and technical information")}>
        {e.update_channel && (
          <div className="flex flex-col gap-3 pb-2">
            {refus && <Message ton="error" texte={refus} />}
            <div className="flex flex-wrap items-end gap-3">
              <div className="w-full sm:w-80">
                <Select
                  label={t("Canal de mise à jour", "Update channel")}
                  className="w-full"
                  value={enCours ?? e.update_channel}
                  disabled={enCours !== null}
                  onValueChange={(canal) => void choisir(String(canal))}
                  items={{ stable: "Stable", test: "Test" }}
                />
              </div>
              {enCours && <span className="flex h-9 items-center gap-2 text-sm text-kumo-subtle"><Loader size={14} aria-hidden="true" />{t("Enregistrement…", "Saving…")}</span>}
            </div>
            <p className="m-0 max-w-[640px] text-sm text-pretty text-kumo-subtle">
              {t("Ce choix n’installe rien : il indique à l’ordinateur de l’écran quelles versions il peut recevoir.", "This choice installs nothing: it tells the display’s computer which versions it may receive.")}
            </p>
          </div>
        )}
        <Details
          className="max-w-[760px] border-t border-kumo-hairline pt-4 sm:grid-cols-[200px_minmax(0,1fr)] first:border-t-0 first:pt-0"
          lignes={[
            { libelle: "Type", valeur: e.kind },
            { libelle: e.transport === "web" ? t("Identifiant", "Identifier") : t("Sortie vidéo", "Video output"), valeur: e.output },
            ...(e.agent_url ? [{ libelle: t("Adresse de l’agent", "Agent address"), valeur: <Copiable valeur={e.agent_url} /> }] : []),
          ]}
        />
      </Depliable>
    </section>
  );
}
