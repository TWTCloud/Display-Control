// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Le compte de la session.
 *
 * Les mots de passe restent dans leurs champs, que l’envoi lit une fois. La clé du second facteur et les codes de secours
 * ne vivent que dans l’état de la fenêtre qui les montre : elle disparaît à sa fermeture, et quand la page est quittée.
 */
import { Badge, Button, Input, LayerCard, LayerDialog, LinkButton } from "@cloudflare/kumo";
import { CheckIcon, CopyIcon, DownloadSimpleIcon } from "@phosphor-icons/react";
import { useEffect, useId, useState, type FormEvent, type ReactNode } from "react";
import { flushSync } from "react-dom";
import { relire, soumettre, type Compte, type Etat } from "../api/etat.ts";
import type { Reponse } from "../api/client.ts";
import { Commande, Copiable, Depliable, EnTete, Ligne, Message, Page, parQuatre } from "../composants.tsx";
import { t } from "../langue.ts";
import { annoncer } from "../messages.ts";

/** Une clé et son QR code, donnés par le contrôleur au début de l’activation. */
interface Installation {
  secret: string;
  qr: string;
}

interface Fenetre {
  contenu: Contenu;
  ouvert: boolean;
  numero: number;
}

/** React garde l’ancien rendu jusqu’au suivant : la clé est donc retirée de l’objet qu’il retient. */
function vider(fenetre: Fenetre | null): null {
  if (fenetre?.contenu.nom === "activer") Object.assign(fenetre.contenu.installation, { secret: "", qr: "" });
  return null;
}

type Contenu = { nom: "mot-de-passe" | "desactiver" | "codes" | "supprimer" } | { nom: "activer"; installation: Installation } | { nom: "lier"; service: Service };

/** Une identité externe à lier, par un envoi que suit la page du service. */
interface Service {
  chemin: string;
  label: string;
}

