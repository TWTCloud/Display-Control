// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react";
import type { PageEnregistree } from "../calendrier.ts";
import type { Ecran } from "../ecrans.ts";
import type { JetonApi } from "../jetons.ts";
import { choisirLangue, type Langue } from "../langue.ts";
import { annoncer } from "../messages.ts";
import type { Partage } from "../ressources.ts";
import { remplacer } from "../route.ts";
import { SessionTerminee, envoyer, lire, type Reponse } from "./client.ts";
import { relireProgrammes } from "./programmes.ts";

/** Réponse de `GET /app/api/state`, écrite par `rust/src/web/console.rs`. */
export interface Etat {
  csrf: string;
  language: Langue;
  version: string;
  /** Le code source de cette version précise. */
  source_url: string;
  /** Faux quand le contrôleur n’a qu’un mot de passe partagé. */
  accounts: boolean;
  email: string | null;
  controller: {
    url: string;
    fingerprint: string;
    /** Où se connecte un écran distant : l’adresse publique, ou celle du réseau local quand `public` est faux. */
    remote_url: string;
    public: boolean;
    reader_url: string | null;
  };
  features: { reader: boolean; relay: boolean; local_pairing: boolean };
  /** Laissé par le dernier formulaire d’une page du contrôleur, rendu une seule fois. */
  message: string | null;
  /** Ce qu’un QR code a apporté, rendu une seule fois. */
  scanned: Scan | null;
  displays: Ecran[];
  quota: { caption: string | null; notices: string[] };
  /** `null` quand le contrôleur ne cherche pas les écrans du réseau local. */
  discovered: Detecte[] | null;
  /** `null` avec un mot de passe partagé. */
  account: Compte | null;
  /** `null` quand le relais n’est pas configuré. */
  relay: Partage | null;
  /** Par ordre alphabétique. */
  saved_pages: PageEnregistree[];
}

/** Écrit par `describe`, dans `rust/src/web/account.rs`. Aucun secret : il est relu en continu. */
export interface Compte {
  password_managed: boolean;
  config_managed: boolean;
  minimum_password_length: number;
  /** `null` quand le second facteur est désactivé. */
  recovery: { low: boolean; text: string } | null;
  /** `null` quand le contrôleur ne connaît que les comptes locaux. */
  identity: {
    /** Le service qui a ouvert cette session. */
    provider: string | null;
    can_confirm: boolean;
    confirmed: boolean;
    local_enabled: boolean;
    proxy_enabled: boolean;
    providers: { name: string; label: string }[];
    /** L’adresse où gérer les liaisons, quand la console est ouverte par une autre. */
    public_origin: string | null;
  } | null;
  /** Faux juste après une confirmation d’identité : elle remplace alors le mot de passe et le code. */
  require_local_proof: boolean;
  can_submit_change: boolean;
  can_start_totp: boolean;
  /** Du plus récent au plus ancien. Le jeton lui-même n’y est jamais. */
  api_tokens: JetonApi[];
}

export interface Detecte {
  service: string;
  label: string;
  agent_url: string;
  /** Déjà relié à un contrôleur, celui-ci ou un autre. */
  paired: boolean;
}

/** Écrit par `Arrival::describe`, dans `rust/src/web/dashboard.rs`, et par `take_pending`, dans `reader_claim.rs`. */
export type Scan =
  | { kind: "lan"; agent_url: string; agent_fingerprint: string; display_id: string; code: string }
  | { kind: "remote"; code: string }
  | { kind: "web"; code: string; name: string };

/** Où mène chaque QR code. L’adresse dit seulement quelle page le reçoit : le code n’y est jamais. */
const ARRIVEES: Record<Scan["kind"], string> = { lan: "/ajouter/adresse/qr", remote: "/ajouter/distant/qr", web: "/ajouter/navigateur/qr" };

