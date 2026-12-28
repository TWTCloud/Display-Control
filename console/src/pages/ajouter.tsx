// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Ajouter un écran : une question par page, pour les trois voies du contrôleur.
 *
 * Les codes, les noms et les jetons ne vivent que dans l’état des composants : ni l’adresse de la page ni le stockage du
 * navigateur ne les reçoivent. Recharger la page ramène donc à la saisie du code.
 */
import { Badge, Button, ClipboardText, Input, LinkButton, cn } from "@cloudflare/kumo";
import { ArrowLeftIcon, BrowserIcon, CheckCircleIcon, CheckIcon, GlobeHemisphereWestIcon, MonitorIcon, NetworkIcon, XIcon } from "@phosphor-icons/react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { aAppairer, appairer, dernierScan, soumettre, type Detecte, type Etat } from "../api/etat.ts";
import { LONGUEURS, montrerCode, nettoyerCode, type FormatCode } from "../code.ts";
import { Choix, Commande, Depliable, Details, Etape, Marque, Mention, Message, SaisieCode } from "../composants.tsx";
import { adresseCourte, cheminEcran, type Ecran } from "../ecrans.ts";
import { t } from "../langue.ts";
import { annoncer } from "../messages.ts";
import { aller, lien, remplacer } from "../route.ts";
import { useChoixPage } from "./actions.tsx";
import { Avis, cheminDetecte, cheminReassociation } from "./ecrans.tsx";

const GUIDE = "https://github.com/TWTCloud/twt-cast/blob/main/docs/installation";

type Voie = Ecran["transport"] | "reassocier";

const etapesDe = (voie: Voie): string[] => {
  const verification = t("Vérification", "Check");
  if (voie === "reassocier") return ["Code", verification];
  return [
    t("Emplacement", "Location"),
    voie === "lan" ? t("Écran", "Display") : voie === "remote" ? "Code" : t("Code et nom", "Code and name"),
    voie === "lan" ? "Code" : verification,
    t("Page à afficher", "Page to show"),
  ];
};

export function Ajouter({ etat, segments }: { etat: Etat; segments: string[] }) {
  const [, voie, etape] = segments;
  if (voie === "local" && etat.features.local_pairing) {
    if (etape) return <LocalCode key={etape} etat={etat} etape={etape} />;
    return etat.discovered ? <LocalDetectes etat={etat} detectes={etat.discovered} /> : <LocalAdresse etat={etat} />;
  }
  if (voie === "adresse" && etat.features.local_pairing) return <LocalAdresse etat={etat} parQr={etape === "qr"} />;
  if (voie === "distant") return <Distant etat={etat} etape={etape} />;
  if (voie === "jeton") return <Jeton etat={etat} />;
  if (voie === "navigateur" && etat.features.reader) return <Navigateur etat={etat} etape={etape} />;
  if (voie === "termine") return <Termine etat={etat} ecran={etat.displays.find((e) => encodeURIComponent(e.id) === etape)} />;
  return <Emplacement etat={etat} />;
}

/* -------------------------------------------------------------------- Mise en page */

interface PropsCadrage {
  etat: Etat;
  voie?: Voie;
  /** Rang parmi les étapes, à partir de zéro. Absent, la page n’en est pas une. */
  rang?: number;
  retour?: string;
  titre: ReactNode;
  texte: ReactNode;
  children?: ReactNode;
  pied?: ReactNode;
}

