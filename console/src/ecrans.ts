// SPDX-License-Identifier: AGPL-3.0-only

/** Un écran tel que le contrôleur le décrit : `describe_display`, dans `rust/src/controller/dashboard_ui.rs`. */
export interface Ecran {
  id: string;
  label: string;
  output: string;
  transport: "lan" | "remote" | "web";
  kind: string;
  agent_url: string;
  status: { code: "restore" | "offline" | "waiting" | "off" | "on" | "error" | "online"; label: string; detail: string };
  link: string;
  render: string | null;
  refresh_result: string | null;
  /** Vide quand aucune page n’a été choisie. */
  url: string;
  /** Vide aussi pour une ressource partagée, dont l’adresse n’est pas montrée. */
  input_url: string;
  restore_pending: boolean;
  navigate: boolean;
  refresh: boolean;
  refresh_disabled: boolean;
  power: { value: "on" | "off"; label: string } | null;
  update_channel: "stable" | "test" | null;
  revoke: { question: string; effect: string } | null;
}

export type Ton = "success" | "error" | "warning" | "neutral";

/** `on` n’est pas vert : c’est la dernière commande d’un écran que le contrôleur ne surveille pas. */
const TONS: Record<Ecran["status"]["code"], Ton> = {
  restore: "warning",
  offline: "error",
  waiting: "neutral",
  off: "neutral",
  on: "neutral",
  error: "warning",
  online: "success",
};

export const tonDe = (ecran: Ecran): Ton => TONS[ecran.status.code];

export const aVerifier = (ecran: Ecran): boolean => ["error", "warning"].includes(tonDe(ecran));

export const trier = (ecrans: readonly Ecran[]): Ecran[] => ecrans.toSorted((a, b) => Number(aVerifier(b)) - Number(aVerifier(a)));

const simplifier = (texte: string) =>
  texte
    .toLowerCase()
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replaceAll("’", "'");

/** Chaque mot cherché doit se trouver quelque part, sans tenir compte des accents. */
export const correspond = (texte: string, recherche: string): boolean => {
  const contenu = simplifier(texte);
  return simplifier(recherche)
    .split(/\s+/)
    .every((mot) => contenu.includes(mot));
};

export const motsDe = (e: Ecran): string => `${e.label} ${e.url} ${e.kind} ${e.status.label} ${e.agent_url}`;

/** « menu.example.com » devient « https://menu.example.com ». Le reste est laissé tel quel. */
export const completer = (saisie: string): string => {
  const adresse = saisie.trim();
  return !adresse || /^[a-z][a-z0-9+.-]*:(?!\d)/i.test(adresse) ? adresse : `https://${adresse}`;
};

/** « mon écran », une fois complété, passerait pour une adresse. Chrome l’accepte aussi, en écrivant l’espace « %20 » dans le nom d’hôte. */
export const estAdresse = (adresse: string): boolean => URL.canParse(adresse) && !new URL(adresse).hostname.includes("%");

/** L’adresse vient parfois de l’agent, qui peut annoncer n’importe quel protocole : seule une page web s’ouvre d’un clic. */
export const estPageWeb = (adresse: string): boolean => /^https?:\/\//i.test(adresse);

export const adresseCourte = (adresse: string): string => adresse.replace(/^https?:\/\//, "").replace(/\/$/, "");

export const cheminEcran = (ecran: Ecran): string => `/ecrans/${encodeURIComponent(ecran.id)}`;
