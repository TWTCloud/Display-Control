# Lot 5 — Comptes et multi-utilisateurs

Cette spécification décrit le contrat technique des comptes et des espaces de travail. Elle a été
rédigée avant l'implémentation, à partir du code du lot 2 : les constats du §2 décrivent ce code
de départ. Les règles remplacées depuis (parcours d'inscription, variable d'activation) sont à
jour. Ce document ne constitue ni un reçu d'exploitation, ni une preuve de recette physique, de
délivrabilité des e-mails ou de conformité juridique.

Sources : [spec du lot 2](lot-2-canal-sortant.md), [spec du lot 3](lot-3-lecteur-web.md) (§4, §6,
§7, §13), [spec du lot 4](lot-4-relais.md), le code de `display_control/` et un prototype séparé,
lu sans reprise de code.

Statuts utilisés : **[Existant]** vérifié dans le code de départ (fichier et fonction cités) ;
**[Proposition]** choix de conception modifiable ; **[Non vérifié]** hypothèse ou fait non
contrôlé.

Cette spec ne s'appuie pas sur le code des lots 3 et 4. Elle dit ce que chacun doit respecter pour
être compatible avec les espaces de travail (§3.9).

## 0. Résumé de la proposition

- **Objectif** : un visiteur crée un compte, arrive sur un tableau de bord vide qui explique
  comment ajouter un écran, enrôle ses écrans, et ne voit jamais ceux d'un autre compte.
- **Choix d'identité** (Q1) : **étendre les comptes maison** (e-mail + mot de passe
  scrypt, sessions serveur, TOTP, limiteur : tout cela existe déjà) plutôt que d'imposer un
  fournisseur externe. Aucune dépendance Python nouvelle (`smtplib` est dans la bibliothèque
  standard). Le portage Rust ajoute la connexion OIDC et le proxy de confiance
  aux comptes maison (§4.4).
- **Un compte = un espace de travail** (`workspace_id`). Pas de membres multiples, pas de
  rôles. Un **espace d'origine** est créé à la migration et adopte les écrans existants ; il
  est **résolu depuis la session**, jamais depuis une donnée fournie par le client (§3.2).
