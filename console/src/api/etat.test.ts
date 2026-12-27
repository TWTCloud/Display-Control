// SPDX-License-Identifier: AGPL-3.0-only
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { chargerEtat, dernierScan, lireAncre, surveiller } from "./etat.ts";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

test("relit l’état tant que l’onglet est visible, et une seule fois à la fois", async () => {
  const page = Object.assign(new EventTarget(), { hidden: false });
  const montrer = (visible: boolean) => {
    page.hidden = !visible;
    page.dispatchEvent(new Event("visibilitychange"));
  };
  const relecture = vi.fn(async () => {});
  surveiller(page, relecture);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(relecture).toHaveBeenCalledTimes(2);

  montrer(false);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(relecture).toHaveBeenCalledTimes(2);

  montrer(true);
  expect(relecture).toHaveBeenCalledTimes(3);
  montrer(false);
  montrer(true);
  await vi.advanceTimersByTimeAsync(5_000);
  expect(relecture).toHaveBeenCalledTimes(5);
});

test("un QR code mène à la page qui reçoit son code, sans le mettre dans l’adresse", async () => {
  vi.useRealTimers();
  const replace = vi.fn();
  vi.stubGlobal("window", { location: { replace } });
  const scanned = { kind: "remote", code: "ABCD2345" };
  vi.stubGlobal("fetch", async () => Response.json({ language: "fr", message: null, scanned }));
  await chargerEtat();
  expect(replace).toHaveBeenCalledWith("#/ajouter/distant/qr");
  expect(dernierScan()).toEqual(scanned);
});

test("le code qu’un lecteur web met dans l’ancre est repris, une page de la console ne l’est pas", async () => {
  vi.useRealTimers();
  const replace = vi.fn();
  vi.stubGlobal("window", { location: { replace, hash: "#abcd2345" } });
  vi.stubGlobal("fetch", async () => Response.json({ language: "fr", message: null, scanned: null }));
  await chargerEtat();
  expect(replace).toHaveBeenCalledWith("#/ajouter/navigateur/qr");
  expect(dernierScan()).toEqual({ kind: "web", code: "ABCD2345", name: "" });
  for (const ancre of ["", "#/compte", "#/ajouter", "#ABCD234", "#ABCDEFGL"]) expect(lireAncre(ancre)).toBeNull();
});
