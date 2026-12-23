/** Ajouter un écran : une question par page. Les trois voies sont celles du contrôleur. */
import { Badge, Button, ClipboardText, Input, LinkButton, Loader, cn } from "@cloudflare/kumo";
import { ArrowLeftIcon, BrowserIcon, CheckCircleIcon, CheckIcon, GlobeHemisphereWestIcon, MonitorIcon, NetworkIcon, QrCodeIcon, XIcon } from "@phosphor-icons/react";
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Cadre, Choix, Commande, Depliable, Details, Etape, Marque, Mention, Message, SaisieCode } from "../composants.tsx";
import { CONTROLEUR, LECTEUR, type Ecran } from "../donnees.ts";
import { ajouterEcran, annoncer, attendre, majEcran, useMaquette, useSituation } from "../magasin.ts";
import { Outils } from "../plan.tsx";
import { aller, lien, remplacer, useRoute } from "../route.ts";
import { useChoixPage } from "./actions.tsx";

type Voie = "local" | "distant" | "navigateur";
const ETAPES: Record<Voie, string[]> = {
  local: ["Emplacement", "Écran", "Code", "Page à afficher"],
  distant: ["Emplacement", "Code", "Vérification", "Page à afficher"],
  navigateur: ["Emplacement", "Code et nom", "Vérification", "Page à afficher"],
};

export function Ajouter() {
  const { segments, parametres } = useRoute();
  const [, voie, sous] = segments;
  if (voie === "local") return sous === "adresse" ? <LocalAdresse /> : sous ? <LocalCode key={sous} id={sous} codeLu={parametres.get("code")} /> : <LocalDetectes />;
  if (voie === "distant") return sous === "verifier" ? <DistantVerifier /> : sous === "jeton" ? <DistantJeton /> : <DistantCode />;
  if (voie === "navigateur") return sous === "verifier" ? <NavigateurVerifier /> : <NavigateurCode />;
  if (voie === "termine" && sous) return <Termine id={sous} />;
  return <Emplacement />;
}

/* -------------------------------------------------------------------- Mise en page */

