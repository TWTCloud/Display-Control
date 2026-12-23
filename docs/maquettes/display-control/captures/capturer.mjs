/**
 * Captures de la maquette, en WebP.
 *
 *   npm run build && npm run captures                    → toutes, dans captures/
 *   npm run captures -- --seulement=3 --sortie=/tmp/x    → les scénarios dont l’id commence par 3, ailleurs
 *   npm run captures -- --paralleles=1                   → une page à la fois, sur une machine chargée
 *
 * Demande Google Chrome installé ; aucun navigateur n’est téléchargé.
 */
import { mkdir, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromium } from "playwright-core";
import { SCENARIOS } from "./scenarios.mjs";

const ici = dirname(fileURLToPath(import.meta.url));
const options = Object.fromEntries(process.argv.slice(2).map((a) => a.replace(/^--/, "").split(/=(.*)/s)));
const base = pathToFileURL(resolve(ici, "../maquette.html")).href;
const sortie = resolve(options.sortie ?? ici);
const choisis = SCENARIOS.filter((s) => !options.seulement || options.seulement.split(",").some((d) => s.id.startsWith(d)));

const HAUTEURS = { 1440: 900, 390: 844 };
const MODES = { clair: "light", sombre: "dark" };

/** Les commandes en pointillés marquées « Maquette » ne font pas partie du produit. */
const retirerOutils = () => document.querySelectorAll("[data-maquette]").forEach((e) => { e.style.display = "none"; });

const debordement = () => {
  const zone = document.getElementById("contenu");
  const defile = zone && getComputedStyle(zone).overflowY !== "visible" ? zone : zone?.closest(".overflow-y-auto");
  return defile ? defile.scrollHeight - defile.clientHeight : 0;
};

/** Un indicateur de chargement pris à un angle différent ferait changer l’image d’une passe à l’autre. */
const figer = () => {
  for (const dessin of document.querySelectorAll("svg")) {
    dessin.pauseAnimations?.();
    dessin.setCurrentTime?.(0.3);
  }
  for (const animation of document.getAnimations()) {
    if (animation.effect?.getComputedTiming().endTime === Infinity) animation.pause();
    else animation.finish();
  }
};

/** Playwright n’écrit pas de WebP : la conversion passe par une page vide, sans outil à installer. */
const enWebp = async (atelier, png) =>
  Buffer.from(
    await atelier.evaluate(async (donnees) => {
      const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${donnees}`)).blob());
      const toile = new OffscreenCanvas(image.width, image.height);
      toile.getContext("2d").drawImage(image, 0, 0);
      const webp = await toile.convertToBlob({ type: "image/webp", quality: 0.82 });
      return new Promise((rendre) => {
        const lecteur = new FileReader();
        lecteur.onload = () => rendre(lecteur.result.split(",")[1]);
        lecteur.readAsDataURL(webp);
      });
    }, png.toString("base64")),
    "base64",
  );

async function capturer(navigateur, atelier, scenario, largeur, mode) {
  const hauteur = HAUTEURS[largeur];
  const contexte = await navigateur.newContext({ viewport: { width: largeur, height: hauteur }, colorScheme: MODES[mode], locale: "fr-FR", timezoneId: "Europe/Paris", reducedMotion: "reduce" });
  try {
    const page = await contexte.newPage();
    page.setDefaultTimeout(60000);
    const erreurs = [];
    page.on("pageerror", (e) => erreurs.push(e.message));
    page.on("console", (m) => m.type() === "error" && erreurs.push(m.text()));
    await page.goto(`${base}#${scenario.route}`);
    await page.locator("#contenu").waitFor({ state: "attached" });
    await page.evaluate(() => document.fonts.ready);
    if (scenario.gestes) await scenario.gestes(page);
    await page.waitForTimeout(400);
    await page.evaluate(retirerOutils);
    if (scenario.entier) {
      const trop = await page.evaluate(debordement);
      if (trop > 0) await page.setViewportSize({ width: largeur, height: hauteur + trop });
      await page.waitForTimeout(150);
    }
    await page.mouse.move(0, 0);
    await page.evaluate(figer);
    await writeFile(join(sortie, `${scenario.id}--${largeur}-${mode}.webp`), await enWebp(atelier, await page.screenshot()));
    if (erreurs.length) throw new Error(`erreur dans la page : ${erreurs.join(" ; ")}`);
  } finally {
    await contexte.close();
  }
}

const variantes = (s) => (s.largeurs ?? [1440, 390]).flatMap((l) => (s.modes ?? Object.keys(MODES)).map((m) => [l, m]));

function index() {
  const cellule = (s, l, m) => (variantes(s).some(([a, b]) => a === l && b === m) ? `[voir](${s.id}--${l}-${m}.webp)` : "");
  return `# Captures

Écrit par \`capturer.mjs\` : ne pas modifier à la main. Les gestes de chaque scénario sont dans [\`scenarios.mjs\`](scenarios.mjs).
Les données sont fictives. Les boutons « Maquette » sont masqués.

\`\`\`bash
npm ci && npm run build && npm run captures
\`\`\`

| Écran | Adresse dans la maquette | 1440 clair | 1440 sombre | 390 clair | 390 sombre |
| --- | --- | --- | --- | --- | --- |
${SCENARIOS.map((s) => `| ${s.titre} | \`#${s.route}\`${s.gestes ? " + gestes" : ""} | ${cellule(s, 1440, "clair")} | ${cellule(s, 1440, "sombre")} | ${cellule(s, 390, "clair")} | ${cellule(s, 390, "sombre")} |`).join("\n")}
`;
}

await mkdir(sortie, { recursive: true });
const navigateur = await chromium.launch({ channel: "chrome", timeout: 120000 });
const atelier = await navigateur.newPage();
const echecs = [];
let faites = 0;
const file = choisis.flatMap((s) => variantes(s).map(([l, m]) => [s, l, m]));
try {
  await Promise.all(Array.from({ length: Number(options.paralleles ?? 4) }, async () => {
    for (let tache = file.shift(); tache; tache = file.shift()) {
      const [s, l, m] = tache;
      try {
        await capturer(navigateur, atelier, s, l, m);
        faites += 1;
      } catch (e) {
        echecs.push(`${s.id} ${l} ${m} : ${e.message.split("\n").slice(0, 3).join(" ")}`);
      }
    }
  }));
} finally {
  await navigateur.close();
}
if (!options.seulement && !options.sortie) await writeFile(join(sortie, "README.md"), index());
console.log(`${faites} captures, ${echecs.length} échecs`);
if (echecs.length) {
  console.log(echecs.join("\n"));
  process.exitCode = 1;
}
