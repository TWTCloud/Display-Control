# Audit de l'interface web — décembre 2026

Commit audité : `7355618407aad15440e75e57b4c639b417ab30cf` (`main`, 17 décembre 2026).
Cet audit décrit l'existant. Il ne modifie aucun fichier de l'application.

## Périmètre et méthode

Surfaces couvertes :

- le contrôleur (`display_control/server.py`, `screens.py`, `screens.css`) ;
- la section « Ressources partagées » (`relay_dashboard.py`) ;
- le lecteur web expérimental (`display_control/reader/`) ;
- les pages HTTP de l'agent (`agent.py`).

Le code du dépôt a été lancé sur `127.0.0.1` uniquement, avec des bases jetables
et des données fictives. Cinq contrôleurs ont servi : première installation,
tableau de bord vide, tableau de bord peuplé, inscription par e-mail et mot de
passe partagé. Un agent réel, sans écran physique, a répondu aux commandes
locales. Les écrans distants et le fournisseur de relais étaient simulés par les
doublures des tests du dépôt.

- **Parcours joués :** première installation, connexion, inscription, activation,
  récupération du mot de passe, second facteur et codes de secours, appairage
  détecté, manuel et distant, changement de page, alimentation, rafraîchissement,
  dissociation, relais, association et retrait d'un lecteur web.
- **Formats :** 1440 × 900 et 390 × 844, Chromium, préférence système claire et
  sombre sur le tableau de bord, zoom 200 % et 400 % simulés.
- **Contrôles automatiques par écran :** contraste de chaque texte, bordure des
  champs, taille du texte et des cibles, noms accessibles, titres, identifiants
  dupliqués, débordement horizontal.
- **Clavier :** ordre de tabulation complet du tableau de bord peuplé.

Deux attentes ne correspondent pas au produit : il n'existe **ni planification ni
bibliothèque de contenus** (une seule adresse par écran), et **aucun thème clair**
(`color-scheme: dark` dans `screens.css:18` et `reader/reader.css:2`).

## Ce qui fonctionne bien

- Aucun débordement horizontal, à 390 px comme au zoom 400 %.
- Tous les champs ont un nom accessible, tous les boutons un texte, aucun
  identifiant n'est dupliqué et chaque page de l'application a un seul `h1`.
- L'ordre de tabulation suit l'ordre visuel, sans piège.
- `prefers-reduced-motion` est respecté.
- L'état vide explique quoi faire, et les deux façons d'ajouter un écran sont
  visibles sans quitter la page.
- Les messages de connexion échouée et de mot de passe refusé s'affichent dans le
  formulaire concerné, avec l'adresse e-mail conservée.

## Constats

Effort : **S** moins d'une demi-journée, **M** environ une journée.

### Priorité 1 — bloque un parcours ou trompe l'utilisateur

**C01. Une adresse d'écran mal saisie renvoie une erreur 500.** Effort S.

- Où : `common.py:128-139`, `common.py:170`, `server.py:578`.
- Constat : dans « Ajouter un écran », `mon écran`, `192.0.2.11:port`,
  `192.0.2.11:99999` et `écran..local` donnent tous « Internal Server Error ».
- Impact : une simple faute de frappe ressemble à une panne du contrôleur.
- Correctif : valider l'hôte et le port dans `normalize_agent_url`, puis renvoyer
  l'erreur existante `invalid_pairing_details`.

**C02. Les parcours par e-mail affichent un faux motif et perdent le lien.** Effort M.

- Où : `server.py:1072-1076`, `1109-1111`, `1141-1142`, `1147` et `1172-1174`.
- Constat, trois cas :
  - à l'activation, un mot de passe erroné affiche « Lien invalide ou expiré »
    alors que le lien reste valable ;
  - pour un nouveau mot de passe, deux saisies différentes réaffichent le
    formulaire avec un champ « Jeton » vide, et le jeton n'est plus dans l'adresse ;
  - dans « Mot de passe oublié », `nom@domaine` affiche aussi « Lien invalide ou
    expiré ».
- Impact : l'utilisateur abandonne un lien valide ou demande un nouvel e-mail.
- Correctif : réafficher le formulaire avec le jeton reçu et un message qui couvre
  les deux causes ; signaler une adresse invalide dans le formulaire.

**C03. L'état affiché d'un écran peut être faux.** Effort S.

- Où : `server.py:1706-1708`, `1721-1731` et `1746`.
- Constat : un écran distant « Hors ligne depuis 2 h » porte une pastille verte
  « Allumé ». Un écran local est toujours présenté comme « Écran connecté », même
  injoignable, car le contrôleur ne l'interroge pas à l'affichage.
- Impact : la pastille, seul repère de couleur, dit le contraire de la réalité.
- Correctif : donner la priorité à « Hors ligne » dans la pastille distante ;
  nommer l'écran local « Écran du réseau local » et présenter l'alimentation comme
  la dernière valeur demandée.

