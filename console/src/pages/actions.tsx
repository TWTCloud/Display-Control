// SPDX-License-Identifier: AGPL-3.0-only
/** Les commandes d’un écran, partagées par la liste et la fiche. */
import { Input, LayerDialog } from "@cloudflare/kumo";
import { useState } from "react";
import { commander } from "../api/etat.ts";
import { Confirmation } from "../composants.tsx";
import { completer, estAdresse, type Ecran } from "../ecrans.ts";
import { t } from "../langue.ts";
import { aller } from "../route.ts";

type Commande = "refresh" | "power";

/** Lance une commande sans fenêtre, et retient celle qui attend sa réponse et le dernier refus. */
export function useCommandes() {
  const [enCours, setEnCours] = useState<string | null>(null);
  const [refus, setRefus] = useState<{ id: string; raison: string } | null>(null);
  const lancer = async (ecran: Ecran, commande: Commande) => {
    setEnCours(`${commande}:${ecran.id}`);
    setRefus(null);
    const raison = await commander(ecran, commande, commande === "power" ? ecran.power?.value : "");
    setEnCours(null);
    if (raison !== null) setRefus({ id: ecran.id, raison });
  };
  return {
    lancer,
    attend: (ecran: Ecran, commande: Commande) => enCours === `${commande}:${ecran.id}`,
    refusDe: (ecran: Ecran) => (refus?.id === ecran.id ? refus.raison : null),
  };
}

interface Demande {
  nom: "page" | "dissocier";
  /** L’écran au moment de l’ouverture : une relecture de l’état ne change pas la saisie. */
  ecran: Ecran;
  ouvert: boolean;
  /** Change à chaque ouverture : la fenêtre repart d’un formulaire neuf. */
  numero: number;
}

export function useFenetre() {
  const [demande, setDemande] = useState<Demande | null>(null);
  return {
    demande,
    ouvrir: (nom: Demande["nom"], ecran: Ecran) => setDemande((d) => ({ nom, ecran, ouvert: true, numero: (d?.numero ?? 0) + 1 })),
    fermer: () => setDemande((d) => d && { ...d, ouvert: false }),
  };
}

export function FenetreEcran({ demande, fermer }: { demande: Demande | null; fermer: () => void }) {
  if (!demande) return null;
  const Fenetre = demande.nom === "page" ? ChangerPage : Dissocier;
  return <Fenetre key={demande.numero} ecran={demande.ecran} ouvert={demande.ouvert} fermer={fermer} />;
}

interface PropsFenetre {
  ecran: Ecran;
  ouvert: boolean;
  fermer: () => void;
}

/** Le champ et l’envoi de la page à afficher, dans la fenêtre comme à la fin d’un ajout. */
export function useChoixPage(ecran: Ecran) {
  const [adresse, setAdresse] = useState(ecran.input_url);
  const [refus, setRefus] = useState<string | null>(null);
  const [enCours, setEnCours] = useState(false);
  const envoyer = async (accepte: () => void) => {
    const complete = completer(adresse);
    if (!complete) return setRefus(t("Indiquez l’adresse de la page à afficher.", "Enter the address of the page to show."));
    if (!estAdresse(complete)) return setRefus(t("Cette adresse n’est pas valide. Exemple : https://menu.example.com.", "This address is not valid. Example: https://menu.example.com."));
    setEnCours(true);
    setRefus(null);
    const raison = await commander(ecran, "url", complete);
    setEnCours(false);
    if (raison === null) accepte();
    else setRefus(raison);
  };
  const champ = (
    <Input
      label={t("Adresse de la page", "Page address")}
      value={adresse}
      onChange={(e) => setAdresse(e.target.value)}
      inputMode="url"
      autoComplete="off"
      autoCapitalize="none"
      spellCheck={false}
      placeholder="https://menu.example.com"
      {...(refus
        ? { error: refus }
        : {
            description:
              ecran.transport === "web"
                ? t("Elle doit commencer par https:// et accepter d’être affichée dans une autre page.", "It must start with https:// and allow being shown inside another page.")
                : t("L’écran l’ouvre lui-même : elle doit s’ouvrir depuis son réseau, sans mot de passe.", "The display opens it itself: it must be reachable from its network, without a password."),
          })}
    />
  );
  return { champ, envoyer, enCours, action: refus ? t("Réessayer", "Try again") : t("Afficher la page", "Show page") };
}

function ChangerPage({ ecran, ouvert, fermer }: PropsFenetre) {
  const { champ, envoyer, enCours, action } = useChoixPage(ecran);
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content>
        <LayerDialog.Title>{t("Changer la page affichée", "Change the displayed page")}</LayerDialog.Title>
        <LayerDialog.Description>
          {ecran.status.code === "offline"
            ? t(`Sur « ${ecran.label} », hors ligne : la page s’affichera à son retour.`, `On “${ecran.label}”, which is offline: the page will appear when it comes back.`)
            : t(`Sur « ${ecran.label} », à la place de la page actuelle.`, `On “${ecran.label}”, in place of the current page.`)}
        </LayerDialog.Description>
        <LayerDialog.Body>
          <form
            id="changer-page"
            noValidate
            onSubmit={(e) => {
              e.preventDefault();
              void envoyer(fermer);
            }}
          >
            {champ}
          </form>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={t("Annuler", "Cancel")}>
          <LayerDialog.Action type="submit" form="changer-page" loading={enCours}>
            {action}
          </LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

function Dissocier({ ecran, ouvert, fermer }: PropsFenetre) {
  return (
    <Confirmation
      ouvert={ouvert}
      fermer={fermer}
      titre={ecran.revoke?.question ?? ""}
      action={t("Dissocier l’écran", "Unpair the display")}
      texte={
        <>
          <p className="m-0">{ecran.revoke?.effect}</p>
          {ecran.transport === "lan" && (
            <p className="mt-3 mb-0 text-kumo-subtle">
              {t("Il doit être allumé et joignable : le contrôleur le prévient avant de l’oublier.", "It must be powered on and reachable: the controller tells it before forgetting it.")}
            </p>
          )}
        </>
      }
      surAction={async () => {
        const raison = await commander(ecran, "revoke");
        if (raison === null) aller("/");
        return raison;
      }}
    />
  );
}
