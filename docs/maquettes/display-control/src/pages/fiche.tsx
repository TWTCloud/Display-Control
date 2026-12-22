import { Button, Flow, LinkButton, Loader, Select, cn } from "@cloudflare/kumo";
import {
  ArrowClockwiseIcon, ArrowSquareOutIcon, CloudSlashIcon, GlobeSimpleIcon, LinkBreakIcon, PencilSimpleIcon, PowerIcon, ShareNetworkIcon, WarningCircleIcon,
} from "@phosphor-icons/react";
import { useState, type ReactNode } from "react";
import { Aide, BadgeEtat, Copiable, Depliable, Details, Empreinte, EnTete, Ligne, Message, Page, VOIES, etatDe } from "../composants.tsx";
import type { Ecran } from "../donnees.ts";
import { accesPerdu, annoncer, changerCanal, horsLigne, nomContenu, trouverRessource, useMaquette } from "../magasin.ts";
import { lien } from "../route.ts";
import { FenetreEcran, refusRafraichir, useCommandes, useFenetre } from "./actions.tsx";

export function Fiche({ id }: { id: string }) {
  const e = useMaquette().ecrans.find((x) => x.id === id);
  if (!e)
    return (
      <Page>
        <EnTete titre="Écran introuvable" texte="Il a été dissocié, ou l’adresse est incomplète." actions={<LinkButton href={lien("/")} variant="primary">Voir les écrans</LinkButton>} />
      </Page>
    );
  return <Contenu e={e} />;
}

function Contenu({ e }: { e: Ecran }) {
  const { lancer, attend } = useCommandes();
  const { demande, ouvrir, fermer } = useFenetre();
  const refus = refusRafraichir(e);
  const rafraichissement = attend(e, "rafraichir") || e.rafraichissement === "attente";
  return (
    <>
      <div className="sticky top-0 z-10 flex shrink-0 flex-wrap items-center gap-x-4 gap-y-3 border-b border-kumo-hairline bg-kumo-canvas px-4 py-2.5 md:px-8">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
          <h1 className="m-0 truncate text-lg font-semibold tracking-[-0.01em] text-kumo-default">{e.nom}</h1>
          <BadgeEtat ecran={e} />
        </div>
        <div className="ml-auto flex gap-2.5 whitespace-nowrap max-sm:grid max-sm:w-full max-sm:grid-cols-2 max-sm:[&>*]:w-full max-sm:[&>*]:justify-center">
          <Button variant="secondary" icon={ArrowClockwiseIcon} loading={rafraichissement} disabled={Boolean(refus) || rafraichissement} {...(refus ? { title: refus } : {})} onClick={() => void lancer(e, "rafraichir")}>Rafraîchir</Button>
          {e.voie !== "navigateur" && <Button variant="secondary" icon={PowerIcon} loading={attend(e, "alimenter")} onClick={() => void lancer(e, "alimenter")}>{e.allume ? "Éteindre" : "Allumer"}</Button>}
          <Button variant="primary" icon={PencilSimpleIcon} className={cn(e.voie !== "navigateur" && "max-sm:col-span-2")} onClick={() => ouvrir("page", e)}>{e.contenu ? "Changer la page" : "Choisir une page"}</Button>
        </div>
      </div>

      <Page className="flex flex-col gap-6">
        <Situation e={e} changer={() => ouvrir("page", e)} />
        <Schema e={e} />
        <Avance key={e.id} e={e} />
        <section className="rounded-xl bg-kumo-base ring ring-kumo-line">
          <Ligne titre="Dissocier cet écran" texte="Le retire de votre liste. L’appareil affiche alors un nouveau code, pour être ajouté à ce contrôleur ou à un autre.">
            <Button variant="secondary-destructive" icon={LinkBreakIcon} className="max-sm:w-full max-sm:justify-center" onClick={() => ouvrir("dissocier", e)}>Dissocier…</Button>
          </Ligne>
        </section>
      </Page>
      <FenetreEcran demande={demande} fermer={fermer} />
    </>
  );
}

/* ----------------------------------------------------------------------- Situation */

