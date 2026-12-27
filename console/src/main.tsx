// SPDX-License-Identifier: AGPL-3.0-only
// Kumo embarque sa propre copie de Base UI : seul son CSPProvider partage le même contexte.
import { CSPProvider } from "@cloudflare/kumo/primitives/csp-provider";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { chargerEtat, surveiller } from "./api/etat.ts";
import { App } from "./app.tsx";
import { choisirLangue, deviner } from "./langue.ts";
import { demarrerTheme } from "./theme.ts";
import "./theme.css";

demarrerTheme();
choisirLangue(deviner(navigator.languages));
void chargerEtat();
surveiller();

const racine = document.getElementById("root");
if (racine)
  createRoot(racine).render(
    <StrictMode>
      {/* La politique de contenu refuse tout élément <style> écrit par la page : sa règle est dans theme.css. */}
      <CSPProvider disableStyleElements>
        <App />
      </CSPProvider>
    </StrictMode>,
  );
