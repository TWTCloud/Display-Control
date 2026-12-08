# Lot 3 — Lecteur web et modèle commun avec Docker

Cette spécification décrit le contrat technique du lecteur web. Les hypothèses
de conception et les critères de qualification sont indiqués dans les sections
correspondantes ; ce document ne constitue pas un reçu d’exploitation.

Choix techniques de référence :

1. **Pile** : Flask/SQLite conservé. Le lecteur web est une page en JavaScript
   vanilla servie par Flask : pas de bundle React/Vite, pas de build Node dans le
   dépôt. Le prototype de référence reste une source d’invariants
   (bail, génération, instantané d’état, accusé avant effet, statut `unknown`
   des commandes) et de scénarios de test, pas de code d’interface à importer.
2. **Session du lecteur web** : 30 jours renouvelés à chaque usage (expiration
   glissante), au lieu de 90 jours fixes. TTL des commandes inchangé : 90 secondes.

Hypothèses de conception (§13) : origine HTTPS lecteur distincte, contrat v2
partagé et durée de support de l’adaptateur Docker v1.

**Revue de contrat indépendante du 9 octobre 2026** (la preuve exigée par la
tranche T0 du plan). Chaque constat portant sur du code
existant a été revérifié dans `display_control/` à cette date avant d’être intégré :
les références `fichier:ligne` des passages amendés sont celles de cette
vérification. La table de traçabilité est en §13.4 ; les points que la revue laisse
ouverts sont les questions Q1 à Q13 du §13.3.

Statuts utilisés dans les passages amendés, comme dans la vision
(§0) : **[Existant]** vérifié dans le code (fichier et ligne cités) ;
**[Proposition]** avis modifiable, non accepté ; **[Non vérifié]** fait ou
hypothèse non contrôlé ; **[À trancher]** question ouverte, numérotée en §13.3.

Sources : vision produit, spec du lot 2,
ADR de convergence, étude et
prototype SaaS conservés sur de référence à `8e25cf3`.

## 1. Objectif

Ajouter un lecteur web sans installation, appairé par code ou QR, et donner au
lecteur web et aux sorties de l’agent Docker **le même modèle de contrôle** :
identité révocable, capacités déclarées, état souhaité durable et versionné,
état observé séparé, présence et commandes ponctuelles suivies.

Le lecteur web doit fonctionner en priorité dans **Safari sur iPad** et dans
**Chrome ou Edge sur Windows**. Il ne promet pas le contrôle de l’alimentation
physique ni l’affichage de toute URL : le navigateur ne peut montrer que les
pages autorisant son intégration.

## 2. Vocabulaire et limites de statut

- **Lot 3** est la livraison décrite par cette spec.
- **P0–P8** sont les phases du plan SaaS historique, pas des numéros de lot.
- Les parcours A1–A6 de `docs/vision.md` décrivent les usages cibles. Les critères
  ci-dessous portent des identifiants `L3-Axx`; les preuves D1–D6 du lot 2 sont
  suivies à part.
- La pile est celle décidée le 8 octobre 2026 (Flask/SQLite, lecteur en
  JavaScript vanilla). Le contrat reste décrit au niveau fonctionnel; un
  changement de pile relèverait des conditions de réexamen de l’ADR.

## 3. Périmètre

### Inclus

- Une page de lecteur web en JavaScript vanilla, fichiers statiques servis par
  Flask (§10), avec écrans d’appairage, attente, lecture, reconnexion, hors
  ligne, erreur, expiration et révocation.
- Appairage par code saisi ou QR scanné depuis le dashboard authentifié.
- Session de lecteur séparée de la session d’administration.
- Modèle de contrôle commun pour une surface web et une sortie Docker.
- Capacités, versionnement, état souhaité persistant, présence et accusés de
  réception honnêtes.
- Commandes ponctuelles identifiées, bornées dans le temps et dédupliquées.
- Comportement de secours et limites iframe annoncées.
- Non-régression du LAN direct, du pont MQTT/Home Assistant et du viewer Docker
  X11/Qt.
- Une qualification jetable sur iPad Safari vérifie les hypothèses navigateur
  avant toute décision d’implémentation.

### Hors périmètre

Inscription produit multi-utilisateurs, organisations, rôles, quotas, facturation,
extension navigateur, playlists, médias, captures, relais de ressources LAN,
authentification ou contournement de session des sites tiers, extinction d’un
écran par navigateur, PWA/offline garanti, haute disponibilité multi-instance,
framework ou bundler JavaScript, étape de build Node et dépendance npm dans le
dépôt.

## 4. Modèle commun de lecteur

Une **surface de lecture** est l’unité qui reçoit un contenu et des commandes.
Un lecteur web est une surface. Chaque sortie pilotée par l’agent Docker est une
surface distincte. Un processus agent peut posséder plusieurs surfaces; un
navigateur web n’en possède qu’une.

| Champ logique | Règle |
|---|---|
| Identité | Identifiant de la surface (UUID de la ligne `displays`), stable tant que l’identité vit; identifiant d’agent parent facultatif pour Docker. **[Existant]** Un ré-enrôlement Docker (même agent, même sortie) supprime la ligne et en crée une autre : nouvel identifiant, nouveau jeton, et disparition de ce qui était rattaché à l’ancien (`remote_hub.py:203-207`). Le lot 3 ne change pas ce comportement. |
| Type | `web` ou `docker`; il ne détermine pas à lui seul les capacités. **[Proposition]** Il se déduit du `transport` de la ligne (§4.1) : `web` pour `web`, `docker` pour `lan` et `remote`. |
| Versionnement | Version majeure/mineure du protocole, version applicative et identifiant de build. |
| Capacités | Liste annoncée par surface et reconnue par le contrôleur; absence signifie « indisponible ». |
| État souhaité | Contenu URL normalisé et révision croissante; alimentation seulement si prise en charge. |
| État rapporté | Révision appliquée, présence, rendu `unknown/loading/ready_cooperative/error_observed`, erreur stable sans secret. |
| Connexion | Bail, génération courante et heure de dernière activité reçue par le serveur (règles en §5.5). **[Existant]** Une surface LAN n’a aucune de ces notions, ni version ni capacités annoncées (§4.1). |
| Authentification | Secret ou session distincte par surface, révocable et jamais équivalent au compte admin. |

Le lot 3 conserve le modèle SQLite courant comme point de départ : les lignes
d’écran sont déjà par sortie Docker. Une migration explicite et additive ajoute
ce qui manque pour les lecteurs web, les capacités, les sessions, les commandes et
les observations (§4.1). Les migrations de schéma sont numérotées séparément des
versions de protocole. Elles s’appliquent dans l’ordre, échouent clairement en cas
d’état inattendu et ont un retour arrière par sauvegarde vérifiée (§12); aucun
champ LAN existant n’est supprimé.

### 4.1 Schéma proposé et migrations

**[Existant, revérifié le 13 octobre 2026 sur `beta` à `bae5e73`]** Le lot 5a a
livré l’exécuteur `schema.migrate` (`schema.py:135-164`), appelé au démarrage par
`Controller` (`server.py:247`). `PRAGMA user_version` vaut actuellement **2** :
l’étape 1 reprend les tables des lots 1–2, l’étape 2 ajoute les espaces du lot 5a
(`schema.py:25-89`). Chaque étape est transactionnelle ; une base plus récente
est refusée, et une copie privée vérifiée précède la première étape appliquée à
une base existante (§12). `ensure_remote_schema` n’est plus le point d’entrée des
migrations. Chaque accès ouvre et ferme une connexion (`Controller._db`,
`server.py:462-470`) sans `PRAGMA foreign_keys` : aucun `ON DELETE CASCADE`
n’agirait. Les déclencheurs du lot 5a imposent un espace non nul et immuable ;
`transport` vaut encore `lan` ou `remote`. Le schéma du lecteur web et la
commande `restore-invalidate` restent à écrire après les gardes d’entrée du plan.

**[Proposition]** Le lot 3 écrit ce qui manque, en fermant le choix « champs ou
tables dédiées » dont dépend la tranche T1 du plan :

- **Exécuteur conservé.** Les migrations du lecteur prolongent les étapes de
  `schema.py` après la version actuelle 2, indépendamment du protocole v2.
  Elles réutilisent la sauvegarde vérifiée et les transactions existantes (§12),
  sans recréer un exécuteur ni renuméroter les étapes des lots 1–2 et 5a.
- **Surfaces.** `displays` reste la table des surfaces et `transport` reçoit une
  troisième valeur, `web`. Les colonnes communes s’y ajoutent : versions de
  protocole, version applicative, `build_id`, capacités (liste JSON bornée),
  `generation` et statut de rendu. Une valeur absente se lit « inconnue » : le
  contrôleur n’en déduit rien.
- **Tables dédiées** pour ce qui a une durée de vie propre : `reader_pairings`
  (session d’appairage temporaire et son code, §7.1), `reader_sessions` (§6.1),
  `reader_revocations` (pierres tombales, §6.1), `reader_tickets` (tickets
  WebSocket) et `commands` (clé `(surface, UUID)`, §9).
- **Pas de clé étrangère implicite.** Toute suppression d’une surface (révocation,
  dissociation, ré-enrôlement) supprime explicitement ses sessions, tickets,
  demandes d’appairage et commandes **dans la même transaction** ; un test vérifie
  qu’aucune ligne orpheline ne subsiste. Activer `foreign_keys` sur toutes les
  connexions changerait le comportement des tables existantes : hors lot.
- **Aiguillage explicite par transport.** Les cinq sites qui testent
  `== "remote"` (`server.py:471`, `:526`, `:1144`; `remote_hub.py:128`, `:204`)
  feraient tomber une ligne `web` dans la branche LAN (`Controller.command` répond
  `not_paired`, le tableau de bord l’affiche « Écran connecté » avec une
  `agent_url` vide). Chacun devient un aiguillage sur les trois valeurs, avec une
  erreur franche pour une valeur inconnue.
- **LAN.** **[Existant]** Une ligne LAN n’a ni présence, ni version, ni capacités :
  le tableau de bord n’affiche que « Écran connecté » (`server.py:1155-1157`).
  **[Proposition]** La fiche commune l’indique (« présence non suivie, version et
  build inconnus ») et le contrôleur lui attribue un profil de capacités fixe
  (`content.navigate`, `content.reload`, `display.power.on`, `display.power.off`),
  défini par lui comme le profil `legacy-agent-v1`. Aucune ligne LAN n’est modifiée.
- **MQTT.** **[Existant]** Le pont ne retient que les lignes appairées avec un jeton
  (`mqtt_bridge.py:141-143`) : une ligne `web` ou `remote` (jeton nul) en est déjà
  absente. Un test le fige. En revanche `Controller.rows()` alimente aussi la
  liste des écrans appairés du tableau de bord (`server.py:1173`) et la métrique
  `display_controller_displays` (`server.py:1370`), qui compteront les lecteurs web.

**[Existant]** Le lot 5a possède déjà `workspace_id` et plusieurs comptes isolés :
les routes admin résolvent le compte puis son espace depuis la session
(`server.py:761-776`), et les méthodes de contrôle exigent cet espace
(`server.py:482-502`). **[Proposition]** Le lot 3 reprend cette isolation pour les
surfaces et les nouvelles tables ; il n’ajoute pas de modèle d’organisation ni de
rôle. Le propriétaire est toujours résolu côté serveur, jamais depuis un
identifiant libre fourni par le lecteur. Les critères d’isolation du lot 5a
restent des contraintes de non-régression.

## 5. Contrat et versionnement

### 5.1 Version commune proposée

Le lot 2 utilise `v: 1` pour son agent Docker; le prototype SaaS utilise
`protocol_version: 1` avec une autre forme de messages. Le même numéro 1 ne
signifie donc pas le même contrat.

Le contrat partagé web/Docker démarre en **version majeure 2** :

- chaque message porte `protocol_version: 2`; les champs optionnels ajoutés dans
  une version mineure restent ignorables par un lecteur qui ne les utilise pas;
- une version majeure inconnue reçoit `unsupported_version` et n’exécute aucune
  commande;
- chaque ouverture annonce `client_kind`, `application_version`, `build_id`,
  `protocol_version`, `protocol_minor` et les capacités de chaque surface;
- le contrôleur garde un adaptateur explicite pour le protocole agent v1 existant
  pendant le déploiement. Ce client n’annonce pas de version applicative/build ni
  de capacités; le serveur expose un profil `legacy-agent-v1`, avec ces valeurs
  inconnues, et uniquement les fonctions définies par le contrat v1 : état URL,
  état on/off et `refresh`. Il ne rapporte pas la qualité de rendu.
  Ce profil décrit les messages acceptés, sans certifier l’alimentation physique :
  le backend Sway d’un hôte client reste à qualifier dans la mission de recette;
- les nouvelles versions du lecteur web et de l’agent Docker utilisent v2. Le
  chemin LAN HTTPS avec certificat épinglé reste disponible et passe par les mêmes
  opérations de domaine.

### 5.2 Contrat initial v2 proposé

Les deux clients utilisent `/v2/readers/ws`. Le chemin historique
`/v1/agent/ws` continue à servir l’adaptateur v1. Une frame texte JSON v2 fait
au plus **128 KiB**; le v1 conserve sa limite de **16 KiB**. Le premier
`hello` arrive sous **5 s**. Le Docker annonce au plus **16 surfaces**,
le navigateur exactement une. Au plus **32 capacités** par surface, noms ASCII
de 64 caractères maximum; version/build bornés à 100 octets UTF-8, URL à
4 096 octets UTF-8. Les tailles portent sur les octets, pas les caractères.

Deux enregistrements de surface distincts, jamais fusionnés : l’**annonce** (clé de
sortie, versions, capacités, révision appliquée) fait au plus **3 KiB**; l’**état**
(URL, révision, génération, alimentation, rendu, erreur) au plus **5 KiB**. Les
fusionner dépasserait les 6 KiB retenus le 8 octobre aux limites autorisées : 32
capacités de 64 caractères pèsent à elles seules environ 2,1 KiB encodées, et l’URL
4096 octets. L’enveloppe hors surfaces fait au plus **2 KiB**. Le `hello` de 16
surfaces est donc borné à 50 KiB et le snapshot à 82 KiB, sous la limite de frame
de 128 KiB. Une affectation ou annonce dont l’enregistrement dépasse son plafond
est refusée avant écriture; le serveur ne produit jamais un état durable qu’il ne
peut transmettre. Le codec utilise du JSON UTF-8 sans expansion systématique en
échappements ASCII et contrôle la taille sérialisée. La campagne inclut 16
surfaces aux limites autorisées.

JSON binaire, NaN, Infinity, types ambigus et identifiants étrangers sont refusés
sans changement d’état. Une violation de contrat ferme la connexion avec 1008; une
erreur stable (§5.4) est renvoyée lorsque la connexion le permet.

Tous les messages portent `protocol_version: 2` et `type`. Le serveur
résout les identifiants de surface à partir de l’authentification; un identifiant
déclaré n’accorde aucun droit.