function Cadrage({ etat, voie, rang, retour, titre, texte, children, pied }: PropsCadrage) {
  const question = useRef<HTMLHeadingElement>(null);
  // Le focus appartient au DOM : à chaque étape, il repart de la question, pour le clavier et les lecteurs d’écran.
  useEffect(() => question.current?.focus({ preventScroll: true }), []);
  const etapes = etapesDe(voie ?? "lan");
  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-x-clip overflow-y-auto">
      <header className="relative z-1 flex h-[58px] shrink-0 items-center justify-between px-4 md:px-7">
        <a href={lien("/")} aria-label={t("TWT Cast, vos écrans", "TWT Cast, your displays")} className="cible flex items-center gap-2.5 rounded-lg py-2 text-kumo-default no-underline focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none">
          <Marque />
          <span className="text-[15px] font-semibold tracking-[-0.01em]">TWT Cast</span>
        </a>
        <LinkButton href={lien("/")} variant="ghost" shape="square" className="max-sm:size-11" aria-label={t("Quitter l’ajout", "Stop adding")}><XIcon size={18} /></LinkButton>
      </header>
      <main id="contenu" className="relative mx-auto grid w-full max-w-[1440px] shrink-0 grow content-start gap-x-14 px-4 pt-4 pb-10 lg:grid-cols-[1fr_540px_1fr] lg:px-7 lg:pt-[58px]">
        <Guides />
        <div className="relative pb-4 lg:pt-7 lg:pb-0 lg:text-right">
          <h1 className="m-0 text-base font-medium text-kumo-default">{voie === "reassocier" ? t("Réassocier un écran", "Pair a display again") : t("Ajouter un écran", "Add a display")}</h1>
          {voie && <p className="mt-0.5 mb-0 text-sm text-kumo-subtle max-lg:hidden">{{ lan: t("Sur le réseau local", "On the local network"), remote: t("Ailleurs, par Internet", "Elsewhere, over the internet"), web: t("Dans un navigateur", "In a browser"), reassocier: t("Dans un navigateur", "In a browser") }[voie]}</p>}
          {rang !== undefined && (
            <p className="mt-0.5 mb-0 text-sm text-kumo-subtle lg:hidden">
              {t(`Étape ${rang + 1} sur ${etapes.length} :`, `Step ${rang + 1} of ${etapes.length}:`)} {etapes[rang]?.toLowerCase()}
            </p>
          )}
        </div>
        <div className="relative min-w-0 lg:pt-7">
          {retour && (
            <LinkButton href={lien(retour)} variant="ghost" size="sm" className="mb-3 -ml-1.5 max-sm:h-11"><ArrowLeftIcon size={14} />{t("Retour", "Back")}</LinkButton>
          )}
          <section className="rounded-2xl bg-kumo-base p-5 ring ring-kumo-line sm:p-7">
            <h2 ref={question} tabIndex={-1} className="m-0 text-lg leading-6 font-semibold text-balance wrap-anywhere text-kumo-default outline-none">{titre}</h2>
            <p className="mt-1 mb-0 text-base text-pretty text-kumo-subtle">{texte}</p>
            {children && <div className="mt-6">{children}</div>}
          </section>
          {pied && <div className="mt-4 px-1">{pied}</div>}
        </div>
        <div className="relative max-lg:hidden lg:pt-7">
          {voie && rang !== undefined && (
            <ol aria-label={t("Étapes", "Steps")} className="m-0 flex list-none flex-col gap-3.5 p-0 text-sm">
              {etapes.map((etape, i) => (
                <li key={etape} aria-current={i === rang ? "step" : undefined} className="flex gap-2.5">
                  <span className="mt-[5px] flex size-2.5 shrink-0 items-center justify-center">
                    {i < rang ? <CheckIcon size={12} weight="bold" className="text-kumo-subtle" /> : <span className={cn("size-1.5 rounded-full", i === rang ? "bg-kumo-contrast" : "bg-kumo-interact")} />}
                  </span>
                  <span className={cn("leading-5", i === rang ? "font-medium text-kumo-default" : "text-kumo-subtle")}>{etape}</span>
                </li>
              ))}
            </ol>
          )}
        </div>
      </main>
      <footer className="relative flex shrink-0 flex-wrap items-center gap-x-4 gap-y-1 bg-kumo-canvas px-4 py-3 text-sm text-kumo-subtle md:px-7">
        <Mention etat={etat} />
      </footer>
    </div>
  );
}

/** Filets de guidage et petits carrés aux croisements. */
function Guides() {
  const filet = "absolute top-[-58px] h-[max(100%,100dvh)] border-l border-dashed border-kumo-line";
  const carre = "absolute top-[54px] size-2 rounded-[2px] bg-kumo-canvas ring ring-kumo-line";
  return (
    <div aria-hidden="true" className="pointer-events-none absolute inset-y-0 left-1/2 w-screen -translate-x-1/2 overflow-x-clip max-lg:hidden">
      <div className="absolute inset-x-0 top-[58px] border-t border-dashed border-kumo-line" />
      <div className={cn(filet, "left-[calc(50%-298px)]")} />
      <div className={cn(filet, "left-[calc(50%+298px)]")} />
      <span className={cn(carre, "left-[calc(50%-302px)]")} />
      <span className={cn(carre, "left-[calc(50%+294px)]")} />
    </div>
  );
}

/** Suit un envoi et garde la raison de son refus : la saisie, elle, reste en place. */
function useEnvoi() {
  const [enCours, setEnCours] = useState(false);
  const [refus, setRefus] = useState<string | null>(null);
  const envoyer = async (etape: () => Promise<void>) => {
    setEnCours(true);
    setRefus(null);
    try {
      await etape();
    } catch (erreur) {
      setRefus((erreur as Error).message);
    }
    setEnCours(false);
  };
  return { enCours, refus, envoyer };
}

