/**
 * Pages d’avant la session. Dans le produit, elles restent rendues par le serveur (Rust + askama) :
 * la maquette les dessine avec Kumo pour fixer leur apparence. Voir NOTES.md.
 */
import { Button, Input, LinkButton, Loader, SensitiveInput } from "@cloudflare/kumo";
import { ArrowRightIcon, CheckCircleIcon, EnvelopeSimpleIcon, FlaskIcon } from "@phosphor-icons/react";
import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { Commande, Depliable, Marque, Mention, Message } from "../composants.tsx";
import { COURRIEL, FOURNISSEUR } from "../donnees.ts";
import { attendre, useMaquette, useSituation } from "../magasin.ts";
import { Outils } from "../plan.tsx";
import { aller, lien, useRoute } from "../route.ts";

export const PAGES_SESSION = ["connexion", "oubli", "inscription", "fournisseur", "erreur", "premier-lancement"];

export function PageSession() {
  const { segments } = useRoute();
  const [racine, sous] = segments;
  if (racine === "premier-lancement") return <PremierCompte />;
  if (racine === "oubli") return sous === "envoye" ? <Envoye genre="oubli" /> : sous === "nouveau" ? <NouveauMotDePasse /> : <Oubli />;
  if (racine === "inscription") return sous === "envoye" ? <Envoye genre="inscription" /> : sous === "activer" ? <Activer /> : <Inscription />;
  if (racine === "fournisseur") return <DepartFournisseur />;
  if (racine === "erreur") return <Erreur nom={sous ?? "introuvable"} />;
  return sous === "code" ? <SecondFacteur /> : <Connexion />;
}

/* -------------------------------------------------------------------- Mise en page */

function Cadrage({ titre, texte, children, pied }: { titre: string; texte?: ReactNode; children?: ReactNode; pied?: ReactNode }) {
  return (
    <div className="flex h-dvh flex-col overflow-y-auto bg-kumo-canvas px-4">
      <main id="contenu" className="mx-auto my-auto w-full max-w-[416px] py-10">
        <div className="mb-7 flex items-center justify-center gap-2.5">
          <Marque />
          <span className="text-[15px] font-semibold tracking-[-0.01em] text-kumo-default">Display Control</span>
        </div>
        <section className="rounded-2xl bg-kumo-base p-5 ring ring-kumo-line sm:p-7">
          <h1 className="m-0 text-[22px] leading-7 font-semibold tracking-[-0.015em] text-balance text-kumo-default">{titre}</h1>
          {texte && <div className="mt-1.5 text-base text-pretty text-kumo-subtle">{texte}</div>}
          {children && <div className="mt-6 flex flex-col gap-5">{children}</div>}
        </section>
        {pied && <div className="mt-5 text-center text-base text-kumo-subtle max-sm:[&_a]:inline-flex max-sm:[&_a]:min-h-11 max-sm:[&_a]:items-center">{pied}</div>}
      </main>
      <footer className="flex shrink-0 flex-col items-center gap-2 pb-3 text-center text-sm text-kumo-subtle">
        <Mention />
        <Outils />
      </footer>
    </div>
  );
}

function Formulaire({ action, surEnvoi, children, bloque }: { action: string; surEnvoi: () => Promise<void> | void; children: ReactNode; bloque?: boolean }) {
  const [enCours, setEnCours] = useState(false);
  return (
    <form noValidate className="flex flex-col gap-5" onSubmit={(e: FormEvent) => { e.preventDefault(); setEnCours(true); void Promise.resolve(surEnvoi()).finally(() => setEnCours(false)); }}>
      {children}
      <Button type="submit" variant="primary" size="lg" loading={enCours} disabled={bloque} className="w-full justify-center">{action}</Button>
    </form>
  );
}

const LIEN = "text-kumo-link";

/** Le clic dans l’e-mail ne peut pas être montré : ce bouton le remplace dans la maquette seulement. */
const LienCourriel = ({ vers }: { vers: string }) => (
  <a data-maquette href={lien(vers)} className="inline-flex min-h-9 items-center justify-center gap-1.5 rounded-md border border-dashed border-kumo-interact px-3 py-1.5 text-sm text-kumo-subtle no-underline hover:text-kumo-default">
    <FlaskIcon size={14} />
    Maquette : ouvrir le lien de l’e-mail
  </a>
);