/** `children` : les blocs du compte qui ont leur propre fichier, placés sous la connexion. */
export function PageCompte({ etat, compte, children }: { etat: Etat; compte: Compte; children?: ReactNode }) {
  const [fenetre, setFenetre] = useState<Fenetre | null>(null);
  const [demarrage, setDemarrage] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const ouvrir = (contenu: Contenu) => setFenetre((f) => ({ contenu, ouvert: true, numero: (f?.numero ?? 0) + 1 }));
  // Le navigateur peut garder la page quittée en mémoire, pour la rendre telle quelle : rien de secret ne doit y rester.
  useEffect(() => {
    const oublier = () => flushSync(() => setFenetre(vider));
    window.addEventListener("pagehide", oublier);
    return () => window.removeEventListener("pagehide", oublier);
  }, []);
  const demarrer = async () => {
    setDemarrage(true);
    setRefus(null);
    try {
      ouvrir({ nom: "activer", installation: await soumettre<Installation>("/account/totp/start") });
    } catch (erreur) {
      setRefus((erreur as Error).message);
    }
    setDemarrage(false);
  };
  const { recovery, identity } = compte;
  const bouton = "max-sm:w-full max-sm:justify-center";
  const aConfirmer = t("Confirmez d’abord votre identité.", "Confirm your identity first.");
  const cadre = fenetre && {
    etat,
    compte,
    ouvert: fenetre.ouvert,
    fermer: () => setFenetre((f) => f && { ...f, ouvert: false }),
    oublier: () => setFenetre(vider),
  };
  const contenu = fenetre?.contenu;
  return (
    <Page className="max-w-[880px]">
      <EnTete titre={t("Compte et accès", "Account and access")} texte={<>{t("Session ouverte avec", "Signed in as")} <span className="break-all text-kumo-default">{etat.email}</span></>} />
      <div className="flex flex-col gap-6">
        {refus && <Message ton="error" texte={refus} />}
        {recovery?.low && (
          <Message
            ton="alert"
            titre={recovery.text}
            texte={t("Sans eux, perdre votre téléphone bloquerait votre accès.", "Without them, losing your phone would lock you out.")}
            action={compte.can_submit_change && <Button size="sm" variant="secondary" className="max-sm:h-11" onClick={() => ouvrir({ nom: "codes" })}>{t("Générer de nouveaux codes", "Generate new codes")}</Button>}
          />
        )}

        {identity && <Identite csrf={etat.csrf} compte={compte} identite={identity} lier={(service) => ouvrir({ nom: "lier", service })} />}

        <Bloc titre={t("Connexion", "Sign-in")}>
          <Ligne
            titre={t("Mot de passe", "Password")}
            texte={
              compte.password_managed
                ? t("Il est défini par la configuration du contrôleur : modifiez-le à cet endroit, puis redémarrez le contrôleur.", "It is set in the controller configuration. Change it there, then restart the controller.")
                : compte.can_submit_change
                  ? t("Le changer déconnecte vos autres appareils.", "Changing it signs out your other devices.")
                  : aConfirmer
            }
          >
            {!compte.password_managed && compte.can_submit_change && <Button className={bouton} onClick={() => ouvrir({ nom: "mot-de-passe" })}>{t("Changer le mot de passe", "Change password")}</Button>}
          </Ligne>
          <Ligne
            titre={
              <span className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
                {t("Second facteur", "Second factor")}
                <Badge variant={recovery ? "success" : "neutral"} appearance="dot">{recovery ? t("Activé", "Enabled") : t("Désactivé", "Disabled")}</Badge>
              </span>
            }
            texte={
              (recovery ? compte.can_submit_change : compte.can_start_totp)
                ? t("À chaque connexion, un code de votre téléphone est demandé en plus du mot de passe.", "Each time you sign in, a code from your phone is required in addition to your password.")
                : aConfirmer
            }
          >
            {recovery && compte.can_submit_change && <Button className={bouton} onClick={() => ouvrir({ nom: "desactiver" })}>{t("Désactiver…", "Disable…")}</Button>}
            {!recovery && compte.can_start_totp && <Button className={bouton} loading={demarrage} onClick={() => void demarrer()}>{t("Activer le second facteur", "Enable the second factor")}</Button>}
          </Ligne>
          {recovery && (
            <Ligne titre={t("Codes de secours", "Recovery codes")} texte={<>{recovery.text} {t("Chacun remplace une fois le code du téléphone. Une liste n’est montrée qu’à sa création.", "Each one replaces the code from your phone once. A list is only shown when it is created.")}</>}>
              {compte.can_submit_change && <Button className={bouton} onClick={() => ouvrir({ nom: "codes" })}>{t("Générer de nouveaux codes", "Generate new codes")}</Button>}
            </Ligne>
          )}
        </Bloc>

        {children}

        <Bloc titre={t("Autres personnes", "Other people")}>
          <div className="px-4 py-4">
            <p className="m-0 max-w-[640px] text-base text-pretty text-kumo-default">{t("Les comptes sont indépendants : chacun ajoute et voit seulement ses propres écrans.", "Accounts are independent: each one adds and sees only its own displays.")}</p>
            <div className="mt-2">
              <Depliable titre={t("Créer un compte pour une autre personne", "Create an account for someone else")}>
                <p className="m-0 max-w-[640px] text-sm text-pretty text-kumo-subtle">{t("Cela se fait sur l’ordinateur du contrôleur. La commande demande le mot de passe, puis crée un espace vide.", "This is done on the controller’s computer. The command asks for the password, then creates an empty workspace.")}</p>
                <Commande texte="docker compose --env-file .env -f compose/compose.yaml exec twt-cast twt-cast create-account user@example.com" action={t("Copier la commande", "Copy the command")} />
              </Depliable>
            </div>
          </div>
        </Bloc>

        <Bloc titre={t("Suppression du compte", "Account deletion")}>
          <Ligne
            titre={t("Supprimer mon compte", "Delete my account")}
            texte={
              compte.config_managed
                ? t("Ce compte est géré par la configuration du contrôleur. Pour le supprimer, retirez-le de cette configuration.", "This account is managed in the controller configuration. To delete it, remove it from that configuration.")
                : compte.can_submit_change
                  ? t("Votre compte, vos écrans et leurs accès seront supprimés définitivement. Les autres comptes sont conservés.", "Your account, your displays and their access will be permanently deleted. Other accounts are kept.")
                  : aConfirmer
            }
          >
            {!compte.config_managed && compte.can_submit_change && <Button variant="secondary-destructive" className={bouton} onClick={() => ouvrir({ nom: "supprimer" })}>{t("Supprimer…", "Delete…")}</Button>}
          </Ligne>
        </Bloc>
      </div>

      {cadre && contenu?.nom === "mot-de-passe" && <ChangerMotDePasse key={fenetre.numero} {...cadre} />}
      {cadre && contenu?.nom === "activer" && <Activer key={fenetre.numero} {...cadre} installation={contenu.installation} />}
      {cadre && contenu?.nom === "desactiver" && <Desactiver key={fenetre.numero} {...cadre} />}
      {cadre && contenu?.nom === "codes" && <NouveauxCodes key={fenetre.numero} {...cadre} />}
      {cadre && contenu?.nom === "lier" && <Lier key={fenetre.numero} {...cadre} service={contenu.service} />}
      {cadre && contenu?.nom === "supprimer" && <Supprimer key={fenetre.numero} {...cadre} />}
    </Page>
  );
}

