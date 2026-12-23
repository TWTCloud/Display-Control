/** Visionneuse des pages de l’appareil : elles vivent dans `agent/`, en HTML et CSS seuls. */
import { Badge, Button, LinkButton, Tabs } from "@cloudflare/kumo";
import { ArrowsOutIcon, ArrowLeftIcon } from "@phosphor-icons/react";
import { useRef } from "react";
import appairage from "../../agent/appairage.html?raw";
import css from "../../agent/ecran.css?raw";
import etat from "../../agent/etat.html?raw";
import installation from "../../agent/installation.html?raw";
import lienAgent from "../../agent/lien.html?raw";
import pret from "../../agent/pret.html?raw";
import qrDistant from "../../agent/qr-distant.svg?raw";
import qrInstallation from "../../agent/qr-installation.svg?raw";
import qrLocal from "../../agent/qr-local.svg?raw";
import { useMaquette, type Situation } from "../magasin.ts";
import { Outils } from "../plan.tsx";
import { aller, lien } from "../route.ts";

const PAGES: Record<string, { titre: string; source: string; par: string; ou: string; telephone?: boolean }> = {
  installation: { titre: "Premier lancement", source: installation, par: "le contrôleur", ou: "sur l’écran de l’ordinateur du contrôleur, avant tout compte" },
  etat: { titre: "Connexion", source: etat, par: "l’agent", ou: "sur l’écran, tant que le contrôleur ne répond pas" },
  appairage: { titre: "Appairage", source: appairage, par: "l’agent", ou: "sur l’écran, tant qu’il n’est pas ajouté" },
  lien: { titre: "Après le QR code", source: lienAgent, par: "l’agent", ou: "sur le téléphone qui a scanné l’écran", telephone: true },
  pret: { titre: "Écran prêt", source: pret, par: "le contrôleur", ou: "sur l’écran ajouté, tant qu’aucune page n’est choisie" },
};

const enDonnees = (svg: string) => `data:image/svg+xml,${encodeURIComponent(svg)}`;

/** Les polices sont déjà dans la console : leurs règles sont reprises, pour ne pas embarquer les fichiers deux fois. */
const reglesDePolice = () => [...document.styleSheets].flatMap((feuille) => [...feuille.cssRules]).filter((regle) => regle instanceof CSSFontFaceRule).map((regle) => regle.cssText).join("\n");

/** Assemble la page comme le serveur le ferait : polices et styles inclus, et une seule des variantes. */
function assembler(source: string, situations: Situation[], sombre: boolean): string {
  const doc = new DOMParser().parseFromString(source, "text/html");
  const style = doc.createElement("style");
  style.textContent = css;
  doc.querySelector('link[rel="stylesheet"]')?.replaceWith(style);
  const polices = doc.createElement("style");
  polices.textContent = reglesDePolice();
  doc.head.prepend(polices);
  const correspond = (noeud: Element, attribut: string) => (noeud.getAttribute(attribut) ?? "").split(" ").some((s) => situations.includes(s as Situation));
  doc.querySelectorAll("[data-si]").forEach((n) => (correspond(n, "data-si") ? n.removeAttribute("hidden") : n.remove()));
  doc.querySelectorAll("[data-sauf]").forEach((n) => correspond(n, "data-sauf") && n.setAttribute("hidden", ""));
  for (const [nom, svg] of [["qr-local.svg", qrLocal], ["qr-distant.svg", qrDistant], ["qr-installation.svg", qrInstallation]] as const)
    doc.querySelectorAll(`img[src="${nom}"]`).forEach((n) => n.setAttribute("src", enDonnees(svg)));
  doc.documentElement.style.colorScheme = sombre ? "dark" : "light";
  return `<!doctype html>${doc.documentElement.outerHTML}`;
}

export function Appareil({ page }: { page: string }) {
  const { situations, theme } = useMaquette();
  const cadre = useRef<HTMLIFrameElement>(null);
  const p = PAGES[page] ?? (PAGES.appairage as (typeof PAGES)[string]);
  const sombre = theme === "sombre" || (theme === "systeme" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  const [largeur, hauteur] = p.telephone ? [390, 700] : [1920, 1080];

  // L’échelle dépend de la place disponible, que seul le navigateur connaît.
  const mettreAEchelle = (boite: HTMLDivElement | null) => {
    if (!boite) return;
    const observateur = new ResizeObserver(() => boite.style.setProperty("--echelle", String(Math.min(1, boite.clientWidth / largeur))));
    observateur.observe(boite);
    return () => observateur.disconnect();
  };

  return (
    <div className="flex h-dvh flex-col overflow-x-clip overflow-y-auto bg-kumo-canvas">
      <header className="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-3 border-b border-kumo-hairline bg-kumo-base px-4 py-3 md:px-7">
        <LinkButton href={lien("/plan")} variant="ghost" size="sm" className="-ml-2 max-sm:h-11"><ArrowLeftIcon size={14} />Plan de la maquette</LinkButton>
        <div className="flex min-w-0 max-w-full overflow-x-auto max-lg:order-last max-lg:w-full">
          <Tabs variant="segmented" value={page in PAGES ? page : "appairage"} onValueChange={(v) => aller(`/appareil/${String(v)}?montrer=normal`)} tabs={Object.entries(PAGES).map(([value, { titre }]) => ({ value, label: titre }))} />
        </div>
        {!p.telephone && <Button size="sm" variant="secondary" icon={ArrowsOutIcon} className="ml-auto max-sm:h-11" onClick={() => void cadre.current?.requestFullscreen?.()}>Plein écran</Button>}
      </header>
      <main id="contenu" className="mx-auto flex w-full max-w-[1280px] flex-1 flex-col gap-4 px-4 py-6 md:px-7">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2 text-base text-kumo-subtle">
          <Badge variant="outline">Rendue par le serveur, sans React</Badge>
          <span className="text-pretty">Envoyée par {p.par} et affichée {p.ou}.</span>
        </div>
        <div ref={mettreAEchelle} key={p.titre} className={p.telephone ? "mx-auto w-full max-w-[390px]" : "w-full"}>
          <div className="overflow-hidden rounded-2xl ring ring-kumo-line" style={{ aspectRatio: `${largeur} / ${hauteur}` }}>
            <iframe
              ref={cadre}
              title={`${p.titre}, telle qu’affichée ${p.ou}`}
              srcDoc={assembler(p.source, situations, sombre)}
              onLoad={(e) => e.currentTarget.contentDocument?.addEventListener("click", (clic) => {
                const cible = (clic.target as Element).closest("[data-vers]");
                if (!cible) return;
                clic.preventDefault();
                aller(cible.getAttribute("data-vers") ?? "/");
              })}
              className="block origin-top-left border-0"
              style={{ width: largeur, height: hauteur, transform: "scale(var(--echelle, 0.3))" }}
            />
          </div>
        </div>
      </main>
      <div className="flex shrink-0 justify-end px-4 pb-3 md:px-7"><Outils /></div>
    </div>
  );
}