function Formulaire({ action, enCours, refus, surEnvoi, second, children }: { action: string; enCours: boolean; refus?: string | null; surEnvoi: () => void; second?: ReactNode; children: ReactNode }) {
  return (
    <form
      noValidate
      className="flex flex-col gap-5"
      onSubmit={(e) => {
        e.preventDefault();
        surEnvoi();
      }}
    >
      {refus && <Message ton="error" texte={refus} />}
      {children}
      <div className="flex flex-wrap items-center justify-end gap-2.5 pt-1 max-sm:flex-col-reverse max-sm:items-stretch max-sm:[&>*]:h-11 max-sm:[&>*]:w-full max-sm:[&>*]:justify-center">
        {second}
        <Button type="submit" variant="primary" loading={enCours}>{action}</Button>
      </div>
    </form>
  );
}

const ajouterCetEcran = () => t("Ajouter cet écran", "Add this display");
const pasLui = (vers: string) => <LinkButton href={lien(vers)} variant="secondary">{t("Ce n’est pas lui", "This is not it")}</LinkButton>;

const incomplet = (code: string, format: FormatCode): string | undefined => {
  if (code.length === LONGUEURS[format]) return undefined;
  return format === "chiffres" ? t("Le code contient six chiffres.", "The code has six digits.") : t("Le code contient huit caractères.", "The code has eight characters.");
};

/* --------------------------------------------------------------------- Emplacement */

function Emplacement({ etat }: { etat: Etat }) {
  const { local_pairing, reader } = etat.features;
  return (
    <Cadrage etat={etat} rang={0} titre={t("Où se trouve l’écran ?", "Where is the display?")} texte={t("Cela détermine comment le contrôleur le joindra.", "This determines how the controller will reach it.")}>
      {etat.quota.notices.length > 0 && (
        <div className="mb-5 flex flex-col gap-3">
          <Avis etat={etat} />
          {etat.quota.caption && <p className="m-0 text-sm text-pretty text-kumo-subtle">{etat.quota.caption}</p>}
        </div>
      )}
      <ul className="m-0 flex list-none flex-col gap-2.5 p-0">
        <Choix
          icone={<NetworkIcon size={18} />}
          titre={t("Sur le même réseau que le contrôleur", "On the same network as the controller")}
          texte={
            local_pairing
              ? t("Dans les mêmes locaux, avec un ordinateur Linux branché à l’écran.", "On the same premises, with a Linux computer connected to the display.")
              : t("Ce compte ne peut ajouter que des écrans distants.", "This account can add only remote displays.")
          }
          vers={local_pairing ? "/ajouter/local" : undefined}
        />
        <Choix
          icone={<GlobeHemisphereWestIcon size={18} />}
          titre={t("Ailleurs, relié par Internet", "Elsewhere, connected over the internet")}
          texte={t("Dans un autre lieu, avec un ordinateur Linux branché à l’écran. Aucun port à ouvrir.", "At another location, with a Linux computer connected to the display. No ports to open.")}
          vers="/ajouter/distant"
        />
        {reader && (
          <Choix
            icone={<BrowserIcon size={18} />}
            titre={<>{t("Une tablette ou un téléviseur", "A tablet or a TV")} <Badge variant="outline">{t("Expérimental", "Experimental")}</Badge></>}
            texte={t("Son navigateur suffit, rien à installer. L’écran ne peut pas être éteint d’ici.", "Its browser is enough, nothing to install. The display cannot be turned off from here.")}
            vers="/ajouter/navigateur"
          />
        )}
      </ul>
    </Cadrage>
  );
}

/* -------------------------------------------------------------------- Réseau local */

const LienGuide = () => <a className="cible-etendue inline-block text-kumo-link" href={`${GUIDE}.${t("fr", "en")}.md`} target="_blank" rel="noopener noreferrer">{t("Suivre le guide d’installation", "Follow the installation guide")}</a>;

function SansCode() {
  return (
    <Depliable titre={t("L’écran n’affiche aucun code", "The display shows no code")}>
      <ol className="m-0 flex list-none flex-col gap-4 p-0">
        <Etape numero={1} titre={t("Installez l’agent", "Install the agent")}>{t("Sur l’ordinateur Linux branché à l’écran.", "On the Linux computer connected to the display.")} <LienGuide /></Etape>
        <Etape numero={2} titre={t("Démarrez-le", "Start it")}>{t("L’écran affiche un code et l’adresse de l’ordinateur.", "The display shows a code and the computer’s address.")}</Etape>
        <Etape numero={3} titre={t("Toujours rien ?", "Still nothing?")}>
          {t("Si l’écran affiche déjà un contenu, il est relié à un contrôleur : dissociez-le d’abord de celui-ci.", "If the display already shows some content, it is paired with a controller: unpair it from that one first.")}
        </Etape>
      </ol>
    </Depliable>
  );
}

