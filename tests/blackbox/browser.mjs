// SPDX-License-Identifier: AGPL-3.0-only

import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

/** Rend de quoi ouvrir un navigateur neuf, sans session : un par appareil. */
export async function startBrowser(t, port) {
  const home = await mkdtemp(join(tmpdir(), "twt-cast-browser-"));
  const browser = await chromium.launch({
    executablePath: "/usr/bin/chromium",
    args: [`--host-resolver-rules=MAP *.example.test 127.0.0.1:${port}`],
    env: { ...process.env, HOME: home },
  });
  t.after(async () => {
    await browser.close();
    await rm(home, { recursive: true, force: true });
  });
  return async (viewport = { width: 1280, height: 800 }, locale = "fr-FR") => {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, locale, viewport });
    context.setDefaultTimeout(15_000);
    return context.newPage();
  };
}