function Cadrage({ voie, etape, retour, titre, texte, children, pied }: { voie?: Voie; etape: number; retour?: string; titre: ReactNode; texte?: ReactNode; children: ReactNode; pied?: ReactNode }) {
  const titreRef = useRef<HTMLHeadingElement>(null);
  const { chemin } = useRoute();
  // Le focus appartient au DOM : à chaque étape, il repart du titre pour le clavier et les lecteurs d’écran.
  useEffect(() => titreRef.current?.focus({ preventScroll: true }), [chemin]);
  return (
    <div id="contenu" className="flex h-dvh flex-col overflow-x-clip overflow-y-auto bg-kumo-canvas">
      <header className="relative z-1 flex h-[58px] shrink-0 items-center justify-between px-4 md:px-7">
        <a href={lien("/")} className="cible flex items-center gap-2.5 rounded-lg text-kumo-default no-underline focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">
          <Marque />
          <span className="text-[15px] font-semibold tracking-[-0.01em]">Display Control</span>
        </a>
        <LinkButton href={lien("/")} variant="ghost" shape="square" aria-label="Quitter l’ajout"><XIcon size={18} /></LinkButton>
      </header>
      <main className="relative mx-auto grid w-full max-w-[1440px] flex-1 content-start gap-x-14 px-4 pt-4 pb-10 lg:grid-cols-[1fr_540px_1fr] lg:px-7 lg:pt-[58px]">
        <Guides />
        <div className="relative pb-4 lg:pt-7 lg:pb-0 lg:text-right">
          <h1 className="m-0 text-base font-medium text-kumo-default">Ajouter un écran</h1>
          {voie && <p className="mt-0.5 mb-0 text-sm text-kumo-subtle max-lg:hidden">{{ local: "Sur le réseau local", distant: "Ailleurs, par Internet", navigateur: "Dans un navigateur" }[voie]}</p>}
          <p className="mt-0.5 mb-0 text-sm text-kumo-subtle lg:hidden">Étape {etape + 1} sur 4 : {ETAPES[voie ?? "local"][etape]?.toLowerCase()}</p>
        </div>
        <div className="relative min-w-0 lg:pt-7">
          {retour && (
            <LinkButton href={lien(retour)} variant="ghost" size="sm" className="mb-3 -ml-1.5 max-sm:h-11"><ArrowLeftIcon size={14} />Retour</LinkButton>
          )}
          <section className="rounded-2xl bg-kumo-base p-5 ring ring-kumo-line sm:p-7">
            <h2 ref={titreRef} tabIndex={-1} className="m-0 text-lg leading-6 font-semibold text-balance text-kumo-default outline-none">{titre}</h2>
            {texte && <div className="mt-1 text-base text-pretty text-kumo-subtle">{texte}</div>}
            <div className="mt-6">{children}</div>
          </section>
          {pied && <div className="mt-4 px-1">{pied}</div>}
        </div>
        <div className="relative max-lg:hidden lg:pt-7">
          {voie && (
            <ol aria-label="Étapes" className="m-0 flex list-none flex-col gap-3.5 p-0 text-sm">
              {ETAPES[voie].map((e, i) => (
                <li key={e} aria-current={i === etape ? "step" : undefined} className="flex gap-2.5">
                  <span className="mt-[5px] flex size-2.5 shrink-0 items-center justify-center">
                    {i < etape ? <CheckIcon size={12} weight="bold" className="text-kumo-subtle" /> : <span className={cn("size-1.5 rounded-full", i === etape ? "bg-kumo-contrast" : "bg-kumo-interact")} />}
                  </span>
                  <span className={cn("leading-5", i === etape ? "font-medium text-kumo-default" : "text-kumo-subtle")}>{e}</span>
                </li>
              ))}
            </ol>
          )}
        </div>
      </main>
      <footer className="relative flex shrink-0 flex-wrap items-center gap-x-4 gap-y-2 px-4 pb-3 text-sm text-kumo-subtle md:px-7">
        <Mention />
        <span className="ml-auto"><Outils /></span>
      </footer>
    </div>
  );
}

/** Filets de guidage et petits carrés aux croisements. */
function Guides() {
  const carre = "absolute size-2 rounded-[2px] bg-kumo-canvas ring ring-kumo-line";
  return (
    <div aria-hidden="true" className="pointer-events-none absolute inset-y-0 left-1/2 w-screen -translate-x-1/2 overflow-x-clip max-lg:hidden">
      <div className="absolute inset-x-0 top-[58px] h-px border-t border-dashed border-kumo-line" />
      <div className="absolute top-[-58px] left-[calc(50%-298px)] h-[max(100%,100dvh)] border-l border-dashed border-kumo-line" />
      <div className="absolute top-[-58px] left-[calc(50%+298px)] h-[max(100%,100dvh)] border-l border-dashed border-kumo-line" />
      <span className={cn(carre, "top-[54px] left-[calc(50%-302px)]")} />
      <span className={cn(carre, "top-[54px] left-[calc(50%+294px)]")} />
    </div>
  );
}

function Formulaire({ children, action, enCours, surEnvoi, second }: { children: ReactNode; action: string; enCours: boolean; surEnvoi: () => void; second?: ReactNode }) {
  return (
    <form noValidate className="flex flex-col gap-5" onSubmit={(e: FormEvent) => { e.preventDefault(); surEnvoi(); }}>
      {children}
      <div className="flex flex-wrap items-center justify-end gap-2.5 pt-1 max-sm:flex-col-reverse max-sm:items-stretch max-sm:[&>*]:w-full max-sm:[&>*]:justify-center">
        {second}
        <Button type="submit" variant="primary" loading={enCours}>{action}</Button>
      </div>
    </form>
  );
}

