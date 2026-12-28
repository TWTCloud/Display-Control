# Lot 2 — Canal sortant et agents hors LAN

Cette spécification décrit le contrat technique du canal sortant des agents (protocole v1). Elle
a été rédigée avant l'implémentation ; les règles modifiées depuis sont signalées. Les critères
de recette physique sont indiqués au §1 et au §11 ; ce document ne constitue pas un reçu
d'exploitation.

## 1. Objectif

Un agent installé **hors du LAN du contrôleur** (chez un tiers, derrière un NAT, sans
port ouvert) apparaît dans le dashboard, reçoit l'URL à afficher, l'extinction et le
rafraîchissement, et continue de fonctionner sans intervention après une coupure
réseau. C'est l'agent qui ouvre la connexion vers l'URL publique du contrôleur
(`DISPLAY_REMOTE_URL`) : le contrôleur n'a plus besoin de route vers l'écran.

Le mode LAN direct (HTTPS avec certificat épinglé, mDNS) est conservé **à l'identique**.

### Choix retenus pour ce lot

| Sujet | Choix |
|---|---|
| Transport | **WebSocket** (et non le long-poll) |
| Enrôlement | **Les deux voies** : jeton à usage unique **et** code affiché sur l'écran |
| `workspace_id` | Reporté au lot 5 (un seul workspace ; migration triviale en SQLite) |
| Cloudflare Access | Hors périmètre ; le préfixe `/v1/agent/` est isolé pour pouvoir l'exclure d'Access plus tard |

### Démonstrations d'acceptation (une preuve réelle par ligne)

| # | Démonstration | Preuve attendue |
|---|---|---|
| D1 | **Jeton** : un agent démarre avec `DISPLAY_REMOTE_URL` + `DISPLAY_ENROLMENT_TOKEN` ; l'écran apparaît dans le dashboard | Capture `scrot` de l'écran + ligne du dashboard |
| D2 | **Code** : agent sans jeton ; code de 8 caractères + QR à l'écran ; scan depuis le téléphone en 4G ; confirmation | Test manuel + journal d'authentification |
| D3 | **Preuve hors LAN** : règle de pare-feu qui bloque `screen-1 → 192.0.2.10:8780`, puis changement d'URL, `refresh`, extinction et allumage depuis le téléphone | Observation sur `screen-1` (capture). Sans ce blocage la démo ne prouve rien : le LAN fonctionnerait déjà |
| D4 | **Coupure** : le tunnel ou le reverse proxy tombe → page « hors ligne » sur l'écran entre 10 et 40 s après la coupure (silence de 30 s sur la liaison, constaté par la boucle de santé toutes les 10 s), « hors ligne depuis N min » dans le dashboard ; au retour l'écran converge seul sur la bonne URL | Observation + journal |
| D5 | **Révocation** depuis le dashboard : l'agent repasse à l'écran d'enrôlement, l'ancien jeton d'écran est refusé | Test automatisé + observation |
| D6 | Sans `DISPLAY_REMOTE_URL`, le comportement LAN est inchangé ; un écran appairé en LAN reste piloté en LAN ; tous les tests existants restent verts | `python -m unittest discover -s tests` |

### Hors périmètre

Lecteur web et enrôlement depuis un navigateur (lot 3), relais de ressources locales
(lot 4), comptes multi-utilisateurs et `workspace_id` (lot 5), configuration de
Cloudflare Access, persistance des demandes d'enrôlement en attente, plusieurs
instances de contrôleur derrière un répartiteur (le registre de connexions est en
mémoire), WebSocket pour le mode LAN, historique des commandes, compression.

## 2. Constats et faisabilité

- Avant ce lot, tout passe par `pinned_request` : le contrôleur appelle l'agent en HTTPS
  avec l'empreinte épinglée ; le jeton d'écran naît côté agent (`AgentState.pair`) et
  le contrôleur le stocke chiffré (Fernet) pour le renvoyer à chaque commande.
  Le lot 2 **inverse le sens** : l'agent appelle le contrôleur, qui n'a plus qu'à
  vérifier le jeton (donc à ne stocker que son hash).
