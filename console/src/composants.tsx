// SPDX-License-Identifier: AGPL-3.0-only
// Additional term under section 7(b): see LICENSE_ADDITIONAL_TERMS
import { Badge, Banner, Button, Collapsible, InlineCopyText, Input, LayerDialog, Loader, Tooltip, cn } from "@cloudflare/kumo";
import { BrowserIcon, CaretRightIcon, CheckIcon, GlobeHemisphereWestIcon, NetworkIcon, QuestionIcon, WarningCircleIcon, type Icon } from "@phosphor-icons/react";
import { useState, type ReactNode } from "react";
import type { Etat } from "./api/etat.ts";
import { montrerCode, nettoyerCode, type FormatCode } from "./code.ts";
import { tonDe, type Ecran } from "./ecrans.ts";
import { t } from "./langue.ts";
import { lien } from "./route.ts";

export function Marque() {
  return (
    <svg viewBox="0 0 32 32" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true" className="size-6 shrink-0 text-kumo-brand">
      <rect x="3" y="5" width="26" height="19" rx="5" />
      <path d="M11 28h10" />
    </svg>
  );
}

/** Nom, version, auteur et code source, au bas de chaque page. */
export function Mention({ etat }: { etat: Pick<Etat, "version" | "source_url"> }) {
  const lienDeMention = "cible inline-flex items-center text-kumo-subtle underline underline-offset-2 hover:text-kumo-default";
  return (
    <span>
      TWT Cast {etat.version} · {t("Propulsé par", "Powered by")}{" "}
      <a href="https://www.twtcloud.com" target="_blank" rel="noopener noreferrer" className={lienDeMention}>TWT Cloud</a>
      {" · "}
      <a href={etat.source_url} target="_blank" rel="noopener noreferrer" className={lienDeMention}>{t("Code source", "Source code")}</a>
    </span>
  );
}

export function Page({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cn("mx-auto w-full max-w-[1200px] px-4 py-6 md:px-8 md:py-8", className)}>{children}</div>;
}

export function EnTete({ titre, texte, actions }: { titre: ReactNode; texte?: ReactNode; actions?: ReactNode }) {
  return (
    <header className="mb-6 flex flex-wrap items-start justify-between gap-x-6 gap-y-4">
      <div className="min-w-0 max-w-[720px]">
        <h1 className="m-0 font-heading text-[28px] leading-9 font-semibold tracking-[-0.02em] text-kumo-default">{titre}</h1>
        {texte && <p className="mt-1.5 mb-0 text-base text-pretty text-kumo-subtle">{texte}</p>}
      </div>
      {actions && <div className="flex flex-wrap items-center gap-2 max-sm:w-full max-sm:[&>*]:flex-1 max-sm:[&>*]:justify-center">{actions}</div>}
    </header>
  );
}

export function Details({ lignes, className }: { lignes: { libelle: string; valeur: ReactNode }[]; className?: string }) {
  return (
    <dl className={cn("m-0 grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-x-4 gap-y-3 text-sm", className)}>
      {lignes.map((ligne) => (
        <div key={ligne.libelle} className="contents">
          <dt className="text-kumo-subtle">{ligne.libelle}</dt>
          <dd className="m-0 min-w-0 text-kumo-default">{ligne.valeur}</dd>
        </div>
      ))}
    </dl>
  );
}

export function Touche({ children }: { children: ReactNode }) {
  return <kbd className="inline-flex h-5 min-w-5 items-center justify-center rounded border border-kumo-line bg-kumo-base px-1.5 font-sans text-xs text-kumo-subtle">{children}</kbd>;
}

export function Copiable({ valeur, montre = valeur }: { valeur: string; montre?: string }) {
  return (
    <InlineCopyText variant="mono" className="donnee cible-etendue" value={valeur} labels={{ copyAction: t(`Copier ${valeur}`, `Copy ${valeur}`), copied: t("Copié", "Copied") }}>
      {montre}
    </InlineCopyText>
  );
}

/** Sans expression régulière : le moteur JavaScript garde la dernière chaîne qu’il y a passée, et ce peut être une clé. */
export const parQuatre = (valeur: string): string => Array.from({ length: Math.ceil(valeur.length / 4) }, (_, i) => valeur.slice(i * 4, i * 4 + 4)).join(" ");

