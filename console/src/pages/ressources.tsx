// SPDX-License-Identifier: AGPL-3.0-only
/** Ressources partagées : ce que l’agent d’un lieu propose, et ce que l’espace en accepte. Rien ne se crée ici. */
import { Badge, Button, DropdownMenu, LayerCard, LayerDialog, LinkButton, Select } from "@cloudflare/kumo";
import { DotsThreeIcon, InfoIcon, MonitorIcon, ProhibitIcon, ShareNetworkIcon, WarningCircleIcon } from "@phosphor-icons/react";
import { useState } from "react";
import { executer, type Etat } from "../api/etat.ts";
import { Cadre, Commande, Confirmation, Depliable, Details, Empreinte, EnTete, Etape, Message, Page } from "../composants.tsx";
import { cheminEcran, type Ton } from "../ecrans.ts";
import { t } from "../langue.ts";
import { adresseDe, cheminRessource, trouverRessource, type Beneficiaire, type Partage, type Proprietaire, type Ressource } from "../ressources.ts";
import { aller, lien } from "../route.ts";

const TON_AGENT: Record<Proprietaire["status"]["code"], Ton> = { ready: "success", offline: "error", unsupported: "warning" };

const nomDe = (proprietaire: Proprietaire) => proprietaire.label ?? t("Agent distant", "Remote agent");

export function Ressources({ etat, partage, segments }: { etat: Etat; partage: Partage; segments: string[] }) {
  const ouverte = trouverRessource(partage, segments);
  return (
    <Page>
      <EnTete
        titre={t("Ressources partagées", "Shared resources")}
        texte={t(
          "Affichez sur un écran distant une page qui n’existe que sur le réseau privé d’un autre lieu, sans ouvrir ce réseau. Chaque page doit d’abord être approuvée ici.",
          "Show on a remote display a page that only exists on another site’s private network, without opening that network. Each page must first be approved here.",
        )}
      />
      <div className="flex flex-col gap-6">
        {segments[1] && !ouverte && <Message ton="alert" texte={t("Cette ressource n’est plus proposée par son agent.", "Its agent no longer offers this resource.")} />}
        {partage.owners.length === 0 ? (
          <LayerCard>
            <LayerCard.Primary className="gap-0 p-5 md:p-7">
              <h2 className="m-0 mb-2 text-lg font-semibold text-kumo-default">{t("Aucune page n’est partagée", "No page is shared")}</h2>
              <Declarer />
            </LayerCard.Primary>
          </LayerCard>
        ) : (
          <>
            {partage.owners.map((proprietaire, rang) => <Agent key={rang} etat={etat} partage={partage} proprietaire={proprietaire} />)}
            <div className="px-1"><Depliable titre={t("Partager une autre page", "Share another page")}><Declarer /></Depliable></div>
          </>
        )}
      </div>
      {ouverte && <Verifier key={ouverte.ressource.action} {...ouverte} />}
    </Page>
  );
}

function Agent({ etat, partage, proprietaire }: { etat: Etat; partage: Partage; proprietaire: Proprietaire }) {
  const { status, resources } = proprietaire;
  return (
    <LayerCard>
      <LayerCard.Secondary className="flex min-h-[56px] flex-wrap items-center justify-between gap-x-4 gap-y-1.5 py-3">
        <h2 className="m-0 text-sm font-medium text-kumo-subtle">{t(`Partagées par « ${nomDe(proprietaire)} »`, `Shared by “${nomDe(proprietaire)}”`)}</h2>
        <Badge variant={TON_AGENT[status.code]} appearance="dot">{status.label}</Badge>
      </LayerCard.Secondary>
      <LayerCard.Primary className="gap-0 p-0">
        {status.code === "offline" && (
          <div className="border-b border-kumo-hairline px-4 py-3 text-sm text-pretty text-kumo-subtle">
            {t("Ses pages ne s’ouvrent plus sur les écrans tant qu’il n’est pas revenu. Vous pouvez quand même régler les accès.", "Its pages cannot open on displays until it comes back. You can still change who has access.")}
          </div>
        )}
        <ul className="m-0 list-none p-0">{resources.map((r) => <LigneRessource key={r.action} etat={etat} partage={partage} r={r} />)}</ul>
      </LayerCard.Primary>
    </LayerCard>
  );
}

