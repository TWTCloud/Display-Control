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
