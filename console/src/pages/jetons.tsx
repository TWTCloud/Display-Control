// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Les jetons d’API personnels, dans la page du compte.
 *
 * Un jeton n’est montré qu’à sa création : il ne vit que dans l’état de la fenêtre qui le montre.
 */
import { Badge, Button, Input, LayerDialog } from "@cloudflare/kumo";
import { useEffect, useState } from "react";
import { flushSync } from "react-dom";
import type { Reponse } from "../api/client.ts";
import { relire, type Compte, type Etat } from "../api/etat.ts";
import { Commande, Ligne, Message } from "../composants.tsx";
import { aujourdhui, decrire, estExpire, finDeJournee, type JetonApi } from "../jetons.ts";
import { t } from "../langue.ts";
import { Bloc, Formulaire, conclure, preuve, type PropsFenetre } from "./compte.tsx";

interface Fenetre {
  /** `null` pour en créer un. */
  aRevoquer: JetonApi | null;
  ouvert: boolean;
  numero: number;
}

export function Jetons({ etat, compte }: { etat: Etat; compte: Compte }) {
  const [fenetre, setFenetre] = useState<Fenetre | null>(null);
  const ouvrir = (aRevoquer: JetonApi | null) => setFenetre((f) => ({ aRevoquer, ouvert: true, numero: (f?.numero ?? 0) + 1 }));
  // Écoute du navigateur, sans équivalent dans React : il peut garder la page quittée en mémoire, avec le jeton montré.
  useEffect(() => {
    const oublier = () => flushSync(() => setFenetre(null));
    window.addEventListener("pagehide", oublier);
    return () => window.removeEventListener("pagehide", oublier);
  }, []);
  const cadre = fenetre && {
    etat,
    compte,
    ouvert: fenetre.ouvert,
    fermer: () => setFenetre((f) => f && { ...f, ouvert: false }),
    oublier: () => setFenetre(null),
  };
  const bouton = "max-sm:w-full max-sm:justify-center";
  return (
    <Bloc titre={t("Jetons d’API", "API tokens")}>
      <Ligne
        titre={t("Piloter vos écrans depuis un programme", "Control your displays from a program")}
        texte={
          compte.can_submit_change
            ? t("Un jeton agit en votre nom sur vos écrans. Il ne donne accès ni à ce compte, ni à ses jetons.", "A token acts on your displays on your behalf. It gives no access to this account or its tokens.")
            : t("Confirmez d’abord votre identité.", "Confirm your identity first.")
        }
      >
        {compte.can_submit_change && <Button className={bouton} onClick={() => ouvrir(null)}>{t("Créer un jeton", "Create a token")}</Button>}
      </Ligne>
      {compte.api_tokens.map((jeton) => (
        <Ligne
          key={jeton.id}
          titre={
            <span className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
              <span className="min-w-0 break-words">{jeton.name}</span>
              {estExpire(jeton) && <Badge variant="neutral" appearance="dot">{t("Expiré", "Expired")}</Badge>}
            </span>
          }
          texte={decrire(jeton)}
        >
          {compte.can_submit_change && (
            <Button variant="secondary-destructive" className={bouton} aria-label={t(`Révoquer ${jeton.name}`, `Revoke ${jeton.name}`)} onClick={() => ouvrir(jeton)}>{t("Révoquer…", "Revoke…")}</Button>
          )}
        </Ligne>
      ))}
      {cadre && (fenetre.aRevoquer ? <Revoquer key={fenetre.numero} {...cadre} jeton={fenetre.aRevoquer} /> : <Creer key={fenetre.numero} {...cadre} />)}
    </Bloc>
  );
}

function Revoquer({ jeton, ...props }: PropsFenetre & { jeton: JetonApi }) {
  return (
    <Formulaire
      {...props}
      danger
      chemin="/account/api-tokens/revoke"
      titre={t(`Révoquer « ${jeton.name} » ?`, `Revoke “${jeton.name}”?`)}
      texte={t("Les programmes qui l’utilisent n’auront plus accès à vos écrans.", "Programs that use it will no longer have access to your displays.")}
      action={t("Révoquer", "Revoke")}
      champs={preuve(props.compte)}
      accepte={conclure(props.fermer)}
    >
      <input type="hidden" name="id" value={jeton.id} />
    </Formulaire>
  );
}

interface ReponseJeton extends Reponse {
  token: string;
}

function Creer(props: PropsFenetre) {
  const [fin, setFin] = useState("");
  const [reponse, setReponse] = useState<ReponseJeton | null>(null);
  if (reponse) return <NouveauJeton {...props} reponse={reponse} />;
  return (
    <Formulaire<ReponseJeton>
      {...props}
      chemin="/account/api-tokens"
      titre={t("Créer un jeton d’API", "Create an API token")}
      texte={t("Il ne sera montré qu’une fois, à la fin de cette étape.", "It will only be shown once, at the end of this step.")}
      action={t("Créer le jeton", "Create the token")}
      champs={preuve(props.compte)}
      accepte={(recue) => {
        setReponse(recue);
        void relire();
      }}
    >
      <Input name="name" label={t("Nom", "Name")} description={t("Pour le reconnaître dans la liste.", "To recognise it in the list.")} maxLength={80} autoComplete="off" />
      <Input type="date" label={t("Date de fin (facultative)", "End date (optional)")} description={t("Sans date, il reste valable jusqu’à sa révocation.", "Without a date, it stays valid until you revoke it.")} min={aujourdhui()} value={fin} onChange={(e) => setFin(e.target.value)} />
      <input type="hidden" name="expires_at" value={finDeJournee(fin)} />
    </Formulaire>
  );
}

function NouveauJeton({ ouvert, fermer, oublier, reponse: { token, message } }: PropsFenetre & { reponse: ReponseJeton }) {
  return (
    // Un clic à côté ne doit pas faire perdre un jeton qui ne sera plus montré.
    <LayerDialog.Root open={ouvert} disablePointerDismissal onOpenChange={(o) => !o && fermer()} onOpenChangeComplete={(o) => !o && oublier()}>
      <LayerDialog.Content size="sm">
        <LayerDialog.Title>{t("Votre nouveau jeton", "Your new token")}</LayerDialog.Title>
        <LayerDialog.Description>{t("Le programme le présente dans l’en-tête « Authorization: Bearer ».", "The program presents it in the “Authorization: Bearer” header.")}</LayerDialog.Description>
        <LayerDialog.Body>
          <div className="flex flex-col gap-5">
            <Message ton="alert" texte={message} />
            <Commande texte={token} action={t("Copier le jeton", "Copy the token")} />
          </div>
        </LayerDialog.Body>
        <LayerDialog.Actions>
          <LayerDialog.Action onClick={fermer}>{t("J’ai rangé mon jeton", "I have saved my token")}</LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Root>
  );
}