export function Bloc({ titre, children }: { titre: string; children: ReactNode }) {
  return (
    <LayerCard>
      <LayerCard.Secondary className="flex min-h-[48px] items-center py-3"><h2 className="m-0 text-sm font-medium text-kumo-subtle">{titre}</h2></LayerCard.Secondary>
      <LayerCard.Primary className="gap-0 divide-y divide-kumo-hairline p-0">{children}</LayerCard.Primary>
    </LayerCard>
  );
}

/** Ces envois mènent à un autre site, qui renvoie ensuite ici : ce sont des formulaires du navigateur. */
function Identite({ csrf, compte, identite, lier }: { csrf: string; compte: Compte; identite: NonNullable<Compte["identity"]>; lier: (service: Service) => void }) {
  const services: Service[] = [
    ...identite.providers.map(({ name, label }) => ({ chemin: `/account/identity/link/${encodeURIComponent(name)}`, label })),
    ...(identite.proxy_enabled ? [{ chemin: "/account/identity/proxy", label: t("l’identité du proxy", "the proxy identity") }] : []),
  ];
  const bouton = "max-sm:w-full max-sm:justify-center";
  return (
    <Bloc titre={t("Fournisseurs d’identité", "Identity providers")}>
      {identite.provider && (
        <Ligne
          titre={t(`Session ouverte avec ${identite.provider}`, `Signed in with ${identite.provider}`)}
          texte={
            identite.confirmed
              ? t("Identité confirmée pour une modification.", "Identity confirmed for one change.")
              : identite.local_enabled
                ? t("Avant une modification, confirmez votre identité ou saisissez vos identifiants locaux.", "Before a change, confirm your identity or enter your local credentials.")
                : t("Avant une modification, confirmez votre identité.", "Before a change, confirm your identity.")
          }
        >
          {identite.can_confirm && (
            <form method="post" action="/account/identity/confirm" className="max-sm:w-full">
              <input type="hidden" name="csrf" value={csrf} />
              <Button type="submit" className={bouton}>{t("Confirmer mon identité", "Confirm my identity")}</Button>
            </form>
          )}
        </Ligne>
      )}
      {compte.can_submit_change &&
        services.map((service) => (
          <Ligne key={service.chemin} titre={t(`Lier ${service.label}`, `Link ${service.label}`)} texte={t("Pour ouvrir ce compte avec cette identité.", "To sign in to this account with that identity.")}>
            <Button className={bouton} aria-label={t(`Lier ${service.label}`, `Link ${service.label}`)} onClick={() => lier(service)}>{t("Lier…", "Link…")}</Button>
          </Ligne>
        ))}
      {identite.public_origin && (
        <Ligne titre={t("Liaisons", "Links")} texte={t("Elles se gèrent depuis l’adresse publique du contrôleur.", "They are managed from the controller’s public address.")}>
          <LinkButton href={`${identite.public_origin}/login`} variant="secondary" className={bouton}>{t("Ouvrir l’adresse publique", "Open the public address")}</LinkButton>
        </Ligne>
      )}
    </Bloc>
  );
}

/* ------------------------------------------------------------------------ Fenêtres */

