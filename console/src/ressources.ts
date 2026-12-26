// SPDX-License-Identifier: AGPL-3.0-only

/** Les ressources partagées, telles que le contrôleur les décrit : `RelaySection`, dans `rust/src/relay/dashboard_ui.rs`. */
export interface Partage {
  owners: Proprietaire[];
  /** Les écrans qui peuvent afficher une ressource. */
  eligible: Beneficiaire[];
}

export interface Proprietaire {
  /** `null` quand l’agent n’a pas de nom. */
  label: string | null;
  status: { code: "offline" | "ready" | "unsupported"; label: string };
  resources: Ressource[];
}

export interface Beneficiaire {
  id: string;
  label: string;
}

export interface Ressource {
  /** `/relay/<identifiant>`, que suit l’action. */
  action: string;
  label: string;
  /** Ce qui est approuvé : le contrôleur refuse l’activation si la définition a changé depuis. */
  digest: string;
  status: { code: "enabled" | "changed" | "pending"; label: string };
  identifier: string;
  scheme: string;
  host: string;
  port: string;
  start: string;
  paths: string;
  methods: string;
  networks: string;
  allow_loopback: boolean;
  tls_pinned: boolean;
  broader_networks: boolean;
  grants: Beneficiaire[];
}

const PORTS: Record<string, string> = { http: "80", https: "443" };

export const adresseDe = ({ scheme, host, port, start }: Ressource): string => `${scheme}://${host}${PORTS[scheme] === port ? "" : `:${port}`}${start}`;

export const cheminRessource = (ressource: Ressource): string => ressource.action.replace("/relay/", "/ressources/");

export const trouverRessource = ({ owners }: Partage, segments: string[]) =>
  owners.flatMap((proprietaire) => proprietaire.resources.map((ressource) => ({ proprietaire, ressource }))).find(({ ressource }) => cheminRessource(ressource) === `/${segments.join("/")}`);
