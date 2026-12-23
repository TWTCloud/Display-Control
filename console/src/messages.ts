// SPDX-License-Identifier: AGPL-3.0-only
import { createKumoToastManager } from "@cloudflare/kumo";

export const messages = createKumoToastManager();

export const annoncer = (texte: string) => {
  // Les messages du contrôleur ont une espace ordinaire après « : la ligne s’y couperait.
  messages.add({ title: texte.replaceAll("« ", "«\u00a0"), variant: "success", timeout: 6000 });
};