const LimiteAtteinte = () => (
  <div className="mb-5"><Message ton="alert" titre="Limite d’écrans distants atteinte" texte="Seul le remplacement d’un écran sera accepté. Un écran du réseau local peut toujours être ajouté." /></div>
);

/* --------------------------------------------------------------------- Emplacement */

function Emplacement() {
  const sansLocal = useSituation("sans-local");
  const limite = useSituation("limite");
  return (
    <Cadrage etape={0} titre="Où se trouve l’écran ?" texte="Cela détermine comment le contrôleur le joindra.">
      {limite && <LimiteAtteinte />}
      <ul className="m-0 flex list-none flex-col gap-2.5 p-0">
        <Choix
          icone={<Cadre><NetworkIcon size={18} /></Cadre>}
          titre="Sur le même réseau que le contrôleur"
          texte={sansLocal ? "Ce compte ne peut ajouter que des écrans distants." : "Dans les mêmes locaux, avec un ordinateur Linux branché à l’écran."}
          refuse={sansLocal}
          surClic={() => aller("/ajouter/local")}
        />
        <Choix icone={<Cadre><GlobeHemisphereWestIcon size={18} /></Cadre>} titre="Ailleurs, relié par Internet" texte="Dans un autre lieu, avec un ordinateur Linux branché à l’écran. Aucun port à ouvrir." surClic={() => aller("/ajouter/distant")} />
        <Choix icone={<Cadre><BrowserIcon size={18} /></Cadre>} titre={<>Une tablette ou un téléviseur <Badge variant="outline">Expérimental</Badge></>} texte="Son navigateur suffit, rien à installer. L’écran ne peut pas être éteint d’ici." surClic={() => aller("/ajouter/navigateur")} />
      </ul>
    </Cadrage>
  );
}

/* -------------------------------------------------------------------- Réseau local */

const Installation = () => (
  <ol className="m-0 flex list-none flex-col gap-4 p-0">
    <Etape numero={1} titre="Installez l’agent">
      Sur l’ordinateur Linux branché à l’écran. <a className="text-kumo-link" href={lien("/ajouter")} onClick={(e) => { e.preventDefault(); annoncer("Maquette", "La documentation s’ouvrirait dans un nouvel onglet.", "info"); }}>Suivre le guide d’installation</a>
    </Etape>
    <Etape numero={2} titre="Démarrez-le">L’écran affiche un code et l’adresse de l’ordinateur en quelques secondes.</Etape>
    <Etape numero={3} titre="Toujours rien ?">Si l’écran affiche déjà un contenu, il est relié à un contrôleur : dissociez-le d’abord de celui-ci.</Etape>
  </ol>
);

