import { LinkButton } from "@cloudflare/kumo";
import { EnTete, Page } from "./composants.tsx";
import { Coquille } from "./coquille.tsx";
import { Ajouter } from "./pages/ajouter.tsx";
import { Appareil } from "./pages/appareil.tsx";
import { Compte } from "./pages/compte.tsx";
import { Ecrans } from "./pages/ecrans.tsx";
import { Fiche } from "./pages/fiche.tsx";
import { PAGES_SESSION, PageSession } from "./pages/session.tsx";
import { Ressources } from "./pages/ressources.tsx";
import { Plan } from "./plan.tsx";
import { RechercheRapide } from "./recherche.tsx";
import { lien, useRoute } from "./route.ts";

export function App() {
  const { segments, chemin } = useRoute();
  const [racine, identifiant] = segments;

  if (racine === "appareil") return <Appareil key={identifiant} page={identifiant ?? "appairage"} />;
  if (racine && PAGES_SESSION.includes(racine)) return <PageSession key={chemin} />;
  if (racine === "ajouter") return <><Ajouter key={chemin} /><RechercheRapide /></>;

  let page = <Introuvable />;
  if (!racine) page = <Ecrans />;
  else if (racine === "ecrans" && identifiant) page = <Fiche key={identifiant} id={identifiant} />;
  else if (racine === "ressources") page = <Ressources />;
  else if (racine === "compte") page = <Compte />;
  else if (racine === "plan") page = <Plan />;

  return (
    <>
      <Coquille>{page}</Coquille>
      <RechercheRapide />
    </>
  );
}

function Introuvable() {
  return (
    <Page>
      <EnTete titre="Cette page n’existe pas" texte="L’adresse est peut-être incomplète." actions={<LinkButton href={lien("/")} variant="primary">Revenir aux écrans</LinkButton>} />
    </Page>
  );
}
