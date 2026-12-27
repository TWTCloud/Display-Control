// SPDX-License-Identifier: AGPL-3.0-only
import { Button } from "@cloudflare/kumo";
import { ArrowCounterClockwiseIcon } from "@phosphor-icons/react";
import { useState } from "react";
import { commander } from "../api/etat.ts";
import { Confirmation, Ligne } from "../composants.tsx";
import type { Ecran } from "../ecrans.ts";
import { t } from "../langue.ts";

/** Retire la page choisie : l’écran revient à celle qu’il affichait juste après son ajout. */
export function RemiseAZero({ e }: { e: Ecran }) {
  const [ouvert, setOuvert] = useState(false);
  /** Change à chaque ouverture : la fenêtre repart sans le refus précédent. */
  const [numero, setNumero] = useState(0);
  const ouvrir = () => {
    setNumero(numero + 1);
    setOuvert(true);
  };
  return (
    <section className="rounded-xl bg-kumo-base ring ring-kumo-line">
      <Ligne
        titre={t("Remettre à zéro la page", "Reset the page")}
        texte={
          e.url
            ? t("L’écran revient à la page affichée juste après son ajout.", "The display returns to the page shown right after it was added.")
            : t("Aucune page choisie : l’écran est déjà à sa page de départ.", "No page chosen: the display is already on its start page.")
        }
      >
        <Button variant="secondary" icon={ArrowCounterClockwiseIcon} className="max-sm:w-full max-sm:justify-center" disabled={!e.url} onClick={ouvrir}>
          {t("Remettre à zéro…", "Reset…")}
        </Button>
      </Ligne>
      {numero > 0 && (
        <Confirmation
          key={numero}
          ouvert={ouvert}
          fermer={() => setOuvert(false)}
          titre={t(`Remettre à zéro la page de « ${e.label} » ?`, `Reset the page of “${e.label}”?`)}
          action={t("Remettre à zéro", "Reset")}
          texte={
            <>
              <p className="m-0">
                {t(
                  "L’écran quitte la page actuelle et revient à celle affichée juste après son ajout. Pour retrouver la page actuelle, il faudra la choisir de nouveau.",
                  "The display leaves the current page and returns to the one shown right after it was added. To get the current page back, you will have to choose it again.",
                )}
              </p>
              <Joignable e={e} />
            </>
          }
          surAction={() => commander(e, "reset")}
        />
      )}
    </section>
  );
}

/** Un écran du réseau local doit répondre tout de suite ; les autres reçoivent le changement à leur retour. */
function Joignable({ e }: { e: Ecran }) {
  if (e.transport !== "lan" && e.status.code !== "offline") return null;
  return (
    <p className="mt-3 mb-0 text-kumo-subtle">
      {e.transport === "lan"
        ? t("Son ordinateur doit être allumé et joignable : sinon, rien ne change.", "Its computer must be powered on and reachable: otherwise, nothing changes.")
        : t("Il est hors ligne : le changement s’appliquera à son retour.", "It is offline: the change will apply when it comes back.")}
    </p>
  );
}
