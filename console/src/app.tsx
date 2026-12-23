// SPDX-License-Identifier: AGPL-3.0-only
import { Button, KumoLocaleProvider, LinkButton, Loader, TooltipProvider } from "@cloudflare/kumo";
import { chargerEtat, useChargement, type Etat } from "./api/etat.ts";
import { EnTete, Page } from "./composants.tsx";
import { Coquille } from "./coquille.tsx";
import { t } from "./langue.ts";
import { CompteAVenir, EcransAVenir, RessourcesAVenir } from "./pages/a-venir.tsx";
import { lien, useSegments } from "./route.ts";

export function App() {
  const chargement = useChargement();
  return (
    <KumoLocaleProvider
      translations={{
        layerDialog: { close: t("Fermer", "Close"), cancel: t("Annuler", "Cancel") },
        breadcrumbs: { label: t("Fil d’Ariane", "Breadcrumb"), copy: t("Copier", "Copy"), copyTooltip: t("Copier", "Copy") },
        label: { optional: t("facultatif", "optional"), tooltip: t("Aide", "Help") },
      }}
    >
      <TooltipProvider>
        {chargement.phase === "pret" && <Coquille etat={chargement.etat}><Section etat={chargement.etat} /></Coquille>}
        {chargement.phase === "attente" && (
          <main className="flex h-full items-center justify-center">
            <Loader aria-label={t("Chargement", "Loading")} />
          </main>
        )}
        {chargement.phase === "echec" && <Echec message={chargement.message} />}
      </TooltipProvider>
    </KumoLocaleProvider>
  );
}

function Section({ etat }: { etat: Etat }) {
  const segments = useSegments();
  if (segments.length === 0) return <EcransAVenir etat={etat} />;
  if (segments.length === 1 && segments[0] === "ressources" && etat.features.relay) return <RessourcesAVenir />;
  if (segments.length === 1 && segments[0] === "compte" && etat.accounts) return <CompteAVenir />;
  return (
    <Page>
      <EnTete
        titre={t("Cette page n’existe pas", "This page does not exist")}
        texte={t("L’adresse est peut-être incomplète.", "The address may be incomplete.")}
        actions={<LinkButton href={lien("/")} variant="primary">{t("Revenir aux écrans", "Back to displays")}</LinkButton>}
      />
    </Page>
  );
}

function Echec({ message }: { message: string }) {
  return (
    <main role="alert">
      <Page>
        <EnTete
          titre={t("La console n’a pas pu s’ouvrir", "The console could not open")}
          texte={message}
          actions={
            <>
              <Button variant="primary" onClick={() => void chargerEtat()}>{t("Réessayer", "Try again")}</Button>
              <LinkButton href="/" variant="secondary">{t("Interface actuelle", "Current interface")}</LinkButton>
            </>
          }
        />
      </Page>
    </main>
  );
}
