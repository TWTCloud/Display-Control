/** Ressources partagées : ce que l’agent d’un lieu propose, et ce que le compte en accepte. Rien ne se crée ici. */
import { Badge, Button, CodeBlock, DropdownMenu, LayerCard, LayerDialog, LinkButton, Select } from "@cloudflare/kumo";
import { ArrowRightIcon, DotsThreeIcon, InfoIcon, MonitorIcon, ProhibitIcon, ShareNetworkIcon } from "@phosphor-icons/react";
import { useState } from "react";
import { Cadre, Confirmation, Depliable, Details, EnTete, Etape, Message, Page } from "../composants.tsx";
import type { Ecran, Ressource } from "../donnees.ts";
import { accepteRessource, afficher, annoncer, attendre, horsLigne, majRessource, nomContenu, retirerAcces, useMaquette, useSituation, type Echec } from "../magasin.ts";
import { aller, lien, useRoute } from "../route.ts";

const ETATS: Record<Ressource["etat"], { libelle: string; ton: "success" | "warning" }> = {
  activee: { libelle: "Activée", ton: "success" },
  "a-approuver": { libelle: "À approuver", ton: "warning" },
  modifiee: { libelle: "Modifiée, à approuver", ton: "warning" },
};

const adresseDe = (r: Ressource) => `${r.schema}://${r.hote}${(r.schema === "https" && r.port === 443) || (r.schema === "http" && r.port === 80) ? "" : `:${r.port}`}${r.depart}`;

export function Ressources() {
  const { ressources, ecrans } = useMaquette();
  const { segments } = useRoute();
  const sansRelais = useSituation("sans-relais");
  const ouverte = ressources.find((r) => r.id === segments[1]);
  const agents = [...new Set(ressources.map((r) => r.agent))];

  if (sansRelais)
    return (
      <Page>
        <EnTete titre="Ressources partagées" texte="Cette fonction n’est pas activée sur ce contrôleur. La personne qui l’administre peut le faire dans sa configuration." actions={<LinkButton href={lien("/")} variant="primary">Voir les écrans</LinkButton>} />
      </Page>
    );

  return (
    <Page>
      <EnTete
        titre="Ressources partagées"
        texte="Affichez sur un écran distant une page qui n’existe que sur le réseau privé d’un autre lieu, sans ouvrir ce réseau. Chaque page doit d’abord être approuvée ici."
      />
      {ressources.length === 0 ? (
        <Vide />
      ) : (
        <div className="flex flex-col gap-6">
          {agents.map((agent) => (
            <Agent key={agent} nom={agent} ressources={ressources.filter((r) => r.agent === agent)} ecran={ecrans.find((e) => e.machine === agent)} />
          ))}
          <div className="px-1"><Depliable titre="Partager une autre page"><Declarer /></Depliable></div>
        </div>
      )}
      <Verifier key={ouverte?.id ?? "aucune"} ressource={ouverte} />
    </Page>
  );
}

function Agent({ nom, ressources, ecran }: { nom: string; ressources: Ressource[]; ecran: Ecran | undefined }) {
  const absent = !ecran || horsLigne(ecran);
  return (
    <LayerCard>
      <LayerCard.Secondary className="flex min-h-[56px] flex-wrap items-center justify-between gap-x-4 gap-y-1.5 py-3">
        <h2 className="m-0 text-sm font-medium text-kumo-subtle">Partagées par l’agent « {nom} »</h2>
        <Badge variant={absent ? "error" : "success"} appearance="dot">{absent ? "Agent hors ligne" : "Agent en ligne"}</Badge>
      </LayerCard.Secondary>
      <LayerCard.Primary className="gap-0 p-0">
        {absent && (
          <div className="border-b border-kumo-hairline px-4 py-3 text-sm text-pretty text-kumo-subtle">Ses pages ne s’affichent plus sur les autres écrans tant qu’il n’est pas revenu. Vous pouvez quand même régler les accès.</div>
        )}
        <ul className="m-0 list-none p-0">{ressources.map((r) => <LigneRessource key={r.id} r={r} />)}</ul>
      </LayerCard.Primary>
    </LayerCard>
  );
}

type Demande = { nom: "afficher" | "desactiver"; ouvert: boolean; numero: number } | { nom: "retirer"; ecran: Ecran; ouvert: boolean; numero: number };

