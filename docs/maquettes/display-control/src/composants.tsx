import { Badge, Banner, Button, Collapsible, InlineCopyText, Input, LayerCard, LayerDialog, Loader, Tooltip, cn } from "@cloudflare/kumo";
import { BrowserIcon, CaretRightIcon, CheckIcon, GlobeHemisphereWestIcon, NetworkIcon, QuestionIcon, WarningCircleIcon, type Icon } from "@phosphor-icons/react";
import { useState, type ReactNode } from "react";
import { CONTROLEUR, type Ecran, type Voie } from "./donnees.ts";
import { accesPerdu, type Echec } from "./magasin.ts";

/* ---------------------------------------------------------------------------- Marque */

/** La marque existante du produit (rust/templates/base.html) : un écran sur son pied. */
export function Marque({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 32 32" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true" className={cn("size-6 shrink-0 text-kumo-brand", className)}>
      <rect x="3" y="5" width="26" height="19" rx="5" />
      <path d="M11 28h10" />
    </svg>
  );
}

/** Nom, version et éditeur, au bas de chaque écran de l’interface : format commun à nos outils. */
export function Mention() {
  return (
    <span>
      Display Control {CONTROLEUR.version} · Édité par{" "}
      <a href="https://www.twtcloud.com" target="_blank" rel="noopener noreferrer" className="text-kumo-subtle underline underline-offset-2 hover:text-kumo-default">TWT Cloud</a>
    </span>
  );
}

/* ---------------------------------------------------------------------- Mise en page */

export function Page({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cn("mx-auto w-full max-w-[1200px] px-4 py-6 md:px-8 md:py-8", className)}>{children}</div>;
}

export function EnTete({ titre, etiquette, texte, actions }: { titre: ReactNode; etiquette?: ReactNode; texte?: ReactNode; actions?: ReactNode }) {
  return (
    <header className="mb-6 flex flex-wrap items-start justify-between gap-x-6 gap-y-4">
      <div className="min-w-0 max-w-[720px]">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
          <h1 className="m-0 font-heading text-[28px] leading-9 font-semibold tracking-[-0.02em] text-kumo-default">{titre}</h1>
          {etiquette}
        </div>
        {texte && <p className="mt-1.5 mb-0 text-base text-pretty text-kumo-subtle">{texte}</p>}
      </div>
      {actions && <div className="flex flex-wrap items-center gap-2 max-sm:w-full max-sm:[&>*]:flex-1 max-sm:[&>*]:justify-center">{actions}</div>}
    </header>
  );
}

/** Carte à bandeau : titre discret et commande au-dessus, contenu en dessous. */
export function Carte({ titre, commande, children, corps, pied }: { titre: ReactNode; commande?: ReactNode; children: ReactNode; corps?: string; pied?: ReactNode }) {
  return (
    <LayerCard>
      <LayerCard.Secondary className="flex min-h-[56px] items-center justify-between gap-3 py-3">
        <h2 className="m-0 min-w-0 text-sm font-medium text-kumo-subtle">{titre}</h2>
        {commande}
      </LayerCard.Secondary>
      <LayerCard.Primary className={cn("gap-0 p-4", corps)}>{children}</LayerCard.Primary>
      {pied && <LayerCard.Secondary className="min-h-[52px] py-3 text-sm font-normal text-pretty text-kumo-subtle">{pied}</LayerCard.Secondary>}
    </LayerCard>
  );
}

/** Une ligne de réglage : intitulé et explication à gauche, commande à droite. */
export function Ligne({ titre, texte, children }: { titre: ReactNode; texte?: ReactNode; children?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 border-t border-kumo-hairline px-4 py-4 first:border-t-0">
      <div className="min-w-0 flex-1 basis-72">
        <div className="text-base font-medium text-kumo-default">{titre}</div>
        {texte && <div className="mt-0.5 text-sm text-pretty text-kumo-subtle">{texte}</div>}
      </div>
      {children}
    </div>
  );
}

export function Details({ lignes, className }: { lignes: { libelle: ReactNode; valeur: ReactNode }[]; className?: string }) {
  return (
    <dl className={cn("m-0 grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-x-4 gap-y-3 text-sm", className)}>
      {lignes.map((ligne, i) => (
        <div key={i} className="contents">
          <dt className="text-kumo-subtle">{ligne.libelle}</dt>
          <dd className="m-0 min-w-0 text-kumo-default">{ligne.valeur}</dd>
        </div>
      ))}
    </dl>
  );
}