- **Quatre trous d'isolation vérifiés dans le code de départ**, à fermer avant toute inscription :
  une requête par identifiant sans propriétaire ; le remplacement d'un écran par `agent_id`
  déclaré (un agent d'un compte pourrait supprimer l'écran d'un autre) ; les plafonds
  d'enrôlement partagés par tous ; l'appairage LAN par URL saisie, qui deviendrait une
  requête sortante pilotée par n'importe quel inscrit (§2, C4 à C9).
- **Inscription confirmée par e-mail** : l'adresse et le mot de passe sont saisis, un lien à usage
  unique est envoyé (jeton dans le fragment, consommé par POST), et le compte n'est créé qu'après
  la preuve de possession de la boîte et la ressaisie du mot de passe. Réponses identiques que
  l'adresse existe ou non (§3.4, §5.3).
- **Récupération par e-mail** qui ne contourne jamais le TOTP ; **codes de secours** TOTP pour
  l'hébergé, où l'utilisateur n'a pas accès à la machine (§3.5, §3.6).
- **Sans SMTP (auto-hébergé)** : inscription fermée, récupération et création de compte par
  commandes sur la machine, comme `reset-totp`. Sans aucune variable nouvelle, le
  contrôleur se comporte comme avant (§3.10).
- **Migration SQLite additive** (colonnes et tables ajoutées, aucune ligne réécrite), avec
  instantané vérifié avant migration ; le retour arrière est la restauration de cet instantané
  (§3.13).
- **Tests croisés d'isolation** obligatoires : corpus I01 à I22 au §5.7, plus E01 à E14 pour
  les flux de compte.
- **Trois tranches** : 5a isolation et espaces, 5b inscription et récupération, 5c codes de
  secours et suppression de compte (§6). 5a ne dépend que du lot 2.
- **16 questions de conception** au §8 ; les 6 premières sont structurantes.

## 1. Objectif, démonstrations, hors périmètre

### 1.1 Objectif

Permettre à plusieurs personnes indépendantes d'utiliser le même contrôleur : chacune s'inscrit,
dispose de son tableau de bord, enrôle ses propres écrans, récupère son compte si elle perd son
mot de passe, et ne peut ni voir, ni piloter, ni énumérer ce qui appartient à un autre compte.
Le même code sert le contrôleur hébergé et le contrôleur auto-hébergé.

Vocabulaire : **espace** (workspace) : l'ensemble des écrans, jetons et ressources d'un compte ;
**espace d'origine** : celui créé à la migration, qui contient les écrans déjà appairés ;
**opérateur** : la personne qui exploite le contrôleur (accès à la machine) ; **utilisateur** :
un compte inscrit.

### 1.2 Contraintes reprises (non rediscutées ici)

- `workspace_id` est introduit au lot 5 (le lot 2 l'avait reporté) : un seul espace est créé à la
  migration, résolu depuis la session, jamais depuis un identifiant du client.
- Tests croisés d'isolation obligatoires ; pas de multi-organisations avec rôles fins ; pas de
  facturation.
- Principes : zéro régression du mode LAN, sécurité avant fonctionnalité, même code pour les deux
  déploiements, quotas hors de ce lot et appliqués en un point unique, YAGNI par lot.
- Lot 2 §5.3 et §13 : les garde-fous de la voie « code » sont à réexaminer si le service est
  ouvert au public : le §5.4 le fait.
- Lot 3 §4.1 : le propriétaire d'une surface est résolu côté serveur, jamais depuis un identifiant
  libre fourni par le lecteur.

### 1.3 Démonstrations d'acceptation (une preuve réelle par ligne)

| # | Démonstration | Preuve attendue |
|---|---|---|
| D1 | **Premier compte.** Depuis un téléphone hors du réseau de l'instance, un visiteur saisit son adresse et un mot de passe, reçoit un **vrai e-mail**, confirme depuis le lien et arrive sur un tableau de bord vide qui explique comment ajouter un écran. | Captures ; en-têtes du message reçu (authentification SPF/DKIM de l'expéditeur) ; lignes `auth event=signup_*` sans adresse |
| D2 | **Isolation réelle.** Deux comptes réels A et B, chacun avec un agent distant enrôlé (un par jeton, un par code). A ne voit pas l'écran de B et ne peut pas le piloter : requête directe sur l'identifiant de B, POST forgé avec `curl` et le cookie de A, `workspace_id` forgé. | Captures ; sorties des `curl` ; journaux ; corpus I01 à I22 vert (`python -m unittest`) |
| D3 | **Récupération.** Mot de passe oublié : le lien reçu permet d'en choisir un nouveau ; l'ancien mot de passe et les sessions ouvertes sont refusés ; avec un TOTP actif, le code reste exigé. Téléphone perdu : un code de secours permet de rentrer. | Observation + journal |
| D4 | **Migration.** Une copie réelle d'une base du lot 2 (jamais publiée) s'ouvre avec le nouveau code : tout est dans l'espace d'origine, rien ne change à l'écran ; la restauration de l'instantané avec le binaire précédent fonctionne. LAN direct et MQTT inchangés. | Comparaison de lignes avant/après ; essai de restauration ; observation LAN/MQTT |
| D5 | **Auto-hébergé sans SMTP.** Sans variable nouvelle : aucune route d'inscription, comportement identique. `create-account` et `reset-password` en ligne de commande ; un second compte est isolé du premier. | Tests + essai sur la machine |
| D6 | **Suppression.** Un utilisateur supprime son compte : ses écrans reçoivent `revoked`, ses sessions et jetons disparaissent, l'espace d'un autre compte est intact (comparaison de lignes). | Test automatisé + observation |
| D7 | **Non-régression.** Tests existants et nouveaux verts ; les trois modes d'authentification existants inchangés ; LAN, mDNS, MQTT, viewer inchangés pour l'espace d'origine. | Tests + essai |

L'enchaînement « inscription, puis ajout d'un iPad par QR » dépend du lot 3.

### 1.4 Hors périmètre

- Facturation et quotas d'écrans. Le lot 5 n'ajoute que des plafonds **anti-abus** par espace
  (§5.4).
- Organisations à plusieurs membres, invitations de collègues, **partage d'un espace entre
  comptes**, rôles (Q2).
- SAML et connexion sociale préconfigurée. L'OIDC générique et le proxy de confiance
  font partie du portage Rust (§4.4).
- Passkeys / WebAuthn ; changement d'adresse e-mail (Q15) ; CAPTCHA.
- Table `audit_event` persistante et journal visible par l'utilisateur (Q10).
- Panneau d'administration de l'opérateur : des commandes sur la machine suffisent (§3.12).
- Pages légales (conditions, confidentialité) : pas du code, mais condition d'ouverture
  publique (Q3).
- Transfert d'un écran d'un espace à un autre ; export des données d'un espace.
- PostgreSQL, multi-instance, haute disponibilité.

## 2. Constats vérifiés dans le code

Constats faits sur le code du lot 2, avant l'implémentation du lot 5. Le présent y décrit ce code
de départ.

### 2.1 Ce que le code impose au lot 5

| # | Constat | Référence | Conséquence |
|---|---|---|---|
| C1 | **Un seul compte est supposé partout.** `only_user_id()` renvoie « le » compte ; `account_id()` vaut `env_account or only_user_id()` ; `logged_in()` exige que la ligne de session désigne **ce** compte. | `server.py` (`Controller.only_user_id`, `account_id`, `logged_in`) | La résolution « session → compte » est à réécrire ; `open_session()` crée une session pour `account_id()` et doit prendre le compte en paramètre |
| C2 | **Trois modes d'authentification coexistent.** Mot de passe seul (compte fixe `admin`, **aucune ligne `users`**) ; e-mail par configuration (`DISPLAY_ADMIN_EMAIL`) ; onboarding (`/setup`, code lu sur la machine). | `server.py` (`create_server_app`, `/setup`), `__main__.py` | Les trois doivent continuer à marcher (D7) ; un compte `admin` sans ligne `users` doit être rattaché à l'espace d'origine |
| C3 | **`sync_admin` supprime tout autre compte** que celui configuré, et `create_first_user` refuse un second compte. Deux tests figeaient ces comportements. | `server.py` (`sync_admin`, `create_first_user`) | Incompatible avec l'inscription : au redémarrage, `sync_admin` effacerait tous les inscrits (§3.3) |
| C4 | **Aucun écran n'a de propriétaire.** `displays` n'a pas de colonne de propriété ; `rows()` renvoie tout ; `row(ident)`, `command` et `revoke` ne filtrent que par identifiant ; la route `display_action` passe l'identifiant de l'URL tel quel. | `server.py` (`Controller.rows`, `row`, `command`, `revoke`, route `display_action`) | Sans changement, un compte pilote les écrans d'un autre en connaissant l'identifiant (UUID) : il faut filtrer partout (§3.2) |
| C5 | **Enrôlement sans propriétaire et plafonds globaux.** `enrolment_tokens` n'a ni propriétaire ni créateur ; le plafond de 10 jetons compte **la table entière** ; les demandes en attente sont globales (20 au total, 5 par IP) ; `claim` crée l'écran sans savoir qui revendique. | `remote_hub.py` (`create_enrolment_token`, `claim`), `remote.py` (plafonds) ; `tests/test_remote_hub.py` | Un inscrit qui remplit les 10 jetons ou les 20 demandes bloque l'enrôlement de tous : plafonds par espace + plafond d'instance (§5.4) |
| C6 | **Remplacement d'un écran par `agent_id` déclaré.** À l'enrôlement, `_create_display` supprime tout écran distant ayant le même `agent_id` et la même sortie, **sans condition de propriétaire**. L'`agent_id` est déclaré par l'agent et jamais authentifié ; il figure dans le nom de service mDNS, donc il n'est pas secret sur le LAN de l'agent. | `remote_hub.py` (`_create_display`) ; `remote.py` (`parse_hello`) ; `discovery.py` ; cf. lot 4 C10 | Avec plusieurs comptes, un agent du compte B qui déclare l'`agent_id` et la sortie d'un écran de A **supprime l'écran de A** à son enrôlement. Lecture du code ; correctif obligatoire : remplacement limité au même espace, test I07 |
| C7 | L'agent s'authentifie par **jeton d'écran haché lié à la sortie**, jamais par `agent_id` ; un `ack` n'est accepté que pour une sortie du lien. | `remote_hub.py` (authentification par jeton, `_record_ack`) ; `tests/test_remote_hub.py` | Bonne base : l'espace d'un lien se déduit de la ligne `displays` authentifiée, jamais d'une déclaration de l'agent |
| C8 | **L'appairage LAN prend une URL saisie.** `Controller.pair` appelle `normalize_agent_url` (https + hôte seulement), puis `fetch_fingerprint` (connexion TLS **sans vérification de certificat**) puis `pinned_request`. | `server.py` (`Controller.pair`, route `/pair`), `common.py` (`normalize_agent_url`, `fetch_fingerprint`, `pinned_request`) | Réservé à l'unique admin dans le code de départ. Ouvert à tout inscrit, c'est une requête sortante vers un hôte et un port choisis par un tiers, depuis le contrôleur hébergé (SSRF) : réservé à l'espace d'origine (§3.10) |
| C9 | **Découverte mDNS, pont MQTT et métriques sont globaux.** `index()` liste `discovery.snapshot()` ; `MqttBridge._rows_for` parcourt `controller.rows()` et appelle `controller.command` ; la métrique compte toutes les lignes. | `server.py` (`index`, métriques), `mqtt_bridge.py` (`MqttBridge._rows_for`) | Découverte et MQTT : espace d'origine seulement. Métriques : inchangées (opérateur, écoute locale) |
| C10 | **Sessions serveur déjà solides.** Table `auth_sessions` (`id_hash` SHA-256, `account`, `expires_at`), cookie `__Host-session` Secure/HttpOnly/`SameSite=Lax`, expiration glissante (≤ 1 écriture/min), nouvelle session à chaque étape (`fresh_session`), révocation par appareil ou globale ; CSRF par champ de formulaire lié à la session signée. | `server.py` (`create_session`, `fresh_session`, `open_session`, `csrf`), `security.py` (`token_hash`) | Réutilisés tels quels ; seule la colonne `account` change de sens (§3.2) |
| C11 | **Mots de passe et journal.** scrypt (Werkzeug), 12 caractères minimum, vérification à temps constant y compris pour une adresse inconnue (`dummy_hash`), message d'échec unique, journal sans e-mail (clé HMAC `account_key`). | `server.py` (`password_problem`, `dummy_hash`, `login`, `account_key`) ; `tests/test_accounts.py` | La connexion n'énumère déjà pas les comptes ; inscription et récupération doivent faire de même |
| C12 | **TOTP facultatif, sans codes de secours.** Secret chiffré (Fernet), anti-rejeu par `totp_last_step`, 5 essais par défi. Perte du téléphone : commande `reset-totp` **sur la machine**. | `server.py` (`check_totp`, `reset_totp`), `totp.py`, `__main__.py` | Sur l'hébergé, l'utilisateur n'a pas la machine : codes de secours nécessaires (5c) |
| C13 | **Aucun envoi d'e-mail et aucune récupération de mot de passe.** Une recherche de `smtp`, `sendmail`, `email.message` dans `display_control/` ne trouve rien ; un mot de passe perdu n'a pas de commande de récupération. | recherche sur `display_control/` | Tout est à écrire ; la seule dépendance envisagée est `smtplib` (bibliothèque standard, vérifié importable) |
| C14 | **Limiteur en mémoire, borné, partagé.** Compteurs remis à zéro au redémarrage ; `pair_limited` n'utilise que l'IP et **partage le seau d'IP** avec la connexion. | `security.py` (`AttemptLimiter`), `server.py` (`pair_limited`) | Suffisant pour un contrôleur à un administrateur ; à réexaminer pour un service ouvert (§5.4, R5) |
| C15 | **Pas de version de schéma.** Migrations = `CREATE TABLE IF NOT EXISTS` + `PRAGMA table_info` + `ALTER TABLE ADD COLUMN`. Aucun `PRAGMA user_version`, aucun `PRAGMA foreign_keys` : les clés étrangères ne sont pas appliquées. | `server.py`, `remote_hub.py` ; recherche de `user_version` et `foreign_keys` : aucune occurrence | L'intégrité repose sur le code et les tests ; le lot 5 introduit des migrations numérotées (§3.13) |
| C16 | **Dépendances = paquets Debian.** L'image installe des paquets APT (`Dockerfile`) ; `requirements.in` est aligné sur Debian 13 ; une dépendance ajoutée entre dans `THIRD_PARTY_NOTICES.md` et `THIRD_PARTY_PACKAGES.tsv`. | `Dockerfile`, `requirements.in`, `THIRD_PARTY_PACKAGES.tsv` | Une dépendance coûte un paquet, une notice et un audit de licence : un argument pour `smtplib` |

### 2.2 Ce que montre le prototype séparé

Aucun code n'en est repris. Il fournit des **invariants** et des scénarios, pas une
base pour le lot 5.

| # | Constat | Enseignement |
|---|---|---|
| P1 | Comptes e-mail + mot de passe (`pwdlib[argon2]`), sessions en table, cookie `dc_admin` (`SameSite=Lax`, sans préfixe `__Host-`). `register` **ouvre une session sans vérifier l'adresse** et répond « Compte indisponible » (409) quand l'adresse existe. | Énumération de comptes et comptes non vérifiés : à ne pas reproduire (§5.3) |
| P2 | Aucun envoi d'e-mail, aucune récupération, aucun MFA. | Le prototype n'a pas tranché la question d'identité ; il ne l'éclaire pas |
| P3 | Limiteur par `request.client.host`, sans proxy de confiance ; seaux persistés en PostgreSQL. | La prise en compte des proxys déclarés de `security.client_ip` est meilleure ; la persistance du limiteur est un point à garder en tête (R5) |
| P4 | Organisations, `memberships` (rôles owner/operator/viewer), clés étrangères composites `(device_id, organization_id)`. Un non-membre reçoit **404**, pas 403. | Le modèle multi-membres est un non-objectif (Q2) ; l'invariant « 404 uniforme pour ce qu'on ne possède pas » est à reprendre (§3.2). Les clés composites ne se transposent pas en SQLite sans reconstruction de table |
| P5 | Des scénarios de validation : revendication concurrente, compte A contre B, révocation, limites | Repris comme cas des corpus I et E (§5.7) |

### 2.3 Essais jetables (hors dépôt)

Script jetable, exécuté une fois avec **Python 3.14.6 et SQLite 3.53.3**. L'image de production
est Debian 13 : ces résultats sont **[Non vérifiés]** sous son Python et sa version de SQLite (les
fonctions utilisées existent depuis longtemps dans SQLite).

| Essai | Résultat observé | Enseignement |
|---|---|---|
| `ALTER TABLE displays ADD COLUMN workspace_id TEXT REFERENCES workspaces(id)` sur une table peuplée | Accepté ; la colonne vaut NULL pour les lignes existantes | La migration additive est possible ; `NOT NULL` ne peut pas être ajouté ainsi |
| Déclencheurs `BEFORE INSERT` et `BEFORE UPDATE OF workspace_id` avec `RAISE(ABORT)` | Une insertion sans espace est refusée, une mise à NULL aussi ; une fois la ligne remplie, tout passe | `NOT NULL` applicable aux lignes futures par déclencheur (§3.13) |
| `SELECT … WHERE workspace_id = ?` sur une ligne à NULL | La ligne n'est **jamais** renvoyée | Un rattrapage oublié **cache** une ligne au lieu de la divulguer : défaut fermé |
| `PRAGMA user_version` | Vaut 0 sur une base neuve | Utilisable comme numéro de schéma |
| `EmailMessage` avec un saut de ligne dans `To` ou `Subject` | `ValueError` | L'injection d'en-tête par adresse est refusée par la bibliothèque standard ; test E04 la fige quand même |
| `import smtpd` | `ModuleNotFoundError` | Le serveur SMTP factice des tests devra être écrit sur socket (retiré de la bibliothèque standard en 3.12) |

### 2.4 Faits externes consultés le 9 octobre 2026

- **Authentik** : documentation d'architecture : trois composants, *serveur*, *worker* (dont
  l'envoi d'e-mails) et *PostgreSQL* ; documentation d'installation Docker Compose : hôte d'au
  moins 2 cœurs et 2 Go de RAM ; dépôt sous licence MIT, sauf `authentik/enterprise/` (licence
  distincte) et `website/` (CC BY-SA 4.0). La présence d'un cache Redis n'apparaît pas dans les
  pages consultées : **[Non vérifié]**.
