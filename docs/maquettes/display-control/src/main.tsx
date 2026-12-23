import { KumoLocaleProvider, Toasty, TooltipProvider } from "@cloudflare/kumo";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app.tsx";
import { messages } from "./magasin.ts";
import "./theme.css";

document.documentElement.lang = "fr";

// Kumo mesure l’onglet actif une seule fois : avant l’arrivée de la police, son repère serait décalé.
await document.fonts.load('1em "Hanken Grotesk"');

const racine = document.getElementById("root");
if (racine)
  createRoot(racine).render(
    <StrictMode>
      <KumoLocaleProvider translations={{ layerDialog: { close: "Fermer", cancel: "Annuler" }, breadcrumbs: { label: "Fil d’Ariane", copy: "Copier", copyTooltip: "Copier" }, label: { optional: "facultatif", tooltip: "Aide" } }}>
        <TooltipProvider>
          <Toasty toastManager={messages}>
            <App />
          </Toasty>
        </TooltipProvider>
      </KumoLocaleProvider>
    </StrictMode>,
  );
