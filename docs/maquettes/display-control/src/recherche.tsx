import { CommandPalette } from "@cloudflare/kumo";
import { LockKeyIcon, MonitorIcon, PlusIcon, ShareNetworkIcon, type Icon } from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import { Touche, VOIES, etatDe } from "./composants.tsx";
import { modifier, nomContenu, useMaquette, useSituation } from "./magasin.ts";
import { aller } from "./route.ts";

interface Resultat {
  id: string;
  titre: string;
  precision?: string;
  mots: string;
  vers: string;
  icone: Icon;
}
interface Groupe {
  id: string;
  titre: string;
  items: Resultat[];
}

const simplifier = (texte: string) => texte.toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "").replaceAll("’", "'");

export function RechercheRapide() {
  const { rechercheOuverte, ecrans, ressources } = useMaquette();
  const relais = !useSituation("sans-relais");
  const partage = useSituation("partage");
  const [texte, setTexte] = useState("");

  // Raccourci clavier global : écouteur posé sur la fenêtre, hors de React.
  useEffect(() => {
    const surTouche = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        modifier((etat) => ({ rechercheOuverte: !etat.rechercheOuverte }));
      }
    };
    window.addEventListener("keydown", surTouche);
    return () => window.removeEventListener("keydown", surTouche);
  }, []);

  const tous: Groupe[] = [
    { id: "ecrans", titre: "Écrans", items: ecrans.map((e) => ({ id: `e-${e.id}`, titre: e.nom, precision: etatDe(e).libelle, mots: `${nomContenu(e.contenu)} ${VOIES[e.voie].libelle} ${e.adresseAgent ?? ""}`, vers: `/ecrans/${e.id}`, icone: VOIES[e.voie].icone })) },
    { id: "ressources", titre: "Ressources partagées", items: ressources.map((r) => ({ id: `r-${r.id}`, titre: r.nom, precision: r.etat === "activee" ? "Activée" : "À approuver", mots: `${r.agent} ${r.hote}`, vers: `/ressources/${r.id}`, icone: ShareNetworkIcon })) },
    {
      id: "aller", titre: "Aller à",
      items: [
        { id: "ajouter", titre: "Ajouter un écran", mots: "appairer code nouveau", vers: "/ajouter", icone: PlusIcon },
        { id: "liste", titre: "Tous les écrans", mots: "tableau de bord liste", vers: "/", icone: MonitorIcon },
        ...(relais ? [{ id: "partagees", titre: "Ressources partagées", mots: "relais page privee", vers: "/ressources", icone: ShareNetworkIcon }] : []),
        ...(partage ? [] : [{ id: "compte", titre: "Compte et accès", mots: "mot de passe second facteur codes de secours supprimer", vers: "/compte", icone: LockKeyIcon }]),
      ],
    },
  ];
  const cherche = simplifier(texte.trim());
  const groupes = tous
    .map((g) => ({ ...g, items: cherche ? g.items.filter((i) => cherche.split(/\s+/).every((mot) => simplifier(`${i.titre} ${i.mots} ${i.precision ?? ""} ${g.titre}`).includes(mot))) : g.items }))
    .filter((g) => g.items.length > 0);

  const fermer = () => {
    modifier({ rechercheOuverte: false });
    setTexte("");
  };
  const choisir = (r: Resultat) => {
    fermer();
    aller(r.vers);
  };

  return (
    <CommandPalette.Root
      open={rechercheOuverte}
      onOpenChange={(o) => (o ? modifier({ rechercheOuverte: true }) : fermer())}
      items={groupes}
      value={texte}
      onValueChange={setTexte}
      itemToStringValue={(g: Groupe) => g.titre}
      onSelect={(r: Resultat) => choisir(r)}
      getSelectableItems={(gs: Groupe[]) => gs.flatMap((g) => g.items)}
    >
      <CommandPalette.Input placeholder="Nom d’un écran, page affichée, réglage…" aria-label="Recherche rapide" />
      <CommandPalette.List>
        <CommandPalette.Results>
          {(g: Groupe) => (
            <CommandPalette.Group key={g.id} items={g.items}>
              <CommandPalette.GroupLabel>{g.titre}</CommandPalette.GroupLabel>
              <CommandPalette.Items>
                {(r: Resultat) => (
                  <CommandPalette.Item key={r.id} value={r} onClick={() => choisir(r)}>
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
        <CommandPalette.Empty>Aucun résultat pour « {texte} »</CommandPalette.Empty>
      </CommandPalette.List>
      <CommandPalette.Footer>
        <span className="flex items-center gap-2"><Touche>↑↓</Touche> Parcourir</span>
        <span className="flex items-center gap-2"><Touche>↵</Touche> Ouvrir</span>
      </CommandPalette.Footer>
    </CommandPalette.Root>
  );
}