function LigneRessource({ r }: { r: Ressource }) {
  const { acces, ecrans } = useMaquette();
  const [demande, setDemande] = useState<Demande | null>(null);
  const autorises = (acces[r.id] ?? []).flatMap((id) => ecrans.find((e) => e.id === id) ?? []);
  const { libelle, ton } = ETATS[r.etat];
  const ouvrir = (nom: "afficher" | "desactiver") => setDemande((d) => ({ nom, ouvert: true, numero: (d?.numero ?? 0) + 1 }));
  const fermer = () => setDemande((d) => d && { ...d, ouvert: false });
  return (
    <li className="border-t border-kumo-hairline px-4 py-4 first:border-t-0">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-3">
        <div className="flex min-w-0 flex-1 basis-80 items-center gap-3.5">
          <Cadre><ShareNetworkIcon size={18} /></Cadre>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
              <span className="text-base font-medium text-kumo-default">{r.nom}</span>
              <Badge variant={ton} appearance="dot" className="whitespace-nowrap">{libelle}</Badge>
            </div>
            <span className="donnee block truncate text-kumo-subtle">{adresseDe(r)}</span>
          </div>
        </div>
        <div className="flex items-center gap-2.5 max-sm:w-full">
          {r.etat === "activee" ? (
            <Button size="sm" variant="secondary" className="max-sm:h-11 max-sm:flex-1 max-sm:justify-center" aria-label={`Afficher ${r.nom} sur un écran`} onClick={() => ouvrir("afficher")}>Afficher sur un écran</Button>
          ) : (
            <LinkButton size="sm" variant="secondary" className="max-sm:h-11 max-sm:flex-1 max-sm:justify-center" href={lien(`/ressources/${r.id}`)} aria-label={`Vérifier ${r.nom}`}>Vérifier et activer</LinkButton>
          )}
          <DropdownMenu>
            <DropdownMenu.Trigger render={<Button variant="ghost" size="sm" shape="square" className="max-sm:size-11" aria-label={`Autres actions pour ${r.nom}`}><DotsThreeIcon size={18} weight="bold" /></Button>} />
            <DropdownMenu.Content align="end" className="min-w-52">
              <DropdownMenu.LinkItem href={lien(`/ressources/${r.id}`)} icon={InfoIcon}>Voir le détail</DropdownMenu.LinkItem>
              {r.etat === "activee" && (
                <>
                  <DropdownMenu.Separator />
                  <DropdownMenu.Item icon={ProhibitIcon} variant="danger" onClick={() => ouvrir("desactiver")}>Désactiver…</DropdownMenu.Item>
                </>
              )}
            </DropdownMenu.Content>
          </DropdownMenu>
        </div>
      </div>

      {autorises.length > 0 && (
        <ul className="m-0 mt-3 flex list-none flex-col gap-1.5 p-0 sm:ml-[50px]">
          {autorises.map((e) => {
            const affiche = e.contenu?.type === "ressource" && e.contenu.id === r.id;
            return (
              <li key={e.id} className="flex min-h-10 flex-wrap items-center gap-x-3 gap-y-1 rounded-lg bg-kumo-tint px-3 py-1.5 text-sm">
                <MonitorIcon size={16} className="shrink-0 text-kumo-subtle" />
                <a href={lien(`/ecrans/${e.id}`)} className="font-medium text-kumo-default no-underline hover:underline">{e.nom}</a>
                <span className="flex-1 text-kumo-subtle">{affiche ? "affiche cette page" : `autorisé, affiche ${nomContenu(e.contenu)}`}</span>
                <Button size="xs" variant="ghost" className="max-sm:h-11" aria-label={`Retirer l’accès de ${e.nom} à ${r.nom}`} onClick={() => setDemande((d) => ({ nom: "retirer", ecran: e, ouvert: true, numero: (d?.numero ?? 0) + 1 }))}>Retirer l’accès</Button>
              </li>
            );
          })}
        </ul>
      )}

      {demande?.nom === "afficher" && <AfficherSur key={demande.numero} r={r} ouvert={demande.ouvert} fermer={fermer} />}
      {demande?.nom === "desactiver" && (
        <Confirmation
          key={demande.numero}
          ouvert={demande.ouvert}
          fermer={fermer}
          titre={`Désactiver « ${r.nom} » ?`}
          texte={autorises.length > 0 ? `${autorises.length > 1 ? "Ces écrans n’y auront" : "Cet écran n’y aura"} plus accès : ${autorises.map((e) => `« ${e.nom} »`).join(", ")}. Pour l’afficher de nouveau, il faudra réactiver la ressource, puis choisir l’écran.` : "Elle ne pourra plus être affichée tant que vous ne l’aurez pas réactivée."}
          action="Désactiver la ressource"
          surAction={async () => {
            await attendre(700);
            for (const e of autorises) retirerAcces(r.id, e.id);
            majRessource(r.id, { etat: "a-approuver" });
            annoncer(`« ${r.nom} » est désactivée`);
            return null;
          }}
        />
      )}
      {demande?.nom === "retirer" && (
        <Confirmation
          key={demande.numero}
          ouvert={demande.ouvert}
          fermer={fermer}
          titre={`Retirer l’accès de « ${demande.ecran.nom} » ?`}
          texte={demande.ecran.contenu?.type === "ressource" && demande.ecran.contenu.id === r.id ? `Il affiche « ${r.nom} » en ce moment et ne pourra plus l’ouvrir. Vous devrez lui choisir une autre page.` : `Il ne pourra plus ouvrir « ${r.nom} ». La page qu’il affiche ne change pas.`}
          action="Retirer l’accès"
          surAction={async () => {
            await attendre(700);
            retirerAcces(r.id, demande.ecran.id);
            annoncer(`« ${demande.ecran.nom} » n’a plus accès à « ${r.nom} »`);
            return null;
          }}
        />
      )}
    </li>
  );
}