type Demande = { ouvert: boolean; numero: number } & ({ nom: "afficher" | "desactiver" } | { nom: "retirer"; ecran: Beneficiaire });

function LigneRessource({ etat, partage, r }: { etat: Etat; partage: Partage; r: Ressource }) {
  const [demande, setDemande] = useState<Demande | null>(null);
  const suivant = (d: Demande | null) => ({ ouvert: true, numero: (d?.numero ?? 0) + 1 });
  const ouvrir = (nom: "afficher" | "desactiver") => setDemande((d) => ({ nom, ...suivant(d) }));
  const fermer = () => setDemande((d) => d && { ...d, ouvert: false });
  const active = r.status.code === "enabled";
  return (
    <li className="border-t border-kumo-hairline px-4 py-4 first:border-t-0">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-3">
        <div className="flex min-w-0 flex-1 basis-80 items-center gap-3.5">
          <Cadre><ShareNetworkIcon size={18} /></Cadre>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
              <span className="text-base font-medium text-kumo-default">{r.label}</span>
              <Badge variant={active ? "success" : "warning"} appearance="dot" className="whitespace-nowrap">{r.status.label}</Badge>
            </div>
            <span className="donnee block truncate text-kumo-subtle">{adresseDe(r)}</span>
          </div>
        </div>
        <div className="flex items-center gap-2.5 max-sm:w-full">
          {active ? (
            <Button size="sm" variant="secondary" className="max-sm:h-11 max-sm:flex-1 max-sm:justify-center" aria-label={t(`Afficher ${r.label} sur un écran`, `Show ${r.label} on a display`)} onClick={() => ouvrir("afficher")}>{t("Afficher sur un écran", "Show on a display")}</Button>
          ) : (
            <LinkButton size="sm" variant="secondary" className="max-sm:h-11 max-sm:flex-1 max-sm:justify-center" href={lien(cheminRessource(r))} aria-label={t(`Vérifier et activer ${r.label}`, `Review and enable ${r.label}`)}>{t("Vérifier et activer", "Review and enable")}</LinkButton>
          )}
          <DropdownMenu>
            <DropdownMenu.Trigger render={<Button variant="ghost" size="sm" shape="square" className="max-sm:size-11" aria-label={t(`Autres actions pour ${r.label}`, `More actions for ${r.label}`)}><DotsThreeIcon size={18} weight="bold" /></Button>} />
            <DropdownMenu.Content align="end" className="min-w-52">
              <DropdownMenu.LinkItem href={lien(cheminRessource(r))} icon={InfoIcon}>{t("Voir le détail", "View details")}</DropdownMenu.LinkItem>
              {active && (
                <>
                  <DropdownMenu.Separator />
                  <DropdownMenu.Item icon={ProhibitIcon} variant="danger" onClick={() => ouvrir("desactiver")}>{t("Désactiver…", "Disable…")}</DropdownMenu.Item>
                </>
              )}
            </DropdownMenu.Content>
          </DropdownMenu>
        </div>
      </div>

      {r.broader_networks && (
        <p className="m-0 mt-2 flex items-start gap-1.5 text-sm text-pretty text-kumo-subtle sm:ml-[50px]">
          <WarningCircleIcon size={16} weight="fill" className="mt-0.5 shrink-0 text-kumo-warning" />
          {t("Réseaux élargis : cette ressource autorise des réseaux en dehors des plages privées habituelles.", "Expanded networks: this resource allows networks outside the usual private ranges.")}
        </p>
      )}

      {r.grants.length > 0 && (
        <ul aria-label={t(`Écrans autorisés pour ${r.label}`, `Displays allowed for ${r.label}`)} className="m-0 mt-3 flex list-none flex-col gap-1.5 p-0 sm:ml-[50px]">
          {r.grants.map((autorise) => {
            const ecran = etat.displays.find((e) => e.id === autorise.id);
            return (
              <li key={autorise.id} className="flex min-h-10 flex-wrap items-center gap-x-3 gap-y-1 rounded-lg bg-kumo-tint px-3 py-1.5 text-sm">
                <MonitorIcon size={16} className="shrink-0 text-kumo-subtle" />
                {ecran ? <a href={lien(cheminEcran(ecran))} className="cible inline-flex items-center font-medium text-kumo-default no-underline hover:underline">{autorise.label}</a> : <span className="font-medium text-kumo-default">{autorise.label}</span>}
                <span className="min-w-0 flex-1 truncate text-kumo-subtle">{ecran?.url ? t(`page demandée : ${ecran.url}`, `requested page: ${ecran.url}`) : t("accès autorisé", "access allowed")}</span>
                <Button size="xs" variant="ghost" className="max-sm:h-11" aria-label={t(`Retirer l’accès de ${autorise.label} à ${r.label}`, `Remove access for ${autorise.label} to ${r.label}`)} onClick={() => setDemande((d) => ({ nom: "retirer", ecran: autorise, ...suivant(d) }))}>{t("Retirer l’accès", "Remove access")}</Button>
              </li>
            );
          })}
        </ul>
      )}

      {demande?.nom === "afficher" && <AfficherSur key={demande.numero} etat={etat} candidats={partage.eligible} r={r} ouvert={demande.ouvert} fermer={fermer} />}
      {demande?.nom === "desactiver" && (
        <Confirmation
          key={demande.numero}
          ouvert={demande.ouvert}
          fermer={fermer}
          titre={t(`Désactiver « ${r.label} » ?`, `Disable “${r.label}”?`)}
          texte={
            r.grants.length > 0
              ? t(
                  `Ces écrans ne pourront plus l’ouvrir : ${r.grants.map((e) => `« ${e.label} »`).join(", ")}. Pour l’afficher de nouveau, il faudra la réactiver, puis la renvoyer à chaque écran.`,
                  `These displays will no longer be able to open it: ${r.grants.map((e) => `“${e.label}”`).join(", ")}. To show it again, you will have to enable it, then send it to each display again.`,
                )
              : t("Elle ne pourra plus être affichée tant que vous ne l’aurez pas réactivée.", "It cannot be shown until you enable it again.")
          }
          action={t("Désactiver la ressource", "Disable the resource")}
          surAction={() => executer(`${r.action}/disable`)}
        />
      )}
      {demande?.nom === "retirer" && (
        <Confirmation
          key={demande.numero}
          ouvert={demande.ouvert}
          fermer={fermer}
          titre={t(`Retirer l’accès de « ${demande.ecran.label} » ?`, `Remove access for “${demande.ecran.label}”?`)}
          texte={t(`Cet écran ne pourra plus ouvrir « ${r.label} ». S’il l’affiche en ce moment, choisissez-lui une autre page.`, `This display will no longer be able to open “${r.label}”. If it is showing it now, choose another page for it.`)}
          action={t("Retirer l’accès", "Remove access")}
          surAction={() => executer(`${r.action}/unassign`, { screen_id: demande.ecran.id })}
        />
      )}
    </li>
  );
}