- **Debian 13** : `python3-authlib` existe, version `1.6.0-1+deb13u1` (page du paquet). Ses
  dépendances n'ont pas été relevées : **[Non vérifié]**.
- **Sign in with Apple** exigerait un compte payant du programme développeur Apple ; cela
  provient de sources secondaires, pas d'Apple : **[Non vérifié]**.

### 2.5 Ce qui n'a pas été vérifié

- La recette physique du lot 2 (D1 à D5) : sans elle, le lot 5 se construit sur un chemin réseau
  réel non démontré.
- Comportement de SQLite et de Python **dans l'image Debian 13**.
- Délivrabilité d'un e-mail transactionnel depuis le domaine d'exploitation (SPF, DKIM, DMARC,
  réputation) : dépend de l'exploitation, pas du code.
- Résistance du limiteur en mémoire à un flot de clés distinctes (lecture du code, **non testé**).
- Coût CPU de scrypt sous charge d'inscription ou de connexion sur l'instance cible.
- Aspects juridiques (données personnelles, conditions) : hors compétence de cette spec.

## 3. Conception

### 3.1 Modèle de données

Migration **additive** (§3.13). `workspace_id` est un UUID texte.

| Table | Changement | Nature |
|---|---|---|
| `workspaces` | Nouvelle : `id` (clé), `created_at`, `lan_access` (0 ou 1, défaut 0) | création |
| `users` | + `workspace_id`, + `config_managed` (0 par défaut) | `ALTER … ADD COLUMN` |
| `displays` | + `workspace_id`, index sur `workspace_id` | `ALTER … ADD COLUMN` |
| `enrolment_tokens` | + `workspace_id` | `ALTER … ADD COLUMN` |
| `email_tokens` | Nouvelle (5b) : `id_hash` (clé), `purpose` (`signup` ou `recovery`), `email`, `password_hash` (inscription), `user_id` (récupération), `expires_at`, `used_at` | création |
| `recovery_codes` | Nouvelle (5c) : `user_id`, `code_hmac`, `used_at` | création |
| `auth_sessions`, `auth_challenges` | Inchangées | — |

**[Proposition]** `users.workspace_id` (un compte, un espace) plutôt qu'une table
`memberships`. Raison : le multi-membres est un non-objectif (Q2). Si le besoin
vient, `memberships` s'ajoute en table nouvelle et `users.workspace_id` devient l'espace par
défaut : aucune migration destructive. `lan_access` n'est **pas** un quota commercial : c'est
le drapeau de sécurité qui réserve les chemins LAN (§3.10).

Toute table créée plus tard et liée à un écran (lot 3 : surfaces, sessions de lecteur,
commandes ; lot 4 : ressources, assignations) **porte `workspace_id NOT NULL` dès sa
création**.

### 3.2 Espace de travail : résolution et règles

Règles (invariants, testés au §5.7) :

1. **Résolution depuis la session seulement.** À chaque requête d'administration,
   `check_admin()` retrouve la ligne `auth_sessions` du cookie, puis le
   compte, puis `users.workspace_id`, et le range dans `g.workspace_id`. Dans le mode mot de
   passe seul (compte `admin`, sans ligne `users`), l'espace est l'espace d'origine. Aucune
   route ne lit un espace dans l'URL, un formulaire, du JSON, un en-tête ou un cookie autre que
   la session.
2. **Pas de paramètre par défaut.** Les méthodes du `Controller` qui touchent aux écrans
   prennent `workspace_id` en argument **obligatoire** : `rows(workspace_id)`,
   `row(workspace_id, ident)`, `command(workspace_id, ident, …)`, `revoke(workspace_id, ident)`,
   `pair(workspace_id, …)`. Oublier de le passer lève une `TypeError`, pas une fuite. Les accès
   internes du hub, qui partent d'une identité d'écran **déjà authentifiée par jeton**,
   utilisent des méthodes **nommées explicitement sans espace** (par exemple `row_unscoped`) ;
   le test statique I14 en fige la liste.
3. **404 uniforme.** Un identifiant d'écran étranger produit la **même** réponse qu'un
   identifiant inexistant (`unknown_display`, 404, même page) : on ne distingue pas « n'existe
   pas » de « n'est pas à vous » (invariant du prototype, P4).
4. **L'agent ne déclare jamais d'espace.** L'espace d'un écran distant est fixé par le compte
   qui crée le jeton d'enrôlement ou qui confirme le code, jamais par le contenu du `hello`.
   `agent_id` n'est **pas** une clé d'autorisation (C6, C7).
5. **Un écran ne change jamais d'espace.** Pas de transfert (hors périmètre).
6. **Un lien agent = un espace.** À la revendication d'un code, si le lien porte déjà des
   sorties rattachées à un autre espace, la revendication est refusée avec la réponse
   générique « code incorrect ou expiré ». Cela évite qu'un lien serve deux comptes et réduit
   la matrice de tests (I09).
7. **Défaut fermé.** Une ligne sans espace n'est visible de personne (§2.3). Un diagnostic séparé,
   `scripts/check-workspace-integrity.py`, contrôle l'appartenance des lignes sur une copie de la
   base ; il ne tourne pas au démarrage.
8. **Suppression en cascade dans une transaction** : écrans, jetons d'enrôlement, sessions,
   compte, espace (§3.12).

**Espace d'origine.** La migration crée un espace avec `lan_access = 1` et y range toutes les
lignes `displays` et `enrolment_tokens` existantes, ainsi que le compte existant s'il y en a un.
Règle d'adoption : un espace sans propriétaire est adopté par le **premier** compte créé par
`/setup`, par la configuration ou par la commande `create-account` ; une inscription publique
crée **toujours un nouvel espace** et n'adopte jamais. Dans le mode mot de passe seul, l'espace
d'origine n'a pas de propriétaire et reste celui du compte `admin`.

### 3.3 Les trois modes d'authentification

| Mode | Avant le lot 5 [Existant] | Après le lot 5 |
|---|---|---|
| Mot de passe seul | Compte fixe `admin`, aucune ligne `users` | Inchangé ; espace d'origine ; l'inscription et les comptes multiples n'existent pas (`DISPLAY_SIGNUP_ENABLED=true` dans ce mode : refus de démarrer) |
| E-mail par configuration (`DISPLAY_ADMIN_EMAIL`) | `sync_admin` crée le compte, **supprime tous les autres** (C3) | `sync_admin` ne gère que les comptes marqués `config_managed` : il crée le compte configuré, supprime un ancien compte `config_managed` dont l'adresse a changé, et **ne touche jamais aux autres comptes**. Ce compte adopte l'espace d'origine. Son mot de passe reste dicté par la configuration : pas de récupération par e-mail pour lui (comme le changement de mot de passe depuis la page « Compte ») |
| Onboarding (`/setup`) | `create_first_user` : un seul compte | Inchangé pour le premier compte, qui adopte l'espace d'origine ; les suivants viennent de `create-account`. Quand l'inscription est ouverte, il n'y a pas de code d'installation : `/setup` renvoie vers `/signup` |

Cas limite : si une inscription publique visait l'adresse du compte `config_managed`, elle est
traitée comme toute adresse existante (réponse uniforme, §5.3).

### 3.4 Inscription (5b)

Activée par `DISPLAY_SIGNUP_ENABLED=true` (défaut `false`). Exige `DISPLAY_PUBLIC_URL` et un SMTP
configuré (§3.7) : sinon refus de démarrer, message clair.

1. `GET /signup` : formulaire à deux champs (adresse, mot de passe d'au moins 12
   caractères), jeton CSRF comme le formulaire de connexion.
2. `POST /signup` : l'adresse est normalisée et validée **strictement** (une seule `@`,
   partie locale ≤ 64, domaine avec un point, ≤ 254 au total, aucun caractère de contrôle ;
   `valid_email` est trop lâche pour un service ouvert). Les limites du §5.4 s'appliquent.
   Pour une saisie valide, la réponse est **toujours la même page** : « Si cette adresse
   peut être utilisée, un e-mail vient d'être envoyé. »
   - adresse inconnue : e-mail de confirmation avec un lien à usage unique ; le mot de passe n'est
     gardé que haché, dans la ligne du jeton ;
   - adresse déjà inscrite : e-mail « un compte existe déjà », avec liens vers la connexion
     et « mot de passe oublié », **sans jeton**. Le mot de passe est haché dans les deux cas
     et l'envoi se fait **hors de la requête** (§3.7) : le temps de réponse ne révèle pas
     l'existence du compte.
3. Le lien est `<DISPLAY_PUBLIC_URL>/join#t=<jeton>`. Le jeton (`secrets.token_urlsafe(32)`) n'est
   stocké que haché (`token_hash`), valable **24 h**, à usage unique.
   **Jamais construit depuis l'en-tête `Host`** de la requête (E11).
