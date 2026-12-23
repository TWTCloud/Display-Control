// SPDX-License-Identifier: AGPL-3.0-only
import { InlineCopyText, cn } from "@cloudflare/kumo";
import type { ReactNode } from "react";
import { t } from "./langue.ts";

export function Marque() {
  return (
    <svg viewBox="0 0 32 32" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true" className="size-6 shrink-0 text-kumo-brand">
      <rect x="3" y="5" width="26" height="19" rx="5" />
      <path d="M11 28h10" />
    </svg>
  );
}

/** Nom, version et éditeur, au bas de chaque page : format commun aux outils de l’éditeur. */
export function Mention({ version }: { version: string }) {
  return (
    <span>
      Display Control {version} · {t("Édité par", "Published by")}{" "}
      <a href="https://www.twtcloud.com" target="_blank" rel="noopener noreferrer" className="text-kumo-subtle underline underline-offset-2 hover:text-kumo-default">TWT Cloud</a>
    </span>
  );
}

export function Page({ children }: { children: ReactNode }) {
  return <div className="mx-auto w-full max-w-[1200px] px-4 py-6 md:px-8 md:py-8">{children}</div>;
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

export function Copiable({ valeur }: { valeur: string }) {
  return (
    <InlineCopyText variant="mono" className="donnee" value={valeur} labels={{ copyAction: t(`Copier ${valeur}`, `Copy ${valeur}`), copied: t("Copié", "Copied") }}>
      {valeur}
    </InlineCopyText>
  );
}

/** Une empreinte se compare par morceaux : on la découpe en groupes de quatre. */
export function Empreinte({ valeur }: { valeur: string }) {
  return <span className="donnee block leading-6 break-words">{valeur.match(/.{1,4}/g)?.join(" ")}</span>;
}
