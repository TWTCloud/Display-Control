/** Les commandes d’un écran, partagées par la liste et la fiche : une demande, un retour qui nomme l’écran. */
import { Input, LayerDialog, Select, Tabs } from "@cloudflare/kumo";
import { useState } from "react";
import { Confirmation, Message } from "../composants.tsx";
import type { Contenu, Ecran } from "../donnees.ts";
import { accepteRessource, afficher, alimenter, annoncer, dissocier, horsLigne, rafraichir, useMaquette, type Echec } from "../magasin.ts";
import { aller } from "../route.ts";

/* ------------------------------------------------------------- Commandes immédiates */

export type Commande = "rafraichir" | "alimenter";

/** Lance une commande et garde en mémoire celle qui attend sa réponse. */
export function useCommandes() {
  const [enCours, setEnCours] = useState<string | null>(null);
  const lancer = async (e: Ecran, commande: Commande) => {
    setEnCours(`${commande}:${e.id}`);
    const echec = commande === "rafraichir" ? await rafraichir(e) : await alimenter(e, !e.allume);
    setEnCours(null);
    if (echec) return annoncer(`${echec.titre} : ${e.nom}`, echec.texte, "error");
    if (commande === "rafraichir") annoncer(`Rafraîchissement demandé pour « ${e.nom} »`, "L’écran recharge sa page.");
    else annoncer(`${e.allume ? "Extinction demandée" : "Allumage demandé"} pour « ${e.nom} »`, horsLigne(e) ? "Il est hors ligne : la commande sera appliquée à son retour." : undefined, horsLigne(e) ? "info" : "success");
  };
  return { lancer, attend: (e: Ecran, commande: Commande) => enCours === `${commande}:${e.id}` };
}

/** Pourquoi un rafraîchissement serait refusé. Il n’est jamais rejoué plus tard. */
export const refusRafraichir = (e: Ecran): string | undefined =>
  e.aReassocier ? "Réassociez d’abord ce lecteur" : horsLigne(e) ? "Impossible tant que l’écran est hors ligne" : !e.allume ? "Allumez d’abord l’écran" : undefined;

/* ------------------------------------------------------------------------- Fenêtres */

type NomFenetre = "page" | "dissocier";
interface Demande {
  nom: NomFenetre;
  ecran: Ecran;
  ouvert: boolean;
  /** Change à chaque ouverture : la fenêtre repart d’un formulaire neuf. */
  numero: number;
}

export function useFenetre() {
  const [demande, setDemande] = useState<Demande | null>(null);
  return {
    demande,
    ouvrir: (nom: NomFenetre, ecran: Ecran) => setDemande((d) => ({ nom, ecran, ouvert: true, numero: (d?.numero ?? 0) + 1 })),
    fermer: () => setDemande((d) => d && { ...d, ouvert: false }),
  };
}

export function FenetreEcran({ demande, fermer }: { demande: Demande | null; fermer: () => void }) {
  if (!demande) return null;
  if (demande.nom === "page") return <ChangerPage key={demande.numero} ecran={demande.ecran} ouvert={demande.ouvert} fermer={fermer} />;
  return <Dissocier key={demande.numero} ecran={demande.ecran} ouvert={demande.ouvert} fermer={fermer} />;
}

/** Les mêmes refus que le contrôleur. Une adresse sans « https:// » est complétée plutôt que refusée. */
export function lireAdresse(saisie: string, voie: Ecran["voie"]): { adresse: string } | { erreur: string } {
  const texte = saisie.trim();
  if (!texte) return { erreur: "Indiquez l’adresse de la page à afficher." };
  const complete = /^[a-z][a-z0-9+.-]*:/i.test(texte) && !/^[^/]+:\d+/.test(texte) ? texte : `https://${texte}`;
  let url: URL;
  try {
    url = new URL(complete);
  } catch {
    return { erreur: "Cette adresse n’est pas valide. Exemple : https://menu.example.com" };
  }
  if (url.username || url.password) return { erreur: "L’adresse ne doit contenir ni identifiant ni mot de passe." };
  if (voie === "navigateur" && url.protocol !== "https:") return { erreur: "Un lecteur web n’affiche que des pages en https://" };
  if (url.protocol !== "https:" && url.protocol !== "http:") return { erreur: "L’adresse doit commencer par https:// ou http://" };
  if (!url.hostname.includes(".") && url.hostname !== "localhost") return { erreur: "Cette adresse n’est pas valide. Exemple : https://menu.example.com" };
  return { adresse: complete };
}

