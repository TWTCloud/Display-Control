import { Badge, Button, Input, LayerCard, LayerDialog, LinkButton, SensitiveInput } from "@cloudflare/kumo";
import { CheckIcon, CopyIcon, DownloadSimpleIcon } from "@phosphor-icons/react";
import { useState, type ReactNode } from "react";
import qrSecondFacteur from "../assets/qr-second-facteur.svg";
import { Commande, Copiable, Depliable, EnTete, Ligne, Message, Page, SaisieCode } from "../composants.tsx";
import { CLE_SECOND_FACTEUR, CODES_SECOURS, COURRIEL, FOURNISSEUR } from "../donnees.ts";
import { annoncer, attendre, majCompte, useMaquette, useSituation } from "../magasin.ts";
import { aller, lien } from "../route.ts";

type Fenetre = "mot-de-passe" | "activer" | "desactiver" | "codes" | "lier" | "supprimer";

export function Compte() {
  const { compte } = useMaquette();
  const gere = useSituation("gere");
  const partage = useSituation("partage");
  const [fenetre, setFenetre] = useState<{ nom: Fenetre; ouvert: boolean; numero: number } | null>(null);
  const ouvrir = (nom: Fenetre) => setFenetre((f) => ({ nom, ouvert: true, numero: (f?.numero ?? 0) + 1 }));
  const props = fenetre && { ouvert: fenetre.ouvert, fermer: () => setFenetre((f) => f && { ...f, ouvert: false }) };

  if (partage)
    return (
      <Page>
        <EnTete titre="Compte et accès" texte="Ce contrôleur s’ouvre avec un mot de passe partagé, réglé dans sa configuration. Il n’a pas de comptes, donc rien à régler ici." actions={<LinkButton href={lien("/")} variant="primary">Voir les écrans</LinkButton>} />
      </Page>
    );

  return (
    <Page className="max-w-[880px]">
      <EnTete titre="Compte et accès" texte={<>Session ouverte avec <span className="text-kumo-default">{COURRIEL}</span>.</>} />
      <div className="flex flex-col gap-6">
        {gere && <Message titre="Ce compte est géré par la configuration du contrôleur" texte="Son mot de passe se change dans cette configuration, puis demande un redémarrage. Il ne peut pas être supprimé d’ici." />}
        {compte.secondFacteur && compte.codesRestants <= 2 && (
          <Message
            ton="alert"
            titre={`Plus que ${compte.codesRestants} codes de secours`}
            texte="Sans eux, perdre votre téléphone bloquerait votre accès."
            action={<Button size="sm" variant="secondary" className="max-sm:h-11" onClick={() => ouvrir("codes")}>Générer de nouveaux codes</Button>}
          />
        )}

        <Bloc titre="Connexion">
          <Ligne titre="Mot de passe" texte={gere ? "Réglé dans la configuration du contrôleur." : "Le changer déconnecte vos autres appareils."}>
            {!gere && <Button className="max-sm:w-full max-sm:justify-center" onClick={() => ouvrir("mot-de-passe")}>Changer</Button>}
          </Ligne>
          <Ligne
            titre={<span className="flex flex-wrap items-center gap-x-2.5 gap-y-1">Second facteur<Badge variant={compte.secondFacteur ? "success" : "neutral"} appearance="dot">{compte.secondFacteur ? "Activé" : "Désactivé"}</Badge></span>}
            texte="À chaque connexion, un code de votre téléphone est demandé en plus du mot de passe."
          >
            {compte.secondFacteur ? <Button className="max-sm:w-full max-sm:justify-center" onClick={() => ouvrir("desactiver")}>Désactiver…</Button> : <Button className="max-sm:w-full max-sm:justify-center" onClick={() => ouvrir("activer")}>Activer</Button>}
          </Ligne>
          {compte.secondFacteur && (
            <Ligne titre="Codes de secours" texte={<span className="chiffres">{compte.codesRestants} sur 10 encore utilisables. Chacun remplace une fois le code du téléphone.</span>}>
              <Button className="max-sm:w-full max-sm:justify-center" onClick={() => ouvrir("codes")}>Générer de nouveaux codes</Button>
            </Ligne>
          )}
          <Ligne
            titre={FOURNISSEUR}
            texte={compte.fournisseurLie ? "Votre compte est lié à ce service. Vous avez ouvert cette session avec lui." : "Liez votre compte à ce service pour vous connecter sans mot de passe."}
          >
            {compte.fournisseurLie ? <Badge variant="success" appearance="dot">Lié</Badge> : <Button className="max-sm:w-full max-sm:justify-center" onClick={() => ouvrir("lier")}>Lier mon compte</Button>}
          </Ligne>
        </Bloc>

        <Bloc titre="Autres personnes">
          <div className="px-4 py-4">
            <p className="m-0 max-w-[640px] text-base text-pretty text-kumo-default">Les comptes sont indépendants : chacun ajoute et voit seulement ses propres écrans. Il n’y a ni équipe, ni écran commun, ni droits à répartir.</p>
            <div className="mt-2">
              <Depliable titre="Créer un compte pour une autre personne">
                <p className="m-0 max-w-[640px] text-sm text-pretty text-kumo-subtle">Cela se fait sur l’ordinateur du contrôleur. La commande demande le mot de passe, puis crée un espace vide. Pour gérer les mêmes écrans à plusieurs, il faut aujourd’hui utiliser le même compte.</p>
                <Commande texte="docker compose --env-file .env -f compose/compose.yaml exec display-control display-control create-account camille@example.com" />
              </Depliable>
            </div>
          </div>
        </Bloc>

        {!gere && (
          <Bloc titre="Suppression">
            <Ligne titre="Supprimer mon compte" texte="Retire aussi ses écrans et leurs accès, définitivement. Les autres comptes ne changent pas.">
              <Button variant="secondary-destructive" className="max-sm:w-full max-sm:justify-center" onClick={() => ouvrir("supprimer")}>Supprimer…</Button>
            </Ligne>
          </Bloc>
        )}
      </div>

      {props && fenetre.nom === "mot-de-passe" && <ChangerMotDePasse key={fenetre.numero} {...props} />}
      {props && fenetre.nom === "activer" && <ActiverSecondFacteur key={fenetre.numero} {...props} />}
      {props && fenetre.nom === "desactiver" && <DesactiverSecondFacteur key={fenetre.numero} {...props} />}
      {props && fenetre.nom === "codes" && <NouveauxCodes key={fenetre.numero} {...props} />}
      {props && fenetre.nom === "lier" && <Lier key={fenetre.numero} {...props} />}
      {props && fenetre.nom === "supprimer" && <Supprimer key={fenetre.numero} {...props} />}
    </Page>
  );
}