function LocalDetectes({ etat, detectes }: { etat: Etat; detectes: Detecte[] }) {
  const nouveaux = aAppairer(etat);
  return (
    <Cadrage etat={etat} voie="lan" rang={1} retour="/ajouter" titre={t("Quel écran ajouter ?", "Which display do you want to add?")} texte={t("Voici ceux que le contrôleur voit sur son réseau.", "These are the ones the controller sees on its network.")} pied={<SansCode />}>
      <ul className="m-0 flex list-none flex-col gap-2.5 p-0">
        {nouveaux.length === 0 && (
          <li role="status" className="rounded-xl px-5 py-6 text-center text-base text-pretty text-kumo-subtle ring ring-kumo-hairline">
            {t("Aucun nouvel écran détecté pour le moment. Cette liste se met à jour toute seule.", "No new displays found yet. This list updates by itself.")}
          </li>
        )}
        {nouveaux.map((d) => (
          <Choix key={d.service} icone={<MonitorIcon size={18} />} titre={d.label} texte={<span className="donnee">{adresseCourte(d.agent_url)}</span>} vers={cheminDetecte(d)} />
        ))}
        {detectes.filter((d) => d.paired).map((d) => (
          <Choix key={d.service} icone={<MonitorIcon size={18} />} titre={d.label} texte={t("Déjà relié à un contrôleur. Dissociez-le d’abord de celui-ci.", "Already paired with a controller. Unpair it from that one first.")} />
        ))}
        <Choix icone={<NetworkIcon size={18} />} titre={t("Il n’est pas dans la liste", "It is not in the list")} texte={t("Saisissez l’adresse affichée en bas de l’écran.", "Enter the address shown at the bottom of the display.")} vers="/ajouter/adresse" />
      </ul>
    </Cadrage>
  );
}

const aideCodeLocal = () => t("Il change toutes les cinq minutes.", "It changes every five minutes.");
const libelleCodeLocal = () => t("Code à six chiffres", "Six-digit code");

function LocalCode({ etat, etape }: { etat: Etat; etape: string }) {
  const visible = etat.discovered?.find((d) => encodeURIComponent(d.service) === etape);
  // L’écran peut quitter la liste pendant la saisie, ou parce qu’il vient d’être ajouté : la page le garde.
  const [retenu] = useState(visible);
  const detecte = retenu ?? visible;
  const [code, setCode] = useState("");
  const [essaye, setEssaye] = useState(false);
  const { enCours, refus, envoyer } = useEnvoi();
  if (!detecte)
    return (
      <Cadrage etat={etat} voie="lan" rang={2} retour="/ajouter/local" titre={t("Cet écran n’est plus visible", "This display is no longer visible")} texte={t("Il n’apparaît plus sur le réseau, ou il vient d’être ajouté.", "It no longer appears on the network, or it has just been added.")}>
        <LinkButton href={lien("/ajouter/local")} variant="primary">{t("Revoir les écrans détectés", "See the displays found")}</LinkButton>
      </Cadrage>
    );
  const ajouter = () => {
    setEssaye(true);
    if (incomplet(code, "chiffres")) return;
    void envoyer(async () => {
      const { id } = await appairer("/pair/discovered", { service: detecte.service, code });
      remplacer(cheminTermine(id));
    });
  };
  return (
    <Cadrage etat={etat} voie="lan" rang={2} retour="/ajouter/local" titre={t(`Code de « ${detecte.label} »`, `Code of “${detecte.label}”`)} texte={t("Il est affiché en grand sur l’écran.", "It is shown in large print on the display.")} pied={<SansCode />}>
      <Formulaire action={t("Ajouter l’écran", "Add the display")} enCours={enCours} refus={refus} surEnvoi={ajouter}>
        <SaisieCode format="chiffres" libelle={libelleCodeLocal()} valeur={code} surChange={setCode} aide={aideCodeLocal()} erreur={essaye ? incomplet(code, "chiffres") : undefined} />
      </Formulaire>
    </Cadrage>
  );
}