export function useChoixPage(ecran: Ecran) {
  const { ressources } = useMaquette();
  const actives = accepteRessource(ecran) ? ressources.filter((r) => r.etat === "activee") : [];
  const depart = ecran.contenu;
  const [source, setSource] = useState<Contenu["type"]>(depart?.type === "ressource" && actives.length > 0 ? "ressource" : "adresse");
  const [adresse, setAdresse] = useState(depart?.type === "adresse" ? depart.adresse : "");
  const [ressource, setRessource] = useState(depart?.type === "ressource" ? depart.id : (actives[0]?.id ?? ""));
  const [erreur, setErreur] = useState<string>();
  const [echec, setEchec] = useState<Echec | null>(null);
  const [enCours, setEnCours] = useState(false);

  /** Rend `true` si la page est partie. */
  const envoyer = async () => {
    setEchec(null);
    const lue = source === "adresse" ? lireAdresse(adresse, ecran.voie) : null;
    if (lue && "erreur" in lue) {
      setErreur(lue.erreur);
      return false;
    }
    setEnCours(true);
    const resultat = await afficher(ecran, lue ? { type: "adresse", adresse: lue.adresse } : { type: "ressource", id: ressource });
    setEnCours(false);
    if (resultat) {
      setEchec(resultat);
      return false;
    }
    if (horsLigne(ecran)) annoncer(`Page enregistrée pour « ${ecran.nom} »`, "Il est hors ligne : elle s’affichera à son retour.", "info");
    else annoncer(`Page envoyée à « ${ecran.nom} »`);
    return true;
  };

  const champs = (
    <div className="flex flex-col gap-5">
      {echec && <Message ton="error" titre={echec.titre} texte={echec.texte} />}
      {actives.length > 0 && (
        <Tabs
          variant="segmented"
          value={source}
          onValueChange={(v) => setSource(v as Contenu["type"])}
          tabs={[{ value: "adresse", label: "Adresse web" }, { value: "ressource", label: "Ressource partagée" }]}
        />
      )}
      {source === "adresse" ? (
        <Input
          label="Adresse de la page"
          value={adresse}
          onChange={(e) => { setAdresse(e.target.value); setErreur(undefined); }}
          inputMode="url"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          placeholder="https://menu.example.com"
          {...(erreur ? { error: erreur } : { description: ecran.voie === "navigateur" ? "Copiez-la depuis votre navigateur. Elle doit commencer par https:// et accepter d’être affichée dans une autre page." : "Copiez-la depuis votre navigateur. L’écran l’ouvre lui-même : elle doit s’ouvrir depuis son réseau, sans mot de passe." })}
        />
      ) : (
        <Select
          label="Ressource partagée"
          className="w-full"
          value={ressource}
          onValueChange={(v) => setRessource(String(v))}
          items={Object.fromEntries(actives.map((r) => [r.id, r.nom]))}
          description="Seules les ressources que vous avez activées sont proposées. L’écran y accède par le contrôleur."
        />
      )}
    </div>
  );
  return { champs, envoyer, enCours, echec };
}

function ChangerPage({ ecran, ouvert, fermer }: { ecran: Ecran; ouvert: boolean; fermer: () => void }) {
  const { champs, envoyer, enCours, echec } = useChoixPage(ecran);
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content closeLabel="Fermer">
        <LayerDialog.Title>Changer la page affichée</LayerDialog.Title>
        <LayerDialog.Description>{`Sur « ${ecran.nom} »${horsLigne(ecran) ? ", hors ligne : la page s’affichera à son retour." : ", à la place de la page actuelle."}`}</LayerDialog.Description>
        <LayerDialog.Body>
          <form id="changer-page" noValidate onSubmit={(e) => { e.preventDefault(); void envoyer().then((parti) => parti && fermer()); }}>
            {champs}
          </form>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel="Annuler">
          <LayerDialog.Action type="submit" form="changer-page" loading={enCours}>{echec ? "Réessayer" : "Afficher la page"}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

function Dissocier({ ecran: e, ouvert, fermer }: { ecran: Ecran; ouvert: boolean; fermer: () => void }) {
  return (
    <Confirmation
      ouvert={ouvert}
      fermer={fermer}
      titre={`Dissocier « ${e.nom} » ?`}
      action="Dissocier l’écran"
      texte={
        <>
          <p className="m-0">Il disparaîtra de votre liste et n’affichera plus la page choisie. Pour le piloter de nouveau, il faudra être devant lui et saisir le code qu’il affichera.</p>
          {e.voie === "local" && <p className="mt-3 mb-0 text-kumo-subtle">Il doit être allumé et joignable : le contrôleur le prévient avant de l’oublier.</p>}
        </>
      }
      surAction={async () => {
        const echec = await dissocier(e);
        if (echec) return echec;
        aller("/");
        annoncer(`« ${e.nom} » est dissocié`);
        return null;
      }}
    />
  );
}
