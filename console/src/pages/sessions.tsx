// SPDX-License-Identifier: AGPL-3.0-only
/** Les sessions ouvertes du compte : l’appareil, la dernière activité, et de quoi les fermer. */
import { Badge, Button, Loader } from "@cloudflare/kumo";
import { useEffect, useState } from "react";
import { SessionTerminee, lire } from "../api/client.ts";
import type { Compte, Etat } from "../api/etat.ts";
import { Ligne, Message } from "../composants.tsx";
import { t } from "../langue.ts";
import { Bloc, Formulaire, conclure, preuve } from "./compte.tsx";

/** Écrit par `describe`, dans `rust/src/web/account_sessions.rs`. */
export interface SessionOuverte {
  /** Désigne la session, sans permettre de l’ouvrir. */
  reference: string;
  /** Vides quand le navigateur n’a rien annoncé de connu. */
  browser: string;
  system: string;
  /** À la minute près. */
  idle_seconds: number;
  /** Celle de cette page. */
  current: boolean;
}

export type Lecture = { phase: "attente" } | { phase: "pret"; sessions: SessionOuverte[] } | { phase: "echec"; message: string };

interface Fenetre {
  /** `null` : toutes les autres. */
  session: SessionOuverte | null;
  ouvert: boolean;
  numero: number;
}

export const nomAppareil = ({ browser, system }: SessionOuverte): string =>
  browser && system ? t(`${browser} sur ${system}`, `${browser} on ${system}`) : browser || system || t("Appareil inconnu", "Unknown device");

export function activite(secondes: number): string {
  if (secondes < 120) return t("Active à l’instant", "Active just now");
  const [unite, duree]: [Intl.RelativeTimeFormatUnit, number] = secondes < 3600 ? ["minute", 60] : secondes < 86_400 ? ["hour", 3600] : ["day", 86_400];
  const ecart = new Intl.RelativeTimeFormat(t("fr", "en")).format(-Math.floor(secondes / duree), unite);
  return t(`Dernière activité ${ecart}`, `Last active ${ecart}`);
}

async function lireSessions(): Promise<Lecture> {
  try {
    const { sessions } = await lire<{ sessions: SessionOuverte[] }>("/app/api/sessions");
    return { phase: "pret", sessions };
  } catch (erreur) {
    // La page de connexion est en route : l’attente reste affichée jusqu’à elle.
    return erreur instanceof SessionTerminee ? { phase: "attente" } : { phase: "echec", message: (erreur as Error).message };
  }
}

export function SessionsOuvertes({ etat, compte }: { etat: Etat; compte: Compte }) {
  const [lecture, setLecture] = useState<Lecture>({ phase: "attente" });
  const [fenetre, setFenetre] = useState<Fenetre | null>(null);
  const charger = () => void lireSessions().then(setLecture);
  // La liste n’est que sur le contrôleur, et rien d’autre que l’affichage du bloc ne la demande : aucun geste à qui confier la lecture.
  useEffect(charger, []);
  const ouvrir = (session: SessionOuverte | null) => setFenetre((f) => ({ session, ouvert: true, numero: (f?.numero ?? 0) + 1 }));
  const fermer = () => {
    setFenetre((f) => f && { ...f, ouvert: false });
    // Même après un refus : la session a pu se fermer d’elle-même.
    charger();
  };
  const session = fenetre?.session;
  return (
    <>
      <ListeSessions
        lecture={lecture}
        modifiable={compte.can_submit_change}
        reessayer={() => {
          setLecture({ phase: "attente" });
          charger();
        }}
        choisir={ouvrir}
      />
      {fenetre && (
        <Formulaire
          key={fenetre.numero}
          etat={etat}
          compte={compte}
          ouvert={fenetre.ouvert}
          fermer={fermer}
          oublier={() => setFenetre(null)}
          danger
          chemin={session ? "/app/api/sessions/close" : "/app/api/sessions/close-others"}
          titre={session ? t("Fermer cette session ?", "Close this session?") : t("Fermer toutes les autres sessions ?", "Close all other sessions?")}
          texte={
            session
              ? t(`${nomAppareil(session)} : il faudra s’y reconnecter pour ouvrir ce compte.`, `${nomAppareil(session)}: signing in again will be required to open this account.`)
              : t("Vos autres appareils seront déconnectés. Celui-ci reste connecté.", "Your other devices will be signed out. This one stays signed in.")
          }
          action={session ? t("Fermer la session", "Close the session") : t("Fermer les autres sessions", "Close the other sessions")}
          champs={preuve(compte)}
          accepte={conclure(fermer)}
        >
          {session && <input type="hidden" name="session" value={session.reference} />}
        </Formulaire>
      )}
    </>
  );
}

export function ListeSessions({ lecture, modifiable, reessayer, choisir }: { lecture: Lecture; modifiable: boolean; reessayer: () => void; choisir: (session: SessionOuverte | null) => void }) {
  const bouton = "max-sm:w-full max-sm:justify-center";
  return (
    <Bloc titre={t("Sessions ouvertes", "Open sessions")}>
      {lecture.phase === "attente" && (
        <div role="status" className="flex items-center gap-2.5 px-4 py-4 text-sm text-kumo-subtle">
          <Loader size={16} aria-hidden="true" />
          {t("Lecture des sessions…", "Loading sessions…")}
        </div>
      )}
      {lecture.phase === "echec" && (
        <div className="px-4 py-4">
          <Message
            ton="error"
            titre={t("Les sessions n’ont pas pu être lues", "The sessions could not be loaded")}
            texte={lecture.message}
            action={<Button size="sm" variant="secondary" className="max-sm:h-11" onClick={reessayer}>{t("Réessayer", "Try again")}</Button>}
          />
        </div>
      )}
      {lecture.phase === "pret" &&
        lecture.sessions.map((session) => {
          const nom = nomAppareil(session);
          return (
            <Ligne
              key={session.reference}
              titre={
                <span className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
                  {nom}
                  {session.current && <Badge variant="success" appearance="dot">{t("Cette session", "This session")}</Badge>}
                </span>
              }
              texte={activite(session.idle_seconds)}
            >
              {!session.current && modifiable && <Button className={bouton} aria-label={t(`Fermer la session : ${nom}`, `Close the session: ${nom}`)} onClick={() => choisir(session)}>{t("Fermer…", "Close…")}</Button>}
            </Ligne>
          );
        })}
      {lecture.phase === "pret" &&
        (lecture.sessions.some(({ current }) => !current) ? (
          <Ligne
            titre={t("Toutes les autres sessions", "All other sessions")}
            texte={modifiable ? t("Seul cet appareil restera connecté.", "Only this device will stay signed in.") : t("Pour fermer une session, confirmez d’abord votre identité.", "To close a session, confirm your identity first.")}
          >
            {modifiable && <Button variant="secondary-destructive" className={bouton} onClick={() => choisir(null)}>{t("Tout fermer…", "Close all…")}</Button>}
          </Ligne>
        ) : (
          <p className="m-0 px-4 py-4 text-sm text-pretty text-kumo-subtle">{t("Aucun autre appareil n’est connecté à ce compte.", "No other device is signed in to this account.")}</p>
        ))}
    </Bloc>
  );
}
