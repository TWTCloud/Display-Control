// SPDX-License-Identifier: AGPL-3.0-only
/// <reference types="vitest/config" />
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  base: "/app/",
  plugins: [react(), tailwindcss()],
  // La politique de contenu du serveur refuse les ressources en `data:`.
  build: { assetsInlineLimit: 0 },
  test: { environment: "node" },
});
