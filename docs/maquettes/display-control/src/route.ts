/** Navigation par ancre : `#/ecrans/boutique?mode=sombre&montrer=vide`. */
import { useSyncExternalStore } from "react";

export interface Route {
  chemin: string;
  segments: string[];
  parametres: URLSearchParams;
}

let brut = "";
let courante: Route = lire();

function lire(): Route {
  const ancre = typeof window === "undefined" ? "" : window.location.hash;
  brut = ancre;
  const [chemin = "/", requete = ""] = ancre.replace(/^#/, "").split("?");
  const propre = `/${chemin.split("/").filter(Boolean).join("/")}`;
  return {
    chemin: propre,
    segments: propre.split("/").filter(Boolean).map(decodeURIComponent),
    parametres: new URLSearchParams(requete),
  };
}

function abonner(prevenir: () => void) {
  window.addEventListener("hashchange", prevenir);
  return () => window.removeEventListener("hashchange", prevenir);
}

function instantane(): Route {
  if (window.location.hash !== brut) courante = lire();
  return courante;
}

export const useRoute = (): Route => useSyncExternalStore(abonner, instantane);

export const lien = (chemin: string): string => `#${chemin}`;

export const aller = (chemin: string): void => {
  window.location.hash = chemin;
};

export const remplacer = (chemin: string): void => {
  window.history.replaceState(null, "", `#${chemin}`);
  window.dispatchEvent(new HashChangeEvent("hashchange"));
};
