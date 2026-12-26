// SPDX-License-Identifier: AGPL-3.0-only
import { renderToStaticMarkup } from "react-dom/server";
import { expect, test } from "vitest";
import type { Ecran } from "../ecrans.ts";
import { Fiche } from "./fiche.tsx";

const ecran = (adresse: string): Ecran => ({
  id: "1",
  label: "Hall",
  output: "HDMI-1",
  transport: "lan",
  kind: "Écran du réseau local",
  agent_url: "https://192.0.2.11:8765",
  status: { code: "on", label: "", detail: "" },
  link: "",
  render: null,
  refresh_result: null,
  url: adresse,
  input_url: adresse,
  restore_pending: false,
  navigate: true,
  refresh: false,
  refresh_disabled: false,
  power: null,
  update_channel: null,
  revoke: null,
});

test("seule une page web annoncée par l’agent devient un lien, l’adresse reste lisible", () => {
  for (const adresse of ["https://menu.example.com/a", "HTTP://192.0.2.10/"]) {
    expect(renderToStaticMarkup(<Fiche e={ecran(adresse)} />)).toContain(`href="${adresse}"`);
  }
  for (const adresse of ["vscode://file/a", "javascript:alert(1)", " https://menu.example.com/", "file:///a", "//menu.example.com"]) {
    const page = renderToStaticMarkup(<Fiche e={ecran(adresse)} />);
    expect(page).not.toContain(`href="${adresse}"`);
    expect(page).toContain(`>${adresse}</span>`);
  }
});
