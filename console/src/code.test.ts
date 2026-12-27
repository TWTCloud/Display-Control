// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "vitest";
import { montrerCode, nettoyerCode } from "./code.ts";

test("ne garde d’un code recopié que ce que le contrôleur attend", () => {
  expect(nettoyerCode(" 123 456 789", "chiffres")).toBe("123456");
  expect(nettoyerCode("abcd-efgh", "lettres")).toBe("ABCDEFGH");
  expect(nettoyerCode("ABCD 2345 X", "lettres")).toBe("ABCD2345");
});

test("montre un code en deux groupes, et laisse effacer l’espace", () => {
  expect(montrerCode("123456", "chiffres")).toBe("123456");
  expect(montrerCode("ABCD", "lettres")).toBe("ABCD");
  expect(montrerCode("ABCDE", "lettres")).toBe("ABCD E");
  expect(montrerCode(nettoyerCode("ABCD ", "lettres"), "lettres")).toBe("ABCD");
});