export function Depliable({ titre, children, ouvertAuDepart = false }: { titre: string; children: ReactNode; ouvertAuDepart?: boolean }) {
  const [ouvert, setOuvert] = useState(ouvertAuDepart);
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

/* ------------------------------------------------------------------- Petits éléments */

export function Touche({ children }: { children: ReactNode }) {
  return <kbd className="inline-flex h-5 min-w-5 items-center justify-center rounded border border-kumo-line bg-kumo-base px-1.5 font-sans text-xs text-kumo-subtle">{children}</kbd>;
}

export function Aide({ children, sujet }: { children: ReactNode; sujet: string }) {
  return (
    <Tooltip
      content={<span className="block max-w-64 text-pretty">{children}</span>}
      render={
        <button type="button" aria-label={`Aide : ${sujet}`} className="inline-flex size-6 shrink-0 cursor-help items-center justify-center rounded text-kumo-subtle hover:text-kumo-default focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">
          <QuestionIcon size={15} />
        </button>
      }
    />
  );
}

export function Copiable({ valeur, montre }: { valeur: string; montre?: string }) {
  return (
    <InlineCopyText variant="mono" className="donnee" value={valeur} labels={{ copyAction: `Copier ${valeur}`, copied: "Copié" }}>
      <>{montre ?? valeur}</>
    </InlineCopyText>
  );
}

/** Ligne de terminal ou de configuration à recopier : elle passe à la ligne au lieu de se cacher à droite. */
export function Commande({ texte, action = "Copier la commande" }: { texte: string; action?: string }) {
  const [copie, setCopie] = useState(false);
  return (
    <div className="rounded-xl bg-kumo-canvas ring ring-kumo-line">
      <pre className="m-0 px-4 py-3.5 font-mono text-[13px] leading-6 wrap-anywhere whitespace-pre-wrap text-kumo-default">{texte}</pre>
      <div className="flex justify-end border-t border-kumo-hairline p-2">
        <Button size="sm" variant="secondary" className="max-sm:h-11" {...(copie ? { icon: CheckIcon } : {})} onClick={() => void navigator.clipboard?.writeText(texte).then(() => setCopie(true))}>
          {copie ? "Copié" : action}
        </Button>
      </div>
    </div>
  );
}

/** Une empreinte se compare par morceaux : on la découpe en groupes de quatre. */
export function Empreinte({ valeur }: { valeur: string }) {
  return <span className="donnee block leading-6 break-words">{valeur.match(/.{4}/g)?.join(" ")}</span>;
}

/** Pictogramme encadré, comme en tête de chaque ligne de liste. */
export function Cadre({ children, className }: { children: ReactNode; className?: string }) {
  return <span className={cn("inline-flex size-9 shrink-0 items-center justify-center rounded-lg bg-kumo-base text-kumo-subtle ring ring-kumo-hairline", className)}>{children}</span>;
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

/** Un choix dans une liste : toute la ligne est cliquable. */
export function Choix({ icone, titre, texte, fin, refuse, surClic }: { icone: ReactNode; titre: ReactNode; texte?: ReactNode; fin?: ReactNode; refuse?: boolean; surClic: () => void }) {
  return (
    <li>
      <button
        type="button"
        disabled={refuse}
        onClick={surClic}
        className={cn(
          "group flex w-full items-center gap-3.5 rounded-xl px-3.5 py-3 text-left ring transition-colors focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none",
          refuse ? "cursor-not-allowed bg-kumo-canvas ring-kumo-hairline" : "cursor-pointer bg-kumo-base ring-kumo-line hover:bg-kumo-tint",
        )}
      >
        <span className={cn("flex", refuse && "opacity-50")}>{icone}</span>
        <span className="min-w-0 flex-1">
          <span className={cn("flex flex-wrap items-center gap-x-2 gap-y-1 text-base font-medium", refuse ? "text-kumo-subtle" : "text-kumo-default")}>{titre}</span>
          {texte && <span className="mt-0.5 block text-sm text-pretty text-kumo-subtle">{texte}</span>}
        </span>
        {fin ?? (!refuse && <CaretRightIcon size={14} className="shrink-0 text-kumo-subtle transition-transform group-hover:translate-x-0.5" />)}
      </button>
    </li>
  );
}

/** Code court, recopié depuis un écran : gros, espacé, sans correction automatique. */
export function SaisieCode({ libelle, valeur, surChange, lettres, aide, erreur, exemple }: { libelle: string; valeur: string; surChange: (v: string) => void; lettres?: boolean; aide?: string; erreur?: string | undefined; exemple: string }) {
  const nettoyer = (v: string) => {
    if (!lettres) return v.replace(/\D/g, "").slice(0, 6);
    const brut = v.toUpperCase().replace(/[^A-Z0-9]/g, "").slice(0, 8);
    return brut.length > 4 ? `${brut.slice(0, 4)} ${brut.slice(4)}` : brut;
  };
  return (
    <Input
      size="lg"
      label={libelle}
      value={valeur}
      onChange={(e) => surChange(nettoyer(e.target.value))}
      inputMode={lettres ? "text" : "numeric"}
      autoComplete={lettres ? "off" : "one-time-code"}
      autoCapitalize="characters"
      spellCheck={false}
      placeholder={exemple}
      className="font-mono text-lg! tracking-[0.16em]"
      {...(aide ? { description: aide } : {})}
      {...(erreur ? { error: erreur } : {})}
    />
  );
}

/* ------------------------------------------------------------------------ Bannières */

// Kumo garde les actions à droite du texte, qui devient une colonne illisible sur un téléphone.
const EMPILEE = "max-sm:[&>div]:flex-col max-sm:[&>div]:items-start max-sm:[&>div]:gap-3";

export function Message({ ton = "default", titre, texte, action, icone, compact }: { ton?: "default" | "alert" | "error" | "secondary"; titre?: string; texte?: ReactNode; action?: ReactNode; icone?: ReactNode; compact?: boolean }) {
  return (
    <div role={ton === "error" ? "alert" : "status"}>
      <Banner className={EMPILEE} variant={ton} size={compact ? "sm" : "base"} icon={icone ?? (ton === "error" || ton === "alert" ? <WarningCircleIcon size={18} weight="fill" /> : undefined)} {...(titre ? { title: titre } : {})} description={texte} action={action} />
    </div>
  );
}

/* ------------------------------------------------------------------ État d’un écran */

export const VOIES: Record<Voie, { libelle: string; court: string; icone: Icon }> = {
  local: { libelle: "Écran du réseau local", court: "Réseau local", icone: NetworkIcon },
  distant: { libelle: "Écran distant", court: "Distant", icone: GlobeHemisphereWestIcon },
  navigateur: { libelle: "Lecteur web", court: "Navigateur", icone: BrowserIcon },
};

export type Ton = "success" | "error" | "warning" | "neutral";

/** Un seul état par écran, du plus urgent au plus courant. Rien n’est affiché que le contrôleur ne sache. */
export function etatDe(e: Ecran): { libelle: string; ton: Ton; precision: string; actif?: boolean } {
  if (e.aReassocier) return { libelle: "À réassocier", ton: "warning", precision: "Après la restauration du contrôleur" };
  if (e.horsLigneDepuis) return { libelle: "Hors ligne", ton: "error", precision: `Depuis ${e.horsLigneDepuis}${e.enAttente ? ", réglage en attente" : ""}` };
  if (e.enAttente) return { libelle: "Envoi en cours", ton: "neutral", precision: "L’écran n’a pas encore répondu", actif: true };
  if (!e.allume) return { libelle: "Éteint", ton: "neutral", precision: e.voie === "local" ? "D’après la dernière commande" : "L’ordinateur est en ligne" };
  if (e.voie === "local") return { libelle: "Allumé", ton: "neutral", precision: "D’après la dernière commande" };
  if (accesPerdu(e)) return { libelle: "Page inaccessible", ton: "warning", precision: "L’accès à la ressource a été retiré" };
  if (e.rendu === "erreur") return { libelle: "Erreur signalée", ton: "warning", precision: "Le lecteur ne peut pas afficher la page" };
  const precision = { chargement: "La page se charge", confirme: "La page confirme son affichage", inconnu: "Affichage de la page non vérifié" }[e.rendu];
  return { libelle: "En ligne", ton: "success", precision };
}

export const aVerifier = (e: Ecran) => ["error", "warning"].includes(etatDe(e).ton);

export function BadgeEtat({ ecran }: { ecran: Ecran }) {
  const { libelle, ton, actif } = etatDe(ecran);
  if (actif)
    return (
      <Badge variant="outline" className="whitespace-nowrap">
        <span className="inline-flex items-center gap-1.5">
          <Loader size={11} aria-hidden="true" />
          {libelle}
        </span>
      </Badge>
    );
  return (
    <Badge variant={ton} appearance="dot" className="whitespace-nowrap">
      {libelle}
    </Badge>
  );
}

/* --------------------------------------------------------------------- Confirmation */

/**
 * Demande de confirmation. L’action peut échouer : la fenêtre reste alors ouverte, avec la raison,
 * et rien de ce qui a été saisi n’est perdu.
 */
export function Confirmation({ ouvert, fermer, titre, texte, action, danger = true, bloque = false, surAction, children, retour = "Annuler" }: {
  ouvert: boolean;
  fermer: () => void;
  titre: string;
  texte: ReactNode;
  action: string;
  danger?: boolean;
  bloque?: boolean;
  surAction: () => Promise<Echec | null> | void;
  children?: ReactNode;
  retour?: string;
}) {
  const [enCours, setEnCours] = useState(false);
  const [echec, setEchec] = useState<Echec | null>(null);
  const agir = async () => {
    setEnCours(true);
    setEchec(null);
    const resultat = await surAction();
    setEnCours(false);
    if (resultat) setEchec(resultat);
    else fermer();
  };
  return (
    <LayerDialog.Alert open={ouvert} dismissDisabled={enCours} onOpenChange={(o) => { if (!o) { setEchec(null); fermer(); } }}>
      <LayerDialog.Content>
        <LayerDialog.Title>{titre}</LayerDialog.Title>
        <LayerDialog.Body>
          <div className="flex flex-col gap-5">
            {echec && <Message ton="error" titre={echec.titre} texte={echec.texte} />}
            <div className="text-base text-pretty text-kumo-default">{texte}</div>
            {children}
          </div>
        </LayerDialog.Body>
        <LayerDialog.Actions dismissLabel={retour}>
          <LayerDialog.Action {...(danger ? { variant: "destructive" as const } : {})} disabled={bloque} loading={enCours} onClick={() => void agir()}>
            {echec ? "Réessayer" : action}
          </LayerDialog.Action>
        </LayerDialog.Actions>
      </LayerDialog.Content>
    </LayerDialog.Alert>
  );
}