function LocalAdresse({ etat, parQr = false }: { etat: Etat; parQr?: boolean }) {
  const [scan] = useState(() => {
    const lu = parQr ? dernierScan() : null;
    return lu?.kind === "lan" ? lu : null;
  });
  const [adresse, setAdresse] = useState(scan?.agent_url ?? "");
  const [code, setCode] = useState(scan?.code ?? "");
  const [nom, setNom] = useState("");
  const [essaye, setEssaye] = useState(false);
  const { enCours, refus, envoyer } = useEnvoi();
  const ajouter = () => {
    setEssaye(true);
    if (!adresse.trim() || incomplet(code, "chiffres")) return;
    void envoyer(async () => {
      const champs: Record<string, string> = { agent_url: adresse, code, label: nom.trim() };
      // Le certificat annoncé par le QR code reste exigé.
      if (scan) Object.assign(champs, { agent_fingerprint: scan.agent_fingerprint, display_id: scan.display_id });
      const { id } = await appairer("/pair", champs);
      remplacer(cheminTermine(id));
    });
  };
  return (
    <Cadrage
      etat={etat}
      voie="lan"
      rang={2}
      retour={etat.discovered ? "/ajouter/local" : "/ajouter"}
      titre={scan ? t("Dernière étape", "Last step") : t("Adresse et code de l’écran", "Address and code of the display")}
      texte={
        scan
          ? t("Les informations viennent du QR code. Vérifiez que ce sont bien celles de l’écran, puis confirmez.", "This information comes from the QR code. Check that it matches the display, then confirm.")
          : t("Les deux sont affichés sur l’écran à ajouter.", "Both are shown on the display to add.")
      }
      pied={<SansCode />}
    >
      <Formulaire action={t("Ajouter l’écran", "Add the display")} enCours={enCours} refus={refus} surEnvoi={ajouter}>
        <Input
          label={t("Adresse de l’écran", "Display address")}
          placeholder="192.0.2.11"
          value={adresse}
          onChange={(e) => setAdresse(e.target.value)}
          inputMode="url"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          {...(essaye && !adresse.trim() ? { error: t("Recopiez l’adresse affichée sur l’écran.", "Copy the address shown on the display.") } : { description: t("Affichée en bas de l’écran.", "Shown at the bottom of the display.") })}
        />
        <SaisieCode format="chiffres" libelle={libelleCodeLocal()} valeur={code} surChange={setCode} aide={aideCodeLocal()} erreur={essaye ? incomplet(code, "chiffres") : undefined} />
        <Input
          label={t("Nom", "Name")}
          required={false}
          placeholder={t("Écran du hall", "Lobby display")}
          maxLength={100}
          autoComplete="off"
          value={nom}
          onChange={(e) => setNom(e.target.value)}
          description={t("Pour le reconnaître dans votre liste. Sans nom, son adresse y figure.", "To recognise it in your list. Without a name, its address is shown there.")}
        />
      </Formulaire>
    </Cadrage>
  );
}

/* ------------------------------------------------------------------------- Distant */

/** Réponse de `/remote/claim`, écrite par `describe_pending` dans `rust/src/remote/enrolment_ui.rs`. */
interface DemandeDistante {
  computer: string;
  output: string;
  address: string;
  age: string;
}

const libelleOrigine = () => t("Adresse d’origine", "Source address");
const ligneAge = (age: string) => ({ libelle: t("Demande faite", "Requested"), valeur: t(`il y a ${age}`, `${age} ago`) });
const ligneCode = (code: string) => ({ libelle: "Code", valeur: <span className="donnee">{montrerCode(code, "lettres")}</span> });

function Distant({ etat, etape }: { etat: Etat; etape: string | undefined }) {
  const [scan] = useState(() => {
    const lu = etape === "qr" ? dernierScan() : null;
    return lu?.kind === "remote" ? lu : null;
  });
  const [code, setCode] = useState(scan?.code ?? "");
  const [essaye, setEssaye] = useState(false);
  const [demande, setDemande] = useState<DemandeDistante | null>(null);
  const { enCours, refus, envoyer } = useEnvoi();
  if (etape === "verifier" && demande)
    return (
      <Verification
        etat={etat}
        voie="remote"
        retour="/ajouter/distant"
        titre={t("Est-ce bien votre écran ?", "Is this your display?")}
        texte={t("Ajoutez-le seulement si vous reconnaissez cet ordinateur.", "Add it only if you recognise this computer.")}
        lignes={[
          ligneCode(code),
          { libelle: t("Ordinateur", "Computer"), valeur: demande.computer },
          { libelle: t("Sortie vidéo", "Video output"), valeur: demande.output },
          { libelle: libelleOrigine(), valeur: <span className="donnee">{demande.address}</span> },
          ligneAge(demande.age),
        ]}
        action={ajouterCetEcran()}
        confirmer={async () => {
          const { id } = await appairer("/remote/claim/confirm", { code });
          remplacer(cheminTermine(id));
        }}
      />
    );
  const continuer = () => {
    setEssaye(true);
    if (incomplet(code, "lettres")) return;
    void envoyer(async () => {
      setDemande(await soumettre<DemandeDistante>("/remote/claim", { code }));
      aller("/ajouter/distant/verifier");
    });
  };
  return (
    <Cadrage
      etat={etat}
      voie="remote"
      rang={1}
      retour="/ajouter"
      titre={t("Quel code affiche l’écran ?", "What code does the display show?")}
      texte={
        scan
          ? t("Le code vient du QR code. Vérifiez que c’est bien celui de l’écran.", "The code comes from the QR code. Check that it matches the display.")
          : t("Demandez-le à une personne sur place si vous n’êtes pas devant.", "Ask someone on site if you are not in front of it.")
      }
      pied={
        <div className="flex flex-col items-start gap-1">
          <div className="w-full min-w-0">
            <Depliable titre={t("L’écran n’affiche aucun code", "The display shows no code")}>
              <ol className="m-0 flex list-none flex-col gap-4 p-0">
                <Etape numero={1} titre={t("Installez l’agent sur l’ordinateur de l’écran", "Install the agent on the display’s computer")}><LienGuide /></Etape>
                <Etape numero={2} titre={t("Indiquez-lui l’adresse de ce contrôleur", "Give it the address of this controller")}>
                  {t("Ajoutez ces réglages à sa configuration, puis démarrez-le.", "Add these settings to its configuration, then start it.")}
                  <div className="mt-2.5 flex flex-col gap-3">
                    <Commande texte={`DISPLAY_REMOTE_URL=${etat.controller.remote_url}\nDISPLAY_LANGUAGE=${t("fr", "en")}`} action={t("Copier les réglages", "Copy the settings")} />
                    <SansAdressePublique etat={etat} />
                  </div>
                </Etape>
              </ol>
            </Depliable>
          </div>
          <LinkButton href={lien("/ajouter/jeton")} variant="ghost" size="sm" className="-ml-2.5 max-sm:h-11">{t("Personne ne peut lire l’écran : utiliser un jeton", "Nobody can read the display: use a token")}</LinkButton>
        </div>
      }
    >
      <Formulaire action={t("Continuer", "Continue")} enCours={enCours} refus={refus} surEnvoi={continuer}>
        <Avis etat={etat} />
        <SaisieCode format="lettres" libelle={t("Code à huit caractères", "Eight-character code")} valeur={code} surChange={setCode} aide={t("Il change toutes les dix minutes.", "It changes every ten minutes.")} erreur={essaye ? incomplet(code, "lettres") : undefined} />
      </Formulaire>
    </Cadrage>
  );
}