4. `GET /join` ne consomme rien : la page lit le fragment, le copie dans un champ caché et
   l'efface de la barre d'adresse (`history.replaceState`, même motif que
   `SETUP_FRAGMENT_SCRIPT`) ; un champ de saisie manuelle du jeton couvre le cas sans JavaScript.
   Le fragment n'atteint ni les journaux du proxy ou du tunnel, ni un `Referer`. Une passerelle de
   sécurité de messagerie qui préchargerait le lien ne **consomme** donc pas le jeton.
5. `POST /join` (jeton, mot de passe) : le mot de passe choisi à l'inscription est
   **ressaisi** et comparé au haché de la ligne du jeton. Une demande concurrente ne peut
   donc pas imposer le mot de passe d'un tiers. Un mot de passe faux ne consomme pas le
   jeton ; la réponse est la même que pour un lien invalide, et l'échec compte au limiteur
   par IP. Puis, dans **une transaction** : vérification et consommation du jeton, création
   de l'espace (`lan_access = 0`), création du compte avec **l'adresse lue dans la ligne du
   jeton**, jamais dans le formulaire. Tous les jetons d'inscription de cette adresse sont
   consommés ensemble : deux jetons simultanés ne créent qu'un compte, le perdant reçoit
   l'échec générique.
6. Une session est ouverte (`fresh_session()` puis `open_session()` pour ce compte) et la
   personne arrive sur son tableau de bord (§3.11).

Il n'existe **aucun compte non vérifié** : une ligne `users` n'apparaît qu'après la preuve de
possession de la boîte. Pas de nettoyage de comptes à prévoir ; les lignes `email_tokens`
expirées sont purgées à l'émission d'un nouveau jeton, comme `enrolment_tokens`.

### 3.5 Récupération de compte (5b)

