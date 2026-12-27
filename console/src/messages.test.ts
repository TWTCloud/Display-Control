// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test, vi } from "vitest";
import { traduireFermeture } from "./messages.ts";

test("le bouton d’un message se lit en français", () => {
  const setAttribute = vi.fn();
  const querySelector = vi.fn(() => ({ setAttribute }));
  traduireFermeture({ closest: () => ({ querySelector }) } as unknown as Element);
  expect(querySelector).toHaveBeenCalledWith("[aria-label=Close]");
  expect(setAttribute).toHaveBeenCalledWith("aria-label", "Fermer");
  expect(() => traduireFermeture(null)).not.toThrow();
});
