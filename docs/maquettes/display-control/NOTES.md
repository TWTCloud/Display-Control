# Notes de conception

Maquette établie à partir du code de `main` (05c2d4b), pas de la documentation. Le code fait foi partout où les
deux diffèrent.

## Choix principaux

- **Trois entrées de menu** : Écrans, Ressources partagées, Compte et accès. Les deux dernières disparaissent
  quand le contrôleur ne les propose pas (relais non configuré, mot de passe partagé).
- **Une ligne par écran, un seul état par ligne**, les écrans à vérifier en premier. « Changer la page » est
  l’action principale ; le reste est dans le menu `…`.
- **L’état dit ce que le contrôleur sait vraiment.** Un écran du réseau local n’est pas surveillé : la maquette
  l’écrit, au lieu d’afficher « En ligne ». Un écran distant passe hors ligne après 60 secondes.
- **Ajout en une question par page** : où est l’écran, son code, vérification, sa page. La saisie d’une adresse et
  le jeton sont des liens discrets, pas des choix de départ.
- **Fiche** : le schéma relie la page à l’écran. Ce n’est pas une miniature, le contrôleur n’en reçoit pas. Canal
  de mise à jour et empreinte du certificat sont repliés.
- **Erreurs sur place** : la fenêtre reste ouverte, la saisie est conservée, le bouton devient « Réessayer ».
- **Confirmation seulement si l’action est difficile à défaire** (dissocier, désactiver une ressource, retirer un
  accès, supprimer le compte). Elle nomme toujours l’objet. Éteindre un écran se défait en un clic : pas de
  confirmation.

### Identité

La marque est l’écran sur pied déjà dessiné dans `rust/templates/base.html`. La palette est celle commune aux
maquettes des différents produits : gris neutres et bleu d’action, ceux d’origine de Kumo,
en clair comme en sombre. Les pages de l’appareil suivent sa version sombre. Aucun logo, nom ni orange de Cloudflare.

La police est Hanken Grotesk partout, pages de l’appareil comprises. Dans la console, JetBrains Mono reste pour le code :
adresses complètes, codes à recopier, commandes. Sur l’appareil, le code d’installation et l’empreinte du certificat
gardent la police à chasse fixe du système.

Les badges et étiquettes d’état ne sont pas en pilule : coins à 8 px, contour fin, fond transparent, texte en
12,5 px et 500, marge intérieure de 2 px sur 8 px, point de couleur pour les états. Cette puce est commune aux
maquettes des différents produits. Les points, les interrupteurs, les cases et les compteurs gardent leur forme.

### Pied de page

Chaque écran de l’interface web se termine par « Display Control <version> · Édité par TWT Cloud », « TWT Cloud »
menant à https://www.twtcloud.com dans un nouvel onglet : console, connexion et comptes, ajout d’un écran, page ouverte sur
le téléphone après le QR code. Ce format est commun à nos outils, sans interrupteur, logo ni entrée de menu. Les pages
affichées par les écrans eux-mêmes ne le portent pas : installation, connexion au contrôleur, appairage et écran prêt.
La version 1.4.0 est un exemple. Dans le produit, la mention sera à ajouter aux gabarits rendus par le serveur.

### Composants

Kumo partout, sauf : le schéma de la fiche, l’état d’un écran, les étapes numérotées, les commandes à copier et les
pages de l’appareil. Ils utilisent les jetons de Kumo. Trois réglages de contraste s’écartent de Kumo, sans changer
de teinte : contour des champs et focus à 3:1, texte d’exemple à 4,5:1, boutons pleins un peu plus foncés pour que
leur texte blanc atteigne 4,5:1, survol compris.

## Ce qui passe en React, ce qui reste rendu par le serveur

**En React**, derrière une session ouverte : liste des écrans, fiche, ajout, ressources partagées, compte.

**Rendu par le serveur (askama), sans paquet React :**