function SansAdressePublique({ etat }: { etat: Etat }) {
  if (etat.controller.public) return null;
  return (
    <Message
      ton="alert"
      titre={t("Remplacez l’adresse de DISPLAY_REMOTE_URL", "Replace the address of DISPLAY_REMOTE_URL")}
      texte={t(
        "Ce contrôleur n’a pas d’adresse publique réglée : celle-ci ne fonctionne que sur son réseau local. Indiquez celle du proxy ou du tunnel que l’écran distant peut joindre.",
        "This controller has no public address set: this one only works on its local network. Enter the address of the proxy or tunnel that the remote display can reach.",
      )}
    />
  );
}

function Verification({ etat, voie, retour, titre, texte, lignes, action, confirmer }: { etat: Etat; voie: Voie; retour: string; titre: string; texte: string; lignes: { libelle: string; valeur: ReactNode }[]; action: string; confirmer: () => Promise<void> }) {
  const { enCours, refus, envoyer } = useEnvoi();
  return (
    <Cadrage etat={etat} voie={voie} rang={etapesDe(voie).indexOf(t("Vérification", "Check"))} retour={retour} titre={titre} texte={texte}>
      <Formulaire action={action} enCours={enCours} refus={refus} surEnvoi={() => void envoyer(confirmer)} second={pasLui(retour)}>
        <div className="rounded-xl p-4 ring ring-kumo-hairline"><Details lignes={lignes} /></div>
      </Formulaire>
    </Cadrage>
  );
}

