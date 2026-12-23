// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react";

/** Navigation par ancre : `#/compte` donne `["compte"]`. */
export const analyser = (ancre: string): string[] => ancre.replace(/^#/, "").split("/").filter(Boolean);

function abonner(prevenir: () => void) {
  window.addEventListener("hashchange", prevenir);
  return () => window.removeEventListener("hashchange", prevenir);
}

export const useSegments = (): string[] => analyser(useSyncExternalStore(abonner, () => window.location.hash));

export const lien = (chemin: string): string => `#${chemin}`;