function Situation({ e, changer }: { e: Ecran; changer: () => void }) {
  const { ecrans } = useMaquette();
  const ressource = e.contenu?.type === "ressource" ? trouverRessource(e.contenu.id) : undefined;
  const source = ressource && ecrans.find((x) => x.machine === ressource.agent);
  if (e.aReassocier)
    return (
      <Message
        ton="alert"
        titre="Ce lecteur doit être ajouté de nouveau"
        texte="Le contrôleur a été restauré depuis une sauvegarde : par sécurité, les navigateurs déjà associés ne sont plus acceptés. Son nom et sa page sont conservés."
        action={<LinkButton size="sm" variant="secondary" className="max-sm:h-11" href={lien(`/ajouter/navigateur?remplace=${e.id}`)}>Réassocier ce lecteur</LinkButton>}
      />
    );
  if (horsLigne(e))
    return (
      <Message
        ton="error"
        titre={`Hors ligne depuis ${e.horsLigneDepuis}`}
        texte={`${e.voie === "navigateur" ? "Vérifiez que la page du lecteur est toujours ouverte sur l’appareil." : "Vérifiez que l’ordinateur de l’écran est allumé et relié à Internet."} ${e.enAttente ? "Le dernier changement sera appliqué à son retour." : "Vous pouvez déjà changer sa page : elle s’affichera à son retour."}`}
      />
    );
  if (e.allume && accesPerdu(e))
    return (
      <Message
        ton="alert"
        titre="Cet écran n’a plus accès à sa page"
        texte={`« ${nomContenu(e.contenu)} » a été désactivée, ou son accès retiré. Choisissez une autre page, ou redonnez-lui l’accès depuis les ressources partagées.`}
        action={<Button size="sm" variant="secondary" className="max-sm:h-11" onClick={changer}>Choisir une page</Button>}
      />
    );
  if (source && horsLigne(source))
    return <Message ton="alert" titre="La page affichée n’est plus joignable" texte={`L’agent « ${source.machine} », qui la partage, est hors ligne depuis ${source.horsLigneDepuis}. Elle reviendra avec lui.`} />;
  if (e.rendu === "erreur" && e.allume)
    return (
      <Message
        ton="alert"
        titre="Le lecteur ne peut pas afficher cette page"
        texte="Le plus souvent, la page refuse d’être affichée dans une autre page, ou son serveur ne répond pas. Essayez une autre adresse."
        action={<Button size="sm" variant="secondary" className="max-sm:h-11" onClick={changer}>Changer la page</Button>}
      />
    );
  return null;
}

/* -------------------------------------------------------------------------- Schéma */

/** Ce que l’écran affiche et par où passent les ordres. Le dessin reprend la marque : un écran sur son pied. */
function Schema({ e }: { e: Ecran }) {
  return (
    <section aria-label="Ce que l’écran affiche" className="trame @container rounded-xl bg-kumo-canvas ring ring-kumo-hairline">
      <div className="hidden @min-[900px]:block">
        <Flow align="center" padding={{ x: 32, y: 36 }}>
          <Flow.Parallel align="end">
            <Flow.Node render={<div className="w-[340px]"><NoeudPage e={e} /></div>} />
            <Flow.Node disabled={horsLigne(e)} render={<div className="w-[340px]"><NoeudLiaison e={e} /></div>} />
          </Flow.Parallel>
          <Flow.Node render={<div className="w-[470px] @min-[1080px]:w-[520px]"><Dessin e={e} /></div>} />
        </Flow>
      </div>
      <div className="flex flex-col gap-4 p-4 @min-[900px]:hidden">
        <Dessin e={e} />
        <NoeudPage e={e} />
        <NoeudLiaison e={e} />
      </div>
    </section>
  );
}

function Noeud({ titre, icone, children }: { titre: string; icone: ReactNode; children: ReactNode }) {
  return (
    <div className="rounded-xl bg-kumo-canvas p-[3px] ring ring-kumo-hairline">
      <div className="rounded-[9px] bg-kumo-base ring ring-kumo-line">
        <div className="flex h-10 items-center gap-2.5 border-b border-kumo-hairline px-3.5 text-sm font-medium text-kumo-default">
          <span className="text-kumo-subtle">{icone}</span>
          {titre}
        </div>
        <div className="px-3.5 py-3 text-sm">{children}</div>
      </div>
    </div>
  );
}

const Paire = ({ nom, children }: { nom: string; children: ReactNode }) => (
  <div className="flex items-baseline gap-2 py-0.5">
    <span className="shrink-0 text-kumo-subtle">{nom}</span>
    <span aria-hidden="true" className="h-px min-w-3 flex-1 self-center bg-kumo-hairline" />
    <span className="min-w-0 text-right text-kumo-default">{children}</span>
  </div>
);