/** Une empreinte se compare par morceaux : on la découpe en groupes de quatre. */
export function Empreinte({ valeur }: { valeur: string }) {
  return <span className="donnee block leading-6 break-words">{parQuatre(valeur)}</span>;
}

/** Une ligne de réglage : intitulé et explication à gauche, commande à droite. */
export function Ligne({ titre, texte, children }: { titre: ReactNode; texte: ReactNode; children: ReactNode }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 px-4 py-4">
      <div className="min-w-0 flex-1 basis-72">
        <div className="text-base font-medium text-kumo-default">{titre}</div>
        <div className="mt-0.5 text-sm text-pretty text-kumo-subtle">{texte}</div>
      </div>
      {children}
    </div>
  );
}

export function Depliable({ titre, children }: { titre: string; children: ReactNode }) {
  const [ouvert, setOuvert] = useState(false);
  return (
    <Collapsible.Root open={ouvert} onOpenChange={setOuvert}>
      <Collapsible.Trigger
        render={
          <Button variant="ghost" size="sm" className="cible -ml-2.5 h-auto min-h-7 py-1 text-left whitespace-normal">
            <CaretRightIcon size={12} className={cn("shrink-0 transition-transform duration-200", ouvert && "rotate-90")} />
            {titre}
          </Button>
        }
      />
      <Collapsible.Panel>
        <div className="flex flex-col gap-4 pt-3 pb-1">{children}</div>
      </Collapsible.Panel>
    </Collapsible.Root>
  );
}

export function Aide({ children, sujet }: { children: ReactNode; sujet: string }) {
  return (
    <Tooltip
      content={<span className="block max-w-64 text-pretty">{children}</span>}
      render={
        <button type="button" aria-label={t(`Aide : ${sujet}`, `Help: ${sujet}`)} className="cible-etendue inline-flex size-6 shrink-0 cursor-help items-center justify-center rounded text-kumo-subtle hover:text-kumo-default focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">
          <QuestionIcon size={15} />
        </button>
      }
    />
  );
}

/** Pictogramme encadré, comme en tête de chaque ligne de liste. */
export function Cadre({ children }: { children: ReactNode }) {
  return <span className="inline-flex size-9 shrink-0 items-center justify-center rounded-lg bg-kumo-base text-kumo-subtle ring ring-kumo-hairline">{children}</span>;
}

export function Etape({ numero, titre, children }: { numero: number; titre: ReactNode; children?: ReactNode }) {
  return (
    <li className="flex gap-3.5">
      <span className="chiffres mt-px inline-flex size-6 shrink-0 items-center justify-center rounded-full text-xs font-medium text-kumo-subtle ring ring-kumo-line">{numero}</span>
      <div className="min-w-0 flex-1">
        <div className="text-base font-medium text-kumo-default">{titre}</div>
        {children && <div className="mt-0.5 text-sm text-pretty text-kumo-subtle">{children}</div>}
      </div>
    </li>
  );
}

/** Un choix dans une liste : toute la ligne est cliquable. Sans `vers`, il est montré mais refusé. */
export function Choix({ icone, titre, texte, vers }: { icone: ReactNode; titre: ReactNode; texte: ReactNode; vers?: string | undefined }) {
  const contenu = (
    <>
      <span className={cn("flex", !vers && "opacity-50")}><Cadre>{icone}</Cadre></span>
      <span className="min-w-0 flex-1">
        <span className={cn("flex flex-wrap items-center gap-x-2 gap-y-1 text-base font-medium", vers ? "text-kumo-default" : "text-kumo-subtle")}>{titre}</span>
        <span className="mt-0.5 block text-sm text-pretty text-kumo-subtle">{texte}</span>
      </span>
    </>
  );
  const ligne = "flex w-full items-center gap-3.5 rounded-xl px-3.5 py-3 ring";
  return (
    <li>
      {vers ? (
        <a href={lien(vers)} className={cn(ligne, "group bg-kumo-base text-kumo-default no-underline ring-kumo-line transition-colors hover:bg-kumo-tint focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none")}>
          {contenu}
          <CaretRightIcon size={14} className="shrink-0 text-kumo-subtle transition-transform group-hover:translate-x-0.5" />
        </a>
      ) : (
        <div className={cn(ligne, "bg-kumo-canvas ring-kumo-hairline")}>{contenu}</div>
      )}
    </li>
  );
}

