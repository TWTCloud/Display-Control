/** Outils de la maquette : ils ne font pas partie du produit, et sont toujours en pointillés. */
import { Badge, DropdownMenu, LayerCard } from "@cloudflare/kumo";
import { FlaskIcon, ListIcon } from "@phosphor-icons/react";
import { EnTete, Page } from "./composants.tsx";
import { aller, lien, useRoute } from "./route.ts";

type Rendu = "react" | "serveur";
interface Groupe {
  id: string;
  titre: string;
  rendu: Rendu;
  /** Chemins qui appartiennent à ce groupe, pour proposer les bonnes situations dans le menu. */
  racines: string[];
  situations: { titre: string; route: string }[];
}

export const PLAN: Groupe[] = [
  {
    id: "ecrans", titre: "Écrans", rendu: "react", racines: ["", "ecrans"],
    situations: [
      { titre: "Écrans d’exemple", route: "/?montrer=normal" },
      { titre: "Aucun écran", route: "/?montrer=vide" },
      { titre: "Aucun écran, compte sans accès au réseau local", route: "/?montrer=vide,sans-local" },
      { titre: "Chargement de la liste", route: "/?montrer=chargement" },
      { titre: "Contrôleur injoignable", route: "/?montrer=panne" },
      { titre: "Limite d’écrans atteinte", route: "/?montrer=limite" },
      { titre: "Lecteur web à réassocier", route: "/?montrer=restauration" },
    ],
  },
  {
    id: "fiche", titre: "Fiche d’un écran", rendu: "react", racines: ["ecrans"],
    situations: [
      { titre: "Distant, en ligne", route: "/ecrans/boutique?montrer=normal" },
      { titre: "Distant, hors ligne", route: "/ecrans/entrepot?montrer=normal" },
      { titre: "Distant, éteint", route: "/ecrans/atelier?montrer=normal" },
      { titre: "Distant, ressource partagée", route: "/ecrans/reunion?montrer=normal" },
      { titre: "Distant, agent de la ressource hors ligne", route: "/ecrans/reunion?montrer=agent-hors-ligne" },
      { titre: "Réseau local", route: "/ecrans/accueil-1?montrer=normal" },
      { titre: "Réseau local, aucune page choisie", route: "/ecrans/accueil-2?montrer=normal" },
      { titre: "Réseau local, l’écran ne répond pas aux commandes", route: "/ecrans/accueil-1?montrer=injoignable" },
      { titre: "Lecteur web, erreur signalée", route: "/ecrans/tablette?montrer=normal" },
      { titre: "Lecteur web à réassocier", route: "/ecrans/tablette?montrer=restauration" },
      { titre: "Écran introuvable", route: "/ecrans/inconnu?montrer=normal" },
    ],
  },
  {
    id: "ajout", titre: "Ajouter un écran", rendu: "react", racines: ["ajouter"],
    situations: [
      { titre: "Où est l’écran ?", route: "/ajouter?montrer=normal" },
      { titre: "Réseau local : écrans détectés", route: "/ajouter/local?montrer=normal" },
      { titre: "Réseau local : aucun écran détecté", route: "/ajouter/local?montrer=detection-vide" },
      { titre: "Réseau local : détection indisponible", route: "/ajouter/local?montrer=detection-echec" },
      { titre: "Réseau local : par son adresse", route: "/ajouter/local/adresse?montrer=normal" },
      { titre: "Réseau local : code d’un écran détecté", route: "/ajouter/local/comptoir-1?montrer=normal" },
      { titre: "Réseau local : arrivée par le QR code", route: "/ajouter/local/comptoir-1?montrer=normal&code=482915" },
      { titre: "Réseau local : code refusé", route: "/ajouter/local/comptoir-1?montrer=code-refuse" },
      { titre: "Distant : code affiché", route: "/ajouter/distant?montrer=normal" },
      { titre: "Distant : vérifier l’écran", route: "/ajouter/distant/verifier?montrer=normal&code=K7MQ4XPD" },
      { titre: "Distant : jeton d’enrôlement", route: "/ajouter/distant/jeton?montrer=normal" },
      { titre: "Distant : jeton, contrôleur sans adresse publique", route: "/ajouter/distant/jeton?montrer=sans-adresse-publique" },
      { titre: "Navigateur : code et nom", route: "/ajouter/navigateur?montrer=normal" },
      { titre: "Navigateur : réassocier un lecteur", route: "/ajouter/navigateur?montrer=restauration&remplace=tablette" },
      { titre: "Navigateur : vérifier l’appareil", route: "/ajouter/navigateur/verifier?montrer=normal&code=R4TN9HWB&nom=T%C3%A9l%C3%A9vision%20du%20hall" },
      { titre: "Écran ajouté : choisir sa page", route: "/ajouter/termine/accueil-2?montrer=normal" },
      { titre: "Limite d’écrans atteinte", route: "/ajouter?montrer=limite" },
      { titre: "Compte sans accès au réseau local", route: "/ajouter?montrer=sans-local" },
    ],
  },
  {
    id: "ressources", titre: "Ressources partagées", rendu: "react", racines: ["ressources"],
    situations: [
      { titre: "Trois ressources, dont deux à approuver", route: "/ressources?montrer=normal" },
      { titre: "Vérifier avant d’activer", route: "/ressources/plan-equipes?montrer=normal" },
      { titre: "Ressource modifiée, réseaux élargis", route: "/ressources/stocks?montrer=normal" },
      { titre: "Aucune ressource annoncée", route: "/ressources?montrer=sans-ressources" },
      { titre: "Agent hors ligne", route: "/ressources?montrer=agent-hors-ligne" },
      { titre: "Relais non configuré : le menu disparaît", route: "/?montrer=sans-relais" },
    ],
  },
  {
    id: "compte", titre: "Compte et accès", rendu: "react", racines: ["compte"],
    situations: [
      { titre: "Second facteur désactivé", route: "/compte?montrer=normal" },
      { titre: "Second facteur activé", route: "/compte?montrer=second-facteur" },
      { titre: "Presque plus de codes de secours", route: "/compte?montrer=codes-bas" },
      { titre: "Session ouverte avec un service externe", route: "/compte?montrer=federe" },
      { titre: "Compte géré par la configuration", route: "/compte?montrer=gere" },
      { titre: "Mot de passe partagé, sans comptes", route: "/?montrer=partage" },
    ],
  },
  {
    id: "premier", titre: "Premier lancement", rendu: "serveur", racines: ["premier-lancement"],
    situations: [
      { titre: "Affiché sur la machine du contrôleur", route: "/appareil/installation?montrer=normal" },
      { titre: "Créer le premier compte", route: "/premier-lancement?montrer=normal" },
      { titre: "Code d’installation refusé", route: "/premier-lancement?montrer=refus" },
      { titre: "Compte créé", route: "/connexion?montrer=compte-cree" },
    ],
  },
  {
    id: "connexion", titre: "Connexion et récupération", rendu: "serveur",
    racines: ["connexion", "oubli", "inscription", "fournisseur", "erreur"],
    situations: [
      { titre: "Connexion", route: "/connexion?montrer=normal" },
      { titre: "Identifiants refusés", route: "/connexion?montrer=refus" },
      { titre: "Trop de tentatives", route: "/connexion?montrer=attente" },
      { titre: "Mot de passe partagé", route: "/connexion?montrer=partage" },
      { titre: "Services externes seulement", route: "/connexion?montrer=fournisseurs-seuls" },
      { titre: "Identité externe non liée", route: "/connexion?montrer=non-lie" },
      { titre: "Compte supprimé", route: "/connexion?montrer=compte-supprime" },
      { titre: "Code du second facteur", route: "/connexion/code?montrer=normal" },
      { titre: "Code du second facteur refusé", route: "/connexion/code?montrer=refus" },
      { titre: "Départ vers un service externe", route: "/fournisseur?montrer=normal" },
      { titre: "Mot de passe oublié", route: "/oubli?montrer=normal" },
      { titre: "E-mail de récupération envoyé", route: "/oubli/envoye?montrer=normal" },
      { titre: "Nouveau mot de passe", route: "/oubli/nouveau?montrer=normal" },
      { titre: "Mot de passe changé", route: "/connexion?montrer=mot-de-passe-change" },
      { titre: "Lien expiré", route: "/oubli/nouveau?montrer=lien-expire" },
      { titre: "Inscription", route: "/inscription?montrer=normal" },
      { titre: "E-mail d’inscription envoyé", route: "/inscription/envoye?montrer=normal" },
      { titre: "Activer le compte depuis l’e-mail", route: "/inscription/activer?montrer=normal" },
      { titre: "Activation refusée", route: "/inscription/activer?montrer=lien-expire" },
      { titre: "Trop de demandes", route: "/erreur/limite?montrer=normal" },
      { titre: "Page introuvable", route: "/erreur/introuvable?montrer=normal" },
      { titre: "Session expirée", route: "/erreur/session?montrer=normal" },
      { titre: "Erreur du contrôleur", route: "/erreur/interne?montrer=normal" },
    ],
  },
  {
    id: "appareil", titre: "Pages affichées sur l’appareil", rendu: "serveur", racines: ["appareil"],
    situations: [
      { titre: "Appairage, réseau local", route: "/appareil/appairage?montrer=normal" },
      { titre: "Appairage, écran distant", route: "/appareil/appairage?montrer=distant" },
      { titre: "Appairage, code en cours de renouvellement", route: "/appareil/appairage?montrer=renouvellement" },
      { titre: "Obtention du code", route: "/appareil/etat?montrer=normal" },
      { titre: "Contrôleur indisponible", route: "/appareil/etat?montrer=reconnexion" },
      { titre: "Écran appairé, aucune page choisie", route: "/appareil/pret?montrer=normal" },
      { titre: "Téléphone, après le QR code", route: "/appareil/lien?montrer=normal" },
      { titre: "Téléphone, code expiré", route: "/appareil/lien?montrer=lien-expire" },
      { titre: "Téléphone, trop d’essais", route: "/appareil/lien?montrer=essais" },
    ],
  },
];