type Erreurs = Record<string, string>;
const erreurDe = (erreurs: Erreurs, champ: string) => (erreurs[champ] ? { error: erreurs[champ] } : {});
const VALIDE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

function verifierNouveau(motDePasse: string, encore: string): Erreurs {
  return {
    ...(motDePasse.length < 12 ? { motDePasse: "Douze caractères au minimum." } : {}),
    ...(motDePasse !== encore ? { encore: "Les deux mots de passe ne correspondent pas." } : {}),
  };
}

/* ----------------------------------------------------------------------- Connexion */

function Connexion() {
  const { compte } = useMaquette();
  const refus = useSituation("refus");
  const attente = useSituation("attente");
  const partage = useSituation("partage");
  const seuls = useSituation("fournisseurs-seuls");
  const nonLie = useSituation("non-lie");
  const cree = useSituation("compte-cree");
  const supprime = useSituation("compte-supprime");
  const change = useSituation("mot-de-passe-change");
  const [courriel, setCourriel] = useState(refus || attente || change || cree ? COURRIEL : "");
  const [motDePasse, setMotDePasse] = useState("");
  const [erreurs, setErreurs] = useState<Erreurs>({});
  const refuse = refus && motDePasse === "";

  const ouvrir = async () => {
    const manque = { ...(partage || courriel.trim() ? {} : { courriel: "Indiquez votre adresse e-mail." }), ...(motDePasse ? {} : { motDePasse: "Saisissez votre mot de passe." }) };
    setErreurs(manque);
    if (Object.keys(manque).length > 0) return;
    await attendre(700);
    aller(compte.secondFacteur ? "/connexion/code" : cree ? "/?montrer=vide" : partage ? "/" : "/?montrer=normal");
  };

  const externes = (
    <div className="flex flex-col gap-2.5">
      <LinkButton href={lien("/fournisseur")} variant={seuls ? "primary" : "secondary"} size="lg" className="w-full justify-center">Continuer avec {FOURNISSEUR}</LinkButton>
    </div>
  );

  return (
    <Cadrage titre="Se connecter" {...(seuls ? { texte: "Ce contrôleur utilise la connexion de votre organisation." } : {})} pied={!partage && !seuls && <>Pas encore de compte ? <a className={LIEN} href={lien("/inscription")}>Créer un compte</a></>}>
      {cree && <Message icone={<CheckCircleIcon size={18} weight="fill" className="text-kumo-success" />} titre="Compte créé" texte="Connectez-vous avec l’adresse et le mot de passe que vous venez de choisir." />}
      {supprime && <Message texte="Votre compte a été supprimé." />}
      {change && <Message icone={<CheckCircleIcon size={18} weight="fill" className="text-kumo-success" />} titre="Mot de passe changé" texte="Toutes les sessions ouvertes ont été fermées." />}
      {nonLie && <Message ton="alert" titre="Ce service n’est lié à aucun compte" texte="Connectez-vous avec votre mot de passe, puis liez-le depuis « Compte et accès »." />}
      {attente && <Message ton="alert" titre="Trop de tentatives" texte="Réessayez dans 45 secondes." />}
      {refuse && <Message ton="error" texte={partage ? "Mot de passe incorrect." : "Adresse e-mail ou mot de passe incorrect."} />}
      {!seuls && (
        <Formulaire action="Se connecter" bloque={attente} surEnvoi={ouvrir}>
          {!partage && <Input size="lg" label="Adresse e-mail" type="email" autoComplete="username" value={courriel} onChange={(e) => { setCourriel(e.target.value); setErreurs({}); }} {...erreurDe(erreurs, "courriel")} />}
          <div>
            <SensitiveInput size="lg" label="Mot de passe" autoComplete="current-password" value={motDePasse} onValueChange={(v) => { setMotDePasse(v); setErreurs({}); }} {...erreurDe(erreurs, "motDePasse")} />
            {!partage && <a className={`${LIEN} cible mt-1 inline-flex items-center py-1 text-sm`} href={lien("/oubli")}>Mot de passe oublié ?</a>}
          </div>
        </Formulaire>
      )}
      {!partage && !seuls && (
        <div className="flex items-center gap-3 text-sm text-kumo-subtle"><span className="h-px flex-1 bg-kumo-line" />ou<span className="h-px flex-1 bg-kumo-line" /></div>
      )}
      {!partage && externes}
    </Cadrage>
  );
}

