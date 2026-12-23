// SPDX-License-Identifier: AGPL-3.0-only
import { Banner, LinkButton } from "@cloudflare/kumo";
import { InfoIcon } from "@phosphor-icons/react";
import type { ReactNode } from "react";
import type { Etat } from "../api/etat.ts";
import { EnTete, Page } from "../composants.tsx";
import { t } from "../langue.ts";

function AVenir({ titre, texte, manque, actions }: { titre: string; texte: string; manque: string; actions: ReactNode }) {
  return (
    <Page>
      <EnTete titre={titre} texte={texte} actions={actions} />
      <Banner variant="secondary" icon={<InfoIcon size={18} weight="fill" />} title={t("Pas encore disponible ici", "Not available here yet")} description={manque} />
    </Page>
  );
}

export function EcransAVenir({ etat }: { etat: Etat }) {
  return (
    <AVenir
      titre={t("Écrans", "Displays")}
      texte={t("Un écran affiche une page web à la fois.", "A display shows one web page at a time.")}
      manque={t(
        "La liste des écrans, leur état, le changement de page, l’allumage, l’ajout et la dissociation se font encore dans l’interface actuelle.",
        "The list of displays, their status, changing the page, power, adding and unpairing are still done in the current interface.",
      )}
      actions={
        <>
          <LinkButton href="/" variant="primary">{t("Gérer les écrans", "Manage displays")}</LinkButton>
          {etat.features.reader && <LinkButton href="/claim" variant="secondary">{t("Ajouter un lecteur web", "Add a web player")}</LinkButton>}
        </>
      }
    />
  );
}

export function RessourcesAVenir() {
  return (
    <AVenir
      titre={t("Ressources partagées", "Shared resources")}
      texte={t("Les sites de votre réseau que vos écrans peuvent afficher à distance.", "Sites on your network that your displays can show remotely.")}
      manque={t(
        "Activer, désactiver, affecter ou retirer une ressource se fait encore dans l’interface actuelle, avec les écrans.",
        "Enabling, disabling, assigning or removing a resource is still done in the current interface, along with the displays.",
      )}
      actions={<LinkButton href="/" variant="primary">{t("Gérer les ressources", "Manage resources")}</LinkButton>}
    />
  );
}

export function CompteAVenir() {
  return (
    <AVenir
      titre={t("Compte et accès", "Account and access")}
      texte={t("Votre connexion à ce contrôleur.", "How you sign in to this controller.")}
      manque={t(
        "Le mot de passe, le second facteur, les codes de secours, les services de connexion et la suppression du compte se gèrent encore dans l’interface actuelle.",
        "Your password, second factor, recovery codes, sign-in providers and account deletion are still managed in the current interface.",
      )}
      actions={<LinkButton href="/account" variant="primary">{t("Gérer le compte", "Manage account")}</LinkButton>}
    />
  );
}