function AfficherSur({ etat, candidats, r, ouvert, fermer }: { etat: Etat; candidats: Beneficiaire[]; r: Ressource; ouvert: boolean; fermer: () => void }) {
  const [id, setId] = useState(candidats[0]?.id ?? "");
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const cible = etat.displays.find((e) => e.id === id);
  const envoyer = async () => {
    setEnCours(true);
    setRefus(null);
    const raison = await executer(`${r.action}/assign`, { screen_id: id });
    setEnCours(false);
    if (raison === null) fermer();
    else setRefus(raison);
  };
  const titre = t(`Afficher « ${r.label} »`, `Show “${r.label}”`);
  if (candidats.length === 0)
    return (
      <LayerDialog.Root open={ouvert} onOpenChange={(o) => !o && fermer()}>
        <LayerDialog.Content size="sm">
          <LayerDialog.Title>{titre}</LayerDialog.Title>
          <LayerDialog.Body>{t("Ajoutez un écran distant permettant d’afficher une page. Les écrans du réseau local et les lecteurs web n’ouvrent pas les ressources partagées.", "Add a remote display that can show a web page. Local network displays and web players do not open shared resources.")}</LayerDialog.Body>
        </LayerDialog.Content>
      </LayerDialog.Root>
    );
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content>
        <LayerDialog.Title>{titre}</LayerDialog.Title>
        <LayerDialog.Description>{t("L’écran choisi pourra ouvrir cette ressource à travers le contrôleur.", "The chosen display will be able to open this resource through the controller.")}</LayerDialog.Description>
        <LayerDialog.Body>
          <div className="flex flex-col gap-5">
            {refus && <Message ton="error" texte={refus} />}
            <Select
              label={t("Écran", "Display")}
              className="w-full"
              value={id}
              onValueChange={(v) => setId(String(v))}
              items={Object.fromEntries(candidats.map((e) => [e.id, e.label]))}
              description={cible?.url ? t(`Page actuelle : ${cible.url}. Elle sera remplacée.`, `Current page: ${cible.url}. It will be replaced.`) : t("Aucune page n’y est choisie pour l’instant.", "No page is chosen on it yet.")}
            />
          </div>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={t("Annuler", "Cancel")}>
          <LayerDialog.Action loading={enCours} onClick={() => void envoyer()}>{refus ? t("Réessayer", "Try again") : t("Afficher la ressource", "Show the resource")}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

const fermerDetail = () => aller("/ressources");

function Verifier({ proprietaire, ressource }: { proprietaire: Proprietaire; ressource: Ressource }) {
  // Ce qui est approuvé est ce qui a été lu : une définition reçue entre-temps ne remplace pas celle-ci sans le dire.
  const [lue, setLue] = useState(ressource);
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const perimee = ressource.digest !== lue.digest;
  const activer = async () => {
    setEnCours(true);
    setRefus(null);
    const raison = await executer(`${lue.action}/enable`, { digest: lue.digest });
    setEnCours(false);
    if (raison === null) fermerDetail();
    else setRefus(raison);
  };
  const colonnes = "sm:grid-cols-[180px_minmax(0,1fr)]";
  const details = (
    <div className="flex flex-col gap-5">
      {refus && !perimee && <Message ton="error" texte={refus} />}
      {perimee && (
        <Message
          ton="alert"
          titre={t("La définition vient de changer", "The definition has just changed")}
          texte={t("Ce que vous lisez n’est plus ce que l’agent propose.", "What you are reading is no longer what the agent offers.")}
          action={<Button size="sm" variant="secondary" className="max-sm:h-11" onClick={() => { setLue(ressource); setRefus(null); }}>{t("Lire la nouvelle", "Read the new one")}</Button>}
        />
      )}
      {!perimee && ressource.status.code === "changed" && <Message ton="alert" titre={t("Sa définition a changé", "Its definition has changed")} texte={t("Elle est suspendue par sécurité. Relisez-la avant de la réactiver.", "It is suspended for safety. Review it before enabling it again.")} />}
      {lue.broader_networks && <Message ton="alert" titre={t("Réseaux élargis", "Expanded networks")} texte={t(`Cette ressource autorise des réseaux en dehors des plages privées habituelles : ${lue.networks}. Activez-la seulement si c’est voulu.`, `This resource allows networks outside the usual private ranges: ${lue.networks}. Enable it only if this is intended.`)} />}
      <Details
        className={colonnes}
        lignes={[
          { libelle: t("Page de départ", "Start page"), valeur: <span className="donnee break-all">{adresseDe(lue)}</span> },
          { libelle: t("Partagée par", "Shared by"), valeur: nomDe(proprietaire) },
          { libelle: t("Chemins autorisés", "Allowed paths"), valeur: <span className="donnee break-words">{lue.paths}</span> },
          { libelle: t("Réseaux autorisés", "Allowed networks"), valeur: <span className="donnee break-words">{lue.networks}</span> },
        ]}
      />
      <Depliable titre={t("Détails techniques", "Technical details")}>
        <Details
          className={colonnes}
          lignes={[
            { libelle: t("Identifiant", "Identifier"), valeur: <span className="donnee break-all">{lue.identifier}</span> },
            { libelle: t("Hôte et port", "Host and port"), valeur: <span className="donnee break-all">{lue.host}:{lue.port}</span> },
            { libelle: t("Méthodes autorisées", "Allowed methods"), valeur: lue.methods },
            { libelle: t("Bouclage autorisé", "Loopback allowed"), valeur: lue.allow_loopback ? t("Oui : la machine de l’agent elle-même", "Yes: the agent’s own machine") : t("Non", "No") },
            { libelle: t("Certificat vérifié", "Certificate check"), valeur: lue.scheme !== "https" ? t("Sans objet : page en http", "Not applicable: http page") : lue.tls_pinned ? t("Par son empreinte", "By its fingerprint") : t("Par une autorité reconnue", "By a trusted authority") },
            { libelle: t("Empreinte de la définition", "Definition fingerprint"), valeur: <Empreinte valeur={lue.digest} /> },
          ]}
        />
      </Depliable>
    </div>
  );
  if (ressource.status.code === "enabled" && !enCours)
    return (
      <LayerDialog.Root open onOpenChange={(o) => !o && fermerDetail()}>
        <LayerDialog.Content size="lg">
          <LayerDialog.Title>{lue.label}</LayerDialog.Title>
          <LayerDialog.Description>{t("Déclarée sur l’ordinateur de l’agent. Elle ne se modifie pas d’ici.", "Declared on the agent’s computer. It cannot be edited here.")}</LayerDialog.Description>
          <LayerDialog.Body>{details}</LayerDialog.Body>
        </LayerDialog.Content>
      </LayerDialog.Root>
    );
  return (
    <LayerDialog.Root open dismissDisabled={enCours} onOpenChange={(o) => !o && fermerDetail()}>
      <LayerDialog.Content size="lg">
        <LayerDialog.Title>{t(`Activer « ${lue.label} » ?`, `Enable “${lue.label}”?`)}</LayerDialog.Title>
        <LayerDialog.Description>{t("Elle ne s’ouvrira que sur les écrans que vous choisirez ensuite.", "It will only open on the displays you choose afterwards.")}</LayerDialog.Description>
        <LayerDialog.Body>{details}</LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={t("Annuler", "Cancel")}>
          <LayerDialog.Action loading={enCours} disabled={perimee} onClick={() => void activer()}>{t("Activer la ressource", "Enable the resource")}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

const EXEMPLE = `{
  "resources": [
    {
      "id": "suivi-production",
      "label": "Suivi de production",
      "url": "http://192.0.2.12:8080/ecran",
      "paths": ["/ecran", "/static"],
      "methods": ["GET", "HEAD"],
      "networks": ["192.0.2.0/24"]
    }
  ]
}`;

function Declarer() {
  return (
    <div className="flex max-w-[680px] flex-col gap-5">
      <p className="m-0 text-base text-pretty text-kumo-subtle">
        {t("Une page se partage depuis l’ordinateur qui y a accès, jamais d’ici : le contrôleur ne peut donc pas ouvrir votre réseau de lui-même.", "A page is shared from the computer that can reach it, never from here: the controller cannot open your network on its own.")}
      </p>
      <ol className="m-0 flex list-none flex-col gap-4 p-0">
        <Etape numero={1} titre={<>{t("Sur cet ordinateur, décrivez la page dans", "On that computer, describe the page in")} <span className="donnee">relay.json</span></>}>
          {t("Dans le dossier de données de l’agent, lisible par lui seul.", "In the agent’s data folder, readable by the agent only.")}
        </Etape>
        <Etape numero={2} titre={t("Redémarrez l’agent", "Restart the agent")}>{t("Il lit ce fichier à son démarrage. Seize pages au plus par agent.", "It reads this file when it starts. Sixteen pages at most per agent.")}</Etape>
        <Etape numero={3} titre={t("Revenez ici", "Come back here")}>{t("La page apparaît « À approuver ». Sinon, vérifiez la configuration et mettez à jour l’agent.", "The page appears as “Awaiting approval”. If not, check the configuration and update the agent.")}</Etape>
      </ol>
      <Depliable titre={t("Voir un exemple de fichier", "View an example file")}><Commande texte={EXEMPLE} action={t("Copier l’exemple", "Copy the example")} /></Depliable>
    </div>
  );
}