function Bloc({ titre, children }: { titre: string; children: ReactNode }) {
  return (
    <LayerCard>
      <LayerCard.Secondary className="flex min-h-[48px] items-center py-3"><h2 className="m-0 text-sm font-medium text-kumo-subtle">{titre}</h2></LayerCard.Secondary>
      <LayerCard.Primary className="gap-0 p-0">{children}</LayerCard.Primary>
    </LayerCard>
  );
}

/* ------------------------------------------------------------------------ Fenêtres */

interface PropsFenetre {
  ouvert: boolean;
  fermer: () => void;
}

/** Preuve demandée avant un changement sensible : mot de passe, et code si le second facteur est actif. */
function usePreuve() {
  const { compte } = useMaquette();
  const [motDePasse, setMotDePasse] = useState("");
  const [code, setCode] = useState("");
  const [erreurs, setErreurs] = useState<{ motDePasse?: string; code?: string }>({});
  const verifier = () => {
    const manque = {
      ...(motDePasse ? {} : { motDePasse: "Saisissez votre mot de passe actuel." }),
      ...(compte.secondFacteur && code.trim().length < 6 ? { code: "Saisissez le code du téléphone, ou un code de secours." } : {}),
    };
    setErreurs(manque);
    return Object.keys(manque).length === 0;
  };
  const champs = (
    <>
      <SensitiveInput label="Mot de passe actuel" autoComplete="current-password" value={motDePasse} onValueChange={(v) => { setMotDePasse(v); setErreurs(({ motDePasse: _, ...reste }) => reste); }} {...(erreurs.motDePasse ? { error: erreurs.motDePasse } : {})} />
      {compte.secondFacteur && (
        <Input label="Code du second facteur" autoComplete="one-time-code" autoCapitalize="characters" spellCheck={false} value={code} onChange={(e) => { setCode(e.target.value); setErreurs(({ code: _, ...reste }) => reste); }} {...(erreurs.code ? { error: erreurs.code } : { description: "Celui du téléphone, ou un code de secours." })} />
      )}
    </>
  );
  return { champs, verifier };
}