export interface PropsFenetre {
  etat: Etat;
  compte: Compte;
  ouvert: boolean;
  fermer: () => void;
  /** Une fois la fenêtre disparue : son contenu quitte la mémoire. */
  oublier: () => void;
}

/** Un champ du formulaire attendu par le contrôleur, sous le même nom. */
interface Champ {
  nom: "current" | "password" | "confirmation" | "code";
  libelle: string;
  aide?: string;
  saisie: "current-password" | "new-password" | "one-time-code";
  /** Le code de l’application, et pas un code de secours. */
  chiffres?: boolean;
}

/** Ce que le contrôleur demande avant un changement sensible. */
export const preuve = ({ require_local_proof, recovery }: Compte): Champ[] =>
  require_local_proof
    ? [
        { nom: "password", libelle: t("Mot de passe actuel", "Current password"), saisie: "current-password" },
        ...(recovery ? [{ nom: "code", libelle: t("Code du second facteur", "Second factor code"), aide: t("Celui de l’application, ou un code de secours.", "From the app, or a recovery code."), saisie: "one-time-code" } as const] : []),
      ]
    : [];

interface PropsFormulaire<T> extends PropsFenetre {
  chemin: string;
  champs: Champ[];
  titre: string;
  texte?: string;
  action: string;
  danger?: boolean;
  children?: ReactNode;
  /** Reçoit la réponse du contrôleur. Absent, le navigateur envoie lui-même le formulaire et quitte la console. */
  accepte?: (reponse: T) => void;
}

export function Formulaire<T = Reponse>({ etat, ouvert, fermer, oublier, chemin, champs, titre, texte, action, danger, children, accepte }: PropsFormulaire<T>) {
  // Deux fenêtres se croisent quand l’une se ferme et que l’autre s’ouvre : avec un nom commun, le bouton enverrait l’ancienne.
  const formulaire = useId();
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const [vides, setVides] = useState<string[]>([]);
  const envoyer = async (e: FormEvent<HTMLFormElement>) => {
    const saisie = Object.fromEntries(new FormData(e.currentTarget)) as Record<string, string>;
    const manquants = champs.filter(({ nom }) => !saisie[nom]).map(({ nom }) => nom);
    if (accepte || manquants.length > 0) e.preventDefault();
    setVides(manquants);
    if (manquants.length > 0) return;
    setEnCours(true);
    if (!accepte) return;
    setRefus(null);
    try {
      accepte(await soumettre<T>(chemin, saisie));
    } catch (erreur) {
      setRefus((erreur as Error).message);
    }
    setEnCours(false);
  };
  return (
    <LayerDialog.Root open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()} onOpenChangeComplete={(o) => !o && oublier()}>
      <LayerDialog.Content size="sm">
        <LayerDialog.Title>{titre}</LayerDialog.Title>
        {texte && <LayerDialog.Description>{texte}</LayerDialog.Description>}
        <LayerDialog.Body>
          <form id={formulaire} method="post" action={chemin} noValidate className="flex flex-col gap-5" onSubmit={(e) => void envoyer(e)}>
            <input type="hidden" name="csrf" value={etat.csrf} />
            {refus && <Message ton="error" texte={refus} />}
            {children}
            {champs.map(({ nom, libelle, aide, saisie, chiffres }) => (
              <Input
                key={nom}
                name={nom}
                label={libelle}
                type={nom === "code" ? "text" : "password"}
                autoComplete={saisie}
                autoCapitalize="none"
                spellCheck={false}
                {...(nom === "code" ? { maxLength: chiffres ? 6 : 10 } : {})}
                {...(chiffres ? { size: "lg", inputMode: "numeric", placeholder: "000000", className: "font-mono text-lg! tracking-[0.16em]" } : {})}
                {...(vides.includes(nom) ? { error: t("Ce champ est obligatoire.", "This field is required.") } : aide ? { description: aide } : {})}
              />
            ))}
          </form>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={t("Annuler", "Cancel")}>
          <LayerDialog.Action type="submit" form={formulaire} loading={enCours} {...(danger ? { variant: "destructive" as const } : {})}>{action}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}