function NoeudPage({ e }: { e: Ecran }) {
  const c = e.contenu;
  const ressource = c?.type === "ressource" ? trouverRessource(c.id) : undefined;
  return (
    <Noeud titre="Page affichée" icone={ressource ? <ShareNetworkIcon size={16} /> : <GlobeSimpleIcon size={16} />}>
      {c === null ? (
        <p className="m-0 text-pretty text-kumo-subtle">Aucune page choisie. En attendant, l’écran affiche « Prêt à diffuser ».</p>
      ) : ressource ? (
        <>
          <Paire nom="Ressource">{ressource.nom}</Paire>
          <Paire nom="Partagée par">agent « {ressource.agent} »</Paire>
          <a href={lien(`/ressources/${ressource.id}`)} className="cible mt-1.5 inline-flex items-center text-kumo-link">Voir la ressource</a>
        </>
      ) : c.type === "adresse" ? (
        <>
          <span className="donnee block leading-6 break-all text-kumo-default">{c.adresse}</span>
          <a href={c.adresse} target="_blank" rel="noreferrer" className="cible mt-1.5 inline-flex items-center gap-1.5 text-kumo-link">Ouvrir dans un nouvel onglet<ArrowSquareOutIcon size={14} /></a>
        </>
      ) : null}
    </Noeud>
  );
}

const RAFRAICHISSEMENTS = { attente: "Demandé, sans réponse", confirme: "Reçu par l’écran", echec: "Échoué", expire: "Resté sans réponse" };

function NoeudLiaison({ e }: { e: Ecran }) {
  const { icone: Icone, libelle } = VOIES[e.voie];
  return (
    <Noeud titre={libelle} icone={<Icone size={16} />}>
      {e.voie === "local" ? (
        <>
          <Paire nom="Adresse"><Copiable valeur={e.adresseAgent ?? ""} montre={(e.adresseAgent ?? "").replace("https://", "")} /></Paire>
          <Paire nom="Suivi">
            <span className="inline-flex items-center gap-0.5">
              Non surveillé
              <Aide sujet="suivi d’un écran du réseau local">Le contrôleur contacte cet écran seulement quand vous lui envoyez une commande. L’état affiché date de la dernière.</Aide>
            </span>
          </Paire>
        </>
      ) : (
        <>
          <Paire nom="Connexion">{horsLigne(e) ? `Coupée depuis ${e.horsLigneDepuis}` : "En ligne"}</Paire>
          {e.voie === "navigateur" && <Paire nom="Navigateur">{e.navigateur}</Paire>}
          <Paire nom="Derniers réglages">{e.enAttente ? "En attente" : "Appliqués"}</Paire>
          {e.rafraichissement && <Paire nom="Rafraîchissement">{RAFRAICHISSEMENTS[e.rafraichissement]}</Paire>}
        </>
      )}
    </Noeud>
  );
}

function Dessin({ e }: { e: Ecran }) {
  const absent = horsLigne(e) || Boolean(e.aReassocier);
  const eteint = !e.allume && !absent;
  const [domaine = "", ...reste] = nomContenu(e.contenu).split("/");
  const page = e.contenu?.type === "adresse" ? { titre: domaine, suite: reste.length > 0 ? `/${reste.join("/")}` : "" } : { titre: e.contenu ? nomContenu(e.contenu) : "Prêt à diffuser", suite: "" };
  return (
    <div>
      <div className={cn("rounded-[22px] border-[3px] bg-kumo-base p-2 transition-colors duration-300", absent ? "border-dashed border-kumo-interact" : "border-kumo-interact")}>
        <div className={cn("flex aspect-video flex-col items-center justify-center overflow-hidden rounded-[13px] px-6 text-center transition-colors duration-500", eteint ? "bg-[#0b1018] text-[#f1f3f7]" : absent ? "bg-kumo-canvas" : "bg-kumo-tint")}>
          {eteint ? (
            <>
              <PowerIcon size={26} className="text-[#8593a9]" />
              <span className="mt-3 text-lg font-medium">Éteint</span>
              <span className="mt-1 text-sm text-[#a5b1c4]">{e.contenu ? `Une fois rallumé : ${nomContenu(e.contenu)}` : "Aucune page choisie"}</span>
            </>
          ) : absent ? (
            <>
              <CloudSlashIcon size={26} className="text-kumo-subtle" />
              <span className="mt-3 text-lg font-medium text-kumo-default">{e.aReassocier ? "Lecteur à réassocier" : "Sans nouvelles de l’écran"}</span>
              <span className="mt-1 max-w-full truncate text-sm text-kumo-subtle">À son retour : {nomContenu(e.contenu)}</span>
            </>
          ) : (
            <>
              <span className="max-w-full truncate text-[22px] leading-8 font-semibold tracking-[-0.02em] text-kumo-default @min-[900px]:text-[26px] @min-[900px]:leading-9">{page.titre}</span>
              {page.suite && <span className="donnee mt-0.5 max-w-full truncate text-base text-kumo-subtle">{page.suite}</span>}
              <span className="mt-4 inline-flex min-h-6 items-center gap-2 text-sm text-kumo-subtle"><Temoin e={e} /></span>
            </>
          )}
        </div>
      </div>
      <div aria-hidden="true" className="mx-auto mt-3 h-[3px] w-1/3 rounded-full bg-kumo-interact" />
    </div>
  );
}