function LocalDetectes() {
  const { detectes } = useMaquette();
  const echec = useSituation("detection-echec");
  const [recherche, setRecherche] = useState(false);
  const relancer = async () => {
    setRecherche(true);
    await attendre(1600);
    setRecherche(false);
  };
  return (
    <Cadrage voie="local" etape={1} retour="/ajouter" titre="Quel écran ajouter ?" texte="Voici ceux que le contrôleur voit sur son réseau." pied={<Depliable titre="L’écran n’affiche aucun code"><Installation /></Depliable>}>
      {echec ? (
        <div className="mb-3"><Message ton="alert" titre="Recherche indisponible" texte="Le contrôleur n’a pas pu parcourir le réseau. Ajoutez l’écran avec son adresse." /></div>
      ) : recherche ? (
        <div role="status" className="mb-2 flex min-h-[70px] items-center justify-center gap-3 rounded-xl text-base text-kumo-subtle ring ring-kumo-hairline"><Loader size={16} />Recherche sur le réseau…</div>
      ) : detectes.length === 0 ? (
        <div className="mb-2 flex flex-col items-center gap-3 rounded-xl px-5 py-6 text-center ring ring-kumo-hairline">
          <p className="m-0 text-base text-pretty text-kumo-subtle">Aucun nouvel écran détecté. Vérifiez qu’il affiche bien un code.</p>
          <Button size="sm" className="max-sm:h-11" onClick={() => void relancer()}>Chercher de nouveau</Button>
        </div>
      ) : (
        <ul className="m-0 mb-2.5 flex list-none flex-col gap-2.5 p-0">
          {detectes.map((d) => (
            <Choix key={d.id} icone={<Cadre><MonitorIcon size={18} /></Cadre>} titre={d.nom} refuse={Boolean(d.dejaAppaire)}
              texte={d.dejaAppaire ? "Déjà relié à un contrôleur. Dissociez-le d’abord de celui-ci." : <span className="donnee">{d.adresse.replace("https://", "")}</span>}
              surClic={() => aller(`/ajouter/local/${d.id}`)} />
          ))}
        </ul>
      )}
      <ul className="m-0 flex list-none flex-col p-0">
        <Choix icone={<Cadre><NetworkIcon size={18} /></Cadre>} titre="Il n’est pas dans la liste" texte="Saisissez l’adresse affichée en bas de l’écran." surClic={() => aller("/ajouter/local/adresse")} />
      </ul>
    </Cadrage>
  );
}

const CODE_INCOMPLET = "Le code contient six chiffres.";
const CODE_REFUSE = "Code incorrect. Relisez celui que l’écran affiche en ce moment : il change toutes les cinq minutes.";

function nouvelEcranLocal(id: string, nom: string, adresse: string): Ecran {
  const [machine = nom, sortie = "HDMI-1"] = nom.split(" · ");
  return { id, nom, voie: "local", machine, sortie, adresseAgent: adresse, empreinteAgent: "5ad0c7e19b3f2846a7f1d05c9e8b6234c01f7ad95e3b8260fd4a1c9072be65d8", contenu: null, allume: true, rendu: "inconnu", canal: "stable" };
}

function LocalCode({ id, codeLu }: { id: string; codeLu: string | null }) {
  const detecte = useMaquette().detectes.find((d) => d.id === id);
  const refuse = useSituation("code-refuse");
  const [code, setCode] = useState(codeLu ?? (refuse ? "482916" : ""));
  const [erreur, setErreur] = useState<string | undefined>(refuse ? CODE_REFUSE : undefined);
  const [enCours, setEnCours] = useState(false);
  if (!detecte)
    return (
      <Cadrage voie="local" etape={2} retour="/ajouter/local" titre="Cet écran n’est plus visible" texte="Il n’apparaît plus sur le réseau, ou il vient d’être ajouté.">
        <LinkButton href={lien("/ajouter/local")} variant="primary">Revoir les écrans détectés</LinkButton>
      </Cadrage>
    );
  const envoyer = async () => {
    if (code.length !== 6) return setErreur(CODE_INCOMPLET);
    setEnCours(true);
    await attendre(1200);
    setEnCours(false);
    if (refuse) return setErreur(CODE_REFUSE);
    ajouterEcran(nouvelEcranLocal(detecte.id, detecte.nom, detecte.adresse));
    remplacer(`/ajouter/termine/${detecte.id}`);
  };
  return (
    <Cadrage voie="local" etape={2} retour="/ajouter/local" titre={`Code de « ${detecte.nom} »`} texte="Il est affiché en grand sur l’écran.">
      <Formulaire action="Ajouter l’écran" enCours={enCours} surEnvoi={() => void envoyer()}>
        {codeLu && <Message icone={<QrCodeIcon size={18} />} texte="Le code vient du QR code. Vérifiez que c’est bien celui de l’écran." />}
        <SaisieCode libelle="Code à six chiffres" exemple="000000" valeur={code} surChange={(v) => { setCode(v); setErreur(undefined); }} erreur={erreur} aide="Il change toutes les cinq minutes." />
      </Formulaire>
    </Cadrage>
  );
}

