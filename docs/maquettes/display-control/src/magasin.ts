/**
 * État de la maquette, en mémoire : recharger la page remet les données d’exemple.
 * Aucun appel réseau. Les délais imitent ceux du contrôleur.
 */
import { createKumoToastManager } from "@cloudflare/kumo";
import { useSyncExternalStore } from "react";
import {
  DETECTES, ECRANS, RESSOURCES,
  type Contenu, type Detecte, type Ecran, type Ressource,
} from "./donnees.ts";

export type ChoixTheme = "systeme" | "clair" | "sombre";

/** Situations affichables avec `?montrer=…` dans l’ancre. Voir la page « Plan de la maquette ». */
export type Situation =
  | "vide" | "chargement" | "panne" | "injoignable" | "limite" | "sans-local" | "restauration"
  | "detection-vide" | "detection-echec" | "code-refuse" | "sans-adresse-publique"
  | "sans-relais" | "sans-ressources" | "agent-hors-ligne"
  | "second-facteur" | "codes-bas" | "federe" | "gere" | "partage"
  | "refus" | "attente" | "fournisseurs-seuls" | "lien-expire" | "compte-cree" | "compte-supprime" | "mot-de-passe-change" | "non-lie"
  | "distant" | "renouvellement" | "reconnexion" | "essais";

export interface Compte {
  secondFacteur: boolean;
  codesRestants: number;
  fournisseurLie: boolean;
}

interface EtatMaquette {
  situations: Situation[];
  ecrans: Ecran[];
  detectes: Detecte[];
  ressources: Ressource[];
  /** Écrans autorisés à afficher une ressource : `ressource` → identifiants d’écrans. */
  acces: Record<string, string[]>;
  compte: Compte;
  theme: ChoixTheme;
  rechercheOuverte: boolean;
}

function depart(situations: Situation[]): Omit<EtatMaquette, "theme" | "rechercheOuverte"> {
  const a = (s: Situation) => situations.includes(s);
  const sansEcran = a("vide");
  let ecrans = sansEcran ? [] : ECRANS;
  if (a("sans-local")) ecrans = ecrans.filter((e) => e.voie !== "local");
  if (a("restauration")) ecrans = ecrans.map((e) => (e.voie === "navigateur" ? { ...e, aReassocier: true, horsLigneDepuis: "2\u00a0h", rendu: "inconnu" as const } : e));
  if (a("agent-hors-ligne")) ecrans = ecrans.map((e) => (e.machine === "atelier" ? { ...e, horsLigneDepuis: "4\u00a0min" } : e));
  const sansRessource = sansEcran || a("sans-ressources") || a("sans-relais");
  if (sansRessource) ecrans = ecrans.map((e) => (e.contenu?.type === "ressource" ? { ...e, contenu: { type: "adresse", adresse: "https://suivi.example.com/ecran" } } : e));
  return {
    situations,
    ecrans,
    detectes: a("sans-local") || a("detection-vide") || a("detection-echec") ? [] : DETECTES,
    ressources: sansRessource ? [] : RESSOURCES,
    acces: sansRessource ? {} : { "suivi-production": ["reunion"] },
    compte: { secondFacteur: a("second-facteur") || a("codes-bas"), codesRestants: a("codes-bas") ? 2 : 10, fournisseurLie: a("federe") },
  };
}

/* ------------------------------------------------------------------- Paramètres d’ancre */

const CLE_THEME = "display-control-maquette-theme";
const estTheme = (v: string | null): v is ChoixTheme => v === "systeme" || v === "clair" || v === "sombre";

function parametres() {
  return new URLSearchParams(window.location.hash.split("?")[1] ?? "");
}

function themeInitial(): ChoixTheme {
  const demande = parametres().get("mode");
  if (estTheme(demande)) return demande;
  try {
    const garde = localStorage.getItem(CLE_THEME);
    if (estTheme(garde)) return garde;
  } catch {
    /* Stockage refusé : on suit l’ordinateur. */
  }
  return "systeme";
}

const situationsDemandees = (): Situation[] | null => {
  const brut = parametres().get("montrer");
  if (brut === null) return null;
  return brut === "normal" ? [] : (brut.split(",").filter(Boolean) as Situation[]);
};

let etat: EtatMaquette = { ...depart(situationsDemandees() ?? []), theme: themeInitial(), rechercheOuverte: false };
const abonnes = new Set<() => void>();

export function modifier(changement: Partial<EtatMaquette> | ((e: EtatMaquette) => Partial<EtatMaquette>)) {
  etat = { ...etat, ...(typeof changement === "function" ? changement(etat) : changement) };
  abonnes.forEach((prevenir) => prevenir());
}

const abonner = (prevenir: () => void) => {
  abonnes.add(prevenir);
  return () => abonnes.delete(prevenir);
};
export const useMaquette = (): EtatMaquette => useSyncExternalStore(abonner, () => etat);
export const lireEtat = () => etat;
export const useSituation = (s: Situation): boolean => useMaquette().situations.includes(s);

/* ------------------------------------------------------------------------------ Thème */

const preference = window.matchMedia("(prefers-color-scheme: dark)");
function appliquerTheme() {
  const sombre = etat.theme === "sombre" || (etat.theme === "systeme" && preference.matches);
  document.documentElement.dataset.mode = sombre ? "dark" : "light";
}
export function choisirTheme(theme: ChoixTheme) {
  try {
    localStorage.setItem(CLE_THEME, theme);
  } catch {
    /* Le choix vaut alors pour cette visite seulement. */
  }
  modifier({ theme });
  appliquerTheme();
}
preference.addEventListener("change", appliquerTheme);
appliquerTheme();