- `Controller.command` interroge l'agent avant d'écrire (lecture de la révision
  observée), puis envoie la commande ; il n'existe pas de file ni d'état « en attente ».
- `AgentState.health_check` bascule l'écran sur la page hors ligne après 3 échecs de
  `GET /v1/health` toutes les 10 s (≈ 30 s), et revient après 2 succès.
- **Essai jetable** (hors dépôt) : `simple_websocket` 1.1.0 + Flask 3.1 + Werkzeug 3.1,
  serveur `make_server(..., threaded=True, ssl_context=...)` comme `__main__.serve`.
  Résultat : deux connexions `wss://` concurrentes échangent des messages. Conditions
  apprises : la route doit être déclarée avec `@app.route(chemin, websocket=True)`,
  sinon Werkzeug répond 400 (`WebsocketMismatch`) ; `Server(request.environ)` récupère
  `werkzeug.socket`. **`flask-sock` n'est pas nécessaire et n'est pas dans Debian** ;
  `python3-simple-websocket` l'est (Debian 13 : 1.1.0-5).
- **Non vérifié** : le passage du WebSocket par Cloudflare Tunnel puis un reverse proxy
  (délai d'inactivité du proxy, par exemple `timeout tunnel` de HAProxy ; Cloudflare coupe
  les connexions inactives vers 100 s et peut les couper à tout moment). Hypothèse consignée
  ici, à valider au premier essai réel (D3, D4).

## 3. Architecture

```text
Agent (hors LAN) ──wss──> Cloudflare ──> tunnel ──> reverse proxy ──HTTPS──> contrôleur
   une connexion par agent, toutes ses sorties                      /v1/agent/ws
```

- **Une connexion WebSocket par agent**, toutes ses sorties multiplexées.
- Contrôleur : route `GET /v1/agent/ws` dans l'app Flask existante, déclarée avec
  `websocket=True`, servie par le serveur actuel (un thread par connexion). Import de
  `simple_websocket` **paresseux** : un contrôleur sans la bibliothèque démarre et
  n'expose simplement pas le canal.
- Agent : un thread `RemoteLink` (`simple_websocket.Client`), actif uniquement si
  `DISPLAY_REMOTE_URL` est défini. Certificat public vérifié par les CA du système
  (pas d'épinglage : l'URL publique change de certificat).
- Nouveau module `display_control/remote.py` : messages, validation, constantes du
  protocole, partagé par le contrôleur et l'agent.
- Dépendance ajoutée : `python3-simple-websocket` (Dockerfile). Rien d'autre.

## 4. Protocole v1

JSON, une frame texte = un message, taille maximale 16 KiB. Chaque message porte
`type`. Une frame invalide ou inattendue ferme la connexion (code 1008) sans détail
au-delà d'un code d'erreur stable. Version inconnue : `error` `unsupported_version`
puis fermeture.

### 4.1 Agent → contrôleur

| Type | Champs | Rôle |
|---|---|---|
| `hello` | `v` (=1), `agent_id` (UUID), `hostname` (≤ 100), `outputs` (noms des sorties non appairées en LAN), `screen_tokens` (`{sortie: jeton}`), `enrolment_token` (optionnel) | Première frame, **sous 5 s**, sinon fermeture |
| `heartbeat` | — | Toutes les 20 s ; prouve que la liaison vit |
| `ack` | `output`, `revision`, `command_id` (nul pour un état), `status` (`applied` ou `failed`), `error` | Résultat de l'application d'un `state` ou d'un `command` |

### 4.2 Contrôleur → agent

| Type | Champs | Rôle |
|---|---|---|
| `welcome` | `v`, `heartbeat_seconds` | Réponse à un `hello` accepté |
| `code` | `output`, `code`, `expires_at` | Code d'enrôlement à afficher (voie « code ») |
| `enrolled` | `screens`: liste de `{output, screen_token, success_url}` | Enrôlement abouti, jeton d'écran à conserver |
| `state` | `output`, `revision`, `url`, `power` | État souhaité durable, envoyé à la connexion et à chaque changement |
| `command` | `output`, `command_id`, `action` (`refresh`) | Commande ponctuelle, envoyée seulement si l'écran est en ligne : jamais mise en file, donc rien à faire expirer |
| `revoked` | `output` | Jeton inconnu ou révoqué : l'agent l'oublie et repasse à l'enrôlement |
| `heartbeat_ack` | — | Réponse à chaque `heartbeat` |
| `error` | `code` | Erreur de protocole, suivie de la fermeture ; seule `enrolment_token_invalid` laisse la connexion ouverte |