**C04. Les erreurs 404, 405 et 500 sont en anglais et sans mise en page.** Effort S.

- Où : `server.py:995`, seul gestionnaire d'erreurs, limité à `DisplayError`.
- Constat : une adresse inconnue, `/pair` ouvert dans la barre d'adresse ou une
  erreur interne affichent la page brute de Werkzeug, sans lien de retour.
- Impact : l'utilisateur est perdu, surtout sur téléphone (page sans `viewport`).
- Correctif : gérer `HTTPException` avec `error_page` pour les pages, en laissant
  les réponses `/v1/` et `/v2/` inchangées.

**C05. Le texte est trop petit sur téléphone.** Effort M.

- Où : `screens.css:32`, `116-130`, `148-149`, `162`, `170` et `180` ;
  `reader/reader.css:13` et `55`.
- Constat à 390 px : libellés 10,1 px, boutons 11,2 px, aide 9,2 px, liste du
  relais 8,3 px. Les champs font de 8,3 à 15,4 px, et sous 16 px, Safari sur iOS
  zoome à chaque saisie (comportement connu, non testé ici sur un appareil).
- Impact : l'appairage se fait souvent téléphone en main, devant l'écran.
- Correctif : sous 700 px, champs à 16 px et autres textes à 12 px au minimum,
  cibles d'au moins 44 px de haut.

**C06. Des contrastes sont insuffisants.** Effort S.

| Élément | Mesuré | Attendu | Où |
|---|---|---|---|
| Lien « Réassocier ce lecteur » | 1,27:1 | 4,5:1 | `screens.css:103` et `128` |
| Libellé « Afficher sur… » | 1,79:1 | 4,5:1 | `screens.css:121`, `relay_dashboard.py:270` |
| Bordure des champs, carte blanche | 1,65:1 | 3:1 | `screens.css:122` |
| Bordure des champs, carte sombre | 1,79:1 | 3:1 | `screens.css:162` |
| Anneau de focus, carte blanche | 2,33:1 | 3:1 | `screens.css:107` |
| Texte d'exemple, carte blanche | 2,89:1 | 4,5:1 | `screens.css:123` |
| Texte d'exemple, carte sombre | 4,14:1 | 4,5:1 | `screens.css:162` |

- Impact : le lien de réassociation est illisible, alors que c'est la seule action
  utile après une restauration.
- Correctif : ajuster les couleurs, sans changer la mise en page.

### Priorité 2 — ralentit ou fait douter

**C07. Aucune action du tableau de bord n'est confirmée.** Effort M.

- Où : `server.py:1873`, `1890`, `1937`, `2028` et `2037`.
- Constat : afficher une page, éteindre, rafraîchir, dissocier ou appairer recharge
  la page en haut, sans message. Une commande vers un écran hors ligne est
  acceptée de la même façon.
- Impact : sur téléphone, la page peuplée mesure environ 5 400 px ; il faut
  retrouver la carte pour deviner si l'action a pris.
- Correctif : un message unique après redirection, qui nomme l'écran, et un retour
  à la carte concernée.

**C08. Une erreur de saisie remplace la page et efface le formulaire.** Effort M.

- Où : `server.py:995-1021`, `1864`, `1876`, `1911` et `2031`.
- Constat : un code faux, une adresse refusée ou un écran injoignable ouvrent une
  page « Erreur ». Au retour, l'adresse et le code sont à ressaisir.
- Impact : le code d'appairage expire au bout de cinq minutes.
- Correctif : réafficher le tableau de bord avec l'erreur dans le formulaire et les
  valeurs saisies, comme le fait déjà la connexion.

**C09. L'erreur des codes de secours s'affiche dans la mauvaise carte.** Effort S.

- Où : `server.py:1590`.
- Constat : un mot de passe refusé pour « Générer de nouveaux codes » affiche
  l'alerte dans « Second facteur (TOTP) », au-dessus de « Désactiver le second
  facteur ».
- Impact : l'utilisateur peut corriger le mauvais formulaire et désactiver sa
  protection.
- Correctif : passer l'erreur à la carte « Codes de secours ».

**C10. Les actions ne disent pas sur quel écran elles portent.** Effort S.

- Où : `server.py:1757-1771`, `relay_dashboard.py:258-285`.
- Constat : avec six écrans, un lecteur d'écran annonce six fois « Rafraîchir » ou
  « Dissocier ». La confirmation demande seulement « Dissocier cet écran ? ».
- Impact : risque de dissocier le mauvais écran, ce qui oblige à le réappairer sur
  place.
- Correctif : nommer l'écran dans le nom accessible et dans la confirmation, avec
  la conséquence.

**C11. Les avertissements ont l'apparence d'un succès.** Effort S.

