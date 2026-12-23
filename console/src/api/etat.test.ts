// SPDX-License-Identifier: AGPL-3.0-only
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { surveiller } from "./etat.ts";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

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