/** Le QR code d’un lecteur ouvre `/claim#ABCD2345` : le contrôleur renvoie ici sans avoir vu le code. */
export const lireAncre = (ancre: string): Scan | null => (/^#[2-9A-HJKMNP-Z]{8}$/i.test(ancre) ? { kind: "web", code: ancre.slice(1).toUpperCase(), name: "" } : null);

let scan: Scan | null = null;
/** Ce que le QR code a apporté à l’ouverture : les relectures de l’état ne le rendent plus. */
export const dernierScan = (): Scan | null => scan;

export const aAppairer = (etat: Etat): Detecte[] => (etat.discovered ?? []).filter((d) => !d.paired);

export type Chargement =
  | { phase: "attente" }
  /** `coupure` dit pourquoi la dernière relecture a échoué : l’état affiché est alors celui d’avant. */
  | { phase: "pret"; etat: Etat; coupure: string | null }
  | { phase: "echec"; message: string };

let chargement: Chargement = { phase: "attente" };
const abonnes = new Set<() => void>();
let derniereLecture = 0;

function publier(suivant: Chargement) {
  chargement = suivant;
  abonnes.forEach((prevenir) => prevenir());
}

export async function chargerEtat() {
  publier({ phase: "attente" });
  try {
    const etat = await lire<Etat>("/app/api/state");
    choisirLangue(etat.language);
    const arrivee = etat.scanned ?? lireAncre(window.location.hash);
    if (arrivee) {
      scan = arrivee;
      remplacer(ARRIVEES[arrivee.kind]);
    }
    publier({ phase: "pret", etat, coupure: null });
    if (etat.message) annoncer(etat.message);
  } catch (erreur) {
    if (!(erreur instanceof SessionTerminee)) publier({ phase: "echec", message: (erreur as Error).message });
  }
}

/** Relit l’état sans repasser par « attente » : ce qui est affiché et ce qui est saisi restent en place. */
export async function relire() {
  if (chargement.phase !== "pret") return;
  const lecture = ++derniereLecture;
  let suivant: Chargement;
  try {
    suivant = { phase: "pret", etat: await lire<Etat>("/app/api/state?background=true"), coupure: null };
  } catch (erreur) {
    if (erreur instanceof SessionTerminee) return;
    suivant = { ...chargement, coupure: (erreur as Error).message };
  }
  // Une réponse partie avant une commande ne doit pas effacer celle qui la suit.
  if (lecture !== derniereLecture || JSON.stringify(suivant) === JSON.stringify(chargement)) return;
  choisirLangue(suivant.etat.language);
  publier(suivant);
}

const INTERVALLE = 5000;

/** Relit l’état tant que l’onglet est visible, et aussitôt qu’il le redevient. */
export function surveiller(page: Pick<Document, "hidden" | "addEventListener"> = document, relecture = relire) {
  let minuterie: ReturnType<typeof setTimeout> | undefined;
  const programmer = () => {
    clearTimeout(minuterie);
    if (!page.hidden) minuterie = setTimeout(tour, INTERVALLE);
  };
  const tour = () => void relecture().then(programmer);
  page.addEventListener("visibilitychange", () => {
    clearTimeout(minuterie);
    if (!page.hidden) tour();
  });
  programmer();
}

/** Envoie un formulaire de la session. Rejette avec la raison du refus. */
export async function soumettre<T = Reponse>(chemin: string, champs: Record<string, string> = {}): Promise<T> {
  const csrf = chargement.phase === "pret" ? chargement.etat.csrf : "";
  try {
    return await envoyer<T>(chemin, { csrf, ...champs });
  } catch (erreur) {
    // L’écran a pu changer, ou le jeton du formulaire être remplacé dans un autre onglet.
    if (!(erreur instanceof SessionTerminee)) void relire();
    throw erreur;
  }
}

export const commander = (ecran: Ecran, action: "url" | "reset" | "refresh" | "power" | "update-channel" | "revoke", value = "") =>
  executer(`/displays/${encodeURIComponent(ecran.id)}/${action}`, { value });

/** Rend la raison du refus, ou `null` quand le contrôleur a accepté. */
export async function executer(chemin: string, champs: Record<string, string> = {}): Promise<string | null> {
  try {
    const { message } = await soumettre(chemin, champs);
    annoncer(message);
    void relire();
    relireProgrammes();
    return null;
  } catch (erreur) {
    return (erreur as Error).message;
  }
}

/** Rend l’identifiant de l’écran appairé, une fois qu’il est dans l’état. */
export async function appairer(chemin: string, champs: Record<string, string>): Promise<{ id: string; message: string }> {
  const { message, place } = await soumettre(chemin, champs);
  await relire();
  return { id: place.replace("display:", ""), message };
}

export const useChargement = (): Chargement =>
  useSyncExternalStore(
    (prevenir) => {
      abonnes.add(prevenir);
      return () => abonnes.delete(prevenir);
    },
    () => chargement,
  );