const RENDUS: Record<Rendu, string> = { react: "console React", serveur: "page rendue par le serveur" };

function groupesDe(segments: string[]): Groupe[] {
  const racine = segments[0] ?? "";
  if (racine === "ecrans") return PLAN.filter((g) => g.id === "fiche");
  return PLAN.filter((g) => g.racines.includes(racine) && g.id !== "fiche");
}

/** Bouton en pointillés : les situations de la page ouverte, puis le plan complet. */
export function Outils() {
  const { segments } = useRoute();
  const groupes = groupesDe(segments);
  const rendu = groupes[0]?.rendu ?? "react";
  return (
    <DropdownMenu>
      <DropdownMenu.Trigger
        render={
          <button type="button" data-maquette className="inline-flex min-h-7 cursor-pointer items-center gap-1.5 rounded-md border border-dashed border-kumo-interact bg-kumo-canvas px-2 py-1 text-xs text-kumo-subtle hover:text-kumo-default focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">
            <FlaskIcon size={13} />
            Maquette · {RENDUS[rendu]}
          </button>
        }
      />
      <DropdownMenu.Content align="end" className="max-h-[70vh] min-w-72 overflow-y-auto">
        {groupes.map((g) => (
          <DropdownMenu.Group key={g.id}>
            <DropdownMenu.Label>{g.titre} : situations à montrer</DropdownMenu.Label>
            {g.situations.map((s) => (
              <DropdownMenu.Item key={s.route} onClick={() => aller(s.route)}>{s.titre}</DropdownMenu.Item>
            ))}
          </DropdownMenu.Group>
        ))}
        {groupes.length > 0 && <DropdownMenu.Separator />}
        <DropdownMenu.LinkItem href={lien("/plan")} icon={ListIcon}>Plan de la maquette</DropdownMenu.LinkItem>
      </DropdownMenu.Content>
    </DropdownMenu>
  );
}