function Jeton({ etat }: { etat: Etat }) {
  const [jeton, setJeton] = useState<string | null>(null);
  const { enCours, refus, envoyer } = useEnvoi();
  if (jeton === null)
    return (
      <Cadrage key="demande" etat={etat} voie="remote" rang={1} retour="/ajouter/distant" titre={t("Ajouter un écran avec un jeton", "Add a display with a token")} texte={t("Pour préparer un ordinateur à l’avance, ou quand personne n’est devant l’écran.", "To prepare a computer in advance, or when nobody is in front of the display.")}>
        <Formulaire
          action={t("Générer un jeton", "Generate a token")}
          enCours={enCours}
          refus={refus}
          surEnvoi={() => void envoyer(async () => setJeton((await soumettre<{ token: string }>("/remote/tokens")).token))}
        >
          <Avis etat={etat} />
          <p className="m-0 text-base text-pretty text-kumo-default">
            {t(
              "Le jeton remplace le code : l’ordinateur qui le présente est ajouté sans autre confirmation. Il sert une seule fois et expire au bout de quinze minutes.",
              "The token replaces the code: the computer that presents it is added without further confirmation. It works once and expires after fifteen minutes.",
            )}
          </p>
        </Formulaire>
      </Cadrage>
    );
  return (
    <Cadrage key="jeton" etat={etat} voie="remote" rang={1} retour="/ajouter/distant" titre={t("Copiez ces réglages maintenant", "Copy these settings now")} texte={t("Le jeton ne sera plus affiché. Il expire dans quinze minutes.", "The token will not be shown again. It expires in fifteen minutes.")}>
      <div className="flex flex-col gap-5">
        <Commande texte={`DISPLAY_REMOTE_URL=${etat.controller.remote_url}\nDISPLAY_ENROLMENT_TOKEN=${jeton}\nDISPLAY_LANGUAGE=${t("fr", "en")}`} action={t("Copier les réglages", "Copy the settings")} />
        <SansAdressePublique etat={etat} />
        <ol className="m-0 flex list-none flex-col gap-4 p-0">
          <Etape numero={1} titre={t("Collez-les dans la configuration de l’agent", "Paste them into the agent’s configuration")} />
          <Etape numero={2} titre={t("Démarrez l’agent", "Start the agent")}>{t("L’écran apparaît dans votre liste dès qu’il se connecte.", "The display appears in your list as soon as it connects.")}</Etape>
        </ol>
        <div className="flex justify-end pt-1"><LinkButton href={lien("/")} variant="primary" className="max-sm:h-11 max-sm:w-full max-sm:justify-center">{t("Revenir aux écrans", "Back to displays")}</LinkButton></div>
      </div>
    </Cadrage>
  );
}

/* ---------------------------------------------------------------------- Navigateur */

/** Réponse de `/reader/claim`, écrite par `describe_request` dans `rust/src/reader/claim_ui.rs`. */
interface DemandeNavigateur {
  browser: string;
  address: string;
  age: string;
}

/** `ancien` : un lecteur que le contrôleur connaît déjà, et qui garde sa place, son nom et sa page. */
export function Navigateur({ etat, etape, ancien }: { etat: Etat; etape: string | undefined; ancien?: Ecran }) {
  const [scan] = useState(() => {
    const lu = etape === "qr" ? dernierScan() : null;
    return lu?.kind === "web" ? lu : null;
  });
  const [code, setCode] = useState(nettoyerCode(scan?.code ?? "", "lettres"));
  const [nom, setNom] = useState(scan?.name ?? "");
  const [essaye, setEssaye] = useState(false);
  const [demande, setDemande] = useState<DemandeNavigateur | null>(null);
  const { enCours, refus, envoyer } = useEnvoi();
  const ici = ancien ? cheminReassociation(ancien) : "/ajouter/navigateur";
  const retour = ancien ? cheminEcran(ancien) : "/ajouter";
  if (ancien && !ancien.restore_pending)
    return (
      <Cadrage etat={etat} voie="reassocier" titre={t(`« ${ancien.label} » n’est pas à réassocier`, `“${ancien.label}” does not need to be paired again`)} texte={t("Ce contrôleur accepte déjà cet écran.", "This controller already accepts this display.")}>
        <LinkButton href={lien(retour)} variant="primary">{t("Voir l’écran", "View display")}</LinkButton>
      </Cadrage>
    );
  const champs = { code, name: nom.trim(), replace_surface_id: ancien?.id ?? "" };
  if (etape === "verifier" && demande)
    return (
      <Verification
        etat={etat}
        voie={ancien ? "reassocier" : "web"}
        retour={ici}
        titre={t("Est-ce bien votre appareil ?", "Is this your device?")}
        texte={t("Ajoutez-le seulement si ces informations correspondent.", "Add it only if these details match.")}
        lignes={[
          { libelle: t("Nom", "Name"), valeur: ancien?.label ?? champs.name },
          ligneCode(code),
          { libelle: t("Navigateur", "Browser"), valeur: demande.browser },
          { libelle: libelleOrigine(), valeur: <span className="donnee">{demande.address}</span> },
          ligneAge(demande.age),
        ]}
        action={ancien ? t("Réassocier ce lecteur", "Pair this player again") : ajouterCetEcran()}
        confirmer={async () => {
          const { id, message } = await appairer("/reader/claim/confirm", champs);
          if (!ancien) return remplacer(cheminTermine(id));
          annoncer(message);
          remplacer(retour);
        }}
      />
    );
  const continuer = () => {
    setEssaye(true);
    if (incomplet(code, "lettres") || (!ancien && !champs.name)) return;
    void envoyer(async () => {
      setDemande(await soumettre<DemandeNavigateur>("/reader/claim", champs));
      aller(`${ici}/verifier`);
    });
  };
  const connus = ancien ? [] : etat.displays.filter((e) => e.transport === "web" && e.restore_pending);
  return (
    <Cadrage
      etat={etat}
      voie={ancien ? "reassocier" : "web"}
      rang={ancien ? 0 : 1}
      retour={retour}
      titre={ancien ? t(`Réassocier « ${ancien.label} »`, `Pair “${ancien.label}” again`) : scan ? t("Donnez un nom à cet écran", "Give this display a name") : t("Ouvrez le lecteur sur l’appareil", "Open the player on the device")}
      texte={
        scan
          ? t("Le code vient du QR code. Vérifiez que c’est bien celui de l’écran.", "The code comes from the QR code. Check that it matches the display.")
          : ancien
            ? t("Son nom et sa page sont conservés, sans prendre de place de plus. Ouvrez de nouveau le lecteur sur l’appareil :", "Its name and page are kept, without using another slot. Open the player on the device again:")
            : t("Dans le navigateur de la tablette ou du téléviseur, allez à cette adresse :", "In the browser of the tablet or TV, go to this address:")
      }
      pied={
        connus.length > 0 && (
          <Depliable titre={t("C’est un lecteur que ce contrôleur connaît déjà", "This controller already knows this player")}>
            <ul className="m-0 flex list-none flex-col gap-2.5 p-0">
              {connus.map((e) => <Choix key={e.id} icone={<BrowserIcon size={18} />} titre={e.label} texte={t("Le réassocier : il garde sa page et sa place.", "Pair it again: it keeps its page and its slot.")} vers={`${cheminReassociation(e)}${scan ? "/qr" : ""}`} />)}
            </ul>
          </Depliable>
        )
      }
    >
      <Formulaire action={t("Continuer", "Continue")} enCours={enCours} refus={refus} surEnvoi={continuer}>
        {!scan && <ClipboardText size="base" text={etat.controller.reader_url ?? ""} className="cible w-full" labels={{ copyAction: t("Copier l’adresse du lecteur", "Copy the player’s address") }} tooltip={{ text: t("Copier", "Copy"), copiedText: t("Copié", "Copied") }} />}
        {!ancien && <Avis etat={etat} />}
        <SaisieCode format="lettres" libelle={t("Code affiché par le lecteur", "Code shown by the player")} valeur={code} surChange={setCode} aide={t("Il change toutes les cinq minutes.", "It changes every five minutes.")} erreur={essaye ? incomplet(code, "lettres") : undefined} />
        {!ancien && (
          <Input
            label={t("Nom de cet écran", "Name of this display")}
            placeholder={t("Télévision du hall", "Lobby TV")}
            maxLength={100}
            autoComplete="off"
            value={nom}
            onChange={(e) => setNom(e.target.value)}
            {...(essaye && !champs.name ? { error: t("Donnez un nom à cet écran.", "Give this display a name.") } : { description: t("Pour le reconnaître dans votre liste.", "To recognise it in your list.") })}
          />
        )}
      </Formulaire>
    </Cadrage>
  );
}

