# Console React : découpage du portage

Interface de la maquette (branche `design/maquette-display-control`) portée dans le produit.

## Principes

- La console est servie sous `/app/`, **seulement si** `DISPLAY_CONTROL_CONSOLE_APP=1`. Sans la variable, `/` et toutes
  les pages actuelles gardent leur fonctionnement. Leur apparence change dans les deux cas : c’est le lot 5.
- Le moteur ne change pas. La console lit un état en JSON et envoie **les mêmes formulaires** que les pages actuelles,
  avec le même cookie, le même jeton CSRF et les mêmes contrôles ; seul le format de la réponse est négocié
  (`Accept: application/json`).
- Français et anglais, comme aujourd’hui, selon `Accept-Language`.
- Ce qui n’est pas repris reste une page rendue par le serveur, atteignable depuis la console et listé ci-dessous.

## Lots, dans l’ordre

| Lot | Contenu |
|---|---|
| 1. Socle | `console/` (Vite, React, Kumo, thème de la maquette, FR/EN), fichiers embarqués par `build.rs`, route `/app/` et sa politique de contenu, réponses JSON, état commun, coquille et pied de page, étapes CI et Docker |
| 2. Écrans | Liste avec un état par écran, fiche, changement de page, rafraîchissement, alimentation, canal, dissociation, limite d’écrans |
| 3. Ajout | Écrans détectés, adresse et code, écran distant (code, confirmation, jeton), lecteur web (code, confirmation, réassociation) |
| 4. Ressources et compte | Ressources partagées ; mot de passe, second facteur, codes de secours, service externe, suppression |
| 5. Pages serveur | Palette, Hanken Grotesk, badges à 8 px et mention sur les pages askama du contrôleur et de l’agent |
| 6. Vérification | Parité ligne par ligne, tests Rust, console et boîte noire, captures sans écran |

## Parité

« Serveur » : la page actuelle reste la seule, ou reste en place à côté de la console. « Fait » : porté et essayé ;
en attendant, la console renvoie vers la page actuelle.

| Fonction actuelle | Route | Cible | Lot | Fait |
|---|---|---|---|---|
| Liste des écrans, états, limite d’écrans | `/` | Console | 2 | Oui |
| Page affichée, rafraîchir, alimentation, canal, dissocier | `/displays/{id}/{action}` | Console | 2 | Oui |
| Écrans détectés, sous le nom qu’ils annoncent (100 caractères au plus, caractères invisibles retirés), appairage par code | `/pair/discovered` | Console | 3 | Oui ; nettoyage du nom codé, à essayer |
| Appairage par adresse, pré-rempli par QR code (`/?pair=…`) | `/pair` | Console ; le lien du QR code ouvre `/`, qui renvoie à la console quand elle est activée | 3 | Oui |
| Nom facultatif donné à l’ajout par adresse et code (constat C18, sauf le changement de nom ensuite) | `/pair` | Console et serveur | 3 | Codé, à essayer |
| Écran distant : code et confirmation, jeton | `/remote/claim`, `/remote/tokens` | Console ; `/?claim=…` suit la même règle | 3 | Oui |
| Lecteur web : code, confirmation, remplacement | `/claim`, `/reader/claim` | Console ; `/claim` reste | 3 | Oui |
| Ressources partagées : activer, désactiver, affecter, retirer | `/relay/{resource}/{action}` | Console | 4 | Oui |
| Mot de passe, second facteur, codes de secours, suppression | `/account/…` | Console | 4 | Oui |
| Liaison et confirmation d’identité externe | `/account/identity/…` | Serveur (envois venus d’un autre site), ouverte depuis la console | 4 | Oui |
| Adresse et empreinte du contrôleur, déconnexion | `/`, `/logout` | Console | 1 | Oui |
| Connexion, second facteur, proxy, fournisseurs | `/login…` | Serveur, restylée | 5 | Oui |
| Premier compte, installation, inscription, récupération | `/setup`, `/signup`, `/recover`, `/join` | Serveur, restylée | 5 | Oui |
| Écran prêt, erreurs | `/pairing/success/{ticket}` | Serveur, restylée | 5 | Oui |
| Agent : appairage, état, lien du QR code | agent | Serveur, restylée | 5 | Oui |
| Lecteur web affiché sur l’écran | `/reader/…` | Inchangé | | |
| Code du QR repris par la console, sans le mettre dans son adresse | `/?pair=…`, `/?claim=…` | Console | 6 | Codé, à essayer |
| Retour à la console après une connexion demandée depuis elle | `/app/`, `/login` | Console | 6 | Codé, à essayer |
| Alerte « Réseaux élargis » sur chaque ressource, sans ouvrir son détail | `/` | Console | 6 | Codé, à essayer |
| Titre d’onglet propre à chaque page | toutes | Console | 6 | Codé, à essayer |
| Adresse de page mal écrite refusée avant l’envoi, comme le champ `url` actuel | `/displays/{id}/url` | Console | 6 | Codé, à essayer |
| Remettre à zéro la page : l’écran revient à celle affichée juste après son ajout, sans page choisie | `/displays/{id}/reset` (nouvelle) | Console, sur la fiche ; pas de bouton sur la page actuelle | 6 | Codé, à essayer |
| Mauvaise méthode ou panne : page d’erreur avec retour, ou JSON pour la console | toutes sauf `/v1/` et `/v2/` | Console et serveur | 6 | Codé, à essayer |
| Jetons d’API personnels : créer, lister, révoquer (nouveau, sans page serveur) | `/account/api-tokens`, `/account/api-tokens/revoke` | Console | 7 | Codé, à essayer |
| Sessions ouvertes du compte : appareil, dernière activité, en fermer une ou toutes les autres | `/app/api/sessions…` | Console seule : la page actuelle ne les montre pas | 6 | Codé, à essayer |
| Bouton des messages lu « Fermer » au lieu de « Close » | toutes | Console | 6 | Codé, à essayer |
| Horloge de l’en-tête, au fuseau du contrôleur | `/` | Non portée : absente de la maquette | | Non |
| Étiquette « BETA » de l’en-tête | toutes | Non portée : la console affiche la version en pied de page | | Non |

