# Console React : découpage du portage

Interface de la maquette (branche `design/maquette-display-control`) portée dans le produit.

## Principes

- La console est servie sous `/app/`, **seulement si** `DISPLAY_CONTROL_CONSOLE_APP=1`. Sans la variable, rien ne
  change : `/` et toutes les pages actuelles restent identiques.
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
| Écrans détectés, appairage par code | `/pair/discovered` | Console | 3 | Oui |
| Appairage par adresse, pré-rempli par QR code (`/?pair=…`) | `/pair` | Console ; le lien du QR code ouvre toujours `/` | 3 | Oui |
| Écran distant : code et confirmation, jeton | `/remote/claim`, `/remote/tokens` | Console ; `/?claim=…` ouvre toujours `/` | 3 | Oui |
| Lecteur web : code, confirmation, remplacement | `/claim`, `/reader/claim` | Console ; `/claim` reste | 3 | Oui |
| Ressources partagées : activer, désactiver, affecter, retirer | `/relay/{resource}/{action}` | Console | 4 | Oui |
| Mot de passe, second facteur, codes de secours, suppression | `/account/…` | Console | 4 | Oui |
| Liaison et confirmation d’identité externe | `/account/identity/…` | Serveur (envois venus d’un autre site), ouverte depuis la console | 4 | Oui |
| Adresse et empreinte du contrôleur, déconnexion | `/`, `/logout` | Console | 1 | Oui |
| Connexion, second facteur, proxy, fournisseurs | `/login…` | Serveur, restylée | 5 | |
| Premier compte, installation, inscription, récupération | `/setup`, `/signup`, `/recover`, `/join` | Serveur, restylée | 5 | |
| Écran prêt, erreurs | `/pairing/success/{ticket}` | Serveur, restylée | 5 | |
| Agent : appairage, état, lien du QR code | agent | Serveur, restylée | 5 | |
| Lecteur web affiché sur l’écran | `/reader/…` | Inchangé | | |

## Hors périmètre

Ce que la maquette liste comme absent du code (invitations, rôles, jetons d’API, noms d’écrans détectés, remise à
zéro d’une page, sessions ouvertes) n’est pas développé. Faire de la console la page d’accueil par défaut reste une
décision à prendre.