function Formulaire({ ouvert, fermer, titre, texte, action, danger, surEnvoi, children }: PropsFenetre & { titre: string; texte?: string; action: string; danger?: boolean; surEnvoi: () => Promise<boolean>; children: ReactNode }) {
  const [enCours, setEnCours] = useState(false);
  const envoyer = async () => {
    setEnCours(true);
    const fini = await surEnvoi();
    setEnCours(false);
    if (fini) fermer();
  };
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content closeLabel="Fermer" size="sm">
        <LayerDialog.Title>{titre}</LayerDialog.Title>
        {texte && <LayerDialog.Description>{texte}</LayerDialog.Description>}
        <LayerDialog.Body>
          <form id="formulaire-compte" noValidate className="flex flex-col gap-5" onSubmit={(e) => { e.preventDefault(); void envoyer(); }}>{children}</form>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel="Annuler">
          <LayerDialog.Action type="submit" form="formulaire-compte" loading={enCours} {...(danger ? { variant: "destructive" as const } : {})}>{action}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

function ChangerMotDePasse(props: PropsFenetre) {
  const { champs, verifier } = usePreuve();
  const [nouveau, setNouveau] = useState("");
  const [encore, setEncore] = useState("");
  const [erreurs, setErreurs] = useState<{ nouveau?: string; encore?: string }>({});
  return (
    <Formulaire {...props} titre="Changer le mot de passe" texte="Vos autres appareils connectés seront déconnectés." action="Changer le mot de passe" surEnvoi={async () => {
      const manque = { ...(nouveau.length < 12 ? { nouveau: "Douze caractères au minimum." } : {}), ...(nouveau !== encore ? { encore: "Les deux mots de passe ne correspondent pas." } : {}) };
      setErreurs(manque);
      if (!verifier() || Object.keys(manque).length > 0) return false;
      await attendre(800);
      annoncer("Mot de passe changé", "Vos autres appareils ont été déconnectés.");
      return true;
    }}>
      {champs}
      <SensitiveInput label="Nouveau mot de passe" autoComplete="new-password" value={nouveau} onValueChange={(v) => { setNouveau(v); setErreurs({}); }} {...(erreurs.nouveau ? { error: erreurs.nouveau } : { description: "Douze caractères au minimum." })} />
      <SensitiveInput label="Confirmer le nouveau mot de passe" autoComplete="new-password" value={encore} onValueChange={(v) => { setEncore(v); setErreurs({}); }} {...(erreurs.encore ? { error: erreurs.encore } : {})} />
    </Formulaire>
  );
}

function DesactiverSecondFacteur(props: PropsFenetre) {
  const { champs, verifier } = usePreuve();
  return (
    <Formulaire {...props} danger titre="Désactiver le second facteur ?" texte={`Le mot de passe suffira pour ouvrir le compte ${COURRIEL}. Les codes de secours seront effacés.`} action="Désactiver" surEnvoi={async () => {
      if (!verifier()) return false;
      await attendre(800);
      majCompte({ secondFacteur: false });
      annoncer("Second facteur désactivé");
      return true;
    }}>{champs}</Formulaire>
  );
}

function Supprimer(props: PropsFenetre) {
  const { ecrans } = useMaquette();
  const { champs, verifier } = usePreuve();
  return (
    <Formulaire {...props} danger titre={`Supprimer le compte ${COURRIEL} ?`} texte="Cette suppression est définitive." action="Supprimer le compte" surEnvoi={async () => {
      if (!verifier()) return false;
      await attendre(1000);
      aller("/connexion?montrer=compte-supprime");
      return true;
    }}>
      <p className="m-0 text-base text-pretty text-kumo-default">{ecrans.length > 0 ? `Vos ${ecrans.length} écrans seront dissociés. Pour les réutiliser, il faudra les appairer de nouveau depuis un autre compte.` : "Ce compte n’a aucun écran."}</p>
      {champs}
    </Formulaire>
  );
}

function Lier(props: PropsFenetre) {
  const { champs, verifier } = usePreuve();
  return (
    <Formulaire {...props} titre={`Lier « ${FOURNISSEUR} »`} texte="Vous continuerez sur le site de ce service, puis reviendrez ici." action="Continuer" surEnvoi={async () => {
      if (!verifier()) return false;
      await attendre(700);
      aller("/fournisseur");
      return true;
    }}>{champs}</Formulaire>
  );
}

function ListeCodes() {
  const [copie, setCopie] = useState(false);
  const texte = `Codes de secours Display Control, ${COURRIEL}\n\n${CODES_SECOURS.join("\n")}\n`;
  return (
    <div className="flex flex-col gap-5">
      <ul className="m-0 grid list-none grid-cols-2 gap-x-6 gap-y-2.5 rounded-xl bg-kumo-canvas p-4 font-mono text-base text-kumo-default ring ring-kumo-line">
        {CODES_SECOURS.map((c) => <li key={c}>{c}</li>)}
      </ul>
      <div className="flex flex-wrap gap-2.5">
        <Button size="sm" className="max-sm:h-11 max-sm:flex-1 max-sm:justify-center" icon={copie ? CheckIcon : CopyIcon} onClick={() => void navigator.clipboard?.writeText(texte).then(() => setCopie(true))}>{copie ? "Copiés" : "Copier"}</Button>
        <LinkButton size="sm" variant="secondary" className="max-sm:h-11 max-sm:flex-1 max-sm:justify-center" icon={DownloadSimpleIcon} href={`data:text/plain;charset=utf-8,${encodeURIComponent(texte)}`} download="codes-de-secours-display-control.txt">Télécharger</LinkButton>
      </div>
      <Message ton="alert" compact texte="Ces codes ne seront plus affichés. Rangez-les ailleurs que sur votre téléphone." />
    </div>
  );
}

function NouveauxCodes({ ouvert, fermer }: PropsFenetre) {
  const [faits, setFaits] = useState(false);
  const { champs, verifier } = usePreuve();
  if (!faits)
    return (
      <Formulaire ouvert={ouvert} fermer={fermer} titre="Générer de nouveaux codes de secours ?" texte="Les anciens codes ne fonctionneront plus." action="Générer les codes" surEnvoi={async () => {
        if (!verifier()) return false;
        await attendre(700);
        majCompte({ codesRestants: 10 });
        setFaits(true);
        return false;
      }}>{champs}</Formulaire>
    );
  return (
    <LayerDialog.Root open={ouvert} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content closeLabel="Fermer">
        <LayerDialog.Title>Vos nouveaux codes de secours</LayerDialog.Title>
        <LayerDialog.Description>Chacun remplace une fois le code du téléphone.</LayerDialog.Description>
        <LayerDialog.Body><ListeCodes /></LayerDialog.Body>
        <LayerDialog.Actions dismissLabel="Fermer"><LayerDialog.Action onClick={fermer}>J’ai rangé mes codes</LayerDialog.Action></LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

function ActiverSecondFacteur({ ouvert, fermer }: PropsFenetre) {
  const [etape, setEtape] = useState<"telephone" | "codes">("telephone");
  const [code, setCode] = useState("");
  const [erreur, setErreur] = useState<string>();
  const [enCours, setEnCours] = useState(false);
  const verifier = async () => {
    if (code.length !== 6) return setErreur("Le code contient six chiffres.");
    setEnCours(true);
    await attendre(800);
    setEnCours(false);
    if (code === "000000") return setErreur("Code incorrect. Vérifiez l’heure du téléphone, puis réessayez.");
    majCompte({ secondFacteur: true, codesRestants: 10 });
    setEtape("codes");
  };
  if (etape === "codes")
    return (
      <LayerDialog.Root open={ouvert} onOpenChange={(o) => !o && fermer()}>
        <LayerDialog.Content closeLabel="Fermer">
          <LayerDialog.Title>Second facteur activé</LayerDialog.Title>
          <LayerDialog.Description>Gardez ces codes : chacun permet une connexion si vous n’avez plus votre téléphone.</LayerDialog.Description>
          <LayerDialog.Body><ListeCodes /></LayerDialog.Body>
          <LayerDialog.Actions dismissLabel="Fermer"><LayerDialog.Action onClick={fermer}>J’ai rangé mes codes</LayerDialog.Action></LayerDialog.Actions>
        </LayerDialog.Content>
      </LayerDialog.Root>
    );
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content closeLabel="Fermer">
        <LayerDialog.Title>Activer le second facteur</LayerDialog.Title>
        <LayerDialog.Description>Scannez ce QR code avec une application de codes, comme celle de votre téléphone ou de votre gestionnaire de mots de passe.</LayerDialog.Description>
        <LayerDialog.Body>
          <form id="second-facteur" noValidate className="flex flex-col gap-5" onSubmit={(e) => { e.preventDefault(); void verifier(); }}>
            <div className="flex flex-wrap items-center gap-5">
              <img src={qrSecondFacteur} alt="QR code du second facteur" width={148} height={148} className="rounded-xl bg-white p-2 ring ring-kumo-line" />
              <div className="min-w-0 flex-1 basis-52 text-sm text-kumo-subtle">
                Impossible de scanner ? Saisissez cette clé dans l’application :
                <div className="mt-1.5 text-base text-kumo-default"><Copiable valeur={CLE_SECOND_FACTEUR.replaceAll(" ", "")} montre={CLE_SECOND_FACTEUR} /></div>
              </div>
            </div>
            <SaisieCode libelle="Code affiché par l’application" exemple="000000" valeur={code} surChange={(v) => { setCode(v); setErreur(undefined); }} erreur={erreur} />
            <p className="m-0 text-sm text-kumo-subtle">Vos autres appareils connectés seront déconnectés.</p>
          </form>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel="Annuler">
          <LayerDialog.Action type="submit" form="second-facteur" loading={enCours}>Activer</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}