| Page | Route | Pourquoi |
|---|---|---|
| Écran d’installation du contrôleur | affiché sur sa machine | Aucun compte n’existe encore ; doit marcher sans rien charger |
| Premier compte | `/setup` | Avant toute session ; le code privé ne doit pas passer par une API |
| Connexion, second facteur | `/login`, `/login/totp` | Gestionnaires de mots de passe, première page légère, dernier recours si le paquet React échoue |
| Inscription, mot de passe oublié | `/signup`, `/recover` | Même raison |
| Activation, nouveau mot de passe | `/join`, `/recover/confirm` | Atteintes depuis un e-mail. Le jeton est dans l’ancre (`#t=`), qu’une navigation React par ancre écraserait |
| Retours des fournisseurs d’identité et du proxy | `/login/oidc/{fournisseur}/callback`, `/login/proxy`, `/account/identity/confirm` | Redirections et envois de formulaire venus d’un autre site |
| Erreurs 404, 429, 500, session expirée | toutes | Doivent s’afficher quand le reste ne marche pas |
| Écran prêt | `/pairing/success/{ticket}` | Servie par le contrôleur, mais ouverte par l’appareil d’écran |
| Appairage, état, lien du QR code | agent : `pairing.html`, `status.html`, `link.html` | Appareils peu puissants, mode basse consommation, agent sans fichiers à servir. `link.html` s’ouvre sur un téléphone, sans session |
| Lecteur web | `/reader/{fichier}` | Hôte séparé, politique de sécurité plus stricte, vieux navigateurs de téléviseurs. JavaScript simple, inchangé et non redessiné ici |

Dans la maquette, les pages de connexion sont dessinées avec les composants de la console pour juger l’ensemble :
en production, le même HTML et le CSS compilé alimentent les gabarits askama. Celles de `agent/` sont déjà du HTML et
du CSS autonomes.

### Police des pages rendues par le serveur

Dans la maquette, les pages de `agent/` reprennent la police déjà chargée par la console. Dans le produit, aucune de
ces pages ne charge de police aujourd’hui. Il faudra :

- **Agent** (appairage, état, lien du QR code) : embarquer `hanken-grotesk-latin-wght-normal.woff2` dans le binaire,
  soit 34 704 octets pour toutes les graisses, et la déclarer par `@font-face`, avec une route dédiée ou en `data:`
  (environ 46 Ko dans chaque page). `hanken-grotesk-latin-ext-wght-normal.woff2` (19 588 octets) ne sert qu’aux noms
  d’écran en polonais, en tchèque, en turc, etc.
- **Contrôleur** (installation, premier compte, connexion, inscription, récupération, erreurs, écran prêt) : la même
  chose, avec les fichiers de la console. La politique de sécurité de ces pages n’autorise aucune police :
  ajouter `font-src 'self'`.
- Si la police manque, les pages restent lisibles avec celle de l’appareil. Joindre la licence OFL dans les deux cas.

### Pages de l’agent

Même contenu et mêmes identifiants que l’existant (`pair-code`, `pair-qr`, `remaining`, `updatePairing`). Changent :

- le vouvoiement partout ;
- le chargeur à quatre points de couleur, remplacé par la marque et un trait qui avance ;
- des mises en page qui ne dépendent que de la largeur, comme l’exige le commentaire de `screens.css` ;
- de vraies pages pour « code expiré » et « trop d’essais », aujourd’hui en texte brut (petit développement dans l’agent).

## Ce qui manque au serveur

Aujourd’hui le contrôleur ne sert que des pages askama et des formulaires (jeton CSRF, redirection, message en
session). Il n’a aucune API JSON pour l’interface.

**Indispensable pour brancher la maquette**

1. Servir le paquet statique. La politique de sécurité actuelle n’autorise que des scripts avec nonce : il faut
   `script-src 'self'` et `style-src 'self'` pour la console, `font-src 'self'` pour les polices.