/* ------------------------------------------------------------------------- Terminé */

const cheminTermine = (id: string): string => `/ajouter/termine/${encodeURIComponent(id)}`;

function Termine({ etat, ecran }: { etat: Etat; ecran: Ecran | undefined }) {
  if (ecran) return <PremierePage key={ecran.id} etat={etat} ecran={ecran} />;
  return (
    <Cadrage etat={etat} titre={t("Écran introuvable", "Display not found")} texte={t("Il a été dissocié, ou l’adresse est incomplète.", "It was unpaired, or the address is incomplete.")}>
      <LinkButton href={lien("/")} variant="primary">{t("Voir les écrans", "View displays")}</LinkButton>
    </Cadrage>
  );
}

function PremierePage({ etat, ecran }: { etat: Etat; ecran: Ecran }) {
  const { champ, envoyer, enCours, action } = useChoixPage(ecran);
  const fiche = cheminEcran(ecran);
  return (
    <Cadrage
      etat={etat}
      voie={ecran.transport}
      rang={3}
      titre={<span className="flex items-start gap-2.5"><CheckCircleIcon size={24} weight="fill" className="shrink-0 text-kumo-success" />{t(`« ${ecran.label} » est ajouté`, `“${ecran.label}” has been added`)}</span>}
      texte={ecran.navigate ? t("Quelle page voulez-vous y afficher ?", "Which page do you want to show on it?") : t("Cet écran ne permet pas de choisir sa page d’ici.", "This display does not let you choose its page from here.")}
    >
      {ecran.navigate ? (
        <Formulaire action={action} enCours={enCours} surEnvoi={() => void envoyer(() => remplacer(fiche))} second={<LinkButton href={lien(fiche)} variant="secondary">{t("Plus tard", "Later")}</LinkButton>}>
          {champ}
        </Formulaire>
      ) : (
        <LinkButton href={lien(fiche)} variant="primary">{t("Voir l’écran", "View display")}</LinkButton>
      )}
    </Cadrage>
  );
}
