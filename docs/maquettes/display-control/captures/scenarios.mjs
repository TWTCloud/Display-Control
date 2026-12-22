/**
 * Un scénario = une adresse de la maquette, puis au besoin quelques gestes. Les gestes visent des libellés
 * visibles ou accessibles : une interface qui les garde peut rejouer les mêmes scénarios.
 *
 * `entier` : toute la page, pas seulement ce qui tient à l’écran.
 * `largeurs`, `modes` : quand toutes les variantes n’apportent rien.
 */
const clic = (page, nom, options = {}) => page.getByRole("button", { name: nom, exact: true, ...options }).first().click();
const entree = (page, nom) => page.getByRole("menuitem", { name: nom }).first().click();
const fenetre = (page) => page.locator('[role="dialog"], [role="alertdialog"]').first().waitFor();
const actions = (page, ecran) => page.getByRole("button", { name: `Autres actions pour ${ecran}` }).locator("visible=true").click();

export const SCENARIOS = [
  /* Premier lancement */
  { id: "01-installation-ecran", titre: "Premier lancement, sur la machine du contrôleur (rendu serveur)", route: "/appareil/installation?montrer=normal", entier: true, largeurs: [1440], modes: ["sombre"] },
  { id: "02-premier-compte", titre: "Créer le premier compte (rendu serveur)", route: "/premier-lancement?montrer=normal", entier: true },
  { id: "03-premier-compte-aide", titre: "Créer le premier compte, aide dépliée", route: "/premier-lancement?montrer=refus", entier: true, gestes: (page) => clic(page, "Je ne vois pas ce code") },

  /* Écrans */
  { id: "10-ecrans", titre: "Écrans", route: "/?montrer=normal", entier: true },
  { id: "11-ecrans-menu-reduit", titre: "Écrans, menu latéral réduit", route: "/?montrer=normal&menu=reduit", entier: true, largeurs: [1440] },
  { id: "12-menu-mobile", titre: "Menu ouvert sur téléphone", route: "/?montrer=normal", largeurs: [390], gestes: (page) => clic(page, "Ouvrir le menu") },
  { id: "13-ecrans-vide", titre: "Aucun écran : premier ajout", route: "/?montrer=vide", entier: true },
  { id: "14-ecrans-chargement", titre: "Chargement de la liste", route: "/?montrer=chargement" },
  { id: "15-ecrans-panne", titre: "Contrôleur injoignable", route: "/?montrer=panne" },
  { id: "16-ecrans-limite", titre: "Limite d’écrans atteinte", route: "/?montrer=limite", entier: true },
  { id: "17-ecrans-a-verifier", titre: "Écrans à vérifier seulement", route: "/?montrer=normal", gestes: (page) => page.getByRole("button", { name: "2 à vérifier" }).click() },
  { id: "18-ecrans-filtre", titre: "Liste des filtres", route: "/?montrer=normal", gestes: async (page) => { await page.getByRole("combobox", { name: "Filtrer les écrans" }).click(); await page.getByRole("option").first().waitFor(); } },
  { id: "19-ecrans-actions", titre: "Actions d’un écran", route: "/?montrer=normal", gestes: (page) => actions(page, "boutique · HDMI-1") },
  { id: "20-recherche", titre: "Recherche rapide", route: "/?montrer=normal", gestes: async (page) => { await page.getByRole("button", { name: /Recherche rapide/ }).first().click(); await page.getByPlaceholder("Nom d’un écran, page affichée, réglage…").waitFor(); } },
  { id: "21-aide", titre: "Menu d’aide", route: "/?montrer=normal", gestes: (page) => clic(page, "Aide") },
  { id: "22-comment-ca-marche", titre: "Comment ça marche ?", route: "/?montrer=normal", gestes: async (page) => { await clic(page, "Comment ça marche ?"); await fenetre(page); } },
  { id: "23-a-propos", titre: "À propos de ce contrôleur", route: "/?montrer=normal", gestes: async (page) => { await clic(page, "Aide"); await entree(page, "À propos de ce contrôleur"); await fenetre(page); } },
  { id: "24-menu-compte", titre: "Menu du compte et choix du thème", route: "/?montrer=normal", gestes: (page) => clic(page, "Mon compte") },

  /* Fiche */
  { id: "30-fiche-distant", titre: "Fiche d’un écran distant en ligne", route: "/ecrans/boutique?montrer=normal", entier: true },
  { id: "31-fiche-hors-ligne", titre: "Fiche hors ligne", route: "/ecrans/entrepot?montrer=normal", entier: true },
  { id: "32-fiche-eteint", titre: "Fiche éteinte", route: "/ecrans/atelier?montrer=normal", entier: true },
  { id: "33-fiche-ressource", titre: "Fiche affichant une ressource partagée", route: "/ecrans/reunion?montrer=normal", entier: true },
  { id: "34-fiche-local-avance", titre: "Fiche du réseau local, réglages avancés dépliés", route: "/ecrans/accueil-1?montrer=normal", entier: true, gestes: (page) => clic(page, "Réglages avancés et informations techniques") },
  { id: "35-fiche-sans-page", titre: "Fiche sans page choisie", route: "/ecrans/accueil-2?montrer=normal", entier: true },
  { id: "36-fiche-lecteur-erreur", titre: "Fiche d’un lecteur web en erreur", route: "/ecrans/tablette?montrer=normal", entier: true },
  { id: "37-changer-page", titre: "Changer la page", route: "/ecrans/boutique?montrer=normal", gestes: async (page) => { await clic(page, "Changer la page"); await fenetre(page); } },
  { id: "38-changer-page-ressource", titre: "Changer la page, ressource partagée", route: "/ecrans/boutique?montrer=normal", gestes: async (page) => { await clic(page, "Changer la page"); await page.getByRole("tab", { name: "Ressource partagée" }).click(); } },
  {
    id: "39-changer-page-refus", titre: "Changer la page, adresse refusée", route: "/ecrans/tablette?montrer=normal",
    gestes: async (page) => {
      await page.getByRole("button", { name: "Changer la page" }).first().click();
      await page.getByLabel("Adresse de la page").fill("http://plan.example.com");
      await clic(page, "Afficher la page");
    },
  },
  {
    id: "40-changer-page-injoignable", titre: "Changer la page, écran injoignable", route: "/ecrans/accueil-1?montrer=injoignable",
    gestes: async (page) => { await clic(page, "Changer la page"); await clic(page, "Afficher la page"); await page.getByText("Écran injoignable").waitFor(); },
  },
  {
    id: "41-page-envoyee", titre: "Page envoyée, l’écran la charge", route: "/ecrans/boutique?montrer=normal",
    gestes: async (page) => {
      await clic(page, "Changer la page");
      await page.getByLabel("Adresse de la page").fill("menu.example.com/soir");
      await clic(page, "Afficher la page");
      await page.getByText("Page envoyée à « boutique · HDMI-1 »").first().waitFor();
    },
  },
  { id: "42-dissocier", titre: "Confirmer la dissociation", route: "/ecrans/accueil-1?montrer=normal", gestes: async (page) => { await clic(page, "Dissocier…"); await fenetre(page); } },
  { id: "43-dissocier-echec", titre: "Dissociation refusée, écran injoignable", route: "/ecrans/accueil-1?montrer=injoignable", gestes: async (page) => { await clic(page, "Dissocier…"); await clic(page, "Dissocier l’écran"); await page.getByText("Écran injoignable").waitFor(); } },
  { id: "44-changer-ecran", titre: "Passer d’un écran à l’autre", route: "/ecrans/boutique?montrer=normal", gestes: (page) => clic(page, "Changer d’écran") },
  { id: "45-fiche-reassocier", titre: "Lecteur web à réassocier", route: "/ecrans/tablette?montrer=restauration", entier: true },
  { id: "46-fiche-source-hors-ligne", titre: "Agent de la ressource hors ligne", route: "/ecrans/reunion?montrer=agent-hors-ligne", entier: true },

  /* Ajout */
  { id: "50-ajouter", titre: "Où se trouve l’écran ?", route: "/ajouter?montrer=normal", entier: true },
  { id: "51-ajouter-local", titre: "Écrans détectés, aide dépliée", route: "/ajouter/local?montrer=normal", entier: true, gestes: (page) => clic(page, "L’écran n’affiche aucun code") },
  { id: "52-ajouter-local-vide", titre: "Aucun écran détecté", route: "/ajouter/local?montrer=detection-vide", entier: true },
  { id: "53-ajouter-local-adresse", titre: "Ajout par adresse", route: "/ajouter/local/adresse?montrer=normal", entier: true },
  { id: "54-ajouter-local-code-refuse", titre: "Code refusé", route: "/ajouter/local/comptoir-1?montrer=code-refuse", entier: true },
  { id: "55-ajouter-local-qr", titre: "Arrivée par le QR code", route: "/ajouter/local/comptoir-1?montrer=normal&code=482915", entier: true },
  { id: "56-ajouter-distant", titre: "Écran distant, aide dépliée", route: "/ajouter/distant?montrer=normal", entier: true, gestes: (page) => clic(page, "L’écran n’affiche aucun code") },
  { id: "57-ajouter-distant-verifier", titre: "Écran distant, vérification", route: "/ajouter/distant/verifier?montrer=normal&code=K7MQ4XPD", entier: true },
  { id: "58-ajouter-jeton", titre: "Jeton généré, contrôleur sans adresse publique", route: "/ajouter/distant/jeton?montrer=sans-adresse-publique", entier: true },
  { id: "59-ajouter-navigateur", titre: "Lecteur web : code et nom", route: "/ajouter/navigateur?montrer=normal", entier: true },
  { id: "60-ajouter-navigateur-verifier", titre: "Lecteur web : vérification", route: "/ajouter/navigateur/verifier?montrer=normal&code=R4TN9HWB&nom=T%C3%A9l%C3%A9vision%20du%20hall", entier: true },
  { id: "61-ajouter-termine", titre: "Écran ajouté, choisir sa page", route: "/ajouter/termine/accueil-2?montrer=normal", entier: true },

  /* Ressources partagées */
  { id: "70-ressources", titre: "Ressources partagées", route: "/ressources?montrer=normal", entier: true },
  { id: "71-ressources-activer", titre: "Vérifier avant d’activer, détails dépliés", route: "/ressources/stocks?montrer=normal", gestes: (page) => clic(page, "Détails techniques") },
  { id: "72-ressources-afficher", titre: "Afficher sur un écran", route: "/ressources?montrer=normal", gestes: async (page) => { await page.getByRole("button", { name: "Afficher Suivi de production sur un écran" }).click(); await fenetre(page); } },
  { id: "73-ressources-desactiver", titre: "Confirmer la désactivation", route: "/ressources?montrer=normal", gestes: async (page) => { await actions(page, "Suivi de production"); await entree(page, "Désactiver…"); await fenetre(page); } },
  { id: "74-ressources-retirer", titre: "Confirmer le retrait d’un accès", route: "/ressources?montrer=normal", gestes: async (page) => { await page.getByRole("button", { name: /^Retirer l’accès de/ }).click(); await fenetre(page); } },
  { id: "75-ressources-vide", titre: "Aucune ressource, exemple déplié", route: "/ressources?montrer=sans-ressources", entier: true, gestes: (page) => clic(page, "Voir un exemple de fichier") },

  /* Compte */
  { id: "80-compte", titre: "Compte et accès", route: "/compte?montrer=normal", entier: true, gestes: (page) => clic(page, "Créer un compte pour une autre personne") },
  { id: "81-compte-codes-bas", titre: "Presque plus de codes de secours", route: "/compte?montrer=codes-bas", entier: true },
  { id: "82-compte-mot-de-passe", titre: "Changer le mot de passe", route: "/compte?montrer=normal", gestes: async (page) => { await clic(page, "Changer"); await fenetre(page); } },
  { id: "83-second-facteur", titre: "Activer le second facteur", route: "/compte?montrer=normal", gestes: async (page) => { await clic(page, "Activer"); await fenetre(page); } },
  { id: "84-codes-secours", titre: "Codes de secours, montrés une fois", route: "/compte?montrer=normal", gestes: async (page) => { await clic(page, "Activer"); await page.getByLabel("Code affiché par l’application").fill("123456"); await page.getByRole("dialog").getByRole("button", { name: "Activer", exact: true }).click(); await page.getByText("Second facteur activé").waitFor(); } },
  { id: "85-compte-supprimer", titre: "Supprimer le compte", route: "/compte?montrer=second-facteur", gestes: async (page) => { await clic(page, "Supprimer…"); await fenetre(page); } },
  { id: "86-compte-gere", titre: "Compte géré par la configuration", route: "/compte?montrer=gere", entier: true },

  /* Connexion et récupération */
  { id: "90-connexion", titre: "Connexion (rendu serveur)", route: "/connexion?montrer=normal", entier: true },
  { id: "91-connexion-refus", titre: "Identifiants refusés", route: "/connexion?montrer=refus", entier: true },
  { id: "92-connexion-code", titre: "Code du second facteur", route: "/connexion/code?montrer=normal", entier: true },
  { id: "93-oubli-envoye", titre: "E-mail de récupération envoyé", route: "/oubli/envoye?montrer=normal", entier: true },
  { id: "94-oubli-nouveau", titre: "Nouveau mot de passe", route: "/oubli/nouveau?montrer=normal", entier: true },
  { id: "95-lien-expire", titre: "Lien expiré", route: "/oubli/nouveau?montrer=lien-expire", entier: true },
  { id: "96-inscription", titre: "Inscription", route: "/inscription?montrer=normal", entier: true },
  { id: "97-activation", titre: "Activer le compte depuis l’e-mail", route: "/inscription/activer?montrer=normal", entier: true },
  { id: "98-erreur", titre: "Session expirée", route: "/erreur/session?montrer=normal", entier: true },

  /* Pages de l’appareil */
  { id: "a1-appairage", titre: "Appareil : appairage sur le réseau local (rendu serveur)", route: "/appareil/appairage?montrer=normal", entier: true, largeurs: [1440], modes: ["sombre"] },
  { id: "a2-appairage-distant", titre: "Appareil : appairage distant", route: "/appareil/appairage?montrer=distant", entier: true, largeurs: [1440], modes: ["sombre"] },
  { id: "a3-connexion", titre: "Appareil : obtention du code", route: "/appareil/etat?montrer=normal", entier: true, largeurs: [1440], modes: ["sombre"] },
  { id: "a4-reconnexion", titre: "Appareil : contrôleur indisponible", route: "/appareil/etat?montrer=reconnexion", entier: true, largeurs: [1440], modes: ["sombre"] },
  { id: "a5-pret", titre: "Appareil : prêt à diffuser", route: "/appareil/pret?montrer=normal", entier: true, largeurs: [1440], modes: ["sombre"] },
  { id: "a6-telephone", titre: "Téléphone, après le QR code", route: "/appareil/lien?montrer=normal", entier: true, largeurs: [390] },
  { id: "a7-telephone-expire", titre: "Téléphone, code expiré", route: "/appareil/lien?montrer=lien-expire", entier: true, largeurs: [390], modes: ["clair"] },
];