2. API JSON sur le cookie de session et le CSRF existants :
   - session et fonctions actives (accès au réseau local, relais, mot de passe partagé, limite d’écrans) ;
   - écrans : liste, fiche, changement de page, rafraîchissement, alimentation, canal, dissociation ;
   - ajout : écrans détectés, code local, code distant et sa vérification, jeton, code du lecteur web et sa vérification ;
   - ressources : liste, activer, désactiver, affecter, retirer ;
   - compte : mot de passe, second facteur, codes de secours, service externe, suppression.
3. Des erreurs structurées : code, champ concerné, texte. Aujourd’hui ce sont des pages ou des phrases.
4. Un état « ressource inaccessible » : le contrôleur sait qu’un accès a été retiré ou que l’agent source est hors
   ligne, mais il ne le rattache pas à l’écran qui affiche la ressource.

**Utile, à décider**

- Mise à jour en direct de la liste. Une relecture toutes les quelques secondes suffit pour commencer.
- Nommer un écran à l’ajout et le renommer. Seuls l’ajout par adresse et le lecteur web acceptent un nom.
- Remettre un écran sans page : impossible aujourd’hui, on ne peut que changer d’adresse.
- Version de l’agent : elle est enregistrée, mais jamais affichée.
- Voir et fermer ses sessions, délier un service externe : aucune route.

## Demandé, mais absent du code

| Sujet | Réalité | Dans la maquette |
|---|---|---|
| Invitation | Pas d’invitation par un administrateur. `/join` active une inscription | Inscription et activation |
| Rôles et droits | Aucun. Chaque compte a son espace séparé | La page Compte le dit et donne la commande `create-account` |
| Jetons d’API | Aucun. Le seul jeton sert à relier un écran distant, une fois, en 15 minutes | Dans l’ajout d’un écran distant |
| Première configuration | Pas d’assistant après le premier compte | La liste vide guide vers le premier écran |
| Bibliothèque, planification | Aucune, une adresse par écran | Rien |
| Liste des identités liées | Le serveur ne la fournit pas | L’action de liaison seule |

## Défauts de l’audit évités

Pastille verte sur un écran hors ligne, messages communs à toute la page, saisie perdue après une erreur, boutons
sans le nom de l’écran, avertissements en vert, textes de moins de 12 px, contrastes insuffisants, pages d’erreur
brutes, erreur affichée dans le mauvais formulaire du compte.

## Laissé de côté

- **Sans interface aujourd’hui, réservé à l’administration du serveur** : MQTT et Home Assistant, métriques, relevé
  d’usage, offres, sauvegarde et restauration, mode basse consommation, rôle combiné. La maquette n’en montre que
  l’effet visible : un lecteur web à réassocier après une restauration.
- **Variantes non dessinées** : connexion par proxy d’authentification (même page, un autre bouton) et saisie à la
  main du jeton de récupération.
- **Anglais** : l’interface actuelle est bilingue, la maquette est en français seulement.

## Questions ouvertes

1. Faut-il plusieurs personnes sur les mêmes écrans ? C’est le premier manque visible, et il demande un vrai modèle
   de droits côté serveur.
2. Peut-on ajouter un nom aux écrans détectés ? « accueil · HDMI-1 » n’aide pas à reconnaître un lieu.
3. Le lecteur web, encore expérimental, doit-il apparaître au même niveau que les deux autres façons d’ajouter un écran ?
4. Les pages de connexion restent-elles en askama, comme proposé, ou faut-il tout réunir en React ?
5. Le guide d’installation de l’agent doit-il être repris dans l’ajout d’un écran, ou un lien vers la documentation suffit-il ?

## Avant de publier l’interface

Ajouter Kumo, React, Phosphor et les polices Hanken Grotesk et JetBrains Mono (OFL) à `THIRD_PARTY_NOTICES.md`.
L’image Docker ne copie pas `docs/` : la maquette n’y entre pas.