function SecondFacteur() {
  const refus = useSituation("refus");
  const [code, setCode] = useState("");
  const [erreurs, setErreurs] = useState<Erreurs>(refus ? { code: "Code incorrect. Saisissez celui que l’application affiche en ce moment." } : {});
  return (
    <Cadrage titre="Confirmez votre identité" texte="Ouvrez l’application de codes sur votre téléphone." pied={<a className={LIEN} href={lien("/connexion")}>Utiliser un autre compte</a>}>
      <Formulaire action="Continuer" surEnvoi={async () => {
        if (code.replace(/\W/g, "").length < 6) return setErreurs({ code: "Saisissez les six chiffres, ou un code de secours." });
        await attendre(700);
        aller("/?montrer=second-facteur");
      }}>
        <Input size="lg" label="Code de vérification" autoComplete="one-time-code" autoCapitalize="characters" spellCheck={false} placeholder="000000" className="font-mono text-lg! tracking-[0.16em]" value={code} onChange={(e) => { setCode(e.target.value.toUpperCase()); setErreurs({}); }} {...(erreurs.code ? { error: erreurs.code } : { description: "Téléphone perdu ? Saisissez un code de secours." })} />
      </Formulaire>
    </Cadrage>
  );
}

function DepartFournisseur() {
  return (
    <Cadrage titre={`Vers ${FOURNISSEUR}…`} texte="Vous allez continuer sur le site de ce service, puis revenir ici.">
      <div className="flex items-center gap-3 text-base text-kumo-subtle"><Loader size={16} />Ouverture en cours</div>
      <LinkButton href={lien("/?montrer=federe")} variant="secondary" size="lg" className="w-full justify-center">Continuer<ArrowRightIcon size={16} /></LinkButton>
    </Cadrage>
  );
}

/* --------------------------------------------------------------------- Récupération */

function Oubli() {
  const [courriel, setCourriel] = useState("");
  const [erreurs, setErreurs] = useState<Erreurs>({});
  return (
    <Cadrage titre="Mot de passe oublié" texte="Recevez par e-mail un lien pour en choisir un autre." pied={<a className={LIEN} href={lien("/connexion")}>Revenir à la connexion</a>}>
      <Formulaire action="Recevoir le lien" surEnvoi={async () => {
        if (!VALIDE.test(courriel.trim())) return setErreurs({ courriel: "Cette adresse e-mail n’est pas valide." });
        await attendre(700);
        aller("/oubli/envoye");
      }}>
        <Input size="lg" label="Adresse e-mail" type="email" autoComplete="username" value={courriel} onChange={(e) => { setCourriel(e.target.value); setErreurs({}); }} {...erreurDe(erreurs, "courriel")} />
      </Formulaire>
    </Cadrage>
  );
}

function Envoye({ genre }: { genre: "oubli" | "inscription" }) {
  return (
    <Cadrage titre="Consultez vos e-mails" texte={`Si cette adresse peut être utilisée, vous recevrez un lien dans quelques minutes. Il sert une seule fois, pendant ${genre === "oubli" ? "une heure" : "24 heures"}.`} pied={<a className={LIEN} href={lien("/connexion")}>Revenir à la connexion</a>}>
      <div className="flex items-start gap-3 text-sm text-pretty text-kumo-subtle"><EnvelopeSimpleIcon size={18} className="mt-0.5 shrink-0" /><span>Rien reçu ? Regardez dans les indésirables, puis <a className={LIEN} href={lien(`/${genre}`)}>demandez un nouvel e-mail</a>.</span></div>
      <LienCourriel vers={genre === "oubli" ? "/oubli/nouveau" : "/inscription/activer"} />
    </Cadrage>
  );
}

function LienInvalide({ genre }: { genre: "oubli" | "inscription" }) {
  return (
    <Cadrage titre="Ce lien ne fonctionne plus" texte="Il a expiré, ou il a déjà servi." pied={<a className={LIEN} href={lien("/connexion")}>Revenir à la connexion</a>}>
      <LinkButton href={lien(`/${genre}`)} variant="primary" size="lg" className="w-full justify-center">Demander un nouvel e-mail</LinkButton>
    </Cadrage>
  );
}

