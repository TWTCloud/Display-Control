/** Données fictives. Chaque champ correspond à une information que le contrôleur possède déjà. */

export const CONTROLEUR = {
  adresse: "https://display.example.com",
  empreinte: "3f1c9a7e5b2d4860c1e7f93ab5d2046e8fa1b7c36d5e9042f7ab1c8d3e60594b",
  version: "0.1.0-dev",
};
export const LECTEUR = "https://lecteur.example.com";
export const COURRIEL = "alex@example.com";
/** Service de connexion externe, tel que son libellé est réglé sur le contrôleur. */
export const FOURNISSEUR = "Connexion entreprise";

/** Comment le contrôleur joint l’écran : il l’appelle (local), ou l’écran l’appelle (distant, navigateur). */
export type Voie = "local" | "distant" | "navigateur";

/** Ce que l’écran dit de la page. Seules les pages prévues pour confirment leur affichage. */
export type Rendu = "inconnu" | "chargement" | "confirme" | "erreur";

export type Contenu = { type: "adresse"; adresse: string } | { type: "ressource"; id: string };

export interface Ecran {
  id: string;
  nom: string;
  voie: Voie;
  /** Machine qui pilote l’écran : deux sorties d’une même machine partagent l’agent. */
  machine?: string;
  sortie?: string;
  adresseAgent?: string;
  empreinteAgent?: string;
  navigateur?: string;
  contenu: Contenu | null;
  allume: boolean;
  /** Absent pour un écran du réseau local : le contrôleur ne le surveille pas. */
  horsLigneDepuis?: string | null;
  rendu: Rendu;
  /** L’écran n’a pas encore appliqué le dernier réglage. */
  enAttente?: boolean;
  aReassocier?: boolean;
  canal?: "stable" | "test";
  /** Résultat du dernier rafraîchissement demandé. */
  rafraichissement?: "attente" | "confirme" | "echec" | "expire";
}

const adresse = (a: string): Contenu => ({ type: "adresse", adresse: a });
const EMPREINTE_ACCUEIL = "b81f4c02d9e6a573f0c4182b7de95a60134cf8ab29e07d5563fa1be8c07d942e";

export const ECRANS: Ecran[] = [
  { id: "boutique", nom: "boutique · HDMI-1", voie: "distant", machine: "boutique", sortie: "HDMI-1", contenu: adresse("https://menu.example.com/midi"), allume: true, horsLigneDepuis: null, rendu: "confirme", canal: "stable" },
  { id: "atelier", nom: "atelier · HDMI-1", voie: "distant", machine: "atelier", sortie: "HDMI-1", contenu: adresse("https://consignes.example.com/semaine"), allume: false, horsLigneDepuis: null, rendu: "inconnu", canal: "stable" },
  { id: "entrepot", nom: "entrepot · HDMI-1", voie: "distant", machine: "entrepot", sortie: "HDMI-1", contenu: adresse("https://quais.example.com/arrivees"), allume: true, horsLigneDepuis: "12\u00a0min", rendu: "inconnu", enAttente: true, canal: "stable" },
  { id: "reunion", nom: "reunion · DP-1", voie: "distant", machine: "reunion", sortie: "DP-1", contenu: { type: "ressource", id: "suivi-production" }, allume: true, horsLigneDepuis: null, rendu: "inconnu", canal: "test" },
  { id: "accueil-1", nom: "accueil · HDMI-1", voie: "local", machine: "accueil", sortie: "HDMI-1", adresseAgent: "https://192.0.2.21:8781", empreinteAgent: EMPREINTE_ACCUEIL, contenu: adresse("https://bienvenue.example.com/"), allume: true, rendu: "inconnu", canal: "stable" },
  { id: "accueil-2", nom: "accueil · HDMI-2", voie: "local", machine: "accueil", sortie: "HDMI-2", adresseAgent: "https://192.0.2.21:8781", empreinteAgent: EMPREINTE_ACCUEIL, contenu: null, allume: true, rendu: "inconnu", canal: "stable" },
  { id: "tablette", nom: "Tablette de l’entrée", voie: "navigateur", navigateur: "Chrome", contenu: adresse("https://plan.example.com/rez-de-chaussee"), allume: true, horsLigneDepuis: null, rendu: "erreur" },
];

/** Écran que le contrôleur voit sur le réseau local, sans en avoir encore la main. */
export interface Detecte {
  id: string;
  nom: string;
  machine: string;
  sortie: string;
  adresse: string;
  dejaAppaire?: boolean;
}

export const DETECTES: Detecte[] = [
  { id: "comptoir-1", nom: "comptoir · HDMI-1", machine: "comptoir", sortie: "HDMI-1", adresse: "https://192.0.2.22:8781" },
  { id: "vitrine-1", nom: "vitrine · HDMI-1", machine: "vitrine", sortie: "HDMI-1", adresse: "https://192.0.2.23:8781", dejaAppaire: true },
];

/** Page d’un réseau privé, annoncée par l’agent de ce réseau. Elle se déclare sur sa machine, pas ici. */
export interface Ressource {
  id: string;
  nom: string;
  agent: string;
  schema: "http" | "https";
  hote: string;
  port: number;
  depart: string;
  chemins: string[];
  methodes: string[];
  boucle: boolean;
  empreinteTls: boolean;
  reseaux: string[];
  /** Réseaux hors des plages privées habituelles : le contrôleur les signale. */
  reseauxElargis?: string[];
  etat: "activee" | "a-approuver" | "modifiee";
}

export const RESSOURCES: Ressource[] = [
  { id: "suivi-production", nom: "Suivi de production", agent: "atelier", schema: "http", hote: "suivi.atelier.test", port: 8080, depart: "/ecran", chemins: ["/ecran", "/static"], methodes: ["GET", "HEAD"], boucle: false, empreinteTls: false, reseaux: ["192.168.40.0/24"], etat: "activee" },
  { id: "plan-equipes", nom: "Planning des équipes", agent: "atelier", schema: "https", hote: "planning.atelier.test", port: 443, depart: "/semaine", chemins: ["/semaine", "/assets"], methodes: ["GET", "HEAD"], boucle: false, empreinteTls: true, reseaux: ["192.168.40.0/24"], etat: "a-approuver" },
  { id: "stocks", nom: "Niveaux de stock", agent: "entrepot", schema: "http", hote: "stock.entrepot.test", port: 8090, depart: "/", chemins: ["/"], methodes: ["GET", "HEAD"], boucle: false, empreinteTls: false, reseaux: ["10.20.0.0/16", "198.51.100.0/24"], reseauxElargis: ["198.51.100.0/24"], etat: "modifiee" },
];

export const CODES_SECOURS = ["7KQ2-M9XD", "H4TB-W6PN", "Q8RC-3VJE", "Y5GF-X2MK", "B9ND-7HTA", "P3WQ-K6CR", "E7XM-4JYB", "T2VH-9DGF", "M6PA-R8QK", "C4JE-N5WT"];
export const CLE_SECOND_FACTEUR = "EXEM PLEE XEMP LEEX EMPL EEXE MPLE 2345";