/** Lignes de configuration à recopier : elles passent à la ligne au lieu de se cacher à droite. */
export function Commande({ texte, action }: { texte: string; action: string }) {
  const [copie, setCopie] = useState(false);
  return (
    <div className="rounded-xl bg-kumo-canvas ring ring-kumo-line">
      <pre className="m-0 px-4 py-3.5 font-mono text-[13px] leading-6 wrap-anywhere whitespace-pre-wrap text-kumo-default">{texte}</pre>
      <div className="flex justify-end border-t border-kumo-hairline p-2">
        <Button size="sm" variant="secondary" className="max-sm:h-11" {...(copie ? { icon: CheckIcon } : {})} onClick={() => void navigator.clipboard.writeText(texte).then(() => setCopie(true))}>
          {copie ? t("Copié", "Copied") : action}
        </Button>
      </div>
    </div>
  );
}

/** Code court, recopié depuis un écran : gros, espacé, sans correction automatique. */
export function SaisieCode({ format, libelle, valeur, surChange, aide, erreur }: { format: FormatCode; libelle: string; valeur: string; surChange: (code: string) => void; aide: string; erreur: string | undefined }) {
  return (
    <Input
      size="lg"
      label={libelle}
      value={montrerCode(valeur, format)}
      onChange={(e) => surChange(nettoyerCode(e.target.value, format))}
      inputMode={format === "chiffres" ? "numeric" : "text"}
      autoComplete={format === "chiffres" ? "one-time-code" : "off"}
      autoCapitalize="characters"
      spellCheck={false}
      placeholder={format === "chiffres" ? "000000" : "ABCD EFGH"}
      className="font-mono text-lg! tracking-[0.16em]"
      {...(erreur ? { error: erreur } : { description: aide })}
    />
  );
}

// Kumo garde les actions à droite du texte, qui devient une colonne illisible sur un téléphone.
const EMPILEE = "max-sm:[&>div]:flex-col max-sm:[&>div]:items-start max-sm:[&>div]:gap-3";

export function Message({ ton, titre, texte, action }: { ton: "alert" | "error"; titre?: string; texte: ReactNode; action?: ReactNode }) {
  return (
    <div role={ton === "error" ? "alert" : "status"}>
      <Banner className={EMPILEE} variant={ton} icon={<WarningCircleIcon size={18} weight="fill" />} {...(titre ? { title: titre } : {})} description={texte} action={action} />
    </div>
  );
}

export const ICONES: Record<Ecran["transport"], Icon> = { lan: NetworkIcon, remote: GlobeHemisphereWestIcon, web: BrowserIcon };

export function BadgeEtat({ ecran }: { ecran: Ecran }) {
  const { code, label } = ecran.status;
  if (code === "waiting")
    return (
      <Badge variant="outline" className="whitespace-nowrap">
        <span className="inline-flex items-center gap-1.5">
          <Loader size={11} aria-hidden="true" />
          {label}
        </span>
      </Badge>
    );
  return (
    <Badge variant={tonDe(ecran)} appearance="dot" className="whitespace-nowrap">
      {label}
    </Badge>
  );
}

/** L’action peut être refusée : la fenêtre reste alors ouverte, avec la raison. `surAction` la rend, ou `null`. */
export function Confirmation({ ouvert, fermer, titre, texte, action, surAction }: { ouvert: boolean; fermer: () => void; titre: string; texte: ReactNode; action: string; surAction: () => Promise<string | null> }) {
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const agir = async () => {
    setEnCours(true);
    setRefus(null);
    const raison = await surAction();
    setEnCours(false);
    if (raison === null) fermer();
    else setRefus(raison);
  };
  return (
    <LayerDialog.Alert open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => !o && fermer()}>
      <LayerDialog.Content>
        <LayerDialog.Title>{titre}</LayerDialog.Title>
        <LayerDialog.Body>
          <div className="flex flex-col gap-5">
            {refus && <Message ton="error" texte={refus} />}
            <div className="text-base text-pretty text-kumo-default">{texte}</div>
          </div>
        </LayerDialog.Body>
        <LayerDialog.Actions>
          <LayerDialog.Action variant="destructive" loading={enCours} onClick={() => void agir()}>
            {refus ? t("Réessayer", "Try again") : action}
          </LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Alert>
  );
}