### 4.3 Vie de la connexion

- **Authentification par sortie.** Pour chaque sortie du `hello` : un `screen_token`
  valide → sortie « prête » (un `state` est envoyé) ; jeton inconnu ou révoqué →
  `revoked` ; aucun jeton → enrôlement (§5).
- **Une connexion par écran** : si une seconde connexion authentifie le même écran,
  elle remplace la première, qui est fermée (raison `replaced`). L'identité d'un écran
  est son jeton, jamais l'`agent_id` déclaré.
- **Hors ligne.** Le contrôleur met `last_seen` à jour à chaque frame. Un écran distant
  est **hors ligne** après 60 s sans frame ou à la fermeture de sa connexion. L'agent
  considère la liaison morte après 45 s sans aucune frame du contrôleur (le
  `heartbeat_ack` garantit au moins une frame toutes les 20 s) et se reconnecte avec un
  backoff de 1 s à 60 s, avec gigue.
- **Convergence.** À chaque connexion authentifiée, le contrôleur envoie l'état courant
  (`revision`, `url`, `power`) ; l'agent l'applique si sa révision est inférieure. Aucun
  historique n'est rejoué. Un `refresh` n'est jamais mis en file : refusé quand l'écran est
  hors ligne, il n'y a rien à faire expirer ni à rejouer.

## 5. Enrôlement

### 5.1 Voie « jeton »

1. Dashboard → « Ajouter un écran distant » (session admin + CSRF) : le contrôleur crée
   un jeton à usage unique (`secrets.token_urlsafe(32)`), valable **15 min**, et
   l'affiche **une seule fois** avec les deux lignes `.env` prêtes à copier
   (`DISPLAY_REMOTE_URL`, `DISPLAY_ENROLMENT_TOKEN`). Seul son hash (SHA-256) est
   stocké (table `enrolment_tokens` : `id_hash`, `expires_at`, `used_at`). Au plus 10
   jetons valides en même temps (par espace depuis le lot 5, §5.4).
2. L'agent envoie le jeton dans son `hello`. Le contrôleur le consomme **de façon
   atomique** (`UPDATE … WHERE used_at IS NULL AND expires_at > ?`, une seule ligne
   affectée), crée un écran par sortie sans jeton et répond `enrolled`. Un
   écran déjà enrôlé pour le même `agent_id` et la même sortie est remplacé (dans le même
   espace seulement, depuis le lot 5) : un agent qui a perdu son jeton ne laisse pas de
   doublon hors ligne.
3. Un jeton invalide, expiré ou déjà utilisé donne `error` `enrolment_token_invalid` et
   compte comme échec pour le limiteur ; l'agent retombe alors sur la voie « code ».
4. Un jeton d'écran déjà obtenu prime : redémarrer l'agent avec le même
   `DISPLAY_ENROLMENT_TOKEN` (déjà consommé) ne pose pas de problème.

### 5.2 Voie « code sur l'écran »

1. L'agent sans jeton envoie son `hello`. Le contrôleur crée une **demande en attente
   en mémoire** par sortie et répond `code` : code de **8 caractères** tirés de
   `23456789ABCDEFGHJKMNPQRSTUVWXYZ` (sans caractères ambigus), **généré par le
   contrôleur**, jamais choisi par l'agent.
2. L'agent affiche ce code et un QR vers `<DISPLAY_REMOTE_URL>/?claim=<code>` (même
   mécanisme de préremplissage qu'`?pair=`, y compris à travers la connexion).