function Temoin({ e }: { e: Ecran }) {
  const { precision } = etatDe(e);
  if (e.enAttente || e.rendu === "chargement") return <><Loader size={14} />{precision}</>;
  if (e.rendu === "erreur") return <><WarningCircleIcon size={16} weight="fill" className="text-kumo-warning" />{precision}</>;
  if (e.contenu === null) return <>En attente d’une page</>;
  if (e.voie === "local") return <>Page demandée à la dernière commande</>;
  if (e.rendu === "confirme") return <><span className="size-2 rounded-full bg-kumo-success" />{precision}</>;
  return (
    <>
      {precision}
      <Aide sujet="affichage non vérifié">L’écran a bien reçu l’adresse, mais rien ne prouve que la page s’affiche correctement. Seules les pages conçues pour Display Control le confirment.</Aide>
    </>
  );
}

/* ------------------------------------------------------------------ Réglages avancés */

function Avance({ e }: { e: Ecran }) {
  const { ecrans } = useMaquette();
  const [enCours, setEnCours] = useState(false);
  const voisins = ecrans.filter((x) => x.id !== e.id && x.machine === e.machine && x.voie === "local" && e.voie === "local");
  const desaccord = voisins.filter((v) => v.canal !== e.canal);
  const choisir = async (cibles: Ecran[], canal: "stable" | "test") => {
    setEnCours(true);
    for (const cible of cibles) {
      const echec = await changerCanal(cible, canal);
      if (echec) {
        setEnCours(false);
        return annoncer(`${echec.titre} : ${cible.nom}`, echec.texte, "error");
      }
    }
    setEnCours(false);
    annoncer(`Canal de mise à jour enregistré pour « ${cibles.map((c) => c.nom).join(" » et « ")} »`);
  };
  return (
    <section className="rounded-xl bg-kumo-base px-4 py-3 ring ring-kumo-line">
      <Depliable titre="Réglages avancés et informations techniques">
        {e.canal && (
          <div className="flex flex-col gap-3 pb-2">
            <div className="flex flex-wrap items-end gap-3">
              <div className="w-full sm:w-80">
              <Select
                label="Mises à jour de l’agent"
                className="w-full"
                value={e.canal}
                disabled={enCours}
                onValueChange={(v) => void choisir([e], v as "stable" | "test")}
                items={{ stable: "Stable (conseillé)", test: "Test : versions pas encore approuvées" }}
              />
              </div>
              {enCours && <span className="flex h-9 items-center gap-2 text-sm text-kumo-subtle"><Loader size={14} />Enregistrement…</span>}
            </div>
            <p className="m-0 max-w-[640px] text-sm text-pretty text-kumo-subtle">Ce choix n’installe rien : il indique à l’ordinateur de l’écran quelles versions il peut recevoir. L’installation reste réglée sur cet ordinateur.</p>
            {desaccord.length > 0 && (
              <Message
                ton="alert"
                compact
                texte={`« ${desaccord.map((d) => d.nom).join(" », « ")} » utilise le même ordinateur avec un autre choix. Tant qu’ils diffèrent, aucune mise à jour ne s’installe.`}
                action={<Button size="sm" variant="secondary" disabled={enCours} onClick={() => void choisir(desaccord, e.canal ?? "stable")}>Appliquer aussi à {desaccord.length > 1 ? "ces écrans" : "cet écran"}</Button>}
              />
            )}
          </div>
        )}
        <Details
          className="max-w-[760px] border-t border-kumo-hairline pt-4 sm:grid-cols-[200px_minmax(0,1fr)] first:border-t-0 first:pt-0"
          lignes={[
            { libelle: "Type", valeur: VOIES[e.voie].libelle },
            ...(e.machine ? [{ libelle: "Ordinateur", valeur: e.machine }, { libelle: "Sortie vidéo", valeur: e.sortie }] : []),
            ...(e.navigateur ? [{ libelle: "Navigateur", valeur: e.navigateur }] : []),
            ...(e.adresseAgent ? [{ libelle: "Adresse de l’agent", valeur: <Copiable valeur={e.adresseAgent} /> }] : []),
            ...(e.empreinteAgent ? [{ libelle: <>Empreinte du certificat</>, valeur: <Empreinte valeur={e.empreinteAgent} /> }] : []),
          ]}
        />
      </Depliable>
    </section>
  );
}
