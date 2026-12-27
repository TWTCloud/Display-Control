// SPDX-License-Identifier: AGPL-3.0-only
import { afterEach, expect, test } from "vitest";
import { choisirLangue, deviner, t } from "./langue.ts";

afterEach(() => choisirLangue("fr"));

test("retient la première langue connue, le français sinon", () => {
  expect(deviner(["de-CH", "en-GB", "fr"])).toBe("en");
  expect(deviner(["fr-CA", "en"])).toBe("fr");
  expect(deviner(["de"])).toBe("fr");
  expect(deviner([])).toBe("fr");
});

test("suit la langue choisie", () => {
  expect(t("Écrans", "Displays")).toBe("Écrans");
  choisirLangue("en");
  expect(t("Écrans", "Displays")).toBe("Displays");
});

test("un guillemet ne reste jamais seul en bout de ligne", () => {
  choisirLangue("fr");
  expect(t("Vers « Salle ».", "To “Salle”.")).toBe("Vers «\u00a0Salle\u00a0».");
});