[Table des messages v2](../../contracts/reader-v2-tables.md#messages-v2).

Le repli HTTPS expose les mêmes opérations de connexion, snapshot, consommation
et résultat, avec session lecteur et protection Origin/CSRF; il ne crée pas une
seconde file de commandes. Le ticket WebSocket expire en **30 s**, est consommé
une seule fois et ne renouvelle pas la session longue à lui seul.

**[Existant]** Les demandes d’enrôlement **Docker** en attente sont plafonnées à 20
au total et 5 par adresse résolue via les proxys de confiance (`MAX_PENDING`,
`MAX_PENDING_PER_IP`, `remote.py:24-25`), dans la mémoire du hub
(`remote_hub.py:153-162`). Ces plafonds restent ceux du Docker, seuls. **[Proposition]**
Les sessions d’appairage web ont leur propre réserve (§7.1) : si elles partageaient
celle du Docker, quatre adresses suffiraient à occuper les 20 places et à empêcher
tout enrôlement Docker. Une ouverture publique à un parc plus grand devra réexaminer
ces limites dans son propre lot.

#### 5.2.1 Champs, plafonds et fixtures de référence (T0)

**[Proposition]** La table des messages v2 liée au §5.2 décrit chaque message en prose, sans fixer les noms de
ses champs. Ceux ci-dessous sont ceux des fixtures de `tests/fixtures/reader/valid/` (un
fichier par type, nommé d’après lui; les variantes portent un suffixe). Quand le v1 a le champ, le nom est
repris (`remote.py`, `remote_hub.py`). Tout message porte `protocol_version` (entier, 2) et
`type` (chaîne). `surfaces` est un tableau, `output` est la clé de sortie du v1
(1 à 100 caractères, `remote.py:28`; `web` pour un navigateur) et `generation` ne
voyage que dans les messages de surface (§5.2, ligne `heartbeat`).

| Message | Sens | Champs hors enveloppe |
|---|---|---|
| `hello` | client → contrôleur | `protocol_minor`, `client_kind` (`web` ou `docker`), `application_version` et `build_id` (100 octets au plus), `instance` (UUID), `surfaces` ; web : `ticket` ; Docker : `agent_id` (UUID), `hostname` (100 au plus), `enrolment_token` (facultatif). Annonce de surface : `output`, `screen_token` (Docker, facultatif), `capabilities`, `applied_revision` |
| `welcome` | contrôleur → client | `protocol_minor`, `server_time` (secondes), `heartbeat_seconds`, `silence_seconds`, `admin_origin` (Q2), `surfaces` (`output`, `surface_id`, `generation`, `capabilities` acceptées) |
| `code`, `enrolled` | contrôleur → Docker | Comme le v1 : `output`, `code`, `expires_at` ; `screens` (`output`, `screen_token`, `success_url`) |
| `snapshot`, `state` | contrôleur → client | État d’une surface : `output`, `generation`, `revision`, `content` (`null` ou `{kind: web_url, url}`), `power` (`on` ou `off`, seulement si supporté). `snapshot` en porte un tableau dans `surfaces`, `state` un seul, à plat |
| `heartbeat`, `heartbeat_ack`, `release` | client → contrôleur, contrôleur → client, client → contrôleur | Aucun, `server_time`, aucun |
| `state_ack` | client → contrôleur | `output`, `generation`, `revision`, `status` (`applied` ou `failed`), `render` (facultatif, §4), `error` (code, facultatif) |
| `command` | contrôleur → client | `output`, `generation`, `command_id`, `action` (`reload_content` ou `reload_player`), `target_revision`, `expires_at` |
| `command_received`, `execute_grant` | client → contrôleur, contrôleur → client | `output`, `generation`, `command_id` |
| `command_result` | client → contrôleur | `output`, `generation`, `command_id`, `status` (`applied`, `failed` ou `unknown`), `error` (facultatif) |
| `revoked`, `error` | contrôleur → client | `output` ; `code` du catalogue (§5.4) |

**Pourquoi `agent_id` et `hostname`.** Le texte du 9 octobre ne les listait pas dans le
`hello`, or le v1 les envoie et le lot 2 en dépend : un ré-enrôlement remplace la ligne du
même `agent_id` et de la même sortie (`remote_hub.py:203-207`), et l'écran de confirmation
d’un code montre le nom de l’ordinateur (`remote_hub.py:159`, `server.py:1305`). Un client
n’envoie aucun identifiant de surface : seul le `welcome` en porte, et un identifiant
déclaré n’accorde aucun droit (§5.2).

**Mesure des plafonds.** Octets UTF-8 du JSON compact, sans échappement ASCII systématique.
L’annonce est un élément de `surfaces` du `hello` (3 KiB), l'état un élément de `surfaces`
du `snapshot` ou le message `state` ou `state_ack` entier (5 KiB), l'enveloppe le message
privé de `surfaces` (2 KiB). Les champs inconnus comptent : c'est ce qui empêche une version
mineure ou un client malveillant de gonfler un enregistrement
(`hello_unknown_optional_fields.json` est accepté, `hello_surface_over_3kib.json` ne l’est pas).

**Fixtures invalides.** `tests/fixtures/reader/invalid/` associe à chaque fichier le code
du catalogue attendu et l’extrémité qui le refuse (`expected_errors.json`). Les `.raw` ne sont
pas du JSON strict (NaN, Infinity, texte tronqué). Restent hors fixtures statiques, à écrire
avec le codec en T2.2 : la frame de 128 KiB plus un octet, la trame binaire, les identifiants
d’une surface non annoncée et `origin_refused`, qui dépendent d’un en-tête ou d’un état.
`tests/test_reader_fixtures.py` rapproche ces fichiers des tableaux du §5.2 et du §5.4 et
mesure les plafonds; il n’exerce aucun codec.

### 5.3 Messages hors surface et extensions

**[Proposition]** Le tableau du §5.2 ne contient que des messages de connexion
(`hello`, `welcome`, `heartbeat`, `heartbeat_ack`, `release`, `error`) et des messages
de surface (tous les autres, qui portent la clé de sortie). Une frame dont le type
n’est pas dans ce tableau est refusée (`invalid_message`), sauf si ce type appartient
à un espace de noms de capacité annoncé par les deux côtés au `hello`/`welcome`. Le
lot 4 (relais) a besoin de messages de connexion qui ne visent aucune surface
(préfixe `relay.*`, spec du lot 4 §3.12) : cette règle les accueille
sans nouvelle majeure. Elle reprend la règle du v1 qui évite les boucles de
reconnexion entre versions différentes (**[Existant]** `decode` strict,
`remote.py:49-61`; spec du lot 4, C13). **[À trancher]** (Q5) Le lot 4 signale
aussi l’absence d’une entité « agent » authentifiée : en v1 comme dans cette
proposition, l’identité reste le jeton d’écran, jamais l’`agent_id` déclaré.

### 5.4 Catalogue d’erreurs stables

**[Proposition]** Chaque erreur a un code stable; le lecteur web associe un message
français à chaque code (plan T4.5). Les codes marqués **[Existant]** sont ceux du
v1 ou de l’interface actuelle.

[Catalogue des codes d’erreur](../../contracts/reader-v2-tables.md#codes-du-protocole-v2).

**Implémentation de reprise, 23 octobre 2026.** Sur un hello Docker v2 mixte,
`too_many_pending` ne ferme pas les sorties déjà authentifiées : la nouvelle
sortie attend une place et les heartbeats retentent l'ouverture du code. Sans
sortie authentifiée, le refus global reste une fermeture. Un remplacement
invalide immédiatement tous les codes et credentials différés de l'ancien lien.
Avant la première sortie attachée, `code` peut porter `admin_origin` et
`server_time` optionnels pour le QR et le décompte indépendants de l'horloge de
l'agent ; ce n'est pas un welcome ni une authentification. Le code Docker garde
ses 600 secondes, distinctes des 300 secondes du code web. Le journal client
emploie `(surface_id, UUID)`, comme le serveur ; sa garde haute de durée tolère
3 secondes de quantification/acheminement, sans accepter une échéance passée.
La consommation serveur reste la preuve autorisant l'effet.

### 5.5 Bail, génération et présence

**[Existant]** Dans le lot 2, une seconde connexion qui authentifie un écran Docker
**remplace la première**, qui est fermée avec la raison `replaced`
(`remote_hub.py:220-224`; spec du lot 2 §4.3). Le
contrôleur coupe une liaison silencieuse depuis 60 s (`remote_socket.py:98`,
`OFFLINE_AFTER_SECONDS`, `remote.py:16`), l’agent déclare la liaison morte après
45 s sans trame (`LINK_SILENCE_SECONDS`, `remote.py:17`) et son backoff va de 1 à
60 s avec gigue (`remote_link.py:94`). Il n’existe pas de bail à durée fixe.

Le texte du 8 octobre faisait gagner l’ancienne connexion pendant un bail de 45 s.
C’était incohérent avec le lot 2 : une socket à moitié morte derrière Cloudflare
aurait bloqué l’agent Docker v2 qui se reconnecte pendant 45 s, et un rechargement
du navigateur aurait affiché « déjà ouvert » (le prototype génère un `clientId`
neuf à chaque chargement et ne l’évite que par un message de libération sur
`pagehide`, `apps/web-player/src/main.tsx:12,110-113` sur `8e25cf3`).

**[Proposition]**

1. **Le bail est la connexion vivante.** Il est tenu par la connexion (ou, en repli
   HTTPS, la suite de `sync`) qui a fourni une trame valide depuis moins de 60 s. Il
   n’y a pas de durée fixe renouvelée à part : le « bail 45 s » est retiré.
2. **Docker : la plus récente gagne**, sans attente (lot 2 inchangé). Chaque prise
   du bail incrémente la génération; la connexion remplacée est fermée (`replaced`),
   tout message d’une génération antérieure est refusé.
3. **Web : la même instance reprend aussitôt, une autre instance attend.** Le
   navigateur garde un identifiant d’instance par onglet dans `sessionStorage`
   (non secret, il n’authentifie rien) : un rechargement ou une restauration
   d’onglet le conserve et reprend le bail **immédiatement**, avec une nouvelle
   génération. Un second onglet a un autre identifiant et reçoit `already_open`
   tant que le bail est tenu. **[À trancher]** (Q6) Le plus récent pourrait aussi
   gagner, au prix d’une boucle de remplacement entre deux onglets ouverts.
4. **Fin anticipée du bail.** Fermeture de la socket constatée par le serveur,
   message `release` ou révocation : le bail est libre aussitôt. Socket à moitié
   morte sans fermeture visible : libre au plus après 60 s de silence. C’est le seul
   cas où un second onglet web attend jusqu’à 60 s.
5. **Articulation des durées.**

| Durée | Rôle | Statut |
|---|---|---|
| 20 s | Heartbeat du client; `heartbeat_ack` garantit une trame du serveur au moins toutes les 20 s | **[Existant]** `remote.py:15` |
| 45 s | Seuil de silence côté client avant de déclarer la liaison morte. **[Existant]** L’agent ne le teste qu’à ses réveils cadencés par le heartbeat : la détection effective tombe à 60 s, sans avance sur la coupure du serveur (constat sous ce tableau) | **[Existant]** `remote.py:17`, `remote_link.py:123-138` |
| 60 s | Silence côté serveur : liaison coupée, bail libre, présence `offline` | **[Existant]** `remote.py:16`, `remote_socket.py:98` |
| 30 s | Cadence du repli HTTPS | **[Proposition]** (§8) |
| 60 à 120 s | Présence `stale`, repli HTTPS seulement (§8) | **[Proposition]**, issue du prototype |
| 120 s | Seuil `offline` de la coque, mesuré par le client (§10.2), indépendant de la présence calculée par le serveur | **[Proposition]** |
| 1 à 30 s | Backoff avec gigue du lecteur web et de l’agent Docker v2; le Docker v1 plafonne à 60 s (`remote_link.py:94`) | **[Proposition]**, Q10 |

Pire cas d’une reprise en WebSocket : 45 s de détection, 30 s de backoff et
l’établissement de la connexion, soit au plus 90 s (L3-A04), sous réserve du constat
ci-dessous. Avec le plafond de 60 s du lot 2, le même calcul dépasserait 105 s.

**[Existant, constat de T0]** Ce calcul suppose une détection à 45 s que l’agent v1 ne
donne pas. Sa boucle ne teste le silence qu’à ses réveils, cadencés par le heartbeat
(`remote_link.py:123-138` : `receive(timeout=…)` jusqu’au prochain heartbeat, puis test de
`LINK_SILENCE_SECONDS`). Une liaison morte est constatée au premier réveil après 45 s
sans trame, soit 60 s après la dernière (réveils à 20, 40 puis 60 s) : l’agent n’a aucune
avance sur la coupure du serveur. L’établissement est borné à 15 s
(`HANDSHAKE_TIMEOUT`, `remote_link.py:28`), donc 45 + 30 + 15 donne « au plus 90 s », pas
« moins de 90 s ». **[Proposition]** Pour tenir L3-A04, la coque et l’agent Docker v2
(T2.3) arment un minuteur de silence indépendant de la cadence du heartbeat, et la mesure
de L3-A04 retient « au plus 90 s » avec une détection à 45 s.

### 5.6 Compatibilité dans les deux sens et routes

**[Existant]** L’agent tire de `DISPLAY_REMOTE_URL` à la fois l’adresse de sa socket
(`wss://<hôte>/v1/agent/ws`, `remote_link.py:57-59`) et l’origine de `success_url`
(le contrôleur ne fournit que le chemin, `remote_link.py:188-198`); le lien du QR de
son code vise aussi cette origine (`agent.py:387`). Le préfixe `/v1/agent/` est
réservé pour pouvoir être exclu d’Access (lot 2, tableau des décisions) : les
chemins `/v2/…` en sortent. Trois hôtes de recette exécutent 0.1.0 et sont mis à
jour séparément (plan, §6). **[Existant]** Le canal sortant du lot 2 n’existe pas dans
les versions 0.1.0 et 0.2.0 : le tag `v0.1.0` ne contient aucun module `remote*.py`, et
la première version publiée qui l’embarque est `v0.3.0` (`cc01b3c`). « Agent v1 » désigne
donc l’agent du lot 2 (≥ 0.3.0), pas l’image 0.1.0. **[Non vérifié]** Ce que contiennent
les images 0.1.0 des hôtes de recette (le relevé infra du 2 octobre y constate un 404 sur
la route WebSocket, ce qui est cohérent avec une image sans canal).

**[Proposition]** Le déploiement n’est pas simultané : la matrice couvre aussi un
agent récent face à un contrôleur ancien.

| Agent | Contrôleur | Comportement |
|---|---|---|
| v1 (lot 2, ≥ 0.3.0) | lot 3 | Adaptateur `legacy-agent-v1` sur `/v1/agent/ws`, sans rien changer à l’agent |
| v1 (lot 2, ≥ 0.3.0) | lot 2 (≥ 0.3.0) | Situation actuelle, inchangée |
| ≤ 0.2.0 (sans canal sortant) | lot 3 | Aucun contact : cet agent n’ouvre pas de socket. Le LAN direct est inchangé (§4.1) |
| lot 3 (v2) | lot 3 | `/v2/readers/ws`; authentification, plafonds et révocation comme en v1 |
| lot 3 (v2) | lot 2 (≥ 0.3.0, route `/v2/…` absente) | Le contrôleur répond 404. L’agent retombe sur `/v1/agent/ws` et se comporte en v1 |
| lot 3 (v2) | ≤ 0.2.0 (sans canal sortant) | `/v2/…` et `/v1/agent/ws` répondent 404 : le repli échoue aussi. L’agent reste en reconnexion avec backoff, sans commande exécutée |
| lot 3 (v2) | autre majeure | `unsupported_version` : même repli. Aucune commande n’est exécutée sur une version inconnue |
| web | contrôleur sans lecteur | 404 sur l’hôte lecteur : coque en `error` avec code stable (§10.2) |

Après un repli, l’agent retente v2 à la première reconnexion qui suit une heure de
repli : une mise à jour du contrôleur, qui coupe les liaisons, suffit à le
faire remonter en v2. Aucun second socket n’est ouvert en parallèle. Les routes et
les hôtes qui les servent sont en §6.3.

### 5.7 Capacités proposées

Chaque surface v2 annonce les capacités qu’elle peut vraiment exécuter. Pour
v1, le serveur applique seulement le profil legacy documenté ci-dessus. La liste
v2 initiale comprend :

- `content.navigate` et `content.reload`;
- `player.reload`, si le lecteur sait redémarrer sa coque sans boucle;
- `display.power.on` et `display.power.off`, pour les sorties Docker qui le
  déclarent;
- `render.cooperative-report`, seulement si la page cible sait confirmer son
  propre chargement.

Le navigateur ne déclare aucune capacité d’alimentation physique. Le dashboard
affiche la même fiche et les mêmes états, mais ne propose que l’intersection
entre les capacités déclarées et supportées par le contrôleur. Il n’infère jamais
une capacité du seul type de lecteur. La liste reste extensible par préfixe
(`relay.*` pour le lot 4, §5.3); le profil d’une surface LAN est défini par le
contrôleur (§4.1).

## 6. Authentification et protection navigateur

- Proposition de déploiement : une origine lecteur HTTPS distincte de l’origine
  admin, toutes deux routées vers le même contrôleur. Les cookies restent
  host-only; aucun cookie n’est partagé via Domain. L’origine admin sert le claim
  QR, l’origine lecteur sert sa coque et ses API. Les API distinguent leurs
  surfaces par l’origine configurée et la session requise. **[Proposition]** Le code
  doit alors connaître l’hôte lecteur (variable `DISPLAY_READER_URL`, mêmes règles
  que `DISPLAY_PUBLIC_URL`, `normalize_public_url`, `common.py:142-157`), aiguiller sur `request.host`,
  répondre 404 pour tout hôte inconnu et refuser de démarrer le lecteur sans cette
  variable (fermé par défaut). Un port différent seul n’isole pas les cookies (ils ne
  sont pas liés au port) et `SameSite` n’isole pas deux sous-domaines d’un même site :
  seuls l’`Origin` exacte et le jeton CSRF protègent alors d’une page de l’autre
  hôte. Matrice hôte × route en §6.3; options et recommandation en §13.2.
- La session administrateur protège le dashboard, le claim, les changements
  d’état et les commandes. Elle n’authentifie pas un lecteur.
- Le lecteur web reçoit une session opaque dédiée à une surface. Le cookie est
  `__Host-reader`, host-only, HttpOnly, SameSite=Strict, Secure, Path=/
  et sans attribut Domain; le serveur conserve uniquement un hash vérifiable
  (même principe que `token_hash`, `display_control/security.py:20`). Aucun
  secret lecteur n’est stocké dans `localStorage`, une URL ou les journaux. Le
  choix du cookie plutôt que d’un stockage de la page est argumenté en §6.1.
  **[Existant]** L’application du contrôleur ne sert qu’en TLS, y compris en
  développement (`serve` ne charge le certificat que si on le lui donne, `__main__.py:25-35` ;
  l’application principale le reçoit toujours, `__main__.py:110,128` ; seule l’application
  de métriques, liée à 127.0.0.1, est servie sans TLS, `__main__.py:129-130` ;
  `SESSION_COOKIE_SECURE=True`, `server.py:586`), et le préfixe `__Host-` exige
  `Secure` : il n’y a ni mode HTTP pour les cookies ni `ws://`, seulement `wss://`.
- La session web expire **30 jours après la dernière activité valide** (décision
  du 8 octobre 2026) : expiration glissante, détaillée en §6.1. Une nouvelle
  identité remplace l’ancienne; révocation et expiration empêchent les requêtes
  suivantes.
- Le canal WebSocket est ouvert sur `/v2/readers/ws`. L’`Origin` est vérifiée à
  l’upgrade, mais `client_kind` n’arrive qu’au `hello` (§5.2). **[Proposition]**
  Règle appliquée dès l’upgrade : `Origin` présente ⇒ client web (un navigateur en
  envoie toujours une) : elle doit égaler l’origine lecteur configurée **et** la
  requête doit porter un cookie `__Host-reader` valide, comme le fait le prototype
  (route `/player/socket` de `cloud_api/main.py` sur `8e25cf3`); `Origin` absente ⇒
  client Docker, qui s’authentifie par jeton d’écran ou d’enrôlement. Le `hello` est
  ensuite rapproché de l’upgrade : `client_kind=web` sans `Origin`, ou `docker` avec
  une `Origin`, est refusé (`origin_refused`). Le client web présente en plus un
  ticket court, à usage unique, lié à la session, à l’identifiant de surface et à la
  génération du bail; le secret permanent n’apparaît jamais dans l’URL.
- Les opérations d’appairage et de reconnexion HTTP vérifient Origin et leur
  protection CSRF. Un lecteur ne peut lire ou modifier que sa propre surface.
- La coque lecteur reçoit une CSP propre à sa route : connexions au service et à
  son WebSocket seulement, iframe contrôlée, scripts et styles de même origine,
  sans code ni style inline (§10.1). Elle ne réutilise pas en bloc la CSP
  restrictive du dashboard ni ne l’affaiblit globalement.
- **[Existant]** `X-Frame-Options: DENY` est posé sur toutes les réponses
  (`SECURITY_HEADERS`, `server.py:94-97`), mais `frame-ancestors 'none'` ne vient que
  de la CSP du dashboard (`server.py:99-101`), que `security_headers` n’ajoute pas à
  `/pairing/success/<ticket>` (`server.py:604`; test
  `test_pairing_success_screen_keeps_its_clock_script_without_the_strict_csp`,
  `tests/test_security_headers.py:127`). Cette page ne porte donc que
  `X-Frame-Options`; la formulation du 8 octobre (« toutes les réponses HTML
  imposent `frame-ancestors 'none'` ») était fausse pour elle et contredisait le
  §10.1. **[Proposition]** Ajouter à cette route une CSP réduite à
  `frame-ancestors 'none'` (elle n’interdit pas son script en ligne) et faire
  exiger cette valeur exacte par le test existant, qui exige aujourd’hui l’absence
  de toute CSP. Toutes les autres réponses HTML des deux origines (connexion,
  appairage, secours, erreurs, 404) portent `frame-ancestors 'none'` et
  `X-Frame-Options: DENY` : elles ne peuvent pas devenir le contenu d’une iframe
  après une redirection.
- Deux onglets partageant la même identité ne deviennent pas deux lecteurs. Règles
  du bail, de l’instance et de la génération en §5.5 : un rechargement reprend aussitôt,
  un second onglet reçoit « lecteur déjà ouvert » tant que le bail est tenu.

### 6.1 Session lecteur à expiration glissante

Point de départ. Le prototype fixe 90 jours à l’appairage et ne les renouvelle
jamais (`PLAYER_TTL`, `apps/cloud-api/cloud_api/main.py:73` et `:624`;
`player_identity`, `:182-205`, ne modifie pas l’échéance; commit `8e25cf3`).
Le contrôleur Flask applique déjà une expiration glissante à la session admin :
`Controller.session_valid` (`display_control/server.py:305-316`) repousse
l’échéance, avec au plus une écriture par `SESSION_REFRESH_SECONDS` = 60 s
(`server.py:91`), et `tests/test_sessions.py` la couvre avec une horloge injectée
(`:121`, `:131`). La session lecteur reprend ce principe dans **sa propre table**,
sans partager les lignes `auth_sessions` du compte admin.

Règles proposées :

1. **Durée.** L’échéance vaut dernière activité valide + 30 jours, sur l’horloge
   serveur. Une échéance, une durée ou une date fournie par le client est ignorée.
2. **Ce qui renouvelle.** Seule une requête HTTPS en `POST` qui porte le cookie
   lecteur valide, l’Origin lecteur exacte et un jeton CSRF valide : resynchronisation
   (repli §8), demande de ticket WebSocket, appel de renouvellement explicite.
   Ne renouvellent pas : un `GET`, un fichier statique, une requête refusée
   (session inconnue, expirée ou révoquée; Origin ou CSRF invalide), l’usage du
   ticket WebSocket, un heartbeat WebSocket, une requête de la session admin.
3. **Renouvellement explicite.** Une coque ouverte et connectée en WebSocket
   appelle ce renouvellement au moins une fois toutes les 24 h : un affichage
   permanent n’expire donc pas, sans que le heartbeat ne prolonge à lui seul une
   session. Le même `POST` réémet le cookie avec `Max-Age` de 30 jours, ce qui
   garde l’échéance serveur et celle du cookie alignées (un `Max-Age` posé une
   seule fois à l’appairage expirerait côté navigateur alors que la base
   continue de renouveler). Comme pour l’admin, la base décide; le cookie doit
   seulement lui survivre (`server.py:590`).
4. **Renouvellement borné.**
   a. Au plus une écriture par session et par minute (`SESSION_REFRESH_SECONDS`).
   b. Nouvelle échéance = maintenant + 30 jours; jamais cumulée à l’échéance
      précédente.
   c. L’expiration et la révocation sont vérifiées avant toute prolongation : une
      session expirée ou révoquée n’est jamais ressuscitée par une requête tardive
      (`session_valid` rend `False` avant son `UPDATE`).
   d. Une surface dissociée ne renouvelle rien.
5. **Pas de plafond absolu de vie imposé** dans la proposition du 8 octobre : un
   affichage permanent ne doit pas être réappairé à intervalle fixe. Mais la
   révocation, HttpOnly, SameSite=Strict et l’Origin vérifiée ne suffisent pas face à
   un cookie volé : le voleur qui le rejoue prolonge la session aussi longtemps que
   le vrai écran, reprend le bail si celui-ci est hors ligne et reçoit l’URL
   souhaitée, qui peut contenir un secret (§12). **[Proposition]** Trois mesures
   (points 7 et 8 ci-dessous, et ce point) : rotation du secret au renouvellement,
   activité visible au tableau de bord, et un plafond absolu **long et configurable**
   (`DISPLAY_READER_MAX_DAYS`). **[À trancher]** (Q9) Sa valeur par défaut
   (aucun, 180 ou 365 jours) reste à fixer.
6. **Révocation immédiate.** La validité est relue en base à chaque requête, sans
   cache de validité en mémoire. Dissocier la surface, la réappairer ou la
   révoquer supprime ses sessions et ses tickets dans **la même transaction** (avec la
   pierre tombale du point 9 et le passage de ses commandes en attente à `expired`,
   §9) et ferme sa connexion WebSocket (§7.4). **[Existant]** SQLite n’applique ici
   aucune clé étrangère (§4.1) : ces suppressions sont écrites explicitement. Toute
   requête arrivée après le commit est refusée; une requête déjà en cours ne peut
   pas prolonger la session, car la prolongation relit la ligne dans sa propre
   transaction. Le serveur ferme aussi une connexion dont la session arrive à
   échéance.
7. **Rotation du secret.** **[Proposition]** Chaque renouvellement explicite (point 3)
   émet un nouveau secret de cookie et garde le précédent valable en parallèle
   jusqu’à la première requête valide qui porte le nouveau, sans dépasser 5 minutes
   (une réponse perdue en route ne verrouille pas le lecteur). Dès que le nouveau a
   servi, l’ancien est refusé; un ancien secret rejoué après cela est une
   réutilisation : la session est révoquée (point 9), l’événement est journalisé sans
   secret (§12) et la fiche le signale.
   **Précision d'implémentation du 22 octobre (expérimental)** : après confirmation
   du nouveau cookie, l'ancien est bien refusé, sans accès ni nouveau secret.
   Pendant les cinq minutes de grâce, une requête déjà en vol d'un autre onglet
   reçoit 403 `invalid_csrf` et peut relire le bootstrap avec le cookie courant ;
   elle ne détruit pas la session saine. Au-delà de cette fenêtre, la
   réutilisation révoque la session. Les POST de la coque sont aussi sérialisés
   pour éviter les courses ordinaires entre renouvellement, ticket et sync.
8. **Activité visible.** **[Proposition]** À chaque renouvellement, la fiche
   enregistre l’adresse vue par le contrôleur et la famille de navigateur (jamais
   l’en-tête complet). Le tableau de bord affiche dernière activité, dernier
   renouvellement et ces deux valeurs, pour qu’un changement inattendu se voie. Ces
   valeurs restent en base : elles ne vont ni dans les journaux ni dans la réponse
   faite au lecteur.
9. **Pierre tombale.** **[Existant]** Révoquer supprime la ligne
   (`remote_hub.py:326`, `DELETE FROM displays`) : un lecteur hors ligne qui revient
   présenterait un cookie désormais inconnu, indiscernable d’une session expirée
   puis purgée, et verrait « Session expirée » (§10.2) au lieu de « retiré du
   contrôleur », alors que le §10.2 attend un refus 403 `revoked`. **[Proposition]**
   Une pierre tombale (`reader_revocations` : hash de session et date) est écrite dans
   la même transaction que la suppression et conservée 30 jours, la durée maximale
   d’une session inactive. Un cookie dont le hash y figure reçoit 403 `revoked`; un
   cookie inconnu, 401 `session_expired`. **[Existant]** Pour le Docker, un jeton
   inconnu reçoit déjà `revoked` (lot 2, §5.4) sans distinction. **[À trancher]** (Q8)
   La variante la plus courte est une seule issue « session invalide » pour le web,
   sans table.

**Cookie plutôt que stockage de la page.** Le cookie `__Host-reader` est retenu :

| Critère | Cookie HttpOnly `__Host-reader` (retenu) | `localStorage` / IndexedDB |
|---|---|---|
| Lecture par le JavaScript de la page | Impossible : une faille XSS ne vole pas le secret | Possible par tout script de l’origine |
| Envoi | Automatique vers l’origine lecteur, donc CSRF à traiter (§6.2) | Explicite, mais le secret transite par du code de la page |
| Expiration glissante | `Max-Age` réémis par le serveur dans la réponse qui renouvelle | À gérer côté client; non vérifiable par le serveur |
| Isolation | Préfixe `__Host-` : Secure, Path=/, sans Domain, non écrasable depuis un sous-domaine | Isolé par l’origine, sans préfixe |
| Safari iPad | Cookie posé par en-tête HTTP de l’origine lecteur; durée réellement conservée à constater sur **au moins 8 jours**, la limite d’ITP étant de 7 jours (L3-A08, spike du plan T0b) : **[Non vérifié]**, y compris pour un cookie posé par le serveur | Le stockage accessible par script est soumis à la limite d’inactivité d’ITP (7 jours selon la règle WebKit connue, non vérifiée dans ce dépôt) : incompatible avec 30 jours sans preuve |

`SameSite=Strict`, contrairement au cookie admin en `Lax` (`server.py:587-589`,
choisi pour un lien ouvert depuis l’appareil photo). La coque lecteur est un
fichier statique qui n’a besoin d’aucun cookie pour se charger; tout ce qui
dépend de la session passe par des `fetch` same-origin, donc same-site, qui
portent le cookie même après une navigation arrivée d’un autre site. Si
l’origine lecteur distincte n’est pas retenue (§13), ce choix et l’isolation du
cookie sont à reprendre : `__Host-` impose `Path=/`, donc une origine unique avec un
préfixe de chemin (option B du §13.2) ne sépare pas les cookies.

### 6.2 Protection CSRF et Origin

- Les opérations qui changent d’état sont des `POST` JSON : `Content-Type:
  application/json` obligatoire (un formulaire inter-sites ne peut pas l’émettre),
  en-tête `X-CSRF-Token` obligatoire, `Origin` égale à l’origine lecteur
  configurée (une `Origin` absente est refusée). L’origine lecteur n’émet aucun
  en-tête CORS : une page tierce ne peut ni lire ni prévolter ces API.
- Le jeton CSRF est lié à la session (HMAC-SHA-256 de son identifiant avec une clé
  serveur, sans stockage supplémentaire) et comparé en temps constant, comme
  `csrf_valid` (`server.py:677-680`, `secrets.compare_digest`). La coque le reçoit
  dans la réponse d’amorçage same-origin et le garde en mémoire, jamais dans le
  stockage de la page ni dans une URL. **[Existant]** `session_secret` signe les
  cookies Flask de l’admin (`app.secret_key`, `server.py:584`). **[Proposition]** Les
  HMAC du lecteur (CSRF, codes d’appairage) emploient des sous-clés **dérivées** de
  lui avec une étiquette par usage (par exemple `HMAC(session_secret,
  "display-control/reader/csrf/v1")`), jamais le secret lui-même : un jeton produit
  pour un usage n’est pas rejouable dans un autre. Changer `session.secret`
  invalide alors aussi les jetons du lecteur; la coque en redemande un à
  l’amorçage (403 `invalid_csrf`, puis nouvel amorçage).
- Avant toute session, il n’existe rien à quoi lier un jeton : le premier appel de
  la création d’une session d’appairage (§7.1) ne peut pas porter de CSRF lié à une
  session. **[Proposition]** Il n’est protégé que par l’`Origin` exacte,
  `Content-Type: application/json` et l’absence de CORS; il ne fait que créer une
  session anonyme, bornée, pour le navigateur qui l’appelle et ne touche aucune
  surface existante. Les appels suivants portent le jeton de la session d’appairage,
  puis celui de la session lecteur.
- Le WebSocket vérifie l’Origin et consomme un ticket à usage unique (§6); le
  ticket ne remplace pas le CSRF des `POST`.
- Le CSRF admin (champ de formulaire lié à la session Flask signée,
  `server.py:672-680`) reste inchangé. Chaque origine refuse le cookie de l’autre.

### 6.3 Hôtes et routes

**[Existant]** Un seul processus Flask répond à tous les `Host` : aucune route ne
dépend de l’hôte. Trois dépendances sont fixées par le lot 2 : `DISPLAY_REMOTE_URL`
donne à l’agent l’adresse de sa socket, l’origine de `success_url` et celle du QR de
son code (`remote_link.py:57-59,188-198`, `agent.py:387,405`); le préfixe
`/v1/agent/` est réservé pour sortir d’Access; le contrôleur se connaît aussi par
son adresse LAN, que les agents LAN épinglent.

**[Proposition]** Avec une origine lecteur (Q1), l’aiguillage se fait sur `Host` :

| Route | Hôte admin (et adresses LAN ou locales) | Hôte lecteur |
|---|---|---|
| Tableau de bord, connexion, `/setup`, `/account`, `POST /displays/*`, `/remote/*`, page `/claim` du QR web (§7.2) | Oui | 404 |
| Coque du lecteur (`/`, fichiers statiques) et API `/v2/reader/*` (§7.1) | 404 | Oui |
| Routes machine : `/v1/agent/ws` (adaptateur v1), `/v2/readers/ws`, `/pairing/success/<ticket>` | Oui tant qu’un agent y pointe (transition) | Oui, cible |
| `/v1/health` | Oui | Oui, réponse sans donnée |
| Tout autre `Host` | 404 | 404 |

Conséquences à traiter, sans les trancher ici :

- **Access** ne protège que l’hôte admin. Si des routes machine restent sur cet hôte
  pendant la transition, Access doit en exclure aussi `/v2/readers/ws` et
  `/pairing/success/` : le lot 2 n’exclut que le préfixe `/v1/agent/`.
- **`success_url`** est rebâti par l’agent sur l’origine de `DISPLAY_REMOTE_URL` : la
  page de succès doit donc être servie sur l’hôte que l’agent a reçu. Elle porte un
  script en ligne et garde `frame-ancestors 'none'` (§6).
- **QR du code Docker.** Le lien du QR d’un agent vise `DISPLAY_REMOTE_URL`
  (`agent.py:387`). Si cet hôte devient l’hôte lecteur, qui ne sert pas le tableau de
  bord, le scan y arrive sur un 404. **[À trancher]** (Q2) Fournir l’origine admin à
  l’agent (par `welcome`, ou par une variable) ou garder les agents sur l’hôte admin.
- **Mise à jour échelonnée.** Le contrôleur passe d’abord au lot 3 (les agents v1 du
  lot 2 continuent sur l’adaptateur v1, §5.6 ; un agent 0.1.0 ou 0.2.0 n’a pas de canal
  sortant et doit d’abord être mis à jour en ≥ 0.3.0); chaque hôte client est ensuite mis à jour, et
  ne change de `DISPLAY_REMOTE_URL` que si l’hôte machine change : une intervention
  par hôte client.
- **`Host` et `Origin` des agents.** **[Existant]** Le client WebSocket de l’agent
  (`simple_websocket` 1.1.0, `Client.handshake`) envoie `Host: <nom>` **sans le port** et
  aucun en-tête `Origin` : constaté par le serveur du spike T0b, qui reçoit `Host` sans port et
  `Origin` absente d’une connexion de ce client. La règle `Origin` absente ⇒ client Docker (§6)
  tient donc pour l’agent actuel. En revanche, sur un port non standard (adresse LAN,
  `DISPLAY_REMOTE_URL=https://hôte:8780`), l’aiguillage sur `request.host` ne voit pas le port
  que voit un navigateur : **[Proposition]** T1.1 compare le nom d’hôte, port ignoré, pour les
  routes machine.

### 6.4 Flux lecteur et admin (T0)

**[Proposition]** Ces schémas ne décident rien : ils remettent à plat, au même endroit,
ce que les §5 à §9 posent, pour qu’une relecture de contrat n’ait pas à les recouper. Chaque
flèche renvoie à son paragraphe. Tout ce qui y figure pour le lecteur web suppose l’origine
distincte de Q1, hypothèse de travail.

Qui parle à quel hôte, avec quelle identité (§6, §6.3, §5.6) :

```text
 Agent Docker v2     Navigateur lecteur     Navigateur admin      Agent Docker v1
 (T2.3, cible)       (iPad, Windows)        (téléphone, PC)       (lot 2, >= 0.3.0)
 jeton d'écran       cookie __Host-reader   cookie __Host-session jeton d'écran
 ni cookie           SameSite=Strict        SameSite=Lax          ni cookie
 ni Origin           Origin présente        Origin présente       ni Origin
      |                    |                      |                     |
      | wss                | https, wss           | https               | wss (transition)
      | /v2/readers/ws     | /, /v2/reader/*,     | /, /login, /claim,  | /v1/agent/ws
      |                    | /v2/readers/ws       | /remote/*,          |
      |                    |                      | /displays/*         |
      +---------+----------+                      +----------+----------+
                v                                            v
        +----------------+                          +----------------+
        |  hôte lecteur  |                          |   hôte admin   |
        | DISPLAY_READER |                          | seul derrière  |
        | _URL           |                          | Access         |
        +-------+--------+                          +--------+-------+
                +---------------------+----------------------+
                                      v
                 un seul processus Flask, une base SQLite, un RemoteHub
```

Une route absente d’un hôte y répond 404, comme tout `Host` inconnu (matrice du §6.3).
`/pairing/success/<ticket>` et `/v1/health` sont servis par les deux hôtes; `/v2/readers/ws`
l’est aussi par l’hôte admin tant qu’un agent y pointe.

Appairage par code et QR (§7.1 à §7.3) :

```text
 Lecteur (coque)                    Contrôleur                          Admin (téléphone, PC)
      |                                  |                                       |
      | POST /v2/reader/pairing          |                                       |
      | Origin exacte, JSON, sans CSRF   |                                       |
      |--------------------------------->| session d'appairage (15 min glissantes)
      |<---------------------------------| cookie __Host-reader-pairing          |
      |  code 8 car., QR, expires_in     | code sous HMAC, 5 min                 |
      |                                  |                                       |
      | affiche le code et le QR         |                  scanne le QR ou saisit le code
      |                                  |<-- GET /claim#CODE (hôte admin) ------|
      |                                  | la page poste le code à la session    |
      |                                  | Flask (claim_prefill), efface le #    |
      |                                  |<-- connexion si besoin ---------------|
      |                                  |<-- POST /remote/claim (CSRF admin) ---|
      |                                  | confirmation : type, adresse,         |
      |                                  | navigateur, âge, nom                  |
      |                                  |<-- POST /remote/claim/confirm --------|
      |                                  | consomme le code, crée la surface     |
      | POST /v2/reader/pairing          |                                       |
      | cookie d'appairage + CSRF        |                                       |
      |--------------------------------->| échange contre la session lecteur     |
      |<---------------------------------| Set-Cookie __Host-reader, 30 jours    |
```

Session, WebSocket et bail (§5.2, §5.5, §6, §6.1, §8) :

```text
 Lecteur (coque)                    Contrôleur (hôte lecteur)
      |                                  |
      | GET / (fichiers statiques)       | CSP propre, aucun cookie requis (§10.1)
      | GET /v2/reader/session           | lecture seule : écran, build_id, jeton CSRF
      | POST /v2/reader/ticket           | cookie lecteur + CSRF + Origin
      |<---------------------------------| ticket de 30 s, usage unique
      | upgrade wss /v2/readers/ws       | Origin présente : égale à l'origine lecteur
      | Origin + cookie __Host-reader    | ET cookie valide, sinon 403 origin_refused
      | hello (web, ticket, instance)    |
      |<---------------------------------| welcome : heartbeat 20 s, silence 60 s, génération
      |<---------------------------------| snapshot : un par connexion, jamais l'historique
      | state_ack (génération, révision) |
      | heartbeat, toutes les 20 s ----->|
      |<---------------------------------| heartbeat_ack : toute trame valide renouvelle le bail
      | POST /v2/reader/renew (24 h)     | rotation du secret, Max-Age 30 jours (§6.1)
      | release (pagehide) ------------->| bail libre aussitôt; même instance : reprise immédiate
      | autre onglet : hello ----------->| already_open tant que le bail est tenu (60 s de silence au plus)
```

Commande ponctuelle (§9, §9.1, §9.2) :

```text
 Admin ----> Contrôleur ----------> Lecteur                         Statut serveur
 POST /displays/<id>/refresh
             crée la commande, persistée avant envoi ................ pending
             command ------------> enregistre l'UUID (localStorage)
             <------ command_received
             marque la réception, atomiquement ...................... received
             execute_grant ------> agit
             <------ command_result (applied, failed) ............... applied, failed
 pas de grant en 90 s ou révision dépassée ......................... expired
 pas de résultat 120 s après la réception ......................... unknown
```

## 7. Appairage par code et QR

### 7.1 Session d’appairage temporaire et appels publics

**[Existant]** Rien de tel n’existe aujourd’hui. Les demandes Docker vivent en
mémoire dans le hub, liées à la connexion qui les a ouvertes et plafonnées à 20 au
total et 5 par adresse (`remote_hub.py:153-162`). `AttemptLimiter` ne compte que des
échecs, en mémoire (`security.py:80-149`) : il n’existe aucun compteur de créations.

**[Proposition]** L’origine lecteur n’expose avant session que trois appels :

| Appel | Authentification | Effet |
|---|---|---|
| `GET /v2/reader/session` | Aucune requise; le cookie lecteur ou d’appairage, s’il existe, est lu | Lecture seule, ne renouvelle rien (§6.1) : écran à afficher (`pairing`, `waiting`, `ready`, `expired`, `revoked`), version, `build_id`, jeton CSRF si une session existe |
| `POST /v2/reader/pairing` | Aucune (création) ou cookie d’appairage + CSRF | Sans cookie : crée la session d’appairage si les plafonds le permettent, pose le cookie, renvoie code, QR et durée restante. Avec : renvoie ou renouvelle le code; si la demande a été confirmée, l’échange contre la session lecteur (§7.3) |
| `POST /v2/reader/renew`, `/ticket`, `/sync` | Cookie lecteur + CSRF + Origin | Renouvellement (§6.1), ticket WebSocket (§5.2), repli HTTPS (§8) |

La **session d’appairage** est une ligne de `reader_pairings`, distincte d’une session
lecteur et sans aucun droit sur une surface :

- cookie `__Host-reader-pairing` : HttpOnly, Secure, SameSite=Strict, Path=/, sans
  Domain; valeur aléatoire opaque dont seul le hash est conservé; durée de 15
  minutes glissantes, écrite au plus une fois par minute;
- elle porte le code courant (sous HMAC, §7.2), l’adresse résolue par `request_ip()`
  et la famille de navigateur, nécessaires à l’écran de confirmation (§7.3); elle est
  supprimée à l’échange contre la session lecteur, qui suit la confirmation par l’admin
  (§7.3, point 4), à l’expiration et au démarrage (**[Proposition]** T0 : le texte du
  9 octobre la supprimait « à la confirmation », ce qui ne laissait rien pour l’échange);
- tant que le cookie existe, un rechargement de la coque retrouve la même demande :
  une ligne par navigateur, pas une par chargement.

**Plafonds.** Réserve propre au web, distincte de celle du Docker (§5.2) :
**50** sessions d’appairage vivantes au total et **5** par adresse résolue via les
proxys de confiance (valeurs de départ, Q7). Le limiteur ne comptant pas les
créations, les plafonds se comptent en base à la création, comme
`create_enrolment_token` compte les jetons vivants (`remote_hub.py:86`). Au-delà :
429 `too_many_pairings`. Aucune session existante n’est évincée, sinon un tiers
évincerait les lecteurs légitimes. Les lignes expirées sont purgées à chaque
création. La saisie du code côté admin (§7.3) passe par le limiteur existant
(`pair_limited`, `server.py:710-721`), qui compte les échecs par adresse.

### 7.2 Code, QR et reprise après connexion

1. Le lecteur affiche un code aléatoire de **8 caractères lisibles** tirés de
   `23456789ABCDEFGHJKMNPQRSTUVWXYZ` et un QR vers la page de revendication
   du dashboard. Le code ne contient aucun secret permanent. Le QR est rendu par
   le serveur avec `segno` (déjà utilisé par `display_control/server.py:842` et
   `agent.py:403`) et fourni à la page comme image, regénéré à chaque
   renouvellement du code : aucun encodeur QR en JavaScript. Le temps restant est une
   durée relative envoyée par le serveur (`expires_in`) et décomptée par l’horloge
   monotone de la page : l’heure de l’appareil, qui peut être fausse, n’intervient
   jamais.
2. Le code expire après **5 minutes**, est renouvelé automatiquement et est
   conservé sous HMAC-SHA-256 avec une sous-clé dérivée (§6.2), jamais en clair ni
   sous hash simple d’un code à faible entropie. Les tentatives sont limitées par
   adresse, compte et globalement; la réponse d’échec ne révèle pas si le code
   existe.
3. Le QR place le code dans le **fragment** de l’URL d’une page `/claim` de
   l’origine admin, jamais dans le chemin ou la query string. **[Existant]** Le QR
   d’un agent Docker (lot 2) place au contraire le code dans la query string
   (`<DISPLAY_REMOTE_URL>/?claim=<code>`, `agent.py:387`); `index()` la retire par
   une redirection 303 (`server.py:1121-1129`) et le journal d’accès masque `claim`
   (§12).
4. **Reprise après connexion.** **[Existant]** Le login redirige toujours vers
   `index` (`server.py:815`, `:976`) et le mécanisme `claim_prefill` existe : un code
   reçu est rangé dans la session Flask (`server.py:696-698`, `:1121-1128`), conservé
   à travers les étapes de connexion (`fresh_session`, `:725`) et restauré une seule
   fois (`:1133`). **[Proposition]** La page `/claim`, servie avant toute redirection
   de connexion avec le nonce de CSP du dashboard, lit le fragment, l’efface avec
   `history.replaceState` et **le poste à la session Flask** par un `POST` same-origin
   portant le jeton CSRF de formulaire de la page (`csrf()`, sans session admin). Le
   serveur ne retient que le format valide (8 caractères de l’alphabet) dans
   `session["claim_prefill"]`, puis la page navigue vers `/`. La suite est le chemin
   existant : connexion éventuelle, champ « Code de l’écran » prérempli, confirmation
   explicite. Ni `sessionStorage` ni URL de retour ne portent le code; l’état temporaire
   est celui de `claim_prefill`, retiré à l’usage, et un code périmé est de toute façon
   refusé à la confirmation. La saisie manuelle reste disponible. Cela ferme l’ambiguïté
   du 8 octobre (« session serveur ou sessionStorage »).

### 7.3 Confirmation et espace de codes unique

**[Existant]** Le champ « Code de l’écran » et `POST /remote/claim`
(`server.py:1293-1320`) ne cherchent que dans le hub (`find_request`,
`remote_hub.py:171-176`), dont les demandes durent 10 minutes (`PENDING_SECONDS`,
`remote.py:23`); le texte du formulaire annonce « dix minutes » (`server.py:1224`).
La page de confirmation montre l’ordinateur, la sortie, l’adresse vue par le
contrôleur et l’âge de la demande (lot 2, §5.2, point 3).

**[Proposition]**

1. Une seule saisie pour les deux sortes de code (même alphabet, même longueur) : le
   contrôleur cherche d’abord dans le hub, puis dans les demandes web. La génération
   d’un code web écarte les codes vivants du hub; le hub reste inchangé. Une collision
   résiduelle (une vingtaine de codes vivants sur 8,5·10¹¹) reste visible sur l’écran
   de confirmation. Le texte du formulaire ne promet plus « dix minutes ».
2. L’écran de confirmation d’un lecteur web affiche le type (« lecteur web »),
   l’**adresse** vue par le contrôleur, la **famille de navigateur** et l’**âge** de la
   demande, et demande un nom (1 à 100 caractères, modifiable). Sans ces informations,
   un lecteur piégé présenté à l’admin obtiendrait une session pour l’attaquant, qui
   recevrait ensuite les URL souhaitées. Chaque valeur déclarée est bornée et échappée.
3. L’admin authentifié confirme (POST + CSRF admin). Le serveur vérifie le code,
   l’expiration, le propriétaire et les limites de débit puis consomme le code
   atomiquement. Un code ne peut créer qu’une surface et ne révèle pas le jeton du
   lecteur.
4. Le navigateur qui détenait la demande (cookie d’appairage) reçoit la session
   lecteur à son appel suivant; un autre navigateur qui connaîtrait le code ne peut
   pas prendre cette identité.

### 7.4 Révocation et voies Docker

Une révocation en ligne ferme la connexion, efface la configuration de cette
surface et revient à l’écran d’appairage. Hors ligne, elle s’applique au prochain
contact (403 `revoked`, §6.1 point 9) et aucune promesse d’effacement instantané
n’est faite.

L’agent Docker garde les voies de jeton et de code du lot 2; elles créent la même
identité de surface et convergent vers le même modèle. Le code LAN de six chiffres
et l’appairage LAN par adresse restent inchangés.

## 8. État souhaité, présence et reconnexion

- Une affectation écrit l’URL normalisée et incrémente la révision dans une
  transaction avant tout envoi. Le dashboard peut distinguer « en attente
  d’application » de « appliqué ». **[Existant]** C’est exact pour les écrans
  distants (`RemoteHub.command`, `remote_hub.py:303-310` : écriture, puis
  `push_state`). Pour un écran LAN, l’ordre est inverse : le contrôleur interroge
  l’agent, adopte la révision de celui-ci si elle est plus grande, envoie la commande
  avec `révision + 1` et n’écrit sa base qu’après la réponse de l’agent
  (`Controller.command`, `server.py:494-522`) : **l’agent arbitre la révision**. Le
  `refresh` LAN incrémente la révision (`server.py:521`), le `refresh` distant ne la
  change pas (`remote_hub.py:312-320`; lot 2, §7). La formulation du 8 octobre (« le
  contrôleur seul valide les révisions ») était donc fausse pour le LAN.
  **[Proposition]** Le contrôleur est l’arbitre unique des révisions des surfaces
  `web` et `remote`. Le LAN garde son comportement (aucun changement d’effet, plan T2) :
  le lot 3 ne lui promet ni détection de conflit ni « en attente d’application ». En
  v2, `reload_content` et `reload_player` ne changent jamais la révision souhaitée :
  une commande n’est pas un état.
- Une modification concurrente à partir d’une révision périmée est refusée avec
  conflit; elle ne remplace pas silencieusement un changement plus récent.
  **[Existant]** Aucune route du tableau de bord ne porte de révision attendue
  (`display_action` ne reçoit que `value`, `server.py:1322-1329`) : le dernier écrit
  l’emporte aujourd’hui. **[Proposition]** Pour les surfaces `web` et `remote`, le
  formulaire d’URL porte la révision affichée (`expected_revision`); un écart donne
  409 `stale_revision`. Sans ce champ (API, MQTT), le comportement actuel est conservé.
- À la connexion et après toute coupure, le serveur envoie un instantané complet
  de l’état courant. Il ne rejoue pas les états intermédiaires.
- Heartbeat proposé : toutes les **20 secondes**. La présence est calculée sur
  l’heure serveur selon le transport (articulation avec le bail en §5.5) :
  - **WebSocket** : `online` tant que la liaison est ouverte et qu’une trame valide
    est arrivée depuis moins de 60 s (**[Existant]**, `RemoteHub.online`,
    `remote_hub.py:283-286`), sinon `offline`. L’état `stale` n’existe pas ici : le
    lot 2 coupe la liaison à 60 s (`remote_socket.py:98`, `remote.py:16`).
  - **Repli HTTPS** : `online` jusqu’à 60 s après le dernier `sync`, `stale` jusqu’à
    120 s, puis `offline`. Les seuils 60 et 120 s viennent du prototype (`device_json`,
    `cloud_api/main.py` sur `8e25cf3`), pas du lot 2 : le texte du 8 octobre les
    appliquait à tous les transports.
  Cette présence ne prouve pas que l’écran est allumé.
- Reconnexion avec backoff et dispersion aléatoire, de 1 à 30 s. **[Existant]** Le
  Docker v1 plafonne à 60 s (`remote_link.py:94`) : 30 s est un changement volontaire,
  nécessaire pour tenir la reprise de L3-A04 (45 s de détection + 30 s + établissement,
  contre 105 s avec 60 s). **[À trancher]** (Q10) pour l’agent Docker v2. Après
  connexion, le client reprend un bail/génération, obtient l’état durable et seulement
  ensuite traite les commandes valides.
- Si le WebSocket n’est pas disponible, le client utilise la resynchronisation
  HTTPS/polling toutes les 30 s. Les deux transports partagent les mêmes
  autorisations et le même bail; un seul reçoit des commandes à la fois.
- Une perte de réseau n’efface pas une URL souhaitée et ne lance pas une boucle
  de rechargement. Le lecteur web garde son contenu courant tant que le navigateur
  le permet; au retour, il applique la dernière révision.

## 9. Commandes ponctuelles et doublons

Les changements d’URL et, pour Docker seulement, l’état d’alimentation sont des
états souhaités. Les actions ponctuelles initiales sont `reload_content` et
`reload_player`; le `refresh` du lot 2 se mappe à `reload_content`.

- Chaque commande a un UUID, une surface, une action autorisée par capacités,
  la révision cible, une création et une expiration réglées par le serveur.
  TTL : **90 secondes** (inchangé, décision du 8 octobre 2026), cohérent avec le
  polling de secours du prototype.
- La commande est persistée avant envoi. Sa création exige une surface en ligne
  avec bail actif et transport utilisable; une présence récente seule ne suffit
  pas. Si la surface est déjà hors ligne, sa création est refusée et rien n’est mis en file. Si la connexion tombe après
  acceptation mais avant réception, le même UUID peut être retransmis seulement
  avant son expiration et tant que sa révision cible est actuelle.
- Le client persiste l’identifiant reçu **avant** l’effet, obtient le grant
  serveur et n’exécute pas délibérément une seconde fois le même UUID. Le résultat
  d’un crash dépend de l’endroit où il survient (§9.2) : avant le grant, la commande
  reste `pending` côté serveur et finit `expired`, sans effet; après le grant, elle finit
  `unknown`. Pas de garantie « exactement une fois ». Le même UUID avec une charge
  différente est refusé.
- Une commande dont la révision cible n’est plus courante ou dont le TTL est
  dépassé est marquée `expired`. Un reçu sans résultat après son délai devient
  `unknown`; elle n’est pas rejouée sans limite. Une commande reçue pendant un
  rechargement de la coque peut rester `unknown`, car le client peut disparaître
  avant de répondre.
- Les sémantiques persistées, dédupliquées et retransmises avant expiration
  s’appliquent aux lecteurs v2. L’adaptateur v1 n’a pas de déduplication locale
  durable; il envoie `refresh` au plus une fois et ne le rejoue pas après une
  coupure. **[Existant]** Le hub écarte aujourd’hui tout `ack` qui porte un
  `command_id`, donc celui du `refresh` (`_record_ack`, `remote_hub.py:343`), et
  `_refresh` n’enregistre rien : la commande part et le contrôleur répond `sent`
  (`remote_hub.py:312-320`). Consigner l’ack v1 est donc du **code nouveau** (plan
  T6.1), pas un comportement à préserver : l’adaptateur crée l’enregistrement de
  commande à l’envoi, y rattache l’ack s’il revient sur la **même** connexion, et
  laisse `unknown` dans tous les autres cas, jamais une nouvelle tentative.
- Les états affichés sont `pending`, `received`, `applied`, `failed`,
  `expired` ou `unknown`. « Appliqué » signifie que le client a traité la
  commande; cela ne prouve pas que la page tierce est visible. Pour v1,
  `refresh` non confirmé reste `unknown` et ne reçoit pas les garanties de v2.

### 9.1 Transitions

**[Proposition]** Table complète des transitions d’une commande v2 :

| Depuis | Événement | Vers |
|---|---|---|
| (création) | Surface en ligne, bail actif, capacité déclarée, UUID nouveau pour cette surface | `pending` (persistée avant envoi) |
| `pending` | Le client demande la consommation; le serveur la marque atomiquement | `received` |
| `pending` | TTL de 90 s dépassé, ou révision cible plus courante | `expired` |
| `pending` | Surface révoquée ou dissociée, session expirée, bail perdu avant réception | `expired` (rien n’a été exécuté) |
| `received` | `command_result` `applied`, `failed` ou `unknown` | `applied`, `failed` ou `unknown` |
| `received` | Aucun résultat 120 s après la réception, ou fermeture forcée (session expirée, révocation, génération remplacée) | `unknown` |
| `received` | `command_received` rejoué (doublon) | Inchangé, pas de second `execute_grant` (**[Proposition]** T0, ligne manquante) |
| `pending` | `command_result` sans `command_received` préalable | Inchangé, `command_conflict` : le résultat d’une commande dont l’effet n’a pas été autorisé est refusé (**[Proposition]** T0, ligne manquante) |
| `applied`, `failed`, `expired`, `unknown` | Tout événement | Inchangé : états terminaux |

Le délai « reçu sans résultat → `unknown` » est de **120 s** (**[Proposition]**,
`RECEIPT_TIMEOUT` du prototype, `cloud_api/main.py:76` sur `8e25cf3`) : il court à
partir de la réception et est distinct du TTL de 90 s, qui ne porte que sur l’attente
d’un `pending`. Un résultat identique rejoué est sans effet; un résultat contradictoire
est refusé (`command_conflict`). Une commande est identifiée par le couple (surface,
UUID) : le même UUID sur deux surfaces désigne deux commandes; une surface qui répond
pour un UUID qu’elle ne possède pas reçoit `command_unknown`; le même UUID sur la même
surface avec une autre charge reçoit `command_conflict`. Une session qui expire pendant
une commande ferme la connexion (§6.1, point 6) et applique les lignes ci-dessus : jamais
`applied` par défaut. **[Existant]** `Controller.clock` est `time.time`
(`server.py:168`) : les durées gardées en mémoire (bail, présence, délai de réception)
utilisent une horloge monotone injectable, les échéances persistées (sessions, tickets,
commandes) restent des horodatages murs qui survivent à un redémarrage.

### 9.2 Points de défaillance du client

| Le client s’arrête… | État serveur | Statut final | Effet exécuté |
|---|---|---|---|
| Avant d’enregistrer l’UUID | `pending` | Retransmise avant expiration, puis exécutée une fois | Oui, une fois |
| Après l’enregistrement, avant le grant | `pending` | `expired` à 90 s (le client refuse de rejouer un UUID enregistré) | Non |
| Après le grant, avant l’effet | `received` | `unknown` à 120 s | Non |
| Après l’effet, avant le résultat | `received` | `unknown` à 120 s | Oui |
| Après le résultat | `applied` ou `failed` | Le résultat | Oui |

## 10. Lecteur vanilla, page de secours et limites iframe

La page du lecteur est une coque locale en HTML, CSS et JavaScript vanilla, avec
ses propres écrans d’appairage, d’attente, de connexion, d’erreur, d’expiration
et de révocation. Le prototype (`apps/web-player/src/main.tsx` sur `8e25cf3`)
fournit les invariants et les scénarios à rejouer; son code React n’est pas
repris.

### 10.1 Livraison par Flask, CSP et absence de build

- **Fichiers.** Une page `index.html`, une feuille CSS et des modules JavaScript
  natifs (`<script type="module" src=…>`), dans un dossier du paquet
  `display_control/` (proposé : `display_control/reader/`, à côté de
  `screens.css`), servis par Flask sur l’origine lecteur seulement. Ils partent
  dans l’image avec `COPY display_control /app/display_control`
  (`Dockerfile:42`); la CI actuelle (`python -m unittest discover -s tests`,
  `.github/workflows/ci.yml`) reste la seule chaîne. Aucun `package.json`, aucun
  lockfile, aucune étape de build, aucune bibliothèque JavaScript tierce.
- **Différence avec le dashboard.** `page()` (`server.py:609-617`) embarque le CSS
  dans la page (`screens.py:10` le lit, `:108` l’insère dans un `<style>`) et ne
  fonctionne qu’avec `style-src 'unsafe-inline'` et un script à nonce
  (`server.py:99-101`). La coque lecteur ne reprend pas ce modèle.
- **CSP proposée**, posée en en-tête (jamais en `<meta>`) :
  `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:;
  connect-src 'self' wss://<hôte lecteur>; frame-src https:; base-uri 'none';
  form-action 'none'; frame-ancestors 'none'`.
  - `img-src data:` ne sert qu’au QR (§7), comme pour le TOTP du dashboard.
  - L’hôte WebSocket est nommé explicitement, en `wss://` seulement (le contrôleur ne
    sert qu’en TLS, §6, donc aucune exception `ws://` de développement), parce que
    `'self'` ne couvre pas WebSocket de façon uniforme selon navigateur et version :
    à constater sur Safari iPad (L3-A08, spike T0b).
  - `frame-src` ne peut pas nommer une origine précise, la cible changeant sans
    rechargement de la coque, et se limite à `https:` : une page `http:` dans une coque
    servie en HTTPS est du contenu mixte, bloqué par le navigateur (§10.5). Le contrôle
    reste celui du serveur (§10.5).
- **Sans inline.** Aucun `<script>` contenant du code, aucun attribut `on…=` ni
  `style=`, ni `unsafe-inline`, ni `unsafe-eval`, ni nonce. Les styles passent par
  des classes CSS et `dataset`. Si un navigateur cible imposait un inline, le
  repli serait un nonce par réponse comme sur le dashboard (`csp_nonce`,
  `server.py:593-596`), jamais `unsafe-inline` pour les scripts.
- **Branche d’en-têtes dédiée.** `security_headers` (`server.py:598-607`) pose la
  CSP du dashboard sur toute réponse `text/html`, sauf l’endpoint `success`
  (`:604`). Le HTML du lecteur doit recevoir la sienne par une branche
  équivalente; sinon `default-src 'none'` bloquerait l’iframe et les modules.
  `SECURITY_HEADERS` (`:94-97` : HSTS, nosniff, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer`) s’applique déjà à toutes les réponses, fichiers
  statiques compris. **[Existant]** Cette branche vit dans la fermeture
  `create_server_app` (`server.py:545-1360`, environ 800 lignes) : le plan l’extrait
  d’abord (T1.1) pour que les tranches suivantes ne se télescopent pas. La page de
  succès reçoit en plus `frame-ancestors 'none'` (§6).
- **Texte du serveur.** Nom de surface, erreur et URL sont écrits par `textContent`
  ou attribut DOM, jamais par `innerHTML` (§12).
- **Cache.** HTML en `no-store` (déjà posé pour `text/html`); CSS et JavaScript en
  `no-cache` avec validation `ETag`. Sans bundler, pas de nom de fichier haché :
  une mise à jour du contrôleur atteint les lecteurs au prochain chargement.
- **Version et build.** Annoncés dans `hello` (§5), ils sont fournis par le
  serveur dans la réponse d’amorçage (empreinte des fichiers de la coque calculée
  au démarrage), pas codés dans la page.

### 10.2 États d’écran

La coque garde un seul état courant et une seule fonction d’affichage qui pose
`document.body.dataset.screen` et remplit le texte; les gestionnaires
d’événements sont attachés par `addEventListener`.

| État | Entrée | Affichage | Sortie |
|---|---|---|---|
| `loading` | Chargement de la coque, amorçage en cours | Écran neutre « Connexion au service… » | Session valide → `waiting` ou `ready`; aucune session → `pairing`; réseau absent → `offline` |
| `pairing` | Pas d’identité active; retour de `expired` ou `revoked` | Code de 8 caractères en grands caractères, QR, temps restant (durée relative reçue du serveur, §7.2), saisie manuelle expliquée | Claim confirmé → `waiting`; code expiré → nouveau code (reste `pairing`); réserve d’appairage pleine (`too_many_pairings`) → message et nouvel essai espacé |
| `waiting` | Surface appairée sans URL souhaitée | Nom de la surface, « En attente d’un contenu » | URL souhaitée reçue → `ready` |
| `ready` | URL souhaitée chargée dans l’iframe | Iframe plein cadre; commandes plein écran et maintien éveillé (geste utilisateur) | Perte du service → `reconnecting`, contenu inchangé |
| `reconnecting` | WebSocket perdu ou bail expiré, session encore valide | Bandeau discret avec l’heure de dernière communication; l’iframe reste en place | Reprise puis snapshot → `ready` ou `waiting`; échec depuis plus de 120 s ou réseau déclaré absent → `offline` |
| `offline` | Réseau déclaré absent, ou reprise en échec depuis plus de 120 s (seuil de la coque, mesuré par le client, §5.5; il n’est pas la présence calculée par le serveur, §8) | Bandeau « hors ligne » et dernière communication; iframe conservée | Retour du réseau → `reconnecting` |
| `already_open` | Autre instance qui tient le bail (§5.5) : un second onglet, pas un rechargement | « Ce lecteur est déjà ouvert dans un autre onglet » | Bail libéré (`release`, fermeture de l’autre onglet, ou au plus 60 s de silence) → nouvelle tentative automatique |
| `expired` | Session expirée (401 `session_expired`, §6.1) | « Session expirée »; retire l’iframe et la configuration locale | Nouvelle demande → `pairing` |
| `revoked` | Message `revoked` ou refus 403 `revoked` (pierre tombale, §6.1 point 9) | « Ce lecteur a été retiré du contrôleur »; retire l’URL | Nouvelle demande → `pairing` |
| `error` | Erreur stable non récupérable (`unsupported_version`, violation de contrat) | Message en français et code stable, sans détail interne | Rechargement manuel; aucune boucle automatique, sauf pour `unsupported_version` : relecture du `build_id` (§10.3) |

### 10.3 Reconnexion côté coque

- Mêmes bornes qu’en §8 : backoff avec dispersion de 1 à 30 s, resynchronisation
  HTTPS toutes les 30 s sans WebSocket (renouvelle la session, §6.1), état
  durable obtenu avant tout traitement de commande.
- Une seule boucle de connexion et un seul minuteur actif. Les événements
  `online`, `visibilitychange` et `pageshow` déclenchent une tentative immédiate
  au lieu d’attendre le backoff. La suspension d’un onglet en arrière-plan ou
  d’un iPad verrouillé est à constater (L3-A08), pas à supposer.
- La reconnexion ne recharge jamais l’iframe : l’URL n’est réappliquée que si la
  révision du snapshot diffère de celle affichée (§8).
- Les UUID de commande reçus (§9) sont gardés dans `localStorage` — identifiants
  non secrets, limités aux commandes non expirées — pour survivre à un rechargement.
  Un `localStorage` indisponible donne au pire un résultat `unknown`, jamais une
  seconde exécution volontaire. L’identifiant d’instance (§5.5) est gardé dans
  `sessionStorage`, propre à l’onglet.
- **Mise à jour des lecteurs.** Un écran mural qui reçoit `unsupported_version` resterait
  mort jusqu’à un rechargement manuel. **[Proposition]** La coque compare le `build_id`
  de ses fichiers à celui que le serveur renvoie à l’amorçage et à chaque `welcome` ou
  `sync` ; en état `error` pour `unsupported_version`, elle relit l’amorçage toutes les
  5 minutes. Si le `build_id` a changé, elle se recharge, **au plus une fois par
  changement de build et trois fois par heure** (compteur en `sessionStorage`) : le
  rechargement automatique est borné et ne peut pas boucler. Au-delà, l’écran reste en
  `error` et attend un rechargement manuel.

### 10.4 Page de secours

- `<noscript>` affiche un message statique. L’écran `loading` est rendu en HTML et
  CSS seuls, avec une consigne « Si cet écran reste affiché, rechargez la page »
  révélée par une animation CSS après 10 s : elle couvre un fichier JavaScript non
  chargé ou refusé par la CSP.
- Les pages d’erreur du serveur sur l’origine lecteur (404, 5xx) sont du HTML
  statique, sans valeur variable, avec les en-têtes du §6.
- En perte du contrôleur, la coque affiche l’heure de dernière communication et
  l’état hors ligne sans retirer ni recharger automatiquement une page déjà
  ouverte. Sans service worker (PWA hors périmètre), une page **rechargée** sans
  réseau n’affiche que l’erreur du navigateur : cela reste hors garantie. Le
  cache HTTP éventuel ne concerne que les fichiers de la coque; aucune page
  tierce n’est garantie hors ligne.

### 10.5 Iframe et limites

La page cible est chargée dans une iframe. Le prototype fournit une base
réutilisable (`sandbox=allow-scripts allow-same-origin allow-forms`,
`referrerPolicy=no-referrer`, permission limitée à autoplay/fullscreen;
`apps/web-player/src/main.tsx:185-187`), à
revoir avec les pages réellement visées. La validation refuse les origines du
dashboard et du lecteur afin que le contenu ne partage pas l’origine de la coque.

**[Existant]** `normalize_http_url` (`common.py:181-188`) retire les espaces de bord,
vérifie que le schéma est `http` ou `https`, qu’un hôte est présent et qu’il n’y a
pas d’identifiants, puis renvoie la chaîne telle quelle : elle ne normalise rien, ne
borne pas la longueur et ne compare aucune origine. `urlsplit` n’est pas le parseur
WHATWG que suit le navigateur (il laisse passer `\`, des hôtes IP en forme décimale,
octale ou hexadécimale, un point final de nom d’hôte…) : l’« équivalent à
`new URL(url).origin` » du 8 octobre n’est pas acquis.

**[Proposition]** Une fonction de validation dédiée aux **surfaces web** (L3-A06),
appelée par le service commun avant toute écriture :

- une **liste de rejets** plutôt qu’une normalisation tolérante, sur 4096 octets
  UTF-8 au plus : `\`; caractères de contrôle (moins de 0x20, 0x7f), tabulation et
  saut de ligne; espaces de bord; `%` dans l’autorité; identifiants intégrés; port 0;
  schéma autre que `https` (`http:` est du contenu mixte dans la coque, §10.1); hôte
  IP autrement que sous forme canonique (`ipaddress`);
- après ce filtre, une **comparaison d’origine canonique** : schéma, hôte en
  minuscules sans point final, port par défaut explicité, comparés aux origines
  configurées du dashboard et du lecteur (et, plus tard, du relais, lot 4); égalité ⇒
  refus `url_forbidden_origin`. Elle ne remplace pas le filtre : elle le suppose;
- **périmètre : surfaces `web` seulement.** Le kiosque d’un contrôleur `both` affiche le
  dashboard sur une sortie Docker (`DISPLAY_DASHBOARD_OUTPUT`, `__main__.py:64-68`) :
  y refuser l’origine du dashboard casserait cet usage. Les chemins LAN, MQTT
  (`normalize_http_url(payload)`, `mqtt_bridge.py:173`) et agent gardent
  `normalize_http_url`.

Les options de développement HTTP n’ont pas d’objet : la coque est servie en TLS
(§6) et le navigateur bloquerait une cible `http:`. Une URL tierce peut toutefois
rediriger vers une origine privilégiée : le rejet initial ne couvre pas sa
destination finale. Les en-têtes anti-embedding des pages de contrôle
(`X-Frame-Options: DENY` partout, `frame-ancestors 'none'` y compris sur la page de
succès, §6) doivent bloquer cette redirection dans l’iframe; un essai dédié le
vérifie sans effectuer de fetch serveur arbitraire. Aucun HTML modifiable par un
utilisateur n’est servi sur les origines de contrôle.

Le lecteur n’autorise pas les popups,
la navigation de la page parente ou des scripts injectés. Le plein écran et le
maintien éveillé dépendent d’un geste utilisateur et du navigateur.

Limites affichées à l’utilisateur :

- CSP `frame-ancestors`, `X-Frame-Options`, cookies tiers ou politique réseau
  du site peuvent empêcher l’affichage; le lecteur ne les contourne pas;
- un événement `iframe.onload` ne confirme pas qu’un contenu est visible ou
  utilisable; le rendu reste `unknown`, sauf confirmation coopérative vérifiée
  par origine, source et nonce;
- une page qui exige une connexion est **à risque**. L’iframe est un contexte tiers
  et Safari iPad bloque par défaut les cookies tiers : une session ouverte sur
  l’appareil dans un onglet ordinaire ne serait pas visible de l’iframe, ce qui rend
  fausse la formulation du 8 octobre (« session du site cible établie sur
  l’appareil »). **[Non vérifié]** sur le matériel visé : le spike du plan (T0b) l’essaie
  avec une page à connexion avant tout investissement, **hébergée sur un autre domaine
  enregistrable que le lecteur** (deux noms d’une même zone sont du même site : le contexte
  ne serait pas tiers et l’essai ne dirait rien des cookies tiers). Sur Chrome et Edge, le résultat
  dépend de la politique de cookies tiers en vigueur et se consigne (L3-A09). Une
  page à connexion peut être déclarée incompatible; le contournement (lien à jeton,
  relais du lot 4b, plein cadre) est une décision de produit après le spike
  (**[À trancher]**, Q11);
- un MFA ou toute authentification propre au site relève de la même limite;
- Safari iPad peut restreindre plein écran, veille, cookies, fenêtres et tâches
  en arrière-plan; aucune promesse ne dépasse l’essai réalisé;
- une URL HTTP en contenu HTTPS peut être bloquée comme contenu mixte. Le lecteur
  ne sert pas de proxy pour contourner cette limite.

Le fallback indique comment tester l’URL et quand utiliser l’extension ou Docker
dans une livraison ultérieure, sans annoncer le support universel.

## 11. Critères d’acceptation du lot 3

| ID | Critère | Preuve attendue |
|---|---|---|
| L3-A01 | QR et code appairent le navigateur depuis le dashboard authentifié; code expiré, réutilisé et limité sont refusés | Tests Flask de l’API de claim (code expiré, réutilisé, limité); scans réels avec téléphone déjà connecté puis non connecté, préremplissage conservé après login par le chemin `claim_prefill` (§7.2), fragment absent de l’historique, de l’URL de retour et du journal d’accès; une saisie résout un code web comme un code Docker et la confirmation affiche type, adresse, navigateur et âge (§7.3) |
| L3-A02 | Le cookie et le ticket lecteur ne permettent jamais une action admin; deux identités/surfaces ne se lisent pas mutuellement | Tests négatifs : cookie lecteur sur les routes admin et cookie admin sur les routes lecteur; `POST` sans `X-CSRF-Token`, avec Origin absente ou étrangère, ou en `Content-Type` de formulaire; ticket rejoué; sockets et accès croisés; cookie d’appairage refusé là où le cookie lecteur est exigé; WebSocket : `Origin` présente sans cookie lecteur, `Origin` absente avec `client_kind=web`, `Origin` présente avec `client_kind=docker`; sous-clés HMAC non interchangeables (§6.2); ancien secret rejoué après rotation ⇒ session révoquée (§6.1) |
| L3-A03 | Web et Docker partagent la même fiche avec présence, version et capacités; « inconnu / profil legacy v1 » est explicite pour les champs non annoncés, et la surface LAN est présentée sans présence ni version inventées | Tests API/UI; essai web, Docker v2, ancien Docker v1 **et Docker LAN** (présence « non suivie », version et capacités du profil fixe, §4.1) |
| L3-A04 | Le navigateur récupère l’état courant après reload et reconnexion; le changement est durable après redémarrage du contrôleur; la reprise tient une borne chiffrée | Test automatisé sur base puis observation d’un lecteur réel. Bornes (**[Proposition]**, reprises du prototype, `docs/saas/06-protocole-validation.md` sur `8e25cf3`) : entre le retour du réseau et l’état convergent, bail compris, **au plus 90 s en WebSocket et au plus 120 s en repli HTTPS**, mesurées sur au moins 10 coupures; une horloge cliente décalée de plus ou moins une heure ne change ni l’expiration, ni le décompte du code, ni la présence |
| L3-A05 | Les commandes v2 doublonnées, anciennes, expirées, révoquées et sans résultat ont un statut stable et ne provoquent pas de répétition infinie; latence bornée | Tests d’injection de panne et commandes répétées; une ligne de test par transition du §9.1 et par point de défaillance du §9.2 (dont expiration de session pendant une commande et UUID identique sur deux surfaces); comportement v1 best-effort vérifié sous L3-A10; **p95 de la latence d’acceptation à « appliqué » inférieur à 3 s** sur au moins 100 commandes en recette (en dessous, un diagnostic local, pas une preuve) |
| L3-A06 | Le serveur refuse une cible dont l’origine canonique est celle du dashboard ou du lecteur pour les surfaces web; CSP/XFO et une URL tierce ne sont pas marquées à tort « affichées » | Tests serveur même origine/casse/port par défaut, point final, `\`, caractères de contrôle, `%`, IP en forme non canonique, 4096 octets dépassés (§10.5); kiosque `both` et MQTT non touchés; page de succès avec `frame-ancestors 'none'` (§6); essai navigateur consigné (le dépôt n’a pas de harnais navigateur) d’URL tierce redirigeant vers dashboard/lecteur, de page à connexion dans l’iframe sur Safari iPad, et tentative de sortie du sandbox; fixtures CSP/XFO, capture et statut dashboard |
| L3-A07 | La coque s’appaire, conserve une page déjà ouverte pendant une coupure et montre les états offline/expired/revoked sans prétendre au cache tiers | Scénarios réseau réels et captures de chaque état atteignable de §10.2, avec `offline` affiché à 120 s de reprise en échec (§5.5) et reprise en 90 s au plus en WebSocket; rechargement hors ligne consigné comme hors garantie |
| L3-A08 | Parcours complet sur Safari iPad : code/QR, reconnexion, URL compatible et incompatible, révocation et limites plein écran/veille consignées | Fiche de recette avec version iPadOS/Safari, appareil, capture; aucun résultat déduit de Chromium; cookie lecteur après fermeture de Safari et redémarrage de l’iPad, **observé sur au moins 8 jours** pour dépasser la limite ITP de 7 jours (**[Non vérifié]**; les 30 jours ne se constatent pas en recette) et WebSocket accepté sous la CSP du §10.1. Le spike T0b l’éprouve avant le développement; la recette le rejoue sur le produit |
| L3-A09 | Parcours complet dans Chrome et Edge Windows : code/QR, sessions, F11, reconnexion, doublon, URL compatible et refusée | Fiche de recette par navigateur/version/Windows et captures; cookie lecteur après redémarrage du navigateur; mêmes bornes que L3-A04 et L3-A07 (reprise en 90 s au plus en WebSocket, 120 s au plus en repli HTTPS); politique de cookies tiers consignée pour une page à connexion |
| L3-A10 | LAN direct, MQTT/Home Assistant, X11 et le profil d’état v1 restent utilisables avant puis après ajout d’un lecteur web; ses refresh restent best-effort, sans retransmission v2 | Deux scénarios : sans lecteur web, puis mixte LAN/Docker/web; suite de référence de 359 tests sur `beta` (355 rapportés le 2 octobre; 359 mesurés par T0 le 11 octobre 2026, §13.4), ack v1 reçu/perdu (code nouveau de l’adaptateur, §9, plan T6.1) et absence de retry; test que le pont MQTT ignore une ligne sans jeton (§4.1) |
| L3-A11 | La session lecteur expire 30 jours après la dernière activité valide; elle se renouvelle par `POST` valide au plus une fois par minute, jamais par une requête refusée, un `GET`, un ticket ou un heartbeat; expirée, révoquée ou dissociée, elle est refusée sans délai | Tests `unittest` à horloge injectée sur le modèle de `tests/test_sessions.py:121` et `:131` : glissement, plafond d’une écriture par minute, refus une seconde après l’échéance, requêtes refusées sans prolongation, révocation et dissociation sans délai, `Max-Age` réémis, hash seul en base (modèle de `:95`), rotation du secret avec grâce de 5 minutes puis réutilisation refusée, plafond absolu configuré (§6.1); relevé réel de deux échéances successives sur un lecteur appairé |
| L3-A12 | Le lecteur est livré sans chaîne Node : fichiers statiques servis par Flask sous une CSP propre à sa route, sans inline, sans affaiblir celle du dashboard | Tests `unittest` : en-têtes exacts de la page et des fichiers du lecteur; analyse du HTML (ni `<script>` inline, ni `on…=`, ni `style=`, sur le modèle de `INLINE_HANDLER` dans `tests/test_security_headers.py`); CSP du dashboard inchangée; absence de `package.json` et de lockfile; chargement sans violation CSP dans Safari iPad, Chrome et Edge (console consignée) |
| L3-A13 | Compatibilité de versions dans les deux sens et routage par hôte : agent v1 face au contrôleur du lot 3, agent v2 face à un contrôleur du lot 2 (≥ 0.3.0 : repli sur `/v1/agent/ws` sur 404 ou `unsupported_version`, retour en v2 après mise à jour) et face à un contrôleur ≤ 0.2.0 (repli impossible, aucune commande), coque face à un contrôleur sans lecteur; hôte inconnu refusé (§5.6, §6.3) | Tests de contrat avec un contrôleur v1 simulé (route `/v2/…` absente) et un agent v1 simulé; test de la matrice hôte × route (404 sur l’hôte qui ne sert pas la route, 404 pour tout autre `Host`); essai sur les hôtes de recette avec la mission infra, une fois mis à jour en ≥ 0.3.0 pour le cas « agent v1 » (en 0.1.0 ils n’ont pas de canal sortant) |
| L3-A14 | Bail, génération et présence conformes au lot 2 : Docker, la plus récente connexion gagne sans attente; web, un rechargement reprend aussitôt et un second onglet reçoit `already_open`; message de génération ancienne refusé; présence sans `stale` en WebSocket (§5.5, §8) | Tests à horloge injectée (monotone pour les durées en mémoire) et sockets de test, dont une socket gelée sans fermeture; libération par `release`, par fermeture et par 60 s de silence; observation d’un rechargement réel sur iPad et Windows |
| L3-A15 | Révocation hors ligne et restauration sûres : un lecteur hors ligne révoqué reçoit 403 `revoked`, un cookie inconnu 401 `session_expired`; aucune ligne orpheline après suppression d’une surface; une base restaurée ne ressuscite aucune session ni ne fait régresser révisions et générations (§4.1, §6.1, §12) | Tests sur copie de base : pierre tombale, suppressions explicites sans clé étrangère, `restore-invalidate`, `applied_revision` supérieure à la base; répétition de la procédure de sauvegarde et de retour arrière avec une copie vérifiée avant la première migration |
| L3-A16 | Appairage public borné : réserve web distincte de celle du Docker (quatre adresses ne bloquent pas un enrôlement Docker), plafonds global et par adresse comptés en base, aucune éviction, purge à l’expiration, première création sans CSRF protégée par l’Origin et le type de contenu (§7.1, §6.2) | Tests `unittest` : saturation de la réserve web puis enrôlement Docker réussi; plafond par adresse; 429 `too_many_pairings`; lignes expirées purgées; cookie d’appairage sans effet sur une surface |

Les essais Safari et Windows sont obligatoires pour revendiquer ces parcours.
Un résultat Chromium du prototype ne les satisfait pas. Pour les pages tierces,
consigner l’URL sans secret dans un relevé privé; ne pas ajouter de credentials
ou d’URLs sensibles à Git.

## 12. Sécurité, exploitation et données

- Le contrôleur ne sert qu’en TLS, y compris en développement (§6), et l’origine
  exacte est vérifiée; aucune session admin dans l’iframe ou le lecteur.
- Codes, jetons, cookies, clés CSRF, URL contenant des secrets et paramètres de
  claim sont exclus des journaux. **[Existant]** Le journal d’accès ne masque que les
  paramètres `claim` et `pair` et le chemin `/pairing/success/<ticket>`
  (`access_log.py`, `SENSITIVE_PARAMETERS`). **[Proposition]** Les routes du lecteur
  ne placent aucun secret dans l’URL (code dans le fragment, ticket dans le `hello`,
  cookies en en-tête) : aucun nouveau masque n’est requis, et un test fige qu’aucune
  route du lecteur n’accepte un code, un ticket ou un jeton en chemin ou en query. Si une
  route future en introduit un, il rejoint `SENSITIVE_PARAMETERS` avec son test.
- Les URL souhaitées peuvent contenir un secret (lien à jeton d’une page de
  supervision, par exemple) : elles sont stockées en base, envoyées à la surface
  authentifiée et affichées au tableau de bord. Un cookie lecteur volé les révèle
  (§6.1, points 5, 7 et 8) : éviter les secrets de longue durée dans l’URL d’une
  surface web.
- Noms de surface, URL et erreurs tierces sont bornés et échappés; la coque les
  écrit par `textContent` (§10.1).
- Les renouvellements, rotations, réutilisations d’ancien secret et révocations de
  session lecteur sont journalisés sans identifiant de session, cookie ni jeton CSRF.
  **[Existant]** L’événement `agent_connected` ne dit pas quel protocole l’agent
  parle (`remote_hub.py:227`) : **[Proposition]** il porte le profil (`legacy-agent-v1`
  ou `v2`), ce qui rend mesurable la condition de retrait de l’adaptateur v1 (§13.2).
- Les routes admin contrôlent le rôle actuel; la connexion lecteur n’accorde
  aucun accès aux listes globales.
- **Sauvegarde avant migration.** **[Existant, lot 5a]** L’exécuteur (§4.1) utilise
  l’API de sauvegarde en ligne de SQLite avant la première étape appliquée à une
  base existante (`schema.py:110-132`, `:147-148`). La copie est créée de façon
  exclusive en mode 0600, puis vérifiée par `PRAGMA integrity_check`, comparaison
  du schéma et de sa version (`schema.py:100-107`) ; tout échec arrête la migration.
  Ces garanties et la compatibilité de la copie avec les étapes de la version
  précédente sont testées dans `tests/test_migration.py`. **[Proposition]** Les
  migrations lecteur conservent ce mécanisme ; T1.2 complète la procédure de
  restauration et son invalidation.
  La copie est dans le volume de données : elle ne protège pas d’une perte du
  volume ; la copie hors hôte reste l’affaire de l’exploitation (mission infra).
- **Invariant de restauration**, repris du prototype (`docs/saas/06-protocole-validation.md`
  T25 et `docs/saas/10-preproduction.md` sur `8e25cf3`). Restaurer une sauvegarde
  ressuscite les sessions lecteur révoquées depuis et fait régresser révisions et
  générations. **[Proposition]** Une restauration est suivie, avant de rouvrir le
  service, de `python3 -m display_control restore-invalidate` (sur le modèle de
  `reset-totp`, `__main__.py:38-45` : exécuté sur la machine, sans serveur), qui
  supprime les sessions lecteur, tickets et sessions d’appairage et les sessions admin,
  passe les commandes `pending` à `expired` et `received` à `unknown`, et incrémente la
  génération de chaque surface. Les révisions ne régressent pas : le `hello` v2 porte
  `applied_revision`; si elle dépasse celle de la base, le contrôleur adopte
  `max + 1` et repousse son état durable. La perte de configuration depuis la
  sauvegarde est explicite, pas un blocage silencieux. Les surfaces restaurées sont à
  vérifier par rapport à l’état récent avant réouverture.
- Le contrôleur reste monoprocessus pour ce lot. Le prototype ayant aussi un
  registre mémoire, FastAPI/PostgreSQL n’est pas, seul, une réponse à la
  haute disponibilité.

## 13. État historique, décisions prises et points restants

### 13.1 État et décisions déjà prises

**Paramètres techniques de référence** :

- pile Flask/SQLite conservée; lecteur web en JavaScript vanilla servi par Flask,
  sans bundle React/Vite ni build Node dans le dépôt (§10.1);
- session du lecteur web de 30 jours renouvelés à chaque usage, au lieu de 90 jours
  fixes (§6.1); TTL des commandes inchangé à 90 secondes (§9).

### 13.2 Hypothèses et recommandations de conception

**Hypothèses à qualifier séparément** :

1. l’origine HTTPS lecteur distincte de l’origine admin (le cookie
   `__Host-reader` en `SameSite=Strict`, la CSP propre et le routage par hôte du
   §6.1 et du §10.1 en dépendent);
2. le contrat v2 partagé (§5);
3. la durée de support de l’adaptateur Docker v1 (§5).

**Recommandation de la revue du 9 octobre.** Ce qui suit est une analyse et une
recommandation, **pas une décision** : chacun des trois points reste une hypothèse
de conception (Q1, Q3, Q4).

**1. Origine lecteur distincte.** Trois options :

- **(A) Nom d’hôte dédié**, sous la même zone que le contrôleur : cookies host-only
  séparés, CSP propre à chaque hôte. Les deux hôtes restent du même *site* :
  `SameSite` ne les isole pas, seuls l’`Origin` exacte et le jeton CSRF protègent
  d’une page de l’autre hôte.
- **(B) Même origine, sous un préfixe `/player`** : aucun hôte de plus, mais aucune
  isolation d’origine ni de cookie (`__Host-` impose `Path=/`) : une faille de la
  coque atteint l’administration. Elle contredit la prémisse du §6.
- **(C) Autre domaine enregistrable** : isolation de site complète (`SameSite`
  devient effectif), au prix d’un domaine, d’un certificat et d’une exploitation de
  plus.

Ce que le code exige pour (A) et (C) : `DISPLAY_READER_URL`, un aiguillage sur
`request.host`, un 404 pour tout hôte inconnu et le refus de démarrer le lecteur sans
cette variable (§6.3). Un port différent ne suffit pas à isoler les cookies. Ce que
l’exploitation exige : un second nom d’hôte public (tunnel puis proxy), une règle de
contrôle sur l’en-tête `Host` dans le proxy, l’en-tête `Host` préservé jusqu’au
contrôleur, le délai d’inactivité du tunnel pour le WebSocket, un enregistrement DNS de
plus, et un seul niveau sous la zone pour rester dans le certificat générique
universel (**[Non vérifié]**, propriété de l’offre d’hébergement du DNS). Si les agents
v2 passent par cet hôte, `success_url` y est servi (§6.3) et Access ne protège que
l’hôte admin.

**Recommandation : (A), fermé par défaut**, cet hôte servant tout le trafic machine
(agents v1 et v2, lecteurs web) et l’hôte admin restant seul derrière Access. Reste à
régler le lien du QR Docker et la transition des `DISPLAY_REMOTE_URL` (Q2).

**2. Contrat v2 partagé.** Trois voies : v2 immédiat pour tous; v1 additif d’abord
(recommandation du lot 4, Q5 : 4a sur le canal v1 avec messages additifs); web
d’abord. **Recommandation : oui à v2; le lecteur web le parle d’emblée; l’agent
Docker n’y migre, avec repli sur `/v1/agent/ws` (§5.6), qu’après la recette physique
du lot 2** (le runbook recommande S entier, un enrôlement L2-D1 ou L2-D2 et L2-D4).
Sinon la tranche T2 du plan bloque tout le lot sur un agent jamais recetté.

**3. Support de l’adaptateur Docker v1.** Trois formes : indéfini, date calendaire,
condition mesurée. Une tension à lever : le lot 4a veut **ajouter des messages** au
canal v1 (spec du lot 4, §3.5), ce qui contredit le profil v1 figé du §5.1
(« uniquement les fonctions définies par le contrat v1 »). **Recommandation : retrait
conditionné à 30 jours consécutifs sans aucune connexion `legacy-agent-v1` dans le
journal d’authentification** (événement `agent_connected` enrichi du profil, §12),
annoncé au CHANGELOG, v1 figé. Le lot 4a attend alors v2, ou le profil est versionné
explicitement (v1 additif, capacités négociées) au lieu d’être modifié en silence.

### 13.3 Questions de conception

Les points que la revue ne tranche pas. La colonne « Piste » est la pente proposée,
pas une décision.

| # | Question | Piste | Où |
|---|---|---|---|
| Q1 | Origine lecteur : (A) hôte dédié, (B) même origine sous `/player`, (C) autre domaine enregistrable | (A), fermé par défaut | §6.3, §13.2 |
| Q2 | Si le Docker passe par l’hôte lecteur : comment le QR de son code vise-t-il l’hôte admin (origine admin fournie à l’agent par `welcome`, ou variable), et les agents v1 (lot 2) restent-ils sur l’hôte admin pendant la transition ? | Origine admin dans `welcome`; agents v1 inchangés | §6.3 |
| Q3 | Calendrier du contrat v2 : v2 immédiat pour tous, v1 additif d’abord, ou web d’abord | Oui à v2; web d’emblée; Docker après la recette du lot 2 | §13.2 |
| Q4 | Support de l’adaptateur v1 (indéfini, date, condition mesurée) et lot 4a (attend v2 ou profil v1 versionné) | 30 jours sans connexion legacy; v1 figé | §13.2 |
| Q5 | Entité « agent » authentifiée demandée par le lot 4 : l’ajouter au contrat v2 maintenant, ou la laisser au lot 4 | Au lot 4 | §5.3 |
| Q6 | Web, second onglet : refus `already_open` (reprise immédiate du même onglet) ou remplacement par le plus récent | Refus | §5.5 |
| Q7 | Réserve d’appairage web : 50 sessions vivantes, 5 par adresse, session d’appairage de 15 minutes glissantes | Valeurs de départ | §7.1 |
| Q8 | Révocation hors ligne : pierre tombale de 30 jours (une table) ou issue unique « session invalide » | Pierre tombale | §6.1 |
| Q9 | Plafond absolu de la session lecteur (aucun, 180 ou 365 jours, configurable) et rotation du secret à chaque renouvellement de 24 h | Configurable, défaut à fixer; rotation oui | §6.1 |
| Q10 | Backoff de l’agent Docker v2 : 30 s (aligné sur le web, reprise en 90 s au plus) ou 60 s (lot 2) | 30 s | §8 |
| Q11 | Pages à connexion dans l’iframe si Safari iPad bloque les cookies tiers : limite documentée, lien à jeton, relais (lot 4b) ou plein cadre | Décider après le spike | §10.5 |
| Q12 | Condition de recette du lot 2 avant le lot 3 (runbook : S entier, L2-D1 ou L2-D2, L2-D4) : la confirmer comme garde d’entrée de l’agent Docker v2 (plan T2.3) | Oui, pour T2.3 seulement | plan §2 |
| Q13 | Outil de test navigateur : le dépôt n’a aucun harnais (ni Playwright ni Selenium dans `requirements.in` ou `tests/`) et la CI est Python seule (`.github/workflows/ci.yml`); L3-A06 à A09 s’appuient sur des essais consignés | Pas d’outil, décision distincte | §11 |

### 13.4 Historique des amendements et traçabilité

| Date | Fait |
|---|---|
| 2026-10-02 | Spec et ADR rédigés à partir de la comparaison Flask/SQLite et du prototype SaaS. |
| 2026-10-11 | T0 et T0b produits sur la branche `feat/lot3-t0-contrat-spike`. Toutes les citations `fichier:ligne` des trois documents relues contre `beta` (`aa8aae2`) : exactes; corrections de cohérence (§5.4, §5.5, §7.1, L3-A04/A07/A09/A10). Champs et fixtures (§5.2.1, `tests/fixtures/reader/`), flux (§6.4). Suite de référence : `python -m unittest discover -s tests` sur `beta`, 359 tests, OK (87 s). Kit de spike dans `docs/spikes/t0b-safari-ipad/`. |
| 2026-10-12 | Demandes transverses F1 à F13 du lot 7 consignées au §13.6, après R5 ; F11 distingue les fixtures T0 livrées de leur consommation JavaScript. Propositions non adoptées, aucun changement des fixtures ni du protocole de production |
| 2026-10-13 | T0 actualisé contre `beta` à `bae5e73` : §4.1 et §12 distinguent les migrations, copies vérifiées et espaces déjà livrés par 5a du schéma lecteur et de `restore-invalidate` restant à faire. Le plan détaille les points d’extension et les changements d’hôtes/CSP de T1.1 ; aucune tranche T1+ n’est commencée ni autorisée par cette mise à jour. |

| Constats de la revue | Intégrés en |
|---|---|
| Affirmations fausses : CSP de la page de succès; révisions arbitrées par l’agent en LAN; ack v1 inexistant; `stale` propre au repli; `normalize_http_url`; absence d’exécuteur de migrations; exception HTTP et `Secure`; « ces deux décisions » | En-tête, §6, §8, §5.5, §9, §10.5, §4.1, §6, §10.1 |
| B1 session d’appairage et appels publics | §6.2, §7.1 à §7.3, L3-A16 |
| B2 contrat v2 fermé | §5.2 à §5.4, §9.1 |
| B3 hôtes × routes, versions dans les deux sens | §5.6, §6.3, L3-A13 |
| B4 bail, génération, présence | §5.5, §8, §10.2, L3-A14 |
| I1 révocation, I2 sauvegarde et restauration | §6.1 point 9, §12, L3-A15 |
| I3 validation d’URL, I4 modèle de données | §10.5, L3-A06, §4.1 |
| I5 claim, I6 reprise du QR | §7.2, §7.3 |
| I7 Safari iPad, I8 mise à jour des lecteurs | §6.1, §10.3, §10.5, L3-A08 |
| I9 commandes, I10 critères testables | §9.1, §9.2, §11 |
| I11 vol de cookie, I12 WebSocket | §6.1 points 5 à 8, §6.2, §6 |
| Mineurs : tailles de frame, backoff, identifiant, journal d’accès | §5.2, §8, §4, §12 (les mineurs sur le plan et l’ADR sont traités dans ces documents) |

### 13.5 Options techniques pour Q1 à Q13

La table suivante expose les options de travail et leurs réserves. Les trois
points du §13.2 restent des hypothèses ; les passages correspondants sont
marqués **[Proposition]**. Elle ne constitue pas une autorisation d’exploitation.

| # | Choix retenu | Raison | Réserve ou condition |
|---|---|---|---|
| Q1 | (A) hôte lecteur dédié, fermé par défaut (`DISPLAY_READER_URL`, 404 pour tout hôte inconnu) | (B) ne sépare ni origine ni cookie (`__Host-` impose `Path=/`) et contredit la prémisse du §6; (C) ajoute un domaine, un certificat et une exploitation sans besoin démontré | Hypothèse de travail. Le spike T0b éprouve le cookie `__Host-` d’un second hôte. L’ensemble exact des hôtes « admin » (public, LAN, loopback) est à fixer en T1.1 : le LAN direct ne doit pas passer en 404 (§6.3) |
| Q2 | L’origine admin est fournie à l’agent v2 par `welcome`; les agents v1 (lot 2) restent inchangés sur l’hôte admin pendant la transition | Le QR du v1 vise `DISPLAY_REMOTE_URL` (`agent.py:387`) et un agent v1 ne lit rien d’un `welcome` au-delà du déclenchement du contrôle de santé (`remote_link.py:152-153`) : un champ ajouté ne le casse pas | L’agent v2 doit valider cette origine comme il valide `success_url` (`remote_link.py:188-198` : https, sans chemin ni requête) |
| Q3 | Oui à v2; le lecteur web parle v2 d’emblée; l’agent Docker n’y passe (T2.3) qu’après la recette du lot 2 | Sinon T2 bloque tout le lot sur un agent jamais recetté (§13.2) | Dépend de la qualification des trois hypothèses du §13.2 |
| Q4 | Retrait de l’adaptateur v1 après 30 jours consécutifs sans connexion `legacy-agent-v1`; v1 figé | Une condition mesurée remplace un calendrier arbitraire; évite de maintenir deux contrats sans borne | **Effet croisé non tranché par T0** : la recommandation Q5 de la spec du lot 4 (4a sur v1 avec messages additifs) contredit « v1 figé ». 4a attend v2, ou le profil v1 est versionné explicitement. À arbitrer avant le démarrage de 4a, dans la validation du lot 4 |
| Q5 | L’entité « agent » authentifiée est laissée au lot 4 | Le contrat v2 n’en a pas besoin pour le lecteur : l’identité reste le jeton d’écran, vérifié par hash et par sortie (`remote_hub.py:126-131`) | Le lot 4 la proposera comme extension par préfixe (§5.3) |
| Q6 | Second onglet web : refus `already_open`; le même onglet reprend aussitôt | Évite la boucle de remplacement entre deux onglets ouverts; coût borné à 60 s de silence (§5.5) | Le spike relève si `sessionStorage` survit à une réouverture de Safari et à un redémarrage de l’iPad (sinon l’onglet restauré attend jusqu’à 60 s) |
| Q7 | Réserve d’appairage web : 50 sessions vivantes, 5 par adresse, 15 minutes glissantes | Réserve distincte de celle du Docker (20 et 5, `remote.py:24-25`), comptée en base, sans éviction | Valeurs de départ. Cinq par adresse plafonne les appairages simultanés derrière une même adresse publique : à réexaminer si un site équipe plus de cinq lecteurs à la fois |
| Q8 | Pierre tombale de 30 jours (`reader_revocations`) | Distingue « retiré du contrôleur » (403) de « session expirée » (401) pour une table; durée égale à celle d’une session inactive | La pierre tombale doit couvrir les deux secrets valides pendant la grâce de rotation (T3.1) |
| Q9 | Rotation du secret à chaque renouvellement; plafond absolu configurable (`DISPLAY_READER_MAX_DAYS`) | La rotation avec détection de réutilisation et le plafond limitent un cookie volé et rejoué (§6.1, points 5 à 8) | **La valeur par défaut du plafond reste à fixer avant T3.1** (aucun, 180 ou 365 jours : pas tranchée par la recommandation). Risque résiduel : une réponse de rotation perdue et un lecteur muet plus de 5 minutes laissent l’ancien secret expirer, donc un réappairage |
| Q10 | Backoff de l’agent Docker v2 : 1 à 30 s | 45 s de détection + 30 s + établissement tiennent en 90 s au plus (L3-A04, avec le minuteur de silence dédié du §5.5); avec 60 s on dépasse 105 s | Changement volontaire : le v1 plafonne à 60 s (`remote_link.py:94`). Porté par T2.3 |
| Q11 | Pages à connexion dans l’iframe : décision reportée après le spike | Dépend du comportement des cookies tiers de Safari iPad, **[Non vérifié]** | Le spike T0b (hypothèse 3) fournit le constat. Aucune décision de produit avant |
| Q12 | La recette du lot 2 (S entier, L2-D1 ou L2-D2, L2-D4) est la garde d’entrée de T2.3 seulement | T2.3 réutilise le canal et le chemin réseau du lot 2 (`docs/runbooks/recette-lots-1-2.md:1012-1015`) | Ne bloque ni T0b ni les tranches serveur testées en local |
| Q13 | Aucun outil de test navigateur dans le dépôt; essais consignés | Un outil de test navigateur est une décision distincte (ADR, §6); la CI reste Python seule | L3-A06 à A09 s’appuient sur des fiches d’essai, y compris celles du spike |

Tant que cette spec n’est pas validée, ce document n’autorise aucune
implémentation du lecteur ou changement du protocole de production.

### 13.6 Demandes du lot 7 — propositions non adoptées

Le lot 7, §4 demande les réservations suivantes avant 7b.
Elles sont consignées ici pour la validation commune, **sans modifier le contrat
T0 livré** : `client_kind` reste `web`/`docker` dans les fixtures actuelles, les
porteurs extension et leur appairage ne sont pas implémentés. Les décisions du
§13.5 et les portes du §13.2 restent applicables.

| # | Amendement proposé et emplacement | Statut au 12 octobre |
|---|---|---|
| F1 | §4/§5.2 : réserver `extension` dans le registre `client_kind`, conserver le refus des valeurs inconnues et stocker le type sur la surface (`transport=web` pour web/extension) | À adopter ; fixtures T0 actuelles web/Docker conservées |
| F2 | §6 : classifier l'upgrade par Origin et credentials disponibles, puis contrôler le `client_kind` du hello ; matrice proposée ci-dessous | À adopter après le spike N1 Chrome/Edge du lot 7 |
| F3 | §6/§7.1 : cookie lecteur + CSRF pour web ; `Authorization: Bearer` pour les appels HTTP extension ; porteurs non interchangeables, Origin vérifiée, aucun CORS ajouté | À adopter ; pas de session extension livrée |
| F4 | §7.1 : transport du secret d'appairage extension sans cookie, avec mêmes états, plafonds et purge | À adopter |
| F5 | §7.3 : confirmation pilotée par type/adresse/famille/version, avec un espace commun de codes | À adopter |
| F6 | §5.7 : capacités navigation/rechargement pour extension, aucun `render.cooperative-report` ; rendu `unknown`/`loading`, commandes `tab.*` selon Q7 du lot 7 | À adopter ; Q7 reste ouverte |
| F7 | §5.2/§5.4 : erreurs d'ack et résultat dans un catalogue fermé, dont `tab_closed`, `url_refused_by_client`, `permission_missing` après adoption ; aucun texte/URL libre | À adopter ; fixtures actuelles inchangées |
| F8 | §10.5 : profils d'URL `iframe` et `top_level`, avec mêmes rejets et comparaison d'origine ; HTTP selon Q9 du lot 7 | À adopter ; Q9 reste ouverte |
| F9 | §5.5 : instance de bail opaque par session du navigateur, reprise de la même instance et `release` au mieux | À adopter pour extension ; stockage web actuel conservé |
| F10 | §6.1 : `/renew` et `/ticket` par porteur, secret écrit avant usage, rotation/grâce de cinq minutes/réutilisation et pierres tombales conservées | À adopter ; aucune route extension livrée |
| F11 | §5.2.1 : réutiliser `tests/fixtures/reader/` et son index dans les tests JavaScript | **JSON/Python livré par T0** : 25 valides et 21 invalides ; consommation JavaScript et variantes extension à faire après décisions |
| F12 | §12 : journal de connexion avec type/version pour la condition mesurée de retrait | À adopter avant 7d |
| F13 | §7.1 : revoir réserve publique et cadence derrière une IP commune avec le lot 7 | À adopter avant 7c ; aucun quota actuel modifié |

**Matrice proposée F2.** Le serveur ne dispose pas de `client_kind` à l'upgrade.
La connexion reste sans accès applicatif tant que le hello n'est pas authentifié.
Aucun secret ou ticket n'est accepté dans l'URL ; aucun cookie administrateur
n'authentifie une surface.

| Profil candidat à l'upgrade | Vérification disponible à l'upgrade | Preuve au hello et cohérence |
|---|---|---|
| Web | Origin exactement lecteur, cookie `__Host-reader` valide ; credentials d'un autre profil refusés | `client_kind=web`, ticket de trente secondes lié à cette session/surface/génération |
| Docker | Origin absente, aucun cookie lecteur/admin ni porteur extension accepté | `client_kind=docker`, jetons d'écran/enrôlement validés ; voie du code sans identité selon le contrat Docker |
| Extension | Origin de schéma/identifiant autorisé par configuration après N1, aucun cookie lecteur/admin ; upgrade provisoire soumis au délai de premier hello (`hello_timeout`, §5.4), valeur v2 à figer avant T2 | `client_kind=extension`, ticket obtenu par appel HTTP avec porteur, lié au profil/session/surface/génération ; aucun état avant validation |

Une Origin de page web avec un ticket extension, une Origin extension avec cookie
lecteur ou un hello dont le type diffère du profil candidat est refusé. Les
formes d'Origin réelles Chrome et Edge et la possibilité d'un upgrade provisoire
sans cookie doivent être qualifiées par 7a ; cette matrice est une demande, pas
une extension silencieuse du contrat T0.