function NouveauMotDePasse() {
  const expire = useSituation("lien-expire");
  const [motDePasse, setMotDePasse] = useState("");
  const [encore, setEncore] = useState("");
  const [erreurs, setErreurs] = useState<Erreurs>({});
  if (expire) return <LienInvalide genre="oubli" />;
  return (
    <Cadrage titre="Choisissez un nouveau mot de passe" texte="Toutes les sessions ouvertes seront fermées. Le second facteur reste actif.">
      <Formulaire action="Changer le mot de passe" surEnvoi={async () => {
        const manque = verifierNouveau(motDePasse, encore);
        setErreurs(manque);
        if (Object.keys(manque).length > 0) return;
        await attendre(800);
        aller("/connexion?montrer=mot-de-passe-change");
      }}>
        <SensitiveInput size="lg" label="Nouveau mot de passe" autoComplete="new-password" value={motDePasse} onValueChange={(v) => { setMotDePasse(v); setErreurs({}); }} description="Douze caractères au minimum." {...erreurDe(erreurs, "motDePasse")} />
        <SensitiveInput size="lg" label="Confirmer le mot de passe" autoComplete="new-password" value={encore} onValueChange={(v) => { setEncore(v); setErreurs({}); }} {...erreurDe(erreurs, "encore")} />
      </Formulaire>
    </Cadrage>
  );
}

/* --------------------------------------------------------------------- Inscription */

function Inscription() {
  const [courriel, setCourriel] = useState("");
  const [motDePasse, setMotDePasse] = useState("");
  const [encore, setEncore] = useState("");
  const [erreurs, setErreurs] = useState<Erreurs>({});
  return (
    <Cadrage titre="Créer un compte" texte="Il aura ses propres écrans, vides au départ." pied={<>Déjà un compte ? <a className={LIEN} href={lien("/connexion")}>Se connecter</a></>}>
      <Formulaire action="Créer le compte" surEnvoi={async () => {
        const manque = { ...(VALIDE.test(courriel.trim()) ? {} : { courriel: "Cette adresse e-mail n’est pas valide." }), ...verifierNouveau(motDePasse, encore) };
        setErreurs(manque);
        if (Object.keys(manque).length > 0) return;
        await attendre(800);
        aller("/inscription/envoye");
      }}>
        <Input size="lg" label="Adresse e-mail" type="email" autoComplete="username" value={courriel} onChange={(e) => { setCourriel(e.target.value); setErreurs({}); }} {...erreurDe(erreurs, "courriel")} />
        <SensitiveInput size="lg" label="Mot de passe" autoComplete="new-password" value={motDePasse} onValueChange={(v) => { setMotDePasse(v); setErreurs({}); }} description="Douze caractères au minimum." {...erreurDe(erreurs, "motDePasse")} />
        <SensitiveInput size="lg" label="Confirmer le mot de passe" autoComplete="new-password" value={encore} onValueChange={(v) => { setEncore(v); setErreurs({}); }} {...erreurDe(erreurs, "encore")} />
      </Formulaire>
    </Cadrage>
  );
}

function Activer() {
  const refuse = useSituation("lien-expire");
  const [motDePasse, setMotDePasse] = useState("");
  const [erreurs, setErreurs] = useState<Erreurs>({});
  return (
    <Cadrage titre="Activez votre compte" texte="Saisissez de nouveau le mot de passe choisi à l’inscription." pied={<a className={LIEN} href={lien("/inscription")}>Demander un nouvel e-mail</a>}>
      {refuse && !motDePasse && <Message ton="error" titre="Compte non activé" texte="Le mot de passe est différent de celui de l’inscription, ou le lien a expiré." />}
      <Formulaire action="Activer mon compte" surEnvoi={async () => {
        if (!motDePasse) return setErreurs({ motDePasse: "Saisissez votre mot de passe." });
        await attendre(800);
        aller("/?montrer=vide,sans-local");
      }}>
        <SensitiveInput size="lg" label="Mot de passe" autoComplete="current-password" value={motDePasse} onValueChange={(v) => { setMotDePasse(v); setErreurs({}); }} {...erreurDe(erreurs, "motDePasse")} />
      </Formulaire>
    </Cadrage>
  );
}

/* ---------------------------------------------------------------- Premier lancement */

const COMMANDE_CODE = "docker compose -f compose/controller.yaml exec display-control cat /var/lib/display-control/setup.code";

