// SPDX-License-Identifier: AGPL-3.0-only
import { createKumoToastManager } from "@cloudflare/kumo";
import { createElement } from "react";
import { t } from "./langue.ts";

export const messages = createKumoToastManager();

/** Kumo écrit « Close » en dur sur le bouton du message, sans réglage pour le traduire : le titre, posé à côté, le corrige. */
export function traduireFermeture(titre: Element | null) {
  titre?.closest("[data-kumo-part=surface]")?.querySelector("[aria-label=Close]")?.setAttribute("aria-label", t("Fermer", "Close"));
}

export const annoncer = (texte: string) => {
  // Les messages du contrôleur ont une espace ordinaire après « : la ligne s’y couperait.
  const title = createElement("span", { ref: traduireFermeture }, texte.replaceAll("« ", "«\u00a0"));
  messages.add({ title, variant: "success", timeout: 6000 });
};
