// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test, vi } from "vitest";
import { ErreurApi, SessionTerminee, lire, type Navigateur } from "./client.ts";

const avec = (reponse: Response | Error) => {
  const appels: RequestInit[] = [];
  const quitter = vi.fn();
  const navigateur: Navigateur = {
    fetch: async (_, options) => {
      appels.push(options ?? {});
      if (reponse instanceof Error) throw reponse;
      return reponse;
    },
    quitter,
  };
  return { navigateur, appels, quitter };
};

test("demande du JSON et rend le corps", async () => {
  const { navigateur, appels } = avec(Response.json({ version: "1.2.3" }));
  await expect(lire("/app/api/state", navigateur)).resolves.toEqual({ version: "1.2.3" });
  expect(appels[0]).toMatchObject({ cache: "no-store", redirect: "manual", headers: { Accept: "application/json" } });
});

test("retourne à la connexion quand la session est finie", async () => {
  const { navigateur, quitter } = avec(Response.json({ error: "login_required" }, { status: 401 }));
  await expect(lire("/app/api/state", navigateur)).rejects.toBeInstanceOf(SessionTerminee);
  expect(quitter).toHaveBeenCalledWith("/login");
});

test("reste sur la page quand un mot de passe est refusé", async () => {
  const { navigateur, quitter } = avec(Response.json({ error: "incorrect_credentials", message: "Mot de passe ou code incorrect." }, { status: 401 }));
  await expect(lire("/app/api/state", navigateur)).rejects.toMatchObject({ statut: 401, code: "incorrect_credentials" });
  expect(quitter).not.toHaveBeenCalled();
});

test("garde le statut, le code et le message du contrôleur", async () => {
  const { navigateur } = avec(Response.json({ error: "not_found", message: "Introuvable." }, { status: 404 }));
  await expect(lire("/app/api/state", navigateur)).rejects.toMatchObject({ statut: 404, code: "not_found", message: "Introuvable." });
});

test("n’affiche ni page HTML ni détail réseau", async () => {
  const html = avec(new Response("<h1>Bad gateway</h1>", { status: 502 }));
  await expect(lire("/app/api/state", html.navigateur)).rejects.toMatchObject({ statut: 502, message: "Le contrôleur a renvoyé une réponse illisible." });
  const coupure = avec(new TypeError("Failed to fetch"));
  const erreur = await lire("/app/api/state", coupure.navigateur).catch((e: unknown) => e);
  expect(erreur).toBeInstanceOf(ErreurApi);
  expect(erreur).toMatchObject({ message: "Le contrôleur ne répond pas.", statut: undefined });
});