## Pages rendues par le serveur

Même palette et même police que la console, embarquée dans la page (`font-src data:`) : le kiosque affiche ses pages
sans serveur. Trois familles, tests à l’appui :

| Famille | Pages | Pied de page | Thème |
|---|---|---|---|
| Session ouverte | Tableau de bord, compte, confirmation d’identité, ajout d’un écran distant ou d’un lecteur web, jeton, erreurs | Avec la version | Celui du système |
| Sans session | Connexion, second facteur, premier compte, inscription, activation, récupération, erreurs, page du téléphone après le QR code | Sans la version | Celui du système |
| Affichées par un écran | Installation, appairage, connexion au contrôleur, reconnexion, écran prêt | Aucun | Sombre |

L’étiquette « BETA » de l’en-tête suit la même règle : la version n’y figure que si la session est ouverte.

## Sessions ouvertes

Le contrôleur ne garde que l’empreinte du jeton de session. La liste donne à chaque session une référence dérivée de
cette empreinte : elle sert à la désigner, jamais à l’ouvrir.

- **Appareil** : navigateur et système, retenus à la première page ouverte avec la session (migration 12, table
  `auth_session_devices`). Rien d’autre n’est gardé : ni en-tête complet, ni adresse IP. Une session ouverte avant la
  mise à jour reçoit son nom à sa prochaine visite ; d’ici là, elle s’affiche « Appareil inconnu ».
- **Dernière activité** : déduite de l’échéance, à la minute près. Les relectures automatiques ne comptent pas. Changer
  la durée des sessions décale ce qui est affiché jusqu’à la prochaine visite de chacune.
- **Fermer** : même jeton CSRF, même preuve (mot de passe et code, ou identité confirmée) et même limite d’essais que
  les autres changements du compte. La session en cours se ferme par la déconnexion.
- Sans la console ou avec un mot de passe partagé, ces routes répondent 404.

## Priorité 1 de l’audit de décembre 2026

État dans la console des points C01 à C06 de `docs/audit-ui-2026-12.md`. Relu dans le code et couvert par les tests
cités ; rien n’a été essayé sur un vrai téléphone.

| Point | Dans la console |
|---|---|
| C01 Adresse d’écran mal écrite | Refusée par le contrôleur avec un message ; la saisie reste dans le formulaire |
| C02 Activation du compte par e-mail | Page du serveur : le formulaire garde le lien et explique le refus |
| C03 État des écrans | Un état par écran, donné par le contrôleur ; vert seulement pour un écran joint |
| C04 Erreurs sans mise en page | Page d’erreur avec retour, ou message JSON, aussi pour 405 et 500 (`rust/src/web/mod.rs`) |
| C05 Téléphone | Sous 700 px : champs à 16 px, textes à 12 px au moins, cibles de 44 px (`console/src/theme.css`) |
| C06 Contrastes | Textes à 4,5:1 et contours à 3:1 au moins, dans les deux thèmes |

## Invitations

Demandées pour la console le 25 décembre 2026, non développées : le contrôleur n’en a aucune. Les pages actuelles n’en
proposent pas non plus, il n’y a donc rien à porter.

| Besoin | Dans le contrôleur aujourd’hui |
|---|---|
| Lister, créer, annuler une invitation | Aucune route, aucune table ; `email_tokens` n’accepte que `signup` et `recovery` |
| Copier un lien | Aucun lien à montrer. Celui de `/join` confirme une inscription demandée par la personne elle-même : envoyé par e-mail, valable 24 heures, une seule fois |
| Rejoindre l’espace d’un autre compte | Impossible : l’index unique `users_workspace` limite chaque espace à un compte |
| Droit d’inviter | Aucun rôle. Le compte défini par `DISPLAY_ADMIN_EMAIL` ne peut rien sur les autres comptes |
| Obtenir un compte sans invitation | Inscription par e-mail si elle est ouverte, fournisseur externe pour les domaines autorisés, ou `create-account` sur la machine |

À décider avant de coder, car le serveur en dépend :

- **Inviter à créer un compte séparé** : la personne reçoit son propre espace, vide. Le modèle actuel suffit, mais il
  faut dire qui a le droit d’inviter.
- **Inviter dans son espace** : il faut plusieurs comptes par espace et des rôles. `docs/specs/lot-5-comptes.md` (§1.4)
  l’écarte ; à faire après le lot des rôles.

Dans les deux cas : droits contrôlés par le serveur, seule l’empreinte du lien gardée, lien montré une fois à sa
création et jamais journalisé, annulation confirmée, copie possible en HTTP sur le réseau local.

## Hors périmètre

Ce que la maquette liste comme absent du code (invitations, rôles, jetons d’API, noms d’écrans détectés, remise à
zéro d’une page, sessions ouvertes) n’est développé que si une ligne des tableaux ci-dessus le dit. Faire de la
console la page d’accueil par défaut reste une décision à prendre.