function PremierCompte() {
  const { parametres } = useRoute();
  const refus = useSituation("refus");
  const scanne = parametres.has("code");
  const [code, setCode] = useState(parametres.get("code") ?? (refus ? "1f4c-90ab-77de-3c25" : ""));
  const [courriel, setCourriel] = useState(refus ? COURRIEL : "");
  const [motDePasse, setMotDePasse] = useState("");
  const [encore, setEncore] = useState("");
  const [erreurs, setErreurs] = useState<Erreurs>(refus ? { code: "Ce code n’est pas le bon. Recopiez celui affiché par le contrôleur." } : {});
  const saisir = (v: string) => (v.toLowerCase().replace(/[^0-9a-f]/g, "").slice(0, 16).match(/.{1,4}/g) ?? []).join("-");
  return (
    <Cadrage titre="Créez votre compte" texte="C’est le premier de ce contrôleur. Vous pourrez ensuite ajouter vos écrans.">
      <Formulaire action="Créer le compte" surEnvoi={async () => {
        const manque = { ...(code.length === 19 ? {} : { code: "Le code contient seize caractères." }), ...(VALIDE.test(courriel.trim()) ? {} : { courriel: "Cette adresse e-mail n’est pas valide." }), ...verifierNouveau(motDePasse, encore) };
        setErreurs(manque);
        if (Object.keys(manque).length > 0) return;
        await attendre(900);
        aller("/connexion?montrer=compte-cree");
      }}>
        <div>
          <Input size="lg" label="Code d’installation" autoComplete="off" autoCapitalize="none" spellCheck={false} placeholder="0000-0000-0000-0000" className="font-mono" value={code} onChange={(e) => { setCode(saisir(e.target.value)); setErreurs({}); }} {...(erreurs.code ? { error: erreurs.code } : { description: scanne ? "Rempli par le QR code." : "Affiché sur l’ordinateur du contrôleur." })} />
          <div className="mt-1">
            <Depliable titre="Je ne vois pas ce code">
              <p className="m-0 text-sm text-pretty text-kumo-subtle">Si cet ordinateur n’a pas d’écran, lisez le code depuis son terminal :</p>
              <Commande texte={COMMANDE_CODE} />
            </Depliable>
          </div>
        </div>
        <Input size="lg" label="Adresse e-mail" type="email" autoComplete="username" value={courriel} onChange={(e) => { setCourriel(e.target.value); setErreurs({}); }} {...erreurDe(erreurs, "courriel")} />
        <SensitiveInput size="lg" label="Mot de passe" autoComplete="new-password" value={motDePasse} onValueChange={(v) => { setMotDePasse(v); setErreurs({}); }} description="Douze caractères au minimum." {...erreurDe(erreurs, "motDePasse")} />
        <SensitiveInput size="lg" label="Confirmer le mot de passe" autoComplete="new-password" value={encore} onValueChange={(v) => { setEncore(v); setErreurs({}); }} {...erreurDe(erreurs, "encore")} />
      </Formulaire>
    </Cadrage>
  );
}

/* ------------------------------------------------------------------------- Erreurs */

const ERREURS: Record<string, { titre: string; texte: string; action: string; vers: string }> = {
  introuvable: { titre: "Page introuvable", texte: "L’adresse est incomplète, ou la page n’existe plus.", action: "Revenir aux écrans", vers: "/" },
  session: { titre: "Votre session a expiré", texte: "Votre dernière demande n’a pas été appliquée. Reconnectez-vous, puis recommencez.", action: "Se connecter", vers: "/connexion?montrer=normal" },
  limite: { titre: "Trop de demandes", texte: "Patientez 45 secondes, puis réessayez.", action: "Revenir à la connexion", vers: "/connexion?montrer=normal" },
  interne: { titre: "Le contrôleur a rencontré une erreur", texte: "Vos écrans continuent d’afficher leur page. Si l’erreur revient, consultez le journal du contrôleur.", action: "Réessayer", vers: "/" },
};

function Erreur({ nom }: { nom: string }) {
  const e = ERREURS[nom] ?? (ERREURS.introuvable as (typeof ERREURS)[string]);
  // Le titre de l’onglet appartient au document : une page d’erreur doit s’y reconnaître.
  useEffect(() => {
    const avant = document.title;
    document.title = `${e.titre} · Display Control`;
    return () => { document.title = avant; };
  }, [e.titre]);
  return (
    <Cadrage titre={e.titre} texte={e.texte}>
      <div className="-mt-1 flex justify-start"><LinkButton href={lien(e.vers)} variant="primary">{e.action}</LinkButton></div>
    </Cadrage>
  );
}