// Une ancre avec `montrer` ou `mode` règle la maquette ; sans eux, la situation en cours reste en place.
let ancreLue = window.location.hash;
window.addEventListener("hashchange", () => {
  if (window.location.hash === ancreLue) return;
  ancreLue = window.location.hash;
  const situations = situationsDemandees();
  if (situations && situations.join() !== etat.situations.join()) modifier(depart(situations));
  const mode = parametres().get("mode");
  if (estTheme(mode) && mode !== etat.theme) {
    modifier({ theme: mode });
    appliquerTheme();
  }
});

/* --------------------------------------------------------------------------- Messages */

export const messages = createKumoToastManager();
export const annoncer = (titre: string, texte?: string, ton: "success" | "error" | "info" | "default" = "success") => {
  messages.add({ title: titre, ...(texte ? { description: texte } : {}), variant: ton, timeout: 6000 });
};

/* ---------------------------------------------------------------------------- Lecture */

export const attendre = (ms: number) => new Promise<void>((finir) => setTimeout(finir, ms));

export const trouverRessource = (id: string) => etat.ressources.find((r) => r.id === id);
export const enLigne = (e: Ecran) => e.voie !== "local" && !e.horsLigneDepuis;
export const horsLigne = (e: Ecran) => Boolean(e.horsLigneDepuis);
/** Seul un écran distant qui sait changer de page peut recevoir une ressource partagée. */
export const accepteRessource = (e: Ecran) => e.voie === "distant";
/** L’écran garde l’adresse d’une ressource désactivée ou retirée, mais elle ne s’ouvre plus. */
export const accesPerdu = (e: Ecran) => e.contenu?.type === "ressource" && !(etat.acces[e.contenu.id] ?? []).includes(e.id);
export const nomContenu = (c: Contenu | null): string =>
  c === null ? "Page de confirmation" : c.type === "adresse" ? c.adresse.replace(/^https?:\/\//, "").replace(/\/$/, "") : (trouverRessource(c.id)?.nom ?? "Ressource partagée");

/* ------------------------------------------------------------------ Commandes simulées */

export interface Echec {
  titre: string;
  texte: string;
}
const INJOIGNABLE: Echec = { titre: "Écran injoignable", texte: "Le contrôleur n’a pas pu joindre cet écran. Vérifiez qu’il est allumé et connecté au réseau, puis réessayez." };

export const majEcran = (id: string, changement: Partial<Ecran>) =>
  modifier((e) => ({ ecrans: e.ecrans.map((x) => (x.id === id ? { ...x, ...changement } : x)) }));

/** Un écran local répond tout de suite ou échoue ; les autres appliquent le réglage quand ils le reçoivent. */
async function commander(e: Ecran, changement: Partial<Ecran>, ensuite?: Partial<Ecran>): Promise<Echec | null> {
  if (e.voie === "local") {
    await attendre(1100);
    if (etat.situations.includes("injoignable")) return INJOIGNABLE;
    majEcran(e.id, changement);
    return null;
  }
  await attendre(350);
  majEcran(e.id, { ...changement, enAttente: true });
  if (horsLigne(e)) return null;
  void attendre(1700).then(async () => {
    majEcran(e.id, { enAttente: false, ...(ensuite ?? {}) });
    if (ensuite?.rendu === "chargement") {
      await attendre(1800);
      majEcran(e.id, { rendu: "inconnu" });
    }
  });
  return null;
}

export function afficher(e: Ecran, contenu: Contenu): Promise<Echec | null> {
  if (contenu.type === "ressource")
    modifier((x) => ({ acces: { ...x.acces, [contenu.id]: [...new Set([...(x.acces[contenu.id] ?? []), e.id])] } }));
  return commander(e, { contenu, rendu: "inconnu" }, { rendu: "chargement" });
}

export const alimenter = (e: Ecran, allume: boolean) => commander(e, { allume });

export async function rafraichir(e: Ecran): Promise<Echec | null> {
  if (e.voie === "local") return commander(e, {});
  majEcran(e.id, { rafraichissement: "attente" });
  await attendre(1500);
  majEcran(e.id, { rafraichissement: "confirme" });
  return null;
}

export async function changerCanal(e: Ecran, canal: "stable" | "test"): Promise<Echec | null> {
  await attendre(700);
  if (e.voie === "local" && etat.situations.includes("injoignable")) return INJOIGNABLE;
  majEcran(e.id, { canal });
  return null;
}

export async function dissocier(e: Ecran): Promise<Echec | null> {
  await attendre(900);
  if (e.voie === "local" && etat.situations.includes("injoignable")) return INJOIGNABLE;
  modifier((x) => ({
    ecrans: x.ecrans.filter((y) => y.id !== e.id),
    acces: Object.fromEntries(Object.entries(x.acces).map(([r, ids]) => [r, ids.filter((i) => i !== e.id)])),
  }));
  return null;
}

export function ajouterEcran(nouveau: Ecran) {
  modifier((e) => ({
    ecrans: [nouveau, ...e.ecrans.filter((x) => x.id !== nouveau.id)],
    detectes: e.detectes.filter((d) => d.id !== nouveau.id),
  }));
}

export const majRessource = (id: string, changement: Partial<Ressource>) =>
  modifier((e) => ({ ressources: e.ressources.map((r) => (r.id === id ? { ...r, ...changement } : r)) }));

export function retirerAcces(ressource: string, ecran: string) {
  modifier((e) => ({ acces: { ...e.acces, [ressource]: (e.acces[ressource] ?? []).filter((i) => i !== ecran) } }));
}

export const majCompte = (changement: Partial<Compte>) => modifier((e) => ({ compte: { ...e.compte, ...changement } }));