- `POST /recover` (adresse) : même discipline qu'à l'inscription, réponse unique. Compte
  existant et non `config_managed` : e-mail avec lien `…/recover#t=<jeton>`, valable **1
  h**, usage unique. Adresse inconnue ou compte `config_managed` : **aucun e-mail** (évite
  d'envoyer du courrier non sollicité à des tiers ; la page reste identique).
- `POST /recover/confirm` : nouveau mot de passe (`password_problem`), consommation atomique,
  `change_password`, puis **suppression de toutes les sessions du compte** (pas seulement des
  autres : aucune n'est celle de la personne). **Aucune session n'est ouverte** : elle se
  reconnecte, ce qui exige le TOTP s'il est actif.
- **La récupération par e-mail ne désactive jamais le TOTP.** Un attaquant qui contrôle la
  boîte e-mail ne gagne donc pas le compte protégé par un second facteur. Un téléphone perdu se
  règle par un code de secours (§3.6), pas par e-mail.
- Sans SMTP : `python3 -m display_control reset-password <e-mail>` sur la machine (§3.12),
  sur le modèle de `reset-totp`.

### 3.6 Second facteur (5c pour les codes de secours)

- **TOTP** : existant, facultatif (C12), inchangé (Q7).
- **Codes de secours** **[Proposition]** : à l'activation du TOTP, 10 codes à usage unique
  affichés **une seule fois** (8 caractères de l'alphabet lisible `CODE_ALPHABET`), stockés sous
  **HMAC-SHA-256** avec une clé serveur (code à entropie modeste : pas de hash simple, même
  règle que pour les codes du lot 3 §7.2). Un code de secours est accepté à l'étape TOTP de la
  connexion et à la désactivation du TOTP ; usage unique ; régénérer invalide les précédents ;
  tentatives comptées par le même défi (5 essais) et par le limiteur. Les 2 derniers codes
  restants déclenchent un message sur la page « Compte ».
- **Pas de réinitialisation du TOTP par e-mail seul** (voir ci-dessus). Sur l'hébergé, la perte
  du téléphone **et** des codes de secours est un cas de support : l'opérateur dispose de
  `reset-totp` sur la machine ; la vérification d'identité de la personne est une procédure
  humaine, hors code.

### 3.7 E-mail transactionnel (5b)

- **Mécanisme** : `smtplib` + `email.message.EmailMessage` de la bibliothèque standard, texte
  brut, aucun suivi, contenu fixe (aucun texte libre fourni par un utilisateur dans le message).
  Aucune dépendance nouvelle (C16). `EmailMessage` refuse les sauts de ligne dans les
  en-têtes (§2.3).
- **Configuration** (§3.14) : hôte, port, mode (`starttls` ou `tls`), identifiant, mot de passe
  (variante `_B64` comme `DISPLAY_MQTT_PASSWORD_B64`), expéditeur. Jamais journalisés.
- **Envoi hors requête** : un fil de travail unique avec une file bornée (par exemple 100). File
  pleine : l'envoi est abandonné, journalisé `auth event=mail_dropped`, et la réponse HTTP ne
  change pas. Délai de connexion et d'envoi de 10 s. Échec : `auth event=mail_failed
  reason=<classe d'erreur>`, **sans adresse**. La file est en mémoire : un redémarrage perd les
  envois en attente, l'utilisateur redemande (acceptable pour des liens de 1 h et 24 h).
- **Sans SMTP** : `DISPLAY_SIGNUP_ENABLED=true` refuse de démarrer ; `/signup` et `/recover`
  répondent 404 comme `/setup` hors onboarding ; la page de connexion ne propose pas « Mot
  de passe oublié ».
- **Exploitation (hors code, à documenter)** : un domaine d'expédition avec SPF, DKIM et DMARC,
  et un relais SMTP transactionnel au choix de l'opérateur. L'auto-hébergé n'en a pas besoin.

### 3.8 Écrans, agents, enrôlements

| Objet | Avant le lot 5 [Existant] | Lot 5 |
|---|---|---|
| Écran LAN (`transport='lan'`) | Sans propriétaire ; piloté par `pinned_request` | `workspace_id` ; n'existe que dans les espaces `lan_access` (§3.10) |
| Écran distant | Idem ; créé par `_create_display` | `workspace_id` = espace du jeton consommé ou du compte qui confirme le code |
| Jeton d'enrôlement | Table sans propriétaire ; plafond global de 10 | + `workspace_id` ; plafond **par espace** (10) et plafond **d'instance** (§5.4) |
| Demande en attente (code de 8 caractères) | Mémoire, globale (20 / 5 par IP) | N'appartient à personne jusqu'à la confirmation, qui fixe l'espace ; plafonds au §5.4 |
| Jeton d'écran | Haché ; authentifie la sortie | Inchangé ; l'espace vient de la ligne `displays` |
| `agent_id` | Déclaré, sert au remplacement (C6) | Jamais une clé d'autorisation ; remplacement limité à l'espace qui enrôle |
| Révocation | `Controller.revoke` → hub | Même chemin, précédé du contrôle d'espace |
| Page de succès `/pairing/success/<ticket>` | Sans session, ticket secret | Inchangée (capacité) |

Le `Link` du hub reste une structure de connexion sans notion d'espace ; l'espace n'est consulté
que sur la ligne `displays` de la sortie concernée.

### 3.9 Lecteurs web (lot 3) et relais (lot 4)

Le lot 5 fixe ce que ces lots doivent respecter, pour que chacun soit revu contre le même cadre.

| Élément | Règle imposée par le lot 5 |
|---|---|
| Surface web (lot 3 §4) | `workspace_id NOT NULL`, posé à la **revendication** par le compte connecté (lot 3 §7.3, point 3 : « le propriétaire »), jamais par le navigateur lecteur |
| Session lecteur `__Host-reader` (lot 3 §6) | Liée à **une surface**, sans lien avec une session de compte ; la suppression d'un compte supprime ses surfaces, sessions et tickets dans la même transaction |
| Page `/claim` du lot 3 (code dans le fragment) | Si la personne n'a pas de compte, le parcours passe par l'inscription ; `fresh_session()` conserve déjà `claim_prefill`. Si le lien d'inscription s'ouvre dans un autre navigateur, la saisie manuelle du code reste le repli |
| Commandes persistées (lot 3 §9) | Table avec `workspace_id` ; l'`UUID` de commande ne suffit jamais à autoriser |
| Ressources et assignations du relais (lot 4 §3.3) | `workspace_id` sur les deux ; **assigner une ressource d'un espace à un écran d'un autre est refusé** (I20) ; la capacité HMAC du relais est calculée pour un couple (écran, ressource) du même espace |
| Journal d'audit du relais (lot 4 Q10) | Le lot 4 renvoie la table `audit_event` au lot 5 ; **ce lot ne l'introduit pas** (Q10) |
| Migrations numérotées | Introduites par 5a (§3.13) ; les tables des lots 3 et 4 s'y ajoutent comme étapes suivantes |

Réalisés après 5a, les lots 3 et 4 naissent avec `workspace_id` ; les corpus I19 et I20 les
concernent.

### 3.10 Mode LAN et auto-hébergement

- **Sans aucune variable nouvelle** : un contrôleur existant démarre, migre, et se comporte
  comme avant (une session = l'espace d'origine, aucune route d'inscription, aucun envoi
  d'e-mail). C'est le test D7.
- **Chemins LAN réservés à l'espace d'origine** (`lan_access = 1`) : appairage par URL
  (`/pair`), appairage d'un écran détecté (`/pair/discovered`), liste `discovery.snapshot()`,
  `pinned_request` vers un agent, pont MQTT. Un espace créé par inscription n'a que des écrans
  `transport='remote'`. `Controller.pair` refuse hors `lan_access` (`lan_pairing_unavailable`,
  403, sans aucune connexion sortante, I12) et le tableau de bord masque ces sections. Cela
  ferme la requête sortante pilotée par un tiers (C8) et le mélange des écrans détectés (C9).
- **MQTT** : le pont reste un réglage d'instance ; il ne voit que l'espace `lan_access`
  (`rows` scopé).
- **Même code, deux déploiements** : l'ouverture de l'inscription est un **réglage de
  déploiement** (`DISPLAY_SIGNUP_ENABLED`), pas un `if` verrouillé dans le code ;
  l'auto-hébergé peut l'ouvrir lui aussi s'il configure un SMTP.
- **Instance auto-hébergée et instance hébergée** : recommandation, des instances distinctes, pour
  séparer les domaines de panne et garder les fonctions LAN hors de l'instance ouverte au public
  (Q5).
- **Cloudflare Access ou un fournisseur d'identité devant l'admin** : cela protège un contrôleur à
  opérateur unique, pas les comptes du produit. Access devant tout le nom d'hôte bloquerait
  l'inscription et les agents : il ne peut donc pas être la couche d'identité de l'instance
  hébergée.

### 3.11 Tableau de bord par compte

- Un nouvel espace affiche l'état vide existant (« Aucun écran appairé ») et la section «
  Ajouter un écran distant » : lancer l'agent avec `DISPLAY_REMOTE_URL`, puis soit saisir le
  code lu à l'écran, soit générer un jeton. Le lecteur web a son propre parcours (lot 3).
- Les sections réservées au LAN sont absentes hors `lan_access`.
- Interface en vouvoiement, coque visuelle existante, `tests/test_design.py` s'applique aux
  nouvelles pages (logo unique, aucun tutoiement, un seul script à nonce).

### 3.12 Suppression de compte et commandes de l'opérateur

- **Libre-service (5c)** : page « Compte » → « Supprimer mon compte », avec mot de passe (et
  code TOTP ou de secours s'il est actif). Dans le processus du serveur : en une
  transaction, suppression des écrans, jetons, sessions, défis, codes de secours, compte et
  espace ; puis, une fois la transaction validée, `revoked` est envoyé aux agents connectés.
  Pour l'espace d'origine, un agent LAN injoignable ne bloque pas la suppression (au mieux,
  journalisé).
- **Commandes sur la machine** (modèle de `reset-totp`, sans créer de base si elle n'existe pas) :
  `create-account <e-mail>` (mot de passe lu par `getpass`, ou sur l'entrée standard),
  `reset-password <e-mail>`, `delete-account <e-mail>` (la base doit déjà exister). Ces commandes
  tournent dans un **autre processus** que le serveur : elles ne peuvent pas pousser `revoked` aux
  liens ouverts, et les écrans d'un compte supprimé n'obéissent plus mais leur lien tient
  jusqu'au redémarrage ou à la prochaine reconnexion. Limite documentée (R13).
- Pas de suspension de compte, pas de panneau d'administration (YAGNI).

### 3.13 Migration SQLite additive et restaurable

1. **Numéro de schéma** : `PRAGMA user_version` (vaut 0 sur une base du lot 2, §2.3). Migrations
   numérotées, appliquées dans l'ordre, chacune dans une transaction, échouant clairement en cas
   d'état inattendu.
2. **Instantané avant migration** : si le numéro est inférieur à la cible, le contrôleur copie la
   base avec l'API de sauvegarde en ligne de `sqlite3` vers un fichier voisin (droits `0600`,
   dossier de données), **puis ouvre l'instantané pour y vérifier le schéma** avant de migrer.
   L'instantané contient les mêmes secrets chiffrés/hachés que la base : même protection, même
   volume.
3. **Contenu de la migration 5a** : créer `workspaces` ; ajouter les colonnes (§3.1) ; créer
   l'espace d'origine (`lan_access = 1`) ; renseigner `workspace_id` sur **toutes** les lignes
   `displays`, `enrolment_tokens` et `users` ; créer l'index. Idempotente : relancée, elle ne
   change rien.
4. **Déclencheurs** **[Proposition]** : `BEFORE INSERT` et `BEFORE UPDATE OF workspace_id`
   sur `displays`, `enrolment_tokens` et `users` refusent une insertion sans espace et tout
   changement d'espace ensuite (§2.3). Compromis : l'ancien binaire ne pourrait plus insérer
   de ligne dans une base migrée (voir le retour arrière ci-dessous). Alternative sans
   déclencheurs : lignes NULL invisibles, mais silencieuses.
5. **Retour arrière** : restaurer l'instantané et relancer le binaire précédent. C'est sûr
   **tant qu'un seul espace existe**. Après l'ouverture d'un second espace, l'ancien binaire
   verrait tous les écrans comme un seul administrateur : il ne faut **jamais** rétrograder en
   place ; la restauration d'un instantané perd alors les comptes créés depuis (R7).
6. **Preuves** : tests sur une base vide et sur une copie d'une base du lot 2 (comparaison des
   lignes avant/après, aucune ligne LAN modifiée hors la nouvelle colonne), relance
   idempotente, restauration de l'instantané avec le code précédent. Aucune donnée réelle
   n'entre dans le dépôt.

### 3.14 Configuration

| Variable | Où | Rôle | Défaut |
|---|---|---|---|
| `DISPLAY_SIGNUP_ENABLED` | contrôleur | `true` ou `false` ; `true` exige `DISPLAY_PUBLIC_URL`, un SMTP et le mode e-mail | `false` |
| `DISPLAY_SMTP_HOST`, `DISPLAY_SMTP_PORT` | contrôleur | Relais SMTP ; port 587 si absent | vide : aucun e-mail |
| `DISPLAY_SMTP_SECURITY` | contrôleur | `starttls` ou `tls` (jamais « aucun ») | `starttls` |
| `DISPLAY_SMTP_USER`, `DISPLAY_SMTP_PASSWORD[_B64]` | contrôleur | Identifiants du relais | vides |
| `DISPLAY_MAIL_FROM` | contrôleur | Adresse d'expédition (domaine à authentifier, par exemple `example.org`) | requis avec SMTP |

Ces variables sont transmises par `compose/compose.yaml` et décrites dans `.env.example`.
Aucune n'est requise pour le comportement actuel.

## 4. Choix d'identité (Q1)

### 4.1 Options comparées

| | **A. Comptes maison étendus** | **B. Fournisseur d'identité auto-hébergé (Authentik) via OIDC** | **C. Connexion sociale directe (Google, Apple…)** | **D. Identité en service tiers hébergé** |
|---|---|---|---|---|
| Ce que cela suppose | Ajouter inscription, récupération, e-mail, codes de secours à l'existant | Déployer un fournisseur d'identité ; le contrôleur devient client OIDC | Enregistrer une application chez chaque fournisseur ; client OAuth/OIDC | Souscrire à un service ; client OIDC |
| Dépendances ajoutées | **Aucune** (`smtplib` standard ; scrypt, Fernet, TOTP existants) | Un client OIDC (Authlib 1.6.0 existe dans Debian 13, §2.4) ou code maison de validation de jetons ; **un service** : serveur + worker + PostgreSQL | Idem client OIDC ; secrets d'application par fournisseur | Idem client OIDC + dépendance contractuelle |
| Coût d'exploitation | SMTP à configurer (utile dans tous les cas) | Hôte d'au moins 2 cœurs / 2 Go (documentation), sauvegardes et mises à jour d'un second système | Renouvellement des secrets, revue des consentements, compte payant pour Apple (**[Non vérifié]**) | Abonnement ; coût par utilisateur non relevé |
| Auto-hébergé (« même code ») | Marche sans rien d'externe | Chaque auto-hébergeur doit aussi faire tourner un IdP, **ou** garder un second chemin de connexion local : plus de code, pas moins | Chaque auto-hébergeur doit enregistrer **sa propre** application (URL de rappel propre) | Crée un verrouillage fournisseur |
| MFA / récupération | TOTP existant ; codes de secours à écrire (5c) ; récupération par e-mail à écrire (5b) | Fournis par l'IdP (mais la récupération par e-mail exige **aussi** un SMTP) | Délégués au fournisseur | Fournis |
| Risque propre | On maintient soi-même un flux d'inscription et de récupération (cible classique d'énumération, d'abus d'e-mail) | Panne ou mauvaise configuration de l'IdP = personne ne se connecte (les écrans en service continuent : sessions et jetons d'écran sont côté contrôleur) ; deux systèmes de comptes à garder cohérents | Exclut qui n'a pas ces comptes ; dépend de politiques tierces ; vie privée | Fuite de données d'identité chez un tiers |
| Gain réel | Cohérence avec l'existant (comptes, connexion TOTP, onboarding et sessions déjà en place et testés), zéro dépendance, maîtrise des données | Passkeys, connexion sociale, SSO entreprise « gratuits » à terme ; flux de récupération éprouvés | Inscription en un clic | Délègue l'exploitation |

### 4.2 Recommandation

**A : étendre les comptes maison, en les gardant remplaçables.** Arguments :

1. **Le gros du travail d'identité existe** (C10 à C12) : hachage, sessions serveur révocables,
   CSRF, limiteur, TOTP, journal sans e-mail. Il manque l'inscription, la récupération, l'envoi
   d'e-mail et les codes de secours : un périmètre étroit, borné au §3.
2. **« Même code, deux déploiements »** : seul A fonctionne sans service externe pour les
   auto-hébergeurs. B ou C obligeraient à maintenir **deux** chemins de
   connexion (local + délégué), ce qui augmente le code au lieu de le réduire.
3. **Dépendances** (C16) : A n'ajoute aucun paquet à l'image ni aucune notice ; B ajoute un
   service à exploiter (au moins 2 cœurs et 2 Go selon sa documentation).
4. **L'argument en faveur de B n'est pas ignoré** : les flux de récupération et le MFA d'un IdP
   sont plus mûrs. Mais l'e-mail transactionnel reste nécessaire dans les deux cas, et la partie
   difficile (énumération, jetons à usage unique, mêmes réponses) est traitée explicitement au
   §5.3 et testée (E01 à E14).
5. **Rien n'est fermé.** `users.email` reste la clé ; une table `user_identities(user_id, issuer,
   subject)` s'ajouterait plus tard sans migration destructive. Un **client OIDC générique**
   (sans imposer d'IdP) couvrirait à la fois un SSO entreprise et, au besoin, la connexion
   sociale.

**Conditions de réexamen** : une demande réelle de SSO d'entreprise ; un coût de support de
récupération trop élevé ; une demande de passkeys ; un incident
touchant le flux maison. Le choix se rouvrirait alors par une décision explicite, pas par dérive.

### 4.3 Ce que cette recommandation n'est pas

Ce n'est pas un jugement sur Authentik, qui peut très bien protéger l'administration d'un
contrôleur à opérateur unique : c'est une autre couche, qui ne concerne pas les comptes du
produit.

### 4.4 Décision pour le portage Rust

L'issue #40 déclenche le réexamen prévu au §4.2. Les comptes maison restent actifs par
défaut. Le contrôleur Rust ajoute OIDC et l'identité par proxy à l'échelle de l'instance
avec `one-auth` 0.2. [Issue #40](https://github.com/TWTCloud/Display-Control/issues/40)
· [Commentaire du 18 décembre](https://github.com/TWTCloud/Display-Control/issues/40#issuecomment-7827435950)
· [Standard one-auth 0.2](https://github.com/TWTCloud/one-auth/blob/v0.2.0/docs/standard.md)

- **Modes et réglages.** Charger les réglages `AUTH_OIDC_*`, `AUTH_PROXY_*` et
  `AUTH_LOCAL_ENABLED` avec `AuthSettings::from_env`. Le bouton de chaque fournisseur
  OIDC suit l'ordre de `AUTH_OIDC_PROVIDERS`. Le rappel
  `/login/oidc/{provider}/callback` est construit depuis `DISPLAY_PUBLIC_URL`. Le
  mode local reste disponible par défaut et peut être réactivé par l'opérateur en
  cas de panne du fournisseur. Les droits et espaces restent gérés par
  Display Control.
- **Identité et liaison.** Ajouter `user_identities(user_id, issuer, subject, created_at)`
  avec une clé étrangère vers `users` et une unicité de `(issuer, subject)`.
  Par défaut, une identité inconnue est refusée. Le provisionnement facultatif
  par fournisseur peut créer un compte neuf avec un domaine explicitement
  autorisé, un e-mail vérifié et une adresse libre. Pour un compte existant,
  la liaison se fait dans « Compte » après une preuve récente. Une adresse
  identique conduit au parcours de liaison explicite, y compris si elle est vérifiée.
- **Fournisseurs.** La bibliothèque effectue la découverte, la vérification des
  jetons et le repli sur `userinfo`. `assume_email_verified` est optionnel par
  fournisseur et couvre un indicateur absent. Un indicateur explicitement
  négatif reste négatif, y compris avec Authentik. Pour le proxy à en-têtes,
  la confiance est évaluée sur le pair TCP réel et `AUTH_PROXY_TRUSTED_NETWORKS`.
  `DISPLAY_TRUSTED_PROXIES` continue de servir à la résolution de l'adresse cliente.
  Le mode Cloudflare Access vérifie l'assertion signée avec le domaine d'équipe
  et l'audience configurés.
- **Navigateur et session.** Conserver la tentative côté serveur, sous un identifiant
  opaque transmis par `__Host-oidc` avec `Secure`, `HttpOnly`, `SameSite=Lax`,
  `Path=/` et une durée de 600 secondes. La consommer une fois par retour et vérifier
  le but de la tentative ainsi que la session de départ pour la liaison et la
  confirmation. Tous les modes rejoignent les sessions applicatives révocables
  `auth_sessions` avec `__Host-session` et CSRF. La déconnexion ferme la session
  applicative. Les événements de connexion et de liaison journalisent le fournisseur
  sans adresse e-mail ni jeton.
- **Changements sensibles.** Déléguer le MFA de la connexion externe au fournisseur.
  Demander une preuve fraîche du même sujet pour une mutation protégée. La
  bibliothèque 0.2 utilise `prompt=login` et `max_age=60` pour la compatibilité avec
  Authelia, avec contrôle d'un `auth_time` récent. Une preuve absente ou
  insuffisante bloque l'action. Un compte disposant d'une preuve locale
  autorisée peut la présenter lorsque le fournisseur ne sait pas produire cette preuve.
  [Réauthentification one-auth](https://github.com/TWTCloud/one-auth/blob/v0.2.0/docs/standard.md#reauthentication)

Le lot d'identité ajoute les exemples Keycloak, Authentik, Authelia et Cloudflare
Access. L'essai CI utilise un conteneur Keycloak jetable, un compte fictif déjà lié,
la connexion OIDC, la confirmation sensible et la révocation de la session à la
déconnexion. Il exerce aussi le refus d'une identité inconnue et les retours
invalides, expirés ou déjà consommés. Les agents et les lecteurs continuent
d'utiliser leurs canaux d'appairage et d'authentification dédiés.

Le provisionnement s'active par fournisseur avec
`AUTH_OIDC_<NOM>_PROVISION_DOMAINS`. Un changement sensible peut consommer une
confirmation par la session OIDC en cours. Les preuves obtenues de cette façon
restent valides 60 secondes et ne servent qu'à une mutation. La liaison et la
confirmation démarrent par un formulaire CSRF sur le contrôleur. La réponse
présente un lien vers le fournisseur et permet sa navigation avec la politique
`form-action 'self'` conservée. Le mode à mot de passe partagé utilise les
sessions de l'administrateur historique. La fédération exige le mode comptes.
[Réglages et exemples](../authentification.md)

## 5. Sécurité

### 5.1 Modèle de menace

| Acteur | Capacité | Ce qui le menace ou qu'il menace |
|---|---|---|
| Visiteur anonyme | Atteint `/signup`, `/recover`, `/join`, `/login` | Énumérer des adresses, faire envoyer des e-mails à des tiers, saturer l'envoi, deviner des jetons |
| Utilisateur A authentifié | Session valide, formulaires d'administration | Voir ou piloter les écrans de B ; supprimer ceux de B (C6) ; épuiser les plafonds de tous (C5) ; diriger des requêtes sortantes du contrôleur (C8) |
| Agent d'un compte | Déclare `agent_id`, `hostname`, sorties | Prétendre être un autre agent (C6) ; revendiquer à la place d'un autre |
| Détenteur d'une boîte e-mail volée | Reçoit les liens | Prendre un compte sans second facteur ; contourner un TOTP par récupération |
| Passerelle de messagerie / scanner de liens | Préchargement des URL | Consommer un jeton à la place de la personne |
| Opérateur | Accès machine et base | Lit les adresses e-mail (donnée personnelle) ; ne lit ni mot de passe (scrypt) ni jeton (haché) ni secret TOTP (chiffré, mais la clé est dans le même dossier) |
| Tiers qui obtient une copie de la base | Fichier `controller.sqlite3` | Pas de mot de passe, de jeton ni de code utilisable en clair ; les adresses e-mail sont lisibles |

### 5.2 Invariants

1. **L'espace vient de la session** et d'elle seule ; un espace fourni par le client est ignoré.
2. **Toute requête sur une table à portée d'espace est filtrée**, sauf les accès nommés du hub
   qui partent d'une identité d'écran authentifiée par jeton (liste blanche testée).
3. **Ce qui n'est pas à vous n'existe pas** : 404 identique à l'inexistant.
4. **Un compte n'existe qu'après preuve de possession de la boîte e-mail** ; l'adresse du compte
   vient du jeton, pas du formulaire.
5. **Réponses uniformes** pour inscription, récupération et connexion, et temps indépendant de
   l'existence du compte.
6. **La récupération par e-mail ne retire jamais un second facteur.**
7. **Aucune requête sortante du contrôleur vers un hôte choisi par un utilisateur** hors de
   l'espace d'origine.
8. **Aucun jeton, mot de passe, code, adresse e-mail ou secret SMTP dans un journal**, une URL de
   requête, un en-tête ou un message d'erreur.
9. **Les liens envoyés par e-mail sont construits sur `DISPLAY_PUBLIC_URL`**, jamais sur l'en-tête
   `Host` ni `X-Forwarded-Host`.
10. **Défaut fermé** : inscription fermée, SMTP absent = aucune fonction d'e-mail, ligne sans
    espace = invisible.

### 5.3 Énumération de comptes

| Point d'entrée | Mesure |
|---|---|
| Connexion | Existant (C11) : hash factice, message unique, clé de limiteur calculée sur l'adresse reçue qu'elle existe ou non |
| Inscription | Même page et même code HTTP quelle que soit l'adresse ; e-mail différent (jeton ou « compte existant ») seulement dans la boîte du destinataire ; envoi hors requête (temps indépendant) |
| Récupération | Même page ; e-mail seulement si le compte existe ; envoi hors requête |
| Limites | Les 429 dépendent de l'IP et de la clé HMAC de l'adresse **reçue**, pas de l'existence du compte |
| Écrans | 404 identique pour identifiant étranger et inexistant (§3.2, point 3) |
| Prototype séparé | Contre-exemple à ne pas reproduire : 409 « Compte indisponible » à l'inscription (P1) |

Limite assumée : l'e-mail « un compte existe déjà » confirme l'existence **au propriétaire de la
boîte** et à lui seul.

### 5.4 Brute-force et abus (valeurs de départ, à calibrer : Q12)

| Surface | Mesure |
|---|---|
| Connexion | Limiteur existant (C14), inchangé. Sur un service ouvert : règle de limitation de débit Cloudflare, surveillance des `login_failed` |
| `POST /signup`, `POST /recover` | Par IP : 5 par heure ; **par destinataire** (clé HMAC de l'adresse) : 3 e-mails par heure ; **global** : plafond horaire d'e-mails d'instance (constante, 200 au départ). Au-delà : 429 avec `Retry-After`, **réponse inchangée** pour les cas silencieux |
| Jetons d'e-mail | 256 bits (`token_urlsafe(32)`), hachés, usage unique, consommation atomique ; les échecs de consommation comptent au limiteur par IP |
| Code d'enrôlement de 8 caractères | Espace de 31^8 ≈ 8,5·10^11. **Arithmétique, non mesurée** : avec P demandes en attente et G essais par heure à l'échelle de l'instance, l'espérance de collision est P·G / 8,5·10^11 par heure. Le code applique la limite par IP de l'appairage (lot 1 §4.3). **[Proposition]** Ouvert au public, G ne peut plus être borné par IP seule : limite **par compte** (10 échecs de revendication par heure) **et** limite **d'instance** (200 échecs par heure, au-delà : ralentissement général de `/remote/claim`). La confirmation humaine existante (page « Est-ce bien votre écran ? ») reste la dernière barrière |
| Demandes en attente | 20 au total, dont 5 par IP (inchangé). Plafond à relever pour un service ouvert : 20 est trop bas et trop facile à saturer (4 adresses suffisent) |
| Jetons d'enrôlement | 10 par espace ; 1 000 par instance, pour borner la table |
| Sessions | **[Proposition]** Plafond de sessions actives par compte (ex. 20) : la plus ancienne est supprimée |
| Écrans / liens WebSocket | Un thread serveur par agent (lot 2 §13, « à mesurer avant un parc plus large »). Plafond technique de liens par espace **non introduit ici** (c'est un quota) ; **c'est une raison de garder l'inscription publique fermée tant que les conditions de Q3 ne sont pas réunies** |
| Coût de hachage | scrypt est volontairement coûteux ; `refuse_if_blocked` s'exécute **avant** le hachage ; l'inscription ne hache qu'après les limites par IP, par destinataire et d'instance |

### 5.5 E-mail transactionnel

Pas de contenu libre ; liens sur `DISPLAY_PUBLIC_URL` ; texte brut ; jetons dans le fragment ;
adresses validées strictement avant tout envoi ; `EmailMessage` pour les en-têtes ; secret SMTP
absent des journaux ; envoi hors requête ; quotas par destinataire (anti-« mail bombing » de
tiers) ; `Referrer-Policy: no-referrer` déjà posé (`SECURITY_HEADERS`).

### 5.6 Migration

Additive, instantané vérifié, relance idempotente, retour arrière documenté et son danger après
ouverture d'un second espace (§3.13, R7).

### 5.7 Corpus de tests (obligatoire)

Niveaux : **U** unitaire ; **I** intégration (client de test Flask, `FakeLink` de
`tests/support.py`, SMTP factice sur socket) ; **S** socket réel. Pour chaque cas refusé,
le test vérifie aussi qu'**aucune écriture** n'a eu lieu (comparaison des lignes de B avant et
après) et que les journaux ne contiennent ni adresse e-mail ni jeton.

**Isolation entre comptes.** Fixture : deux espaces A et B, chacun avec un écran
distant en ligne (`FakeLink`) et un jeton en attente ; un troisième cas avec un écran LAN pour
l'espace d'origine.

| ID | Scénario | Résultat attendu | Niv. |
|---|---|---|---|
| I01 | A charge `GET /` | Ni libellé, ni UUID, ni URL, ni nombre d'écrans de B ; B voit seulement les siens | I |
| I02 | A fait `POST /displays/<id de B>/url`, `/power`, `/refresh`, `/revoke` | 404 `unknown_display`, **octet pour octet** la réponse d'un identifiant inexistant ; B inchangé (révision, URL, état) ; aucune frame envoyée au lien de B ; aucun `pinned_request` | I |
| I03 | `workspace_id` forgé dans la query, le formulaire, du JSON, un en-tête (`X-Workspace`…), un cookie | Ignoré ; résultat identique à I01/I02 | I |
| I04 | Session de A après suppression ou désactivation du compte | Refusée dès la requête suivante | I |
| I05 | Jeton d'enrôlement de A consommé par un agent ; plafond de 10 jetons atteint par A | L'écran est créé dans A, invisible de B ; **B peut encore créer un jeton** | I |
| I06 | B confirme le code d'une demande en attente | L'écran est créé dans B, invisible de A ; seconde confirmation du même code : échec ; deux confirmations simultanées : un seul écran | I |
| I07 | **Agent de B déclarant l'`agent_id` et la sortie d'un écran de A**, puis s'enrôlant | L'écran de A **existe toujours** et reste en ligne ; B reçoit son propre écran (C6) | I |
| I08 | Jeton d'écran de A présenté pour une sortie de B | `revoked` ; échec compté au limiteur | I |
| I09 | Un lien déjà rattaché à un écran de A reçoit une confirmation de code par B | Refus générique ; aucun écran créé dans B | I |
| I10 | A supprime son compte | Écrans de A supprimés et `revoked` envoyé ; jetons, sessions, défis, codes de secours supprimés ; **toutes les lignes de B inchangées** | I |
| I11 | Pont MQTT actif avec un écran dans B | Ni découverte ni commande sur les écrans de B ; seul l'espace `lan_access` est visible | I |
| I12 | Compte sans `lan_access` : `POST /pair`, `POST /pair/discovered`, liste des écrans détectés | 403 `lan_pairing_unavailable`, sections absentes, **aucune connexion sortante** (compteur de `pinned_request` et `fetch_fingerprint`) | I |
| I13 | Journaux de tous les scénarios | Aucune adresse e-mail, aucun jeton, aucun code ; identifiants de compte sous forme de clé HMAC | I |
| I14 | **Garde statique** : parcours de `display_control/` pour toute requête SQL sur `displays`, `enrolment_tokens` (et tables à portée d'espace) | Chaque requête est filtrée par `workspace_id` ou figure dans la liste blanche nominative des accès du hub | U |
| I15 | Migration d'une copie d'une base du lot 2 | Toutes les lignes dans l'espace d'origine ; compte unique rattaché ; relance idempotente ; aucune ligne LAN modifiée hors la colonne ajoutée ; restauration de l'instantané avec le code précédent | I |
| I16 | Deux inscriptions simultanées de la même adresse ; deux jetons simultanés | Un seul compte et un seul espace ; l'autre échoue génériquement | I |
| I17 | Fixation de session : cookie obtenu avant connexion | Refusé après connexion (`fresh_session`) | I |
| I18 | A épuise ses demandes en attente et jetons | B n'est pas bloqué ; plafond d'instance respecté | I |
| I19 | *(lot 3)* Session lecteur de A contre la surface de B ; revendication par A | Refus ; la surface revendiquée par A est dans A | I |
| I20 | *(lot 4)* Assigner une ressource de A à un écran de B ; capacité HMAC de A sur l'hôte de B | Refusé ; capacité inutilisable | I |
| I21 | `sync_admin` redémarré avec des comptes inscrits | Les comptes non `config_managed` survivent ; l'ancien compte configuré dont l'adresse a changé disparaît | I |
| I22 | Mode mot de passe seul | Aucune route d'inscription ; `DISPLAY_SIGNUP_ENABLED=true` refuse de démarrer | I |

**Flux de compte.**

| ID | Scénario | Résultat attendu | Niv. |
|---|---|---|---|
| E01 | Inscription : adresse inconnue / adresse existante / adresse du compte `config_managed` | Page, code HTTP et en-têtes identiques ; seul le contenu de l'e-mail diffère ; temps de réponse non corrélé à l'existence | I |
| E02 | Récupération : adresse existante / inconnue / `config_managed` | Idem ; aucun e-mail pour les deux derniers | I |
| E03 | Jetons : réutilisation, expiration, falsification, mauvais objet (jeton d'inscription en récupération), `GET` avec jeton | Refus générique ; **un `GET` ne consomme rien** ; seul le haché est en base | I |
| E04 | Adresse avec CR/LF, NUL, espaces, plus de 254 octets, deux `@`, partie locale > 64 | Refusée avant tout envoi ; aucun en-tête injecté | U, I |
| E05 | Rafale depuis une IP ; rafale sur une adresse ; plafond global d'e-mails | 429 avec `Retry-After` ; **au plus trois e-mails par heure** pour la même adresse ; réponse inchangée pour les cas silencieux | I |
| E06 | Récupération réussie | Anciens mot de passe et sessions refusés ; **aucune session ouverte** ; avec TOTP actif, le code reste exigé ; TOTP non désactivé | I |
| E07 | Codes de secours : usage unique, régénération, essais comptés, hachés en base | Conforme au §3.6 | I |
| E08 | Suppression de compte sans mot de passe / sans code TOTP | Refusée, comptée au limiteur | I |
| E09 | `DISPLAY_SIGNUP_ENABLED` absent ; `true` sans SMTP ou sans `DISPLAY_PUBLIC_URL` | `/signup` en 404 et comportement actuel ; refus de démarrer avec message clair | I |
| E10 | SMTP en échec ou file pleine | Réponse HTTP inchangée ; `mail_failed` / `mail_dropped` sans adresse | I |
| E11 | `Host` et `X-Forwarded-Host` forgés pendant l'inscription et la récupération | Le lien envoyé est toujours sur `DISPLAY_PUBLIC_URL` | I |
| E12 | Compte `config_managed` | Récupération refusée (le mot de passe vient de la configuration) | I |
| E13 | Deux jetons d'inscription valides simultanés pour la même adresse | Un compte (I16) | I |
| E14 | Pages d'inscription, récupération, confirmation | `test_design` : vouvoiement, logo unique, un seul script à nonce ; CSP et en-têtes de sécurité | I |

## 6. Découpage en tranches démontrables

| Tranche | Démonstrable seule | Fichiers principaux | Dépend de |
|---|---|---|---|
| **5a — Espaces et isolation** | D2 (en créant le second compte par `create-account`), D4, D5 (en partie), D7 ; corpus I01 à I09, I11 à I15, I17, I18, I21, I22 | `display_control/server.py` (`Controller`, `check_admin`, routes, `sync_admin`) ; `display_control/remote_hub.py` (jetons et revendication par espace, remplacement limité à l'espace, plafonds) ; `display_control/mqtt_bridge.py` (lignes de l'espace d'origine) ; `display_control/__main__.py` (`create-account`) ; `display_control/schema.py` (migrations numérotées et instantané) ; `tests/support.py` (fixture à deux espaces), `tests/test_workspaces.py`, `tests/test_isolation.py`, `tests/test_migration.py` | Lot 2 |
| **5b — Inscription et récupération** | D1, D3 (sans codes de secours), D5 (complète) ; I16 ; E01 à E06, E09 à E14 | `display_control/mail.py` (SMTP, file) ; `display_control/email_accounts.py` (jetons, quotas, messages) ; `display_control/server.py` (routes `/signup`, `/join`, `/recover`, pages) ; `display_control/account_commands.py` et `display_control/__main__.py` (`reset-password`, variables, refus de démarrer) ; `tests/test_signup.py`, `tests/test_email_accounts.py`, `tests/test_email_routes.py`, `tests/test_mail.py` | 5a ; recette physique du lot 2 (Q6) |
| **5c — Codes de secours et suppression** | D3 (complète), D6 ; I10 ; E07, E08 | `display_control/recovery_codes.py`, `display_control/account_security.py` ; `display_control/server.py` (page « Compte », suppression) ; `display_control/account_commands.py` (`delete-account`) ; `tests/test_recovery_codes.py`, `tests/test_account_security.py`, `tests/test_delete_routes.py`, `tests/test_account_commands.py` | 5b |

5a est invisible pour l'utilisateur et pourtant la tranche à risque : elle seule touche aux
requêtes existantes. Elle doit être revue contre le corpus I et démontrée avant 5b, qui ouvre la
surface publique.

**Ordre avec les autres lots.** 5a ne touche que le contrôleur et le schéma du lot 2 ; elle
précède les lots 3 et 4, ce qui leur évite une migration `workspace_id` après coup. 5b et 5c
ouvrent la surface publique : voir Q6.

## 7. Risques et hypothèses

| # | Risque / hypothèse | Réponse |
|---|---|---|
| R1 | Oubli d'un filtre d'espace sur une requête, aujourd'hui ou plus tard : fuite entre comptes | Argument `workspace_id` obligatoire, accès hub nommés « sans espace », test statique I14, corpus I, défaut fermé (NULL invisible), revue contre le corpus à chaque tranche |
| R2 | Remplacement par `agent_id` (C6) | Remplacement scopé à l'espace + I07 ; `agent_id` ne sert plus qu'à ça |
| R3 | **Délivrabilité de l'e-mail** (SPF/DKIM/DMARC, réputation du domaine) — **[Non vérifié]** | Sans e-mail, pas d'inscription ni de récupération sur l'hébergé : prérequis d'exploitation ; essai réel en D1 ; repli par commandes sur la machine |
| R4 | Abus d'inscription (comptes jetables, saturation des threads WebSocket) | Inscription fermée par défaut ; quotas §5.4 ; règle Cloudflare ; ouverture publique conditionnée, plafond d'écrans compris (Q3) |
| R5 | Limiteur en mémoire : remise à zéro au redémarrage, seau d'IP partagé par des utilisateurs derrière une même adresse (bureau, opérateur mobile) — **lecture du code, non testé** | Limitation en bordure (Cloudflare) ; surveillance des journaux ; persistance du limiteur seulement si l'exploitation le montre |
| R6 | Téléphone perdu sans accès machine | Codes de secours (5c) ; pas de reset TOTP par e-mail ; procédure de support humaine |
| R7 | Retour arrière après l'ouverture d'un second espace : l'ancien binaire verrait tout | Documenté : jamais de rétrogradation en place ; restauration d'instantané = perte des comptes récents ; test I15 |
| R8 | Régression d'un des trois modes d'authentification (C2, C3) | Tests I21, I22, suite existante, D7 |
| R9 | Lots 3 et 4 : schémas qui divergent | Règle « toute table liée à un écran porte `workspace_id NOT NULL` » (§3.9), migrations numérotées partagées, corpus I19/I20 |
| R10 | **Données personnelles** : adresses e-mail, sous-traitant SMTP, rétention, suppression, conditions d'utilisation — pages légales non rédigées, **non vérifiées juridiquement** | Hors code ; condition d'ouverture publique (Q3) ; suppression de compte (5c) |
| R11 | Le service peut être détourné pour envoyer du courrier à des tiers | Quota par destinataire, contenu fixe, aucun champ libre dans les messages |
| R12 | Coût CPU de scrypt sous charge — **[Non vérifié]** | `refuse_if_blocked` avant le hachage ; inscription hachée seulement après les limites ; limitation en bordure |
| R13 | Les commandes `delete-account` / `reset-password` tournent hors du serveur et ne coupent pas les liens ouverts | Limite documentée ; redémarrage du contrôleur pour couper les liens d'un compte supprimé en urgence |
| R14 | Sans recette physique du lot 2, le lot 5 repose sur un chemin réseau non démontré | 5a n'ajoute rien au réseau ; pour 5b et 5c, voir Q6 |
| R15 | Effort de réalisation non mesuré | Aucune estimation n'est donnée dans cette spec |

## 8. Questions de conception

Choix de travail retenus pour la tranche 5a :

| Question | Choix retenu | Raison |
|---|---|---|
| Q2 — Un compte = un espace | `users.workspace_id`, pas de table `memberships` | Le multi-membres est un non-objectif |
| Q5 — Instances distinctes | Aucun effet sur le code | L'espace d'origine d'une base migrée garde `lan_access` |
| Q12 — Plafonds anti-abus | 10 jetons d'enrôlement par espace, 1 000 par instance ; demandes en attente inchangées (20, dont 5 par IP) | Valeurs de départ du §5.4 |
| Q13 — Déclencheurs SQLite | Oui, sur `displays`, `enrolment_tokens` et `users` | Le retour arrière passe par l'instantané |
| Q14 — Un lien agent = un espace | Oui, refus générique « code incorrect ou expiré » | Réduit la matrice d'isolation (I09) |

**Questions structurantes :**

**Q1 — Choix d'identité.** *Recommandation : comptes maison étendus (option A, §4), avec réexamen
sur demande réelle de SSO ou de passkeys.* Alternatives : Authentik/OIDC (B), connexion sociale
(C). Elle fixe la forme de toutes les tranches.

**Q2 — Un compte = un espace, sans partage.** *Recommandation : oui pour le lot 5.* Avec plusieurs
comptes sur un même espace, le schéma changerait (`memberships` à la place de
`users.workspace_id`) et le lot grossirait.

**Q3 — Conditions d'ouverture de l'inscription publique.** *Recommandation : livrer l'inscription
(5b) mais la laisser **fermée** en production tant que (a) les pages légales existent, (b) l'envoi
d'e-mail est éprouvé, (c) un plafond d'écrans par espace existe, (d) la recette physique du lot 2
est faite.* Alternative : comptes créés par l'opérateur uniquement (`create-account`).

**Q4 — Dépendance d'exploitation à un relais SMTP pour le service hébergé.** *Recommandation :
accepter un relais SMTP transactionnel au choix de l'opérateur (code indépendant du fournisseur,
`smtplib`) ; l'auto-hébergé n'en a pas besoin.* Sans cela, ni inscription ni récupération par
e-mail.

**Q5 — Une installation locale partage-t-elle l'instance hébergée ?** *Recommandation : non, une
instance auto-hébergée distincte, pour séparer les domaines de panne et garder les fonctions LAN
(MQTT, découverte, appairage par URL) hors de l'instance publique.* Si oui, l'espace d'origine de
l'instance hébergée est celui de cette installation, avec `lan_access`.

**Q6 — Séquencement avec les lots 2 et 3.** *Recommandation : commencer par **5a seule**
(invisible, ne touche que le contrôleur, évite aux lots 3 et 4 une migration après coup) ; ouvrir
5b et 5c après la recette physique du lot 2.*

**Autres questions (valeur par défaut recommandée) :**

**Q7 — MFA obligatoire sur l'hébergé ?** *Recommandation : TOTP facultatif, codes de secours (5c),
bandeau d'encouragement ; à revoir avant l'ouverture publique.* Un compte volé peut afficher du
contenu sur des écrans physiques.

**Q8 — Durées de vie des jetons.** *Recommandation : 24 h pour l'inscription, 1 h pour la
récupération.*

**Q9 — Suppression de compte en libre-service (5c).** *Recommandation : oui* (attendu par un
service qui collecte des adresses), en plus de `delete-account`.

**Q10 — `audit_event` persistant (le lot 4 Q10 l'attend du lot 5).** *Recommandation : ne pas
l'introduire au lot 5 ; le journal `auth event=…` suffit à l'opérateur.*

**Q11 — Client OIDC générique.** L'issue #40 est la demande de SSO attendue. Le
portage Rust ajoute OIDC et le proxy de confiance aux comptes maison selon la
décision du §4.4.

**Q12 — Valeurs des plafonds anti-abus (§5.4).** *Recommandation : partir de ces valeurs et les
recalibrer après essai réel.*

**Q13 — Déclencheurs SQLite pour imposer `workspace_id` (§3.13).** *Recommandation : oui*
(garantie au niveau base pour les lignes futures), en acceptant qu'un ancien binaire ne
puisse plus insérer dans une base migrée ; le retour arrière passe de toute façon par
l'instantané.

**Q14 — Un lien agent = un espace (§3.2, point 6).** *Recommandation : oui*, pour simplifier
l'isolation ; le cas de deux personnes qui se partagent les sorties d'une même machine est
exclu.

**Q15 — Changement d'adresse e-mail.** *Recommandation : hors lot 5* (demande une nouvelle
vérification) ; en attendant, supprimer et recréer.

**Q16 — Pas de CAPTCHA.** *Recommandation : ne pas en ajouter* (service tiers, vie privée) ;
e-mail vérifié, quotas et règle en bordure suffisent au départ.

## 9. Historique

Les tranches 5a, 5b et 5c sont présentes dans le code depuis la première version publique
(`0.8.3-beta.1`).