export function Plan() {
  return (
    <Page>
      <EnTete titre="Plan de la maquette" texte="Tous les écrans et toutes les situations, en un clic. Cette page n’existe pas dans le produit. Ajoutez « &mode=clair » ou « &mode=sombre » à une adresse pour fixer le thème." />
      <div className="columns-1 gap-6 lg:columns-2">
        {PLAN.map((g) => (
          <LayerCard key={g.id} className="mb-6 break-inside-avoid">
            <LayerCard.Secondary className="flex min-h-[56px] items-center justify-between gap-3 py-3">
              <h2 className="m-0 text-sm font-medium text-kumo-subtle">{g.titre}</h2>
              <Badge variant="outline">{RENDUS[g.rendu]}</Badge>
            </LayerCard.Secondary>
            <LayerCard.Primary className="p-0">
              <ul className="m-0 list-none p-1.5">
                {g.situations.map((s) => (
                  <li key={s.route}>
                    <a href={lien(s.route)} className="flex flex-wrap items-baseline justify-between gap-x-4 cible rounded-lg px-2.5 py-2 text-kumo-default no-underline hover:bg-kumo-tint focus-visible:bg-kumo-tint focus-visible:outline-none">
                      <span className="text-base">{s.titre}</span>
                      <span className="donnee text-kumo-subtle">#{s.route.split("?")[0]}</span>
                    </a>
                  </li>
                ))}
              </ul>
            </LayerCard.Primary>
          </LayerCard>
        ))}
      </div>
    </Page>
  );
}