/** Referme la fenêtre après un changement, et le dit. */
export const conclure = (fermer: () => void) => ({ message }: Reponse) => {
  annoncer(message);
  fermer();
  void relire();
};

function ChangerMotDePasse(props: PropsFenetre) {
  const { require_local_proof, minimum_password_length: minimum } = props.compte;
  return (
    <Formulaire
      {...props}
      chemin="/account/password"
      titre={t("Changer le mot de passe", "Change password")}
      texte={t("Vos autres appareils connectés seront déconnectés.", "Other devices signed in to your account will be signed out.")}
      action={t("Changer le mot de passe", "Change password")}
      champs={[
        ...(require_local_proof ? [{ nom: "current", libelle: t("Mot de passe actuel", "Current password"), saisie: "current-password" } as const] : []),
        { nom: "password", libelle: t("Nouveau mot de passe", "New password"), aide: t(`${minimum} caractères au minimum.`, `At least ${minimum} characters.`), saisie: "new-password" },
        { nom: "confirmation", libelle: t("Confirmer le nouveau mot de passe", "Confirm your new password"), saisie: "new-password" },
      ]}
      accepte={conclure(props.fermer)}
    />
  );
}

function Desactiver(props: PropsFenetre) {
  return (
    <Formulaire
      {...props}
      danger
      chemin="/account/totp/disable"
      titre={t("Désactiver le second facteur ?", "Disable the second factor?")}
      texte={t("Le mot de passe suffira pour ouvrir ce compte. Les codes de secours seront effacés.", "The password alone will open this account. The recovery codes will be erased.")}
      action={t("Désactiver", "Disable")}
      champs={preuve(props.compte)}
      accepte={conclure(props.fermer)}
    />
  );
}

function Supprimer(props: PropsFenetre) {
  const nombre = props.etat.displays.length;
  return (
    <Formulaire
      {...props}
      danger
      chemin="/account/delete"
      titre={t("Supprimer ce compte ?", "Delete this account?")}
      texte={t("Cette suppression est définitive.", "This deletion is permanent.")}
      action={t("Supprimer définitivement", "Delete permanently")}
      champs={preuve(props.compte)}
      accepte={() => window.location.replace("/login")}
    >
      <p className="m-0 text-base text-pretty text-kumo-default">
        <span className="font-medium break-all">{props.etat.email}</span>
        {nombre > 0
          ? t(` et ses écrans (${nombre}) seront supprimés. Pour réutiliser ces écrans, il faudra les ajouter de nouveau depuis un autre compte.`, ` and its displays (${nombre}) will be deleted. To use these displays again, you will have to add them from another account.`)
          : t(" sera supprimé. Ce compte n’a aucun écran.", " will be deleted. This account has no displays.")}
      </p>
    </Formulaire>
  );
}

function Lier({ service, ...props }: PropsFenetre & { service: Service }) {
  return (
    <Formulaire
      {...props}
      chemin={service.chemin}
      titre={t(`Lier ${service.label} ?`, `Link ${service.label}?`)}
      texte={t("Vous quittez la console, puis vous y revenez une fois la liaison faite.", "You will leave the console, then come back to it once linked.")}
      action={t("Continuer", "Continue")}
      champs={preuve(props.compte)}
    />
  );
}

interface ReponseCodes extends Reponse {
  /** `null` quand la liste a expiré avant d’être lue. */
  codes: string[] | null;
}

function NouveauxCodes(props: PropsFenetre) {
  const [reponse, setReponse] = useState<ReponseCodes | null>(null);
  if (reponse) return <Codes {...props} titre={t("Vos nouveaux codes de secours", "Your new recovery codes")} reponse={reponse} />;
  return (
    <Formulaire<ReponseCodes>
      {...props}
      chemin="/account/recovery-codes"
      titre={t("Générer de nouveaux codes de secours ?", "Generate new recovery codes?")}
      texte={t("Les anciens codes ne fonctionneront plus.", "The previous codes will stop working.")}
      action={t("Générer les codes", "Generate the codes")}
      champs={preuve(props.compte)}
      accepte={(recue) => {
        setReponse(recue);
        void relire();
      }}
    />
  );
}

