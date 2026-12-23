// SPDX-License-Identifier: AGPL-3.0-only
import { Banner, LinkButton } from "@cloudflare/kumo";
import { InfoIcon } from "@phosphor-icons/react";
import type { ReactNode } from "react";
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
