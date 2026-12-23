// SPDX-License-Identifier: AGPL-3.0-only
import { Button, KumoLocaleProvider, LinkButton, Loader, Toasty, TooltipProvider } from "@cloudflare/kumo";
import { chargerEtat, useChargement, type Etat } from "./api/etat.ts";
import { EnTete, Page } from "./composants.tsx";
import { Coquille } from "./coquille.tsx";
import { t } from "./langue.ts";
import { messages } from "./messages.ts";
import { CompteAVenir, RessourcesAVenir } from "./pages/a-venir.tsx";
import { EcranIntrouvable, Fiche } from "./pages/fiche.tsx";
import { Ecrans } from "./pages/ecrans.tsx";
import { lien, trouverEcran, useSegments } from "./route.ts";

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
        <Toasty toastManager={messages}>
          {chargement.phase === "pret" && <Coquille etat={chargement.etat} coupure={chargement.coupure}><Section etat={chargement.etat} /></Coquille>}
          {chargement.phase === "attente" && (
            <main className="flex h-full items-center justify-center">
              <Loader aria-label={t("Chargement", "Loading")} />
            </main>
          )}
          {chargement.phase === "echec" && <Echec message={chargement.message} />}
        </Toasty>
      </TooltipProvider>
    </KumoLocaleProvider>
  );
}

function Section({ etat }: { etat: Etat }) {
  const segments = useSegments();
  if (segments.length === 0) return <Ecrans etat={etat} />;
  if (segments.length === 2 && segments[0] === "ecrans") {
    const ecran = trouverEcran(etat.displays, segments);
    return ecran ? <Fiche e={ecran} /> : <EcranIntrouvable />;
  }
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