/* ------------------------------------------------------------------------ Fenêtres */

function AfficherSur({ r, ouvert, fermer }: { r: Ressource; ouvert: boolean; fermer: () => void }) {
  const candidats = useMaquette().ecrans.filter(accepteRessource);
  const [id, setId] = useState(candidats[0]?.id ?? "");
  const [enCours, setEnCours] = useState(false);
  const [echec, setEchec] = useState<Echec | null>(null);
  const cible = candidats.find((e) => e.id === id);
  const envoyer = async () => {
    if (!cible) return;
    setEnCours(true);
    const resultat = await afficher(cible, { type: "ressource", id: r.id });
    setEnCours(false);
    if (resultat) return setEchec(resultat);
    annoncer(`« ${r.nom} » envoyée à « ${cible.nom} »`, horsLigne(cible) ? "Il est hors ligne : elle s’affichera à son retour." : undefined, horsLigne(cible) ? "info" : "success");
    fermer();
  };
  if (candidats.length === 0)
    return (
      <LayerDialog.Root open={ouvert} onOpenChange={(o) => !o && fermer()}>
        <LayerDialog.Content closeLabel="Fermer" size="sm">
          <LayerDialog.Title>{`Afficher « ${r.nom} »`}</LayerDialog.Title>
          <LayerDialog.Body>Aucun écran distant ne peut l’afficher. Les écrans du réseau local et les lecteurs web n’ouvrent pas les ressources partagées.</LayerDialog.Body>
        </LayerDialog.Content>
      </LayerDialog.Root>
    );
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content closeLabel="Fermer">
        <LayerDialog.Title>{`Afficher « ${r.nom} »`}</LayerDialog.Title>
        <LayerDialog.Description>L’écran choisi pourra ouvrir cette page, et elle seule, à travers le contrôleur.</LayerDialog.Description>
        <LayerDialog.Body>
          <div className="flex flex-col gap-5">
            {echec && <Message ton="error" titre={echec.titre} texte={echec.texte} />}
            <Select label="Écran" className="w-full" value={id} onValueChange={(v) => setId(String(v))} items={Object.fromEntries(candidats.map((e) => [e.id, e.nom]))} description={cible ? `Page actuelle : ${nomContenu(cible.contenu)}. Elle sera remplacée.` : undefined} />
          </div>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel="Annuler">
          <LayerDialog.Action loading={enCours} onClick={() => void envoyer()}>Afficher la page</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

function Verifier({ ressource: r }: { ressource: Ressource | undefined }) {
  const [enCours, setEnCours] = useState(false);
  if (!r) return null;
  const fermer = () => aller("/ressources");
  const activer = async () => {
    setEnCours(true);
    await attendre(800);
    majRessource(r.id, { etat: "activee" });
    annoncer(`« ${r.nom} » est activée`, "Choisissez maintenant l’écran qui l’affiche.");
    fermer();
  };
  const aActiver = r.etat !== "activee";
  const details = (
    <div className="flex flex-col gap-5">
      {r.etat === "modifiee" && <Message ton="alert" titre="Sa définition a changé" texte="Elle a été suspendue par sécurité. Relisez-la avant de la réactiver." />}
      {r.reseauxElargis && <Message ton="alert" titre="Réseaux élargis" texte={`Cette ressource autorise ${r.reseauxElargis.join(", ")}, en dehors des plages privées habituelles. Activez-la seulement si c’est voulu.`} />}
      <Details
        className="sm:grid-cols-[180px_minmax(0,1fr)]"
        lignes={[
          { libelle: "Page de départ", valeur: <span className="donnee break-all">{adresseDe(r)}</span> },
          { libelle: "Partagée par", valeur: `Agent « ${r.agent} »` },
          { libelle: "Adresses permises", valeur: <span className="donnee">{r.chemins.map((c) => (c === "/" ? "tout le site" : `${c}…`)).join(", ")}</span> },
          { libelle: "Actions permises", valeur: r.methodes.every((m) => m === "GET" || m === "HEAD") ? "Lecture seule" : r.methodes.join(", ") },
        ]}
      />
      <Depliable titre="Détails techniques">
        <Details
          className="sm:grid-cols-[180px_minmax(0,1fr)]"
          lignes={[
            { libelle: "Identifiant", valeur: <span className="donnee">{r.id}</span> },
            { libelle: "Hôte et port", valeur: <span className="donnee">{r.hote}:{r.port}</span> },
            { libelle: "Méthodes HTTP", valeur: r.methodes.join(", ") },
            { libelle: "Réseaux de destination", valeur: <span className="donnee">{r.reseaux.join(", ")}</span> },
            { libelle: "Machine de l’agent", valeur: r.boucle ? "Accès autorisé" : "Accès refusé" },
            { libelle: "Certificat vérifié", valeur: r.schema === "http" ? "Sans objet : page en http" : r.empreinteTls ? "Par son empreinte" : "Par une autorité reconnue" },
          ]}
        />
      </Depliable>
    </div>
  );
  if (!aActiver)
    return (
      <LayerDialog.Root open onOpenChange={(o) => !o && fermer()}>
        <LayerDialog.Content closeLabel="Fermer" size="lg">
          <LayerDialog.Title>{r.nom}</LayerDialog.Title>
          <LayerDialog.Description>Déclarée sur l’ordinateur de l’agent. Elle ne se modifie pas d’ici.</LayerDialog.Description>
          <LayerDialog.Body>{details}</LayerDialog.Body>
        </LayerDialog.Content>
      </LayerDialog.Root>
    );
  return (
    <LayerDialog.Root open dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content closeLabel="Fermer" size="lg">
        <LayerDialog.Title>{`Activer « ${r.nom} » ?`}</LayerDialog.Title>
        <LayerDialog.Description>Elle ne sera affichée que sur les écrans que vous choisirez ensuite.</LayerDialog.Description>
        <LayerDialog.Body>{details}</LayerDialog.Body>
        <LayerDialog.Actions dismissLabel="Annuler">
          <LayerDialog.Action loading={enCours} onClick={() => void activer()}>Activer la ressource</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

/* ----------------------------------------------------------------------- Déclarer */

const EXEMPLE = `{
  "resources": [
    {
      "id": "suivi-production",
      "label": "Suivi de production",
      "url": "http://192.168.40.12:8080/ecran",
      "paths": ["/ecran", "/static"],
      "methods": ["GET", "HEAD"],
      "networks": ["192.168.40.0/24"]
    }
  ]
}`;

function Declarer() {
  return (
    <div className="flex max-w-[680px] flex-col gap-5">
      <p className="m-0 text-base text-pretty text-kumo-subtle">Une page se partage depuis l’ordinateur qui y a accès, jamais d’ici : le contrôleur ne peut donc pas ouvrir votre réseau de lui-même.</p>
      <ol className="m-0 flex list-none flex-col gap-4 p-0">
        <Etape numero={1} titre={<>Sur cet ordinateur, décrivez la page dans <span className="donnee">relay.json</span></>} />
        <Etape numero={2} titre="Redémarrez l’agent">Il lit ce fichier à son démarrage. Seize pages au plus par agent.</Etape>
        <Etape numero={3} titre="Revenez ici">La page apparaît « À approuver ».</Etape>
      </ol>
      <Depliable titre="Voir un exemple de fichier"><div className="overflow-hidden rounded-xl ring ring-kumo-line"><CodeBlock lang="jsonc" code={EXEMPLE} /></div></Depliable>
    </div>
  );
}

function Vide() {
  return (
    <LayerCard>
      <LayerCard.Primary className="gap-0 p-5 md:p-7">
        <h2 className="m-0 text-lg font-semibold text-kumo-default">Aucune page n’est partagée</h2>
        <div className="mt-2"><Declarer /></div>
        <div className="mt-6 border-t border-kumo-hairline pt-5 text-sm text-kumo-subtle">
          La page est déjà accessible depuis Internet ? Pas besoin de partage : <a href={lien("/")} className="inline-flex items-center gap-1 text-kumo-link">choisissez-la sur l’écran<ArrowRightIcon size={13} /></a>
        </div>
      </LayerCard.Primary>
    </LayerCard>
  );
}
