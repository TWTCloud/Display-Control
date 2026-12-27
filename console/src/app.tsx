// SPDX-License-Identifier: AGPL-3.0-only
import { Button, KumoLocaleProvider, LinkButton, Loader, Toasty, TooltipProvider } from "@cloudflare/kumo";
import { chargerEtat, useChargement, type Etat } from "./api/etat.ts";
import { EnTete, Page } from "./composants.tsx";
import { Coquille, Coupure, nomDePage } from "./coquille.tsx";
import { t } from "./langue.ts";
import { messages } from "./messages.ts";
import { Ajouter, Navigateur } from "./pages/ajouter.tsx";
import { Calendrier } from "./pages/calendrier.tsx";
import { PageCompte } from "./pages/compte.tsx";
import { EcranIntrouvable, Fiche } from "./pages/fiche.tsx";
import { Ecrans } from "./pages/ecrans.tsx";
import { Jetons } from "./pages/jetons.tsx";
import { PagesEnregistrees } from "./pages/pages.tsx";
import { Ressources } from "./pages/ressources.tsx";
import { SessionsOuvertes } from "./pages/sessions.tsx";
import { estCalendrier, lien, trouverEcran, useSegments } from "./route.ts";

export function App() {
  const chargement = useChargement();
  const segments = useSegments();
  return (
    <KumoLocaleProvider
      translations={{
        layerDialog: { close: t("Fermer", "Close"), cancel: t("Annuler", "Cancel") },
        breadcrumbs: { label: t("Fil d’Ariane", "Breadcrumb"), copy: t("Copier", "Copy"), copyTooltip: t("Copier", "Copy") },
        label: { optional: t("facultatif", "optional"), tooltip: t("Aide", "Help") },
      }}
    >
      {/* React place ce titre dans l’en-tête du document. */}
      <title>{chargement.phase === "pret" ? `${nomDePage(chargement.etat, segments)} · TWT Cast` : "TWT Cast"}</title>
      <TooltipProvider>
        <Toasty toastManager={messages}>
          {chargement.phase === "pret" && <Console etat={chargement.etat} coupure={chargement.coupure} />}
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

function Console({ etat, coupure }: { etat: Etat; coupure: string | null }) {
  const segments = useSegments();
  const [section, , action, etape] = segments;
  const ecran = action === "reassocier" && etat.features.reader ? trouverEcran(etat.displays, segments.slice(0, 2)) : undefined;
  if (section !== "ajouter" && !ecran)
    return <Coquille etat={etat} coupure={coupure}><Section etat={etat} segments={segments} /></Coquille>;
  // L’ajout occupe toute la page : une question à la fois, sans le menu.
  return (
    <div className="flex h-dvh flex-col bg-kumo-canvas">
      <Coupure raison={coupure} />
      {ecran ? <Navigateur key={ecran.id} etat={etat} etape={etape} ancien={ecran} /> : <Ajouter etat={etat} segments={segments} />}
    </div>
  );
}

function Section({ etat, segments }: { etat: Etat; segments: string[] }) {
  if (segments.length === 0) return <Ecrans etat={etat} />;
  if (segments.length === 2 && segments[0] === "ecrans") {
    const ecran = trouverEcran(etat.displays, segments);
    return ecran ? <Fiche etat={etat} e={ecran} /> : <EcranIntrouvable />;
  }
  if (estCalendrier(segments)) return <Calendrier etat={etat} segments={segments} />;
  if (segments.length === 1 && segments[0] === "pages") return <PagesEnregistrees etat={etat} />;
  if (segments.length <= 2 && segments[0] === "ressources" && etat.relay) return <Ressources etat={etat} partage={etat.relay} segments={segments} />;
  if (segments.length === 1 && segments[0] === "compte" && etat.account)
    return (
      <PageCompte etat={etat} compte={etat.account}>
        <SessionsOuvertes etat={etat} compte={etat.account} />
        <Jetons etat={etat} compte={etat.account} />
      </PageCompte>
    );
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