function LocalAdresse() {
  const [adresse, setAdresse] = useState("");
  const [code, setCode] = useState("");
  const [erreurs, setErreurs] = useState<{ adresse?: string; code?: string }>({});
  const [enCours, setEnCours] = useState(false);
  const injoignable = useSituation("injoignable");
  const envoyer = async () => {
    const hote = adresse.trim().replace(/^https?:\/\//, "").replace(/\/$/, "");
    const manque = { ...(/^[a-z0-9.-]+(:\d+)?$/i.test(hote) ? {} : { adresse: "Recopiez l’adresse affichée sur l’écran. Exemple : 192.0.2.11" }), ...(code.length === 6 ? {} : { code: CODE_INCOMPLET }) };
    setErreurs(manque);
    if (Object.keys(manque).length > 0) return;
    setEnCours(true);
    await attendre(1400);
    setEnCours(false);
    if (injoignable) return setErreurs({ adresse: "Aucun écran ne répond à cette adresse. Vérifiez qu’il est allumé et sur le même réseau." });
    ajouterEcran(nouvelEcranLocal("bureau-1", "bureau · HDMI-1", `https://${hote.includes(":") ? hote : `${hote}:8781`}`));
    remplacer("/ajouter/termine/bureau-1");
  };
  return (
    <Cadrage voie="local" etape={2} retour="/ajouter/local" titre="Adresse et code de l’écran" texte="Les deux sont affichés sur l’écran à ajouter." pied={<Depliable titre="L’écran n’affiche aucun code"><Installation /></Depliable>}>
      <Formulaire action="Ajouter l’écran" enCours={enCours} surEnvoi={() => void envoyer()}>
        <Input label="Adresse de l’écran" placeholder="192.0.2.11" value={adresse} onChange={(e) => { setAdresse(e.target.value); setErreurs((x) => ({ ...x, adresse: undefined }) as typeof x); }} autoComplete="off" autoCapitalize="none" spellCheck={false} inputMode="url" {...(erreurs.adresse ? { error: erreurs.adresse } : { description: "Affichée en bas de l’écran." })} />
        <SaisieCode libelle="Code à six chiffres" exemple="000000" valeur={code} surChange={(v) => { setCode(v); setErreurs((x) => ({ ...x, code: undefined }) as typeof x); }} erreur={erreurs.code} aide="Il change toutes les cinq minutes." />
      </Formulaire>
    </Cadrage>
  );
}

/* ------------------------------------------------------------------------- Distant */

function DistantCode() {
  const refuse = useSituation("code-refuse");
  const limite = useSituation("limite");
  const [code, setCode] = useState("");
  const [erreur, setErreur] = useState<string>();
  const [enCours, setEnCours] = useState(false);
  const envoyer = async () => {
    if (code.length !== 9) return setErreur("Le code contient huit caractères.");
    setEnCours(true);
    await attendre(800);
    setEnCours(false);
    if (refuse) return setErreur("Aucun écran n’attend avec ce code. Relisez-le : il change toutes les dix minutes.");
    aller(`/ajouter/distant/verifier?code=${code.replace(" ", "")}`);
  };
  return (
    <Cadrage voie="distant" etape={1} retour="/ajouter" titre="Quel code affiche l’écran ?" texte="Demandez-le à une personne sur place si vous n’êtes pas devant."
      pied={
        <div className="flex flex-col items-start gap-1">
          <div className="w-full min-w-0">
          <Depliable titre="L’écran n’affiche aucun code">
            <ol className="m-0 flex list-none flex-col gap-4 p-0">
              <Etape numero={1} titre="Installez l’agent sur l’ordinateur de l’écran">
                <a className="text-kumo-link" href={lien("/ajouter/distant")} onClick={(e) => { e.preventDefault(); annoncer("Maquette", "La documentation s’ouvrirait dans un nouvel onglet.", "info"); }}>Suivre le guide d’installation</a>
              </Etape>
              <Etape numero={2} titre="Indiquez-lui l’adresse de ce contrôleur">
                Ajoutez cette ligne à sa configuration, puis démarrez-le.
                <div className="mt-2.5"><Commande texte={`DISPLAY_REMOTE_URL=${CONTROLEUR.adresse}`} action="Copier la ligne" /></div>
              </Etape>
            </ol>
          </Depliable>
          </div>
          <LinkButton href={lien("/ajouter/distant/jeton")} variant="ghost" size="sm" className="-ml-2.5 max-sm:h-11">Personne ne peut lire l’écran : utiliser un jeton</LinkButton>
        </div>
      }>
      {limite && <LimiteAtteinte />}
      <Formulaire action="Continuer" enCours={enCours} surEnvoi={() => void envoyer()}>
        <SaisieCode lettres libelle="Code à huit caractères" exemple="ABCD EFGH" valeur={code} surChange={(v) => { setCode(v); setErreur(undefined); }} erreur={erreur} aide="Il change toutes les dix minutes." />
      </Formulaire>
    </Cadrage>
  );
}

const formater = (code: string | null) => (code ? `${code.slice(0, 4)} ${code.slice(4, 8)}` : "");

function DistantVerifier() {
  const { parametres } = useRoute();
  const [enCours, setEnCours] = useState(false);
  const ajouter = async () => {
    setEnCours(true);
    await attendre(1000);
    ajouterEcran({ id: "vitrine-sud", nom: "vitrine-sud · HDMI-1", voie: "distant", machine: "vitrine-sud", sortie: "HDMI-1", contenu: null, allume: true, horsLigneDepuis: null, rendu: "inconnu", canal: "stable" });
    remplacer("/ajouter/termine/vitrine-sud");
  };
  return (
    <Cadrage voie="distant" etape={2} retour="/ajouter/distant" titre="Est-ce bien votre écran ?" texte="Ajoutez-le seulement si vous reconnaissez cet ordinateur.">
      <Formulaire action="Ajouter cet écran" enCours={enCours} surEnvoi={() => void ajouter()} second={<LinkButton href={lien("/ajouter/distant")} variant="secondary">Ce n’est pas lui</LinkButton>}>
        <div className="rounded-xl p-4 ring ring-kumo-hairline">
          <Details lignes={[
            { libelle: "Code", valeur: <span className="donnee">{formater(parametres.get("code"))}</span> },
            { libelle: "Ordinateur", valeur: "vitrine-sud" },
            { libelle: "Sortie vidéo", valeur: "HDMI-1" },
            { libelle: "Adresse d’origine", valeur: <span className="donnee">198.51.100.24</span> },
            { libelle: "Demande faite", valeur: "il y a 2\u00a0min" },
          ]} />
        </div>
      </Formulaire>
    </Cadrage>
  );
}

const JETON = "exemple-de-jeton-7f3a91c2d84e6b05";

function DistantJeton() {
  const sansPublique = useSituation("sans-adresse-publique");
  const [jeton, setJeton] = useState(sansPublique);
  const [enCours, setEnCours] = useState(false);
  const adresse = sansPublique ? "https://192.0.2.10:8780" : CONTROLEUR.adresse;
  const generer = async () => {
    setEnCours(true);
    await attendre(700);
    setEnCours(false);
    setJeton(true);
  };
  if (!jeton)
    return (
      <Cadrage voie="distant" etape={1} retour="/ajouter/distant" titre="Ajouter un écran avec un jeton" texte="Pour préparer un ordinateur à l’avance, ou quand personne n’est devant l’écran.">
        <Formulaire action="Générer un jeton" enCours={enCours} surEnvoi={() => void generer()}>
          <p className="m-0 text-base text-pretty text-kumo-default">Le jeton remplace le code : l’ordinateur qui le présente est ajouté sans autre confirmation. Il sert une seule fois et expire au bout de quinze minutes.</p>
        </Formulaire>
      </Cadrage>
    );
  const lignes = `DISPLAY_REMOTE_URL=${adresse}\nDISPLAY_ENROLMENT_TOKEN=${JETON}`;
  return (
    <Cadrage voie="distant" etape={1} retour="/ajouter/distant" titre="Copiez ces deux lignes maintenant" texte="Le jeton ne sera plus affiché. Il expire dans quinze minutes.">
      <div className="flex flex-col gap-5">
        <Commande texte={lignes} action="Copier les deux lignes" />
        {sansPublique && <Message ton="alert" titre="Remplacez l’adresse de la première ligne" texte="Ce contrôleur n’a pas d’adresse publique réglée : celle-ci ne fonctionne que sur son réseau local. Un écran distant a besoin d’une adresse joignable depuis Internet." />}
        <ol className="m-0 flex list-none flex-col gap-4 p-0">
          <Etape numero={1} titre="Collez-les dans la configuration de l’agent" />
          <Etape numero={2} titre="Démarrez l’agent">L’écran apparaît dans votre liste dès qu’il se connecte.</Etape>
        </ol>
        <div className="flex justify-end pt-1"><LinkButton href={lien("/")} variant="primary" className="max-sm:w-full max-sm:justify-center">Revenir aux écrans</LinkButton></div>
      </div>
    </Cadrage>
  );
}

/* ---------------------------------------------------------------------- Navigateur */

function NavigateurCode() {
  const { parametres } = useRoute();
  const { ecrans } = useMaquette();
  const refuse = useSituation("code-refuse");
  const limite = useSituation("limite");
  const remplace = ecrans.find((e) => e.id === parametres.get("remplace"));
  const [code, setCode] = useState("");
  const [nom, setNom] = useState("");
  const [erreurs, setErreurs] = useState<{ code?: string; nom?: string }>({});
  const [enCours, setEnCours] = useState(false);
  const envoyer = async () => {
    const manque = { ...(code.length === 9 ? {} : { code: "Le code contient huit caractères." }), ...(remplace || nom.trim() ? {} : { nom: "Donnez un nom à cet écran." }) };
    setErreurs(manque);
    if (Object.keys(manque).length > 0) return;
    setEnCours(true);
    await attendre(800);
    setEnCours(false);
    if (refuse) return setErreurs({ code: "Aucun appareil n’attend avec ce code. Relisez-le : il change toutes les dix minutes." });
    aller(`/ajouter/navigateur/verifier?code=${code.replace(" ", "")}${remplace ? `&remplace=${remplace.id}` : `&nom=${encodeURIComponent(nom.trim())}`}`);
  };
  return (
    <Cadrage voie="navigateur" etape={1} retour={remplace ? `/ecrans/${remplace.id}` : "/ajouter"} titre={remplace ? `Réassocier « ${remplace.nom} »` : "Ouvrez le lecteur sur l’appareil"} texte={remplace ? "Son nom et sa page sont conservés. Ouvrez de nouveau le lecteur sur l’appareil." : "Dans le navigateur de la tablette ou du téléviseur, allez à cette adresse :"}>
      <Formulaire action="Continuer" enCours={enCours} surEnvoi={() => void envoyer()}>
        {limite && !remplace && <LimiteAtteinte />}
        <ClipboardText size="base" text={LECTEUR} className="w-full" labels={{ copyAction: "Copier l’adresse du lecteur" }} tooltip={{ text: "Copier", copiedText: "Copié" }} />
        <SaisieCode lettres libelle="Code affiché par le lecteur" exemple="ABCD EFGH" valeur={code} surChange={(v) => { setCode(v); setErreurs((x) => ({ ...x, code: undefined }) as typeof x); }} erreur={erreurs.code} />
        {!remplace && <Input label="Nom de cet écran" placeholder="Télévision du hall" maxLength={100} value={nom} onChange={(e) => { setNom(e.target.value); setErreurs((x) => ({ ...x, nom: undefined }) as typeof x); }} {...(erreurs.nom ? { error: erreurs.nom } : { description: "Pour le reconnaître dans votre liste." })} />}
      </Formulaire>
    </Cadrage>
  );
}

function NavigateurVerifier() {
  const { parametres } = useRoute();
  const { ecrans } = useMaquette();
  const remplace = ecrans.find((e) => e.id === parametres.get("remplace"));
  const nom = remplace?.nom ?? parametres.get("nom") ?? "Lecteur web";
  const [enCours, setEnCours] = useState(false);
  const ajouter = async () => {
    setEnCours(true);
    await attendre(1000);
    if (remplace) {
      majEcran(remplace.id, { aReassocier: false, horsLigneDepuis: null, rendu: "confirme" });
      annoncer(`« ${nom} » est de nouveau associé`, "Il reprend sa page.");
      return aller(`/ecrans/${remplace.id}`);
    }
    ajouterEcran({ id: "hall", nom, voie: "navigateur", navigateur: "Chrome", contenu: null, allume: true, horsLigneDepuis: null, rendu: "inconnu" });
    remplacer("/ajouter/termine/hall");
  };
  return (
    <Cadrage voie="navigateur" etape={2} retour="/ajouter/navigateur" titre="Est-ce bien votre appareil ?" texte="Ajoutez-le seulement si ces informations correspondent.">
      <Formulaire action={remplace ? "Réassocier ce lecteur" : "Ajouter cet écran"} enCours={enCours} surEnvoi={() => void ajouter()} second={<LinkButton href={lien(`/ajouter/navigateur${remplace ? `?remplace=${remplace.id}` : ""}`)} variant="secondary">Ce n’est pas lui</LinkButton>}>
        <div className="rounded-xl p-4 ring ring-kumo-hairline">
          <Details lignes={[
            { libelle: "Nom", valeur: nom },
            { libelle: "Code", valeur: <span className="donnee">{formater(parametres.get("code"))}</span> },
            { libelle: "Navigateur", valeur: "Chrome" },
            { libelle: "Adresse d’origine", valeur: <span className="donnee">203.0.113.41</span> },
            { libelle: "Demande faite", valeur: "il y a moins d’une minute" },
          ]} />
        </div>
      </Formulaire>
    </Cadrage>
  );
}

/* ------------------------------------------------------------------------- Terminé */

function Termine({ id }: { id: string }) {
  const ecran = useMaquette().ecrans.find((e) => e.id === id);
  if (!ecran)
    return (
      <Cadrage etape={3} titre="Écran introuvable" texte="Reprenez l’ajout depuis le début.">
        <LinkButton href={lien("/ajouter")} variant="primary">Ajouter un écran</LinkButton>
      </Cadrage>
    );
  return <PremierePage ecran={ecran} />;
}

function PremierePage({ ecran }: { ecran: Ecran }) {
  const { champs, envoyer, enCours, echec } = useChoixPage(ecran);
  return (
    <Cadrage
      voie={ecran.voie}
      etape={3}
      titre={<span className="flex items-start gap-2.5"><CheckCircleIcon size={24} weight="fill" className="shrink-0 text-kumo-success" />« {ecran.nom} » est ajouté</span>}
      texte="Il affiche « Prêt à diffuser ». Quelle page voulez-vous y mettre ?"
    >
      <Formulaire action={echec ? "Réessayer" : "Afficher la page"} enCours={enCours} surEnvoi={() => void envoyer().then((parti) => parti && aller(`/ecrans/${ecran.id}`))} second={<LinkButton href={lien(`/ecrans/${ecran.id}`)} variant="secondary">Plus tard</LinkButton>}>
        {champs}
      </Formulaire>
    </Cadrage>
  );
}
