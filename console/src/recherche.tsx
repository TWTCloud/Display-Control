// SPDX-License-Identifier: AGPL-3.0-only
import { CommandPalette } from "@cloudflare/kumo";
import { BrowsersIcon, CalendarBlankIcon, LockKeyIcon, MonitorIcon, PlusIcon, ShareNetworkIcon, type Icon } from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import type { Etat } from "./api/etat.ts";
import { ICONES, Touche } from "./composants.tsx";
import { cheminEcran, correspond, motsDe, trier } from "./ecrans.ts";
import { t } from "./langue.ts";
import { lien } from "./route.ts";

interface Resultat {
  id: string;
  titre: string;
  precision?: string;
  mots: string;
  adresse: string;
  icone: Icon;
}
interface Groupe {
  titre: string;
  items: Resultat[];
}

export function RechercheRapide({ etat, ouverte, changer }: { etat: Etat; ouverte: boolean; changer: (ouverte: boolean) => void }) {
  const [texte, setTexte] = useState("");

  // Raccourci clavier global : l’écouteur est posé sur la fenêtre, hors de React.
  useEffect(() => {
    const surTouche = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        changer(!ouverte);
      }
    };
    window.addEventListener("keydown", surTouche);
    return () => window.removeEventListener("keydown", surTouche);
  }, [ouverte, changer]);

  const nomsDesPages = etat.saved_pages.map((page) => page.name).join(" ");
  const tous: Groupe[] = [
    {
      titre: t("Écrans", "Displays"),
      items: trier(etat.displays).map((e) => ({ id: `ecran-${e.id}`, titre: e.label, precision: e.status.label, mots: motsDe(e), adresse: lien(cheminEcran(e)), icone: ICONES[e.transport] })),
    },
    {
      titre: t("Aller à", "Go to"),
      items: [
        { id: "ajouter", titre: t("Ajouter un écran", "Add a display"), mots: t("appairer code nouveau", "pair code new"), adresse: lien("/ajouter"), icone: PlusIcon },
        { id: "liste", titre: t("Tous les écrans", "All displays"), mots: t("liste tableau de bord", "list dashboard"), adresse: lien("/"), icone: MonitorIcon },
        { id: "calendrier", titre: t("Calendrier", "Calendar"), mots: t("programme créneau heure semaine", "schedule slot time week"), adresse: lien("/calendrier"), icone: CalendarBlankIcon },
        { id: "pages", titre: t("Pages enregistrées", "Saved pages"), mots: t(`liens ${nomsDesPages}`, `links ${nomsDesPages}`), adresse: lien("/pages"), icone: BrowsersIcon },
        ...(etat.features.relay ? [{ id: "ressources", titre: t("Ressources partagées", "Shared resources"), mots: t("relais", "relay"), adresse: lien("/ressources"), icone: ShareNetworkIcon }] : []),
        ...(etat.accounts ? [{ id: "compte", titre: t("Compte et accès", "Account and access"), mots: t("mot de passe second facteur", "password second factor"), adresse: lien("/compte"), icone: LockKeyIcon }] : []),
      ],
    },
  ];
  const groupes = tous.map((g) => ({ ...g, items: g.items.filter((r) => correspond(`${r.titre} ${r.mots}`, texte)) })).filter((g) => g.items.length > 0);

  const ouvrirOuFermer = (ouvrir: boolean) => {
    setTexte("");
    changer(ouvrir);
  };
  const choisir = (r: Resultat) => {
    ouvrirOuFermer(false);
    window.location.assign(r.adresse);
  };

  return (
    <CommandPalette.Root
      open={ouverte}
      onOpenChange={ouvrirOuFermer}
      items={groupes}
      value={texte}
      onValueChange={setTexte}
      itemToStringValue={(g: Groupe) => g.titre}
      onSelect={choisir}
      getSelectableItems={(gs: Groupe[]) => gs.flatMap((g) => g.items)}
    >
      <CommandPalette.Input placeholder={t("Nom d’un écran, page affichée…", "Display name, displayed page…")} aria-label={t("Recherche rapide", "Quick search")} />
      <CommandPalette.List>
        <CommandPalette.Results>
          {(g: Groupe) => (
            <CommandPalette.Group key={g.titre} items={g.items}>
              <CommandPalette.GroupLabel>{g.titre}</CommandPalette.GroupLabel>
              <CommandPalette.Items>
                {(r: Resultat) => (
                  <CommandPalette.Item key={r.id} value={r} className="cible" onClick={() => choisir(r)}>
                    <span className="flex w-full items-center gap-3">
                      <r.icone size={16} className="shrink-0 text-kumo-subtle" />
                      <span className="min-w-0 flex-1 truncate">{r.titre}</span>
                      {r.precision && <span className="shrink-0 text-sm text-kumo-subtle">{r.precision}</span>}
                    </span>
                  </CommandPalette.Item>
                )}
              </CommandPalette.Items>
            </CommandPalette.Group>
          )}
        </CommandPalette.Results>
        <CommandPalette.Empty>{t(`Aucun résultat pour « ${texte} »`, `No results for “${texte}”`)}</CommandPalette.Empty>
      </CommandPalette.List>
      <CommandPalette.Footer>
        <span className="flex items-center gap-2"><Touche>↑↓</Touche> {t("Parcourir", "Browse")}</span>
        <span className="flex items-center gap-2"><Touche>↵</Touche> {t("Ouvrir", "Open")}</span>
      </CommandPalette.Footer>
    </CommandPalette.Root>
  );
}