3. L'admin, connecté, saisit ou scanne le code. Le contrôleur affiche une **page de
   confirmation** : nom d'hôte déclaré, sortie, adresse IP vue par le contrôleur, âge
   de la demande. L'admin confirme (POST + CSRF, le code est renvoyé dans le
   formulaire). Un code incorrect passe par le limiteur du compte (le même que
   l'appairage LAN).
4. Le contrôleur crée l'écran, pousse `enrolled` sur la connexion ouverte et supprime
   la demande. Une demande expire après 10 min : un nouveau `code` est poussé à
   l'agent, pas de fermeture.

### 5.3 Garde-fous du point d'entrée public

L'endpoint accepte des inconnus : c'est la surface d'attaque principale du lot.

- Plafond de demandes en attente : **20 au total, 5 par adresse IP** (adresse résolue
  par la logique `X-Forwarded-*`/`CF-Connecting-IP` du lot 1 ; un `/64` compte pour une
  adresse en IPv6). Au-delà : `error` `too_many_pending` et fermeture.
- Réserve pleine : le réseau le plus présent (adresse IPv4, ou `/48` en IPv6) rend sa plus
  ancienne demande au nouvel écran, s'il en garde au moins autant que le réseau de celui-ci.
  Un écran seul sur son réseau garde donc toujours son code. L'écran remplacé reçoit son
  ancien code avec une date passée (`expires_at` à 1), ce qui le retire de l'affichage, puis
  un nouveau code dès qu'une place se libère. Sa connexion n'est fermée, avec
  `too_many_pending`, que si elle ne sert plus à rien d'autre.
- Une connexion qui ne sert rien après le `hello` (aucune sortie rattachée, aucune
  demande en attente) reçoit `error` `nothing_to_serve` et est fermée ; l'agent ne se
  connecte pas tant qu'il n'a aucune sortie à déclarer. Sans frame
  reçue, la connexion est fermée après 60 s ; un délai de 70 s sur la socket sert de dernier
  recours.
- Échecs d'authentification (jeton d'écran inconnu, jeton d'enrôlement invalide)
  comptés par IP dans le limiteur existant ; une IP bloquée reçoit 429 dès la requête
  d'upgrade suivante, avant l'ouverture du WebSocket.
- Confirmation humaine obligatoire avec l'identité déclarée (§5.2, point 3) : une
  demande forgée ne devient un écran que si l'admin confirme le bon code. L'espace de
  codes (~8,5·10¹¹) et le plafond de demandes rendent la collision volontaire
  irréaliste.
- Aucune demande en attente n'est persistée : un redémarrage du contrôleur efface tout,
  les agents se reconnectent et reçoivent de nouveaux codes.
- Jetons et codes ne sont **jamais journalisés**. Événements journalisés, sans secret :
  `agent_connected`, `agent_disconnected`, `enrol_ok` (id d'écran), `enrol_refused`
  (motif), `screen_revoked`.

### 5.4 Jeton d'écran

`secrets.token_urlsafe(40)`, stocké **haché** (SHA-256) côté contrôleur, en clair
dans `agent.json` côté agent (`0600`, comme le jeton LAN actuel). Révocation : suppression
du hash, `revoked` poussé si l'agent est connecté ; l'écran repasse à l'enrôlement. Un
jeton inconnu reçoit `revoked` (contrôleur réinstallé ou base vide : l'agent se
ré-enrôle).

## 6. Modèle de données (SQLite)

Migrations **additives**, aucune ligne LAN modifiée.

- `displays` : `transport TEXT NOT NULL DEFAULT 'lan'` (`lan` | `remote`),
  `screen_token_hash TEXT`, `agent_id TEXT`, `last_seen INTEGER`. Pour un écran `remote`,
  `agent_url` et `agent_fingerprint` valent `''` (colonnes `NOT NULL` existantes), `ticket`
  est généré comme aujourd'hui (il sert à l'écran de succès).
- `enrolment_tokens` : `id_hash TEXT PRIMARY KEY`, `expires_at INTEGER NOT NULL`,
  `used_at INTEGER`. Purge des lignes expirées au démarrage.
- Registre de connexions (mémoire) : `display id → connexion`, et demandes en attente
  (`code → {connexion, sortie, hostname, ip, created_at}`), protégés par un verrou.

## 7. Commandes et état

- **`url` et `power` = état souhaité durable.** Le contrôleur incrémente `revision`,
  écrit en base, puis pousse `state` si l'agent est connecté. Le dashboard affiche
  « en attente d'application » jusqu'à l'`ack` correspondant, puis « appliqué ». Jamais
  de « page affichée » sans preuve.
- **`refresh` = commande ponctuelle** (`command_id`, sans expiration : rien à faire expirer).
  Refusée avec « Écran hors ligne » si l'agent n'est pas connecté, jamais mise en file.
- `Controller.command` et `Controller.revoke` dispatchent selon `transport` ; la branche
  `lan` est le code actuel, sans modification de comportement. La branche `remote` ne fait
  aucun appel réseau sortant.
- **Côté agent**, deux méthodes dédiées (`apply_remote_state`, `apply_remote_refresh`)
  appliquent les mêmes règles que `AgentState.command` (révision périmée refusée,
  `refresh` refusé si l'écran est éteint, `url` normalisée par `normalize_http_url`).
  `AgentState.command` (API LAN) n'est pas modifié : un `refresh` distant ne change pas la
  révision, ce que sa logique ne permet pas de réutiliser telle quelle.
- **Hors ligne côté agent.** `server_online` d'un écran `remote` reflète l'état de la
  liaison ; la boucle de santé existante applique la même hystérésis (30 s avant
  d'afficher `offline_html`, retour après réception du premier `state`).
- Après l'enrôlement l'écran navigue vers `success_url` (page « Écran appairé » existante
  du contrôleur, URL publique), puis vers l'URL choisie. L'agent ne valide que le chemin
  (`/pairing/success/<ticket>`, en https) et reconstruit l'URL avec sa propre origine
  (`DISPLAY_REMOTE_URL`) : le contrôleur peut se connaître sous une autre adresse.

## 8. Dashboard

- Bouton « Ajouter un écran distant » : jeton affiché une fois + lignes `.env` à copier.
- Champ « Code de l'écran » (préremplissable par `?claim=`) → page de confirmation → écran
  ajouté.
- Colonne d'état : `En ligne`, `Hors ligne depuis N min`, `En attente d'application`.
  « Rafraîchir » désactivé hors ligne. Les écrans LAN gardent leur affichage actuel.
- Toute l'interface reste en vouvoiement, dans la coque visuelle existante ; les tests de
  `tests/test_design.py` s'appliquent aux nouvelles pages.

## 9. Configuration

| Variable | Rôle |
|---|---|
| `DISPLAY_REMOTE_URL` | Agent (rôles `client` et `both`) : origine HTTPS du contrôleur à joindre. Même validation que `DISPLAY_PUBLIC_URL` (refus de démarrer si invalide). Vide : aucun canal sortant |
| `DISPLAY_ENROLMENT_TOKEN` | Agent : jeton à usage unique de la voie « jeton ». Jamais journalisé. Sans effet une fois l'écran enrôlé |

Sans ces variables : aucun thread, aucune socket, aucune dépendance exercée. Contrôleur :
aucune nouvelle variable (le canal s'active par la présence de `simple_websocket`).

Tant qu'un agent a `DISPLAY_REMOTE_URL` : ses sorties **non appairées** affichent le code
distant (ou « Connexion au contrôleur… » avant sa réception) ; les sorties déjà appairées en
LAN ne changent pas. Tant que `DISPLAY_REMOTE_URL` est défini, une sortie non appairée ne
peut plus l'être en LAN (aucun code local n'est affiché ni accepté) : le mode distant prime.

## 10. Sécurité

- Authentification avant toute fonction : aucune commande n'est traitée avant un `hello`
  valide ; aucun état n'est envoyé à une sortie sans jeton d'écran valide.
- Toute donnée d'un agent est non fiable : `hostname`, noms de sortie, `output`, `ack`
  sont validés (longueur, caractères) et échappés à l'affichage ; un agent ne peut ni
  parler d'un écran qui n'est pas le sien ni changer sa propre révision au-delà de celle
  poussée.
- `url` : `normalize_http_url` à la saisie côté contrôleur **et** à la réception côté
  agent.
- HTTPS uniquement (`wss`), vérification du certificat par les CA ; pas de mode clair.
- En-têtes de sécurité et CSP du lot 1 inchangés ; la route WebSocket n'est pas soumise au
  CSRF (pas de cookie), elle l'est à l'authentification par jeton.
- Limites : 16 KiB par frame, 20 demandes en attente, 10 jetons valides (par espace depuis
  le lot 5), une connexion par écran.

## 11. Tests

Tous automatisés, contrôleur et agent (`NullAdapter`) dans le même processus sur des
ports locaux, horloge injectée (`Controller(clock=…)` existe déjà) :

1. Enrôlement par jeton : succès ; réutilisation, expiration et jeton inconnu refusés ;
   consommation atomique sous deux connexions simultanées (un seul gagnant).
2. Enrôlement par code : code poussé, confirmation, écran créé ; mauvais code limité ;
   plafonds global et par IP ; expiration avec renouvellement du code.
3. Protocole : `hello` tardif, frame invalide ou trop grande, version inconnue.
4. Convergence : agent reconnecté reçoit l'état courant ; `refresh` refusé hors ligne,
   donc jamais mis en file ni rejoué.
5. Hors ligne : 60 s de silence (horloge) → `Hors ligne` ; retour → `En ligne`.
6. Révocation à chaud : `revoked` reçu, jeton refusé ensuite.
7. Remplacement de connexion pour un même écran.
8. Isolation : un agent ne peut pas agir sur l'écran d'un autre agent.
9. **Non-régression LAN** : toute la suite actuelle, plus un test mixte (une sortie LAN,
   une sortie distante).
10. Un contrôleur sans `simple_websocket` démarre et n'expose pas `/v1/agent/ws`.
11. `test_design` couvre les nouvelles pages (vouvoiement, logo unique, un seul script à
    nonce).

Preuves réelles : D1 à D5 (§1), à réaliser en conditions réelles.

**État de recette.** La recette physique D1–D5 n'est pas considérée comme acquise ici. Les
tests automatisés ne la remplacent pas.

## 12. Découpage en commits

Un commit = une responsabilité.

1. `docs(spec)` : cette spec.
2. `feat(protocol)` : `remote.py`, messages v1 et validation.
3. `feat(controller)` : migrations, jetons d'enrôlement, registre de connexions,
   `/v1/agent/ws`, `Controller.command`/`revoke` pour `remote`.
4. `feat(dashboard)` : « Ajouter un écran distant », code et confirmation, états en ligne/
   hors ligne.
5. `feat(agent)` : méthodes distantes d'`AgentState`, code et écran « Connexion » sur l'écran.
6. `feat(agent)` : `RemoteLink`, reconnexion, bascule hors ligne, affichage du code.
7. `build/docs` : Dockerfile, CI, `compose.yaml`, `.env.example` et documentation.

## 13. Risques et hypothèses

| Risque / hypothèse | Réponse |
|---|---|
| WebSocket coupé ou bloqué par Cloudflare ou le reverse proxy (hypothèse **non vérifiée**) | Heartbeat à 20 s, reconnexion automatique, essai réel D3/D4 avant de déclarer le lot terminé ; délai d'inactivité du reverse proxy à documenter |
| Un thread serveur par agent connecté | Acceptable pour quelques dizaines d'écrans ; à mesurer avant un parc plus large |
| Surface publique de la voie « code » | Garde-fous du §5.3 ; réexaminés au [lot 5](lot-5-comptes.md) (§5.4) pour un service ouvert au public |
| Registre en mémoire : un redémarrage coupe tout | Les agents se reconnectent seuls ; état durable en base |
| Bibliothèque `simple_websocket` moins répandue que `websockets` | Seule option dans Debian 13 ; usage limité à `Server` et `Client` |
| Mélange LAN/distant sur un même agent déroutant | Une sortie est soit LAN soit distante ; le cas mixte est testé (§11, point 9) |

## 14. Historique

Le lot 2 est présent dans le code depuis la première version publique (`0.8.3-beta.1`). Le
contrat v2, partagé avec le lecteur web, est décrit dans la [spec du lot 3](lot-3-lecteur-web.md).
