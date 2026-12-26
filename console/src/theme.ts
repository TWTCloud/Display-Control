// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react";

export type ChoixTheme = "systeme" | "clair" | "sombre";

const CLE = "display-control-theme";
const prefereSombre = () => window.matchMedia("(prefers-color-scheme: dark)");
const abonnes = new Set<() => void>();
let choix: ChoixTheme = "systeme";

function appliquer() {
  const sombre = choix === "sombre" || (choix === "systeme" && prefereSombre().matches);
  document.documentElement.dataset.mode = sombre ? "dark" : "light";
}

export function demarrerTheme() {
  try {
    const garde = localStorage.getItem(CLE);
    if (garde === "clair" || garde === "sombre") choix = garde;
  } catch {
    // Stockage refusé par le navigateur : le thème suit l’ordinateur.
  }
  appliquer();
  prefereSombre().addEventListener("change", appliquer);
}

export function choisirTheme(theme: ChoixTheme) {
  choix = theme;
  try {
    localStorage.setItem(CLE, theme);
  } catch {
    // Le choix vaut alors pour cette visite seulement.
  }
  appliquer();
  abonnes.forEach((prevenir) => prevenir());
}

export const useTheme = (): ChoixTheme =>
  useSyncExternalStore(
    (prevenir) => {
      abonnes.add(prevenir);
      return () => abonnes.delete(prevenir);
    },
    () => choix,
  );