- Où : `screens.css:128`, `server.py:1677-1698`, `relay_dashboard.py:259` et `287`.
- Constat : limite d'écrans atteinte, abonnement terminé, « Réseaux élargis » et
  « À réassocier » sont sur fond vert. « À approuver » et « Définition modifiée »
  portent la pastille verte de « Activée ». L'avis de limite n'apparaît que dans
  « Ajouter un écran distant ».
- Impact : une ressource non approuvée ou modifiée paraît validée.
- Correctif : une variante d'avertissement pour `.notice` et les pastilles
  existantes `pill-off` et `pill-neutral`.

**C12. La section « Ressources partagées » n'est pas mise en forme.** Effort M.

- Où : `relay_dashboard.py:258-289`, sans règle correspondante dans `screens.css`.
- Constat : la définition est une liste brute de dix lignes, les boutons touchent
  l'avertissement et la liste déroulante fait 11,5 px sur ordinateur.
- Impact : l'approbation engage la sécurité du réseau local ; ses informations
  doivent se lire sans effort.
- Correctif : une grille à deux colonnes, des espacements et un formulaire
  cohérent avec les autres cartes.

**C13. « Compte » et « Déconnexion » sont en bas de page.** Effort S.

- Où : `server.py:1372` et `1855`, `screens.py:95`.
- Constat : ces liens n'existent que dans le pied de page, à environ 5 340 px du
  haut sur téléphone avec six écrans.
- Impact : le changement de mot de passe et la déconnexion sont introuvables.
- Correctif : placer cette navigation dans l'en-tête des pages connectées.

### Priorité 3 — à garder en tête

- **C14. Le tableau de bord ne se met pas à jour seul.** « En attente
  d'application » reste affiché jusqu'au rechargement (`server.py:1651`). Effort M.
- **C15. Les pages de l'agent détonnent.** Tutoiement (`agent.py:783` et `788`)
  alors que le contrôleur vouvoie, et erreurs en texte brut sans titre ni retour
  (`agent.py:734`, `747`, `750`, `756`). Effort S.
- **C16. Les commandes du lecteur web sont presque invisibles au repos.** Opacité
  de 24 % (`reader/reader.css:78`), texte blanc sur gris clair quand le contenu est
  clair. Elles redeviennent nettes au survol et au focus. Effort S.
- **C17. Le texte suit la largeur de la fenêtre.** Au zoom 200 %, il ne grandit que
  de 44 % (`screens.css:32`). Effort M.
- **C18. Le nom d'un écran local n'est pas modifiable.** `/pair` accepte `label`
  (`server.py:1872`), mais aucun formulaire ne le propose. Effort S.
- **C19. Pas de thème clair.** Choix cohérent avec les écrans d'affichage ; à
  trancher seulement si un besoin est exprimé. Effort M.

## Backlog proposé

| Ordre | Constat | Effort | Raison de l'ordre |
|---|---|---|---|
| 1 | C01 Adresse mal saisie, erreur 500 | S | Panne visible sur un parcours de base |
| 2 | C04 Pages d'erreur | S | Filet de sécurité pour toutes les autres erreurs |
| 3 | C02 Parcours par e-mail | M | Empêche d'activer ou de récupérer un compte |
| 4 | C03 État des écrans | S | Information fausse sur l'écran principal |
| 5 | C06 Contrastes | S | Couleurs seules, faible risque |
| 6 | C05 Texte sur téléphone | M | Usage principal de l'appairage |
| 7 | C09 Erreur des codes de secours | S | Risque de désactiver le second facteur |
| 8 | C10 Nom de l'écran dans les actions | S | Risque d'agir sur le mauvais écran |
| 9 | C11 Avertissements en vert | S | Réutilise les styles existants |
| 10 | C08 Saisie perdue après une erreur | M | Après C01 et C04 |
| 11 | C07 Confirmation des actions | M | Partage le mécanisme de C08 |
| 12 | C13 Navigation du compte | S | Indépendant |
| 13 | C12 Mise en forme du relais | M | Fonction expérimentale, désactivée par défaut |

## Contrainte du dépôt

`scripts/public/verify_snapshot.py:28` compare `display_control/` à l'archive
publique de la bêta, octet par octet. `packaging/public-debian/build.py:38` fige
le même arbre. Aucune correction ci-dessus ne peut donc passer la qualification
tant que ce contrôle n'admet pas d'écart déclaré. C'est une décision du
propriétaire du dépôt, distincte de cet audit.

## Non vérifié

- Safari, Firefox, un téléphone réel et un lecteur d'écran réel.
- Le rendu Qt de l'agent, un écran physique et l'alimentation matérielle.
- Les états « Reconnexion » et « Contrôleur indisponible » du lecteur web : la
  coupure simulée n'a pas fermé la connexion pendant l'essai.
- L'affichage d'une ressource à travers un relais réel.
- La détection sur un réseau réel : les annonces étaient simulées.