function Activer({ installation, ...props }: PropsFenetre & { installation: Installation }) {
  const [reponse, setReponse] = useState<ReponseCodes | null>(null);
  if (reponse) return <Codes {...props} titre={t("Second facteur activé", "Second factor enabled")} reponse={reponse} />;
  return (
    <Formulaire<ReponseCodes>
      {...props}
      chemin="/account/totp/enable"
      titre={t("Activer le second facteur", "Enable the second factor")}
      texte={t("Scannez ce QR code avec votre application d’authentification. Vos autres appareils seront déconnectés.", "Scan this QR code with your authenticator app. Your other devices will be signed out.")}
      action={t("Activer", "Enable")}
      champs={[{ nom: "code", libelle: t("Code affiché par l’application", "Code shown by the app"), saisie: "one-time-code", chiffres: true }]}
      accepte={(recue) => {
        setReponse(recue);
        void relire();
      }}
    >
      <div className="flex flex-wrap items-center gap-5">
        <img src={installation.qr} alt={t("QR code à scanner avec l’application d’authentification", "QR code to scan with your authenticator app")} width={168} height={168} className="rounded-xl bg-white p-2 ring ring-kumo-line" />
        <div className="min-w-0 flex-1 basis-44 text-sm text-kumo-subtle">
          {t("Impossible de scanner ? Saisissez cette clé dans l’application :", "Unable to scan? Enter this key in the app:")}
          <div className="mt-1.5 text-base break-all text-kumo-default"><Copiable valeur={installation.secret} montre={parQuatre(installation.secret)} /></div>
        </div>
      </div>
    </Formulaire>
  );
}

function Codes({ etat, ouvert, fermer, oublier, titre, reponse: { codes, message } }: PropsFenetre & { titre: string; reponse: ReponseCodes }) {
  const [copie, setCopie] = useState(false);
  const liste = `${t("Codes de secours", "Recovery codes")} TWT Cast, ${etat.email}\n\n${codes?.join("\n")}\n`;
  const telecharger = () => {
    const adresse = URL.createObjectURL(new Blob([liste], { type: "text/plain" }));
    const ancre = document.createElement("a");
    ancre.href = adresse;
    ancre.download = t("codes-de-secours-twt-cast.txt", "twt-cast-recovery-codes.txt");
    ancre.click();
    URL.revokeObjectURL(adresse);
  };
  const bouton = "max-sm:h-11 max-sm:flex-1 max-sm:justify-center";
  return (
    // Un clic à côté ne doit pas faire perdre une liste qui ne sera plus montrée.
    <LayerDialog.Root open={ouvert} disablePointerDismissal onOpenChange={(o) => !o && fermer()} onOpenChangeComplete={(o) => !o && oublier()}>
      <LayerDialog.Content size="sm">
        <LayerDialog.Title>{titre}</LayerDialog.Title>
        <LayerDialog.Description>{t("Chaque code permet une connexion si vous n’avez plus votre téléphone.", "Each code lets you sign in once if you no longer have your phone.")}</LayerDialog.Description>
        <LayerDialog.Body>
          <div className="flex flex-col gap-5">
            <Message ton="alert" texte={message} />
            {codes && (
              <>
                <ul className="m-0 grid list-none grid-cols-2 gap-x-6 gap-y-2.5 rounded-xl bg-kumo-canvas p-4 font-mono text-base text-kumo-default ring ring-kumo-line">
                  {codes.map((code) => <li key={code}>{code}</li>)}
                </ul>
                <div className="flex flex-wrap gap-2.5">
                  <Button size="sm" className={bouton} icon={copie ? CheckIcon : CopyIcon} onClick={() => void navigator.clipboard.writeText(liste).then(() => setCopie(true))}>{copie ? t("Copiés", "Copied") : t("Copier", "Copy")}</Button>
                  <Button size="sm" className={bouton} icon={DownloadSimpleIcon} onClick={telecharger}>{t("Télécharger", "Download")}</Button>
                </div>
              </>
            )}
          </div>
        </LayerDialog.Body>
        <LayerDialog.Actions>
          <LayerDialog.Action onClick={fermer}>{codes ? t("J’ai rangé mes codes", "I have saved my codes") : t("Compris", "Got it")}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}
