# Lot 4 — Relais de ressources locales via l'agent

Cette spécification décrit le contrat technique du relais HTTP. Les hypothèses
de conception et les limites sont indiquées dans les sections correspondantes ;
ce document ne constitue pas un reçu d'exploitation. La mise en service est
décrite dans [Exploiter le relais](../relay-operations.md).

Le code cite ce document par numéro (§4.6, S09, Q6, T7…). Quelques numéros ne
sont pas utilisés ; aucun n'est réattribué.

**Choix appliqués dans le code** (questions du §10) :

| Question | Choix | Raison |
|---|---|---|
| Q1 | Ressources déclarées dans `relay.json` sur l'agent ; `relay_policy.py` analyse une entrée de ce fichier, et le contrôleur revalide l'annonce avec le même analyseur | La liste vit du côté du LAN qu'elle protège |
| Q4 | HTTP/1.1 borné : une requête par connexion, `Connection: close`, aucun en-tête de saut (`Upgrade`, `Transfer-Encoding`…) transmis, statut hors 200-599 refusé, durée totale ≤ 60 s | Voir §5.2 |
| Q5 | Messages `relay.*` portés par le canal v2 ; le profil v1 n'est pas modifié | Le profil v1 est figé ([lot 3](lot-3-lecteur-web.md), §13.2) |
| Q6 | **Ouverte.** Seuls `GET` et `HEAD` sont acceptés ; toute autre méthode, `POST` compris, reçoit `method_not_allowed` et le champ `methods_by_path` est refusé à la lecture | Le refus de `POST` est l'option la plus stricte tant que Q6 n'est pas tranchée |
| Q7 | `allow_loopback` par ressource, faux par défaut, n'ouvre que `127.0.0.0/8` et `::1` ; une IPv4 de bouclage embarquée dans une IPv6 reste refusée ; ports de contrôle de l'agent refusés quelle que soit l'adresse | Définition stricte *(audit B4)* |
| Q8 | Empreinte SHA-256 du **certificat** (DER), comme `pinned_request` ; sinon AC du système avec nom de serveur = hôte déclaré ; jamais « ne pas vérifier » ; TLS 1.2 au moins ; empreinte comparée avant le premier octet de la requête | Même modèle que les agents LAN. L'empreinte de clé publique facilite la rotation sans être plus sûre : épingler le certificat est au moins aussi strict |
| Q9 | Aucune injection d'identifiants : l'agent n'ajoute que `Host` (celui de la déclaration) et `Connection: close` aux en-têtes reçus | La page gère sa connexion (§4.6) |
| Q11 | Valeurs de départ du §3.8 en constantes : connexion 5 s, silence 15 s (premiers octets et entre morceaux), total 60 s, réponse 16 Mio, en-têtes de réponse 40 paires et 8 Kio, chemin 2 048 octets, en-têtes de requête 8 Kio. | Valeurs de départ, à recalibrer sur un essai réel |
| Q13 | Cookie signé de 12 h, réémis après 1 h, plafond absolu de 7 jours | Un kiosque tourne en continu |
| Q14 | Assignation réservée aux écrans `transport='remote'` | L'URL d'un écran LAN est publiée par le pont MQTT (C20) |

**Écarts du code, plus stricts que le texte.** Aucun n'élargit ce que la spec autorise ;
chacun peut refuser un cas qu'elle accepte.

T1 (`relay_policy.py`) :

- Le bloc réservé `::/8` est toujours refusé, sans extraction de l'IPv4 embarquée : un LAN
  IPv6 seul derrière DNS64 (NAT64 `64:ff9b::/96`) ou une forme IPv4-compatible serait refusé,
  alors que le §4.4 extrait l'IPv4 puis la classe.
- Une adresse littérale (IPv4 ou IPv6) que toute requête refuserait fait refuser la
  déclaration dès le chargement de `relay.json`, et le contrôleur refuse de même l'annonce.
- Tous les ports de contrôle (8780 à 8784, plus ceux des variables `DISPLAY_*_PORT`) sont
  refusés quel que soit le rôle de l'agent, pas seulement 8781 et 8783 hors rôle `both`.
- `@` est refusé dans le chemin, même encodé (`%40`), au-delà du `/@evil.example/` de S12.
- Une `Location` qui porte un fragment est refusée (`redirect_refused`) au lieu d'être
  réécrite.
- Un préfixe de `paths` terminé par `/` (sauf `/` lui-même) est refusé.
- Une clé inconnue dans une entrée de `relay.json` fait refuser l'entrée, pour qu'une faute de
  frappe n'élargisse jamais la politique.
- `networks: []` vaut le réseau par défaut (RFC 1918 + ULA), pas « aucun réseau ».

T2 (`relay_fetch.py`) :

- `Content-Type` n'est pas transmis à la cible : aucune requête n'a de corps tant que Q6 est
  ouverte.
- `Origin` n'est transmis que s'il vaut l'origine déclarée de la cible (déjà réécrite par le
  contrôleur, §4.6) ; toute autre valeur fait refuser la requête (`bad_request`).
- Un en-tête de requête en double (quelle que soit la casse) ou dont la valeur sort de l'ASCII
  visible fait refuser la requête plutôt qu'être nettoyé.
- Les plafonds de 40 paires et 8 Kio portent sur les en-têtes **bruts** de la cible, avant
  filtrage.
- Plus de 20 `Set-Cookie`, ou un `Set-Cookie` de plus de 4 Kio, fait refuser la réponse
  (`too_large`).
- `Location` est contrôlée quel que soit le statut (201 compris) ; plusieurs `Location` font
  refuser la réponse.
- Le cookie `__Host-relay` est retiré sans égard à la casse, dans la requête comme dans la
  réponse.
- Faute de code dédié dans la liste fermée du §3.5, un statut hors 200-599, une valeur
  d'en-tête transmis invalide ou un corps tronqué donnent `target_unreachable` (motif
  `bad_response`).

Une revue de sécurité a précédé le code. Elle a retenu l'architecture (cibles déclarées sur
l'agent, aucun hôte dans les frames, liste de réseaux, résolution unique, redirections non
suivies) ; ses constats sont intégrés dans le texte et repérés par *(audit H1)*, *(audit M3)*,
*(audit B2)*, etc.

Sources : [spec du lot 2](lot-2-canal-sortant.md), [spec du lot 3](lot-3-lecteur-web.md)
(contrat v2, que le relais respecte) et le code de `display_control/`.

Statuts utilisés : **[Existant]** vérifié dans le code ; **[Proposition]** avis modifiable ;
**[Non vérifié]** hypothèse ou fait non contrôlé ; **[À trancher]** question du §10.

## 0. Résumé de la proposition

- Un écran B affiche une page du LAN d'un agent A en la demandant au **contrôleur**, qui la
  fait récupérer par **A** par le WebSocket sortant déjà ouvert (lot 2). Rien n'est exposé
  sur Internet côté LAN ; aucun VPN.
- **L'agent est seul à connaître les cibles.** L'administrateur déclare les ressources dans
  la configuration de l'agent ; le contrôleur ne manipule que des identifiants opaques et
  doit les **activer**. Ni l'écran ni le contrôleur ne peuvent fournir un hôte, un port ou
  un schéma (§3.2, §4.2).
- Validation **côté agent** : liste blanche de réseaux, une seule résolution DNS, connexion à
  l'adresse validée, **aucune redirection suivie**, ports de contrôle de l'agent interdits
  (§4.3 à §4.5). Corpus de tests négatifs SSRF au §4.9.
- L'écran atteint le relais par un **sous-domaine par ressource** d'un domaine dédié, servi
  par une application WSGI séparée, jamais par les origines du tableau de bord ou du lecteur
  (§3.4, §5).
- **HTTP simple borné** seulement : ni WebSocket ni flux continu en 4a (§5.2).
- Messages **ajoutés au canal v2**, activés par capacité annoncée des deux côtés,
  fragmentés en morceaux de 8 Kio avec contre-pression par crédits (§3.5, §3.7).
- **4a** : agent Docker seul, sur le contrat v2 du lot 3. **4b** : lecteur web (§6).
- Pour un site qui a déjà un tunnel avec contrôle d'accès par service, **cette solution reste
  plus simple** (§5.3).
- **Après la revue de sécurité** : journal d'accès du listener sans chemin ni requête, réponses
  jamais cachables par le bord, cloisonnement entre ressources sœurs, capacité à nonce et
  cookie signé expirant, limiteur dédié, tolérance aux annulations, validation symétrique
  côté agent, approbation liée au condensat affiché (§3.2 à §3.8, §4.6, §4.7, §4.9).
- Questions de conception au §10.

## 1. Objectif, démonstrations, hors périmètre

### 1.1 Objectif

Un écran situé ailleurs affiche une page qui n'existe que sur le LAN d'un agent Docker déjà
enrôlé (Grafana, page de statistiques HAProxy, image fixe d'une caméra), sans port entrant ni
VPN, sans que la cible soit exposée sur Internet, et sans que l'écran ou le contrôleur
puissent choisir librement la destination.

Vocabulaire : **agent fournisseur (A)** : l'agent Docker sur le LAN de la ressource ;
**écran consommateur (B)** : le navigateur qui affiche la page ; **ressource** : une cible
HTTP déclarée sur A ; **contrôleur** : le service qui relie B à A.

### 1.2 Contraintes de départ

Relais par le canal sortant de l'agent ; liste blanche (hôte, port, schéma,
préfixe de chemin éventuel) ; cible résolue et validée côté agent ; refus par défaut de
`127.0.0.1`, des liens locaux, des métadonnées cloud et des réseaux non déclarés ;
revalidation après résolution DNS et à chaque redirection ; limites de taille, de durée et de
nombre de requêtes ; pas de fuite de cookies ni d'identifiants entre origines ; en-têtes
sensibles filtrés ; journalisation sans secrets ; limites annoncées (chemins absolus,
WebSocket, `X-Frame-Options`/CSP, authentification de la cible, latence). S'y
ajoutent : l'agent appelle le contrôleur, jamais l'inverse ; l'état affiché est honnête ; la
sécurité passe avant la fonctionnalité, sans aucun proxy ouvert ; chaque lot reste minimal.

### 1.3 Démonstrations d'acceptation (une preuve réelle par ligne)

| # | Démonstration | Preuve attendue |
|---|---|---|
| D1 | **Page LAN sur un écran distant.** L'agent A (lot 2, enrôlé) déclare `grafana` (`http://<ip-lan>:3000/`). L'écran B, sur un autre réseau, n'a **aucune route** vers ce LAN (pare-feu ou réseau distinct, comme D3 du lot 2 : sans ce blocage la démo ne prouve rien). Depuis le téléphone, l'admin active la ressource et l'assigne à B ; B affiche la page. | Capture de B ; échec d'un `curl` direct de B vers l'IP de la cible ; ligne `relay method=GET status=200 …` côté contrôleur (§3.9) |
| D2 | **Liste blanche.** Sur la même ressource : un chemin hors `paths`, une méthode non déclarée et un autre hôte du LAN (le routeur) sont refusés. | Tests automatisés + essai manuel ; statut de refus dans le journal |
| D3 | **SSRF réel.** L'agent réel (réseau `host`) refuse `127.0.0.1:8783` (métriques de l'agent), `169.254.169.254` et une redirection de la cible vers ces adresses. | Corpus §4.9 vert (`python -m unittest`) + 3 essais manuels depuis l'agent réel |
| D4 | **Révocation.** Désactiver la ressource, retirer l'assignation de B, dissocier B : B perd l'accès ; l'ancien lien et l'ancien cookie sont refusés, y compris après une **réassignation** de la même ressource à B (S31). La révocation coupe l'accès réseau ; elle n'efface pas le stockage déjà présent dans le navigateur de B (§4.10). | Test automatisé + observation et délai mesuré |
| D5 | **Coupure de l'agent.** A est arrêté : les requêtes de B échouent en moins de 5 s avec une page d'erreur courte (jamais un blocage de 60 s) ; au retour de A, B refonctionne sans intervention. | Observation + journal |
| D6 | **Limites et contre-pression.** Réponse au-delà du plafond coupée ; requêtes simultanées au-delà du plafond mises en attente puis refusées en 503 ; un client qui lit à 1 Kio/s ne bloque ni le lien (les heartbeats continuent, un autre écran de A reste piloté) ni la mémoire du contrôleur au-delà de la borne du §3.7 ; une page qui lance puis annule des requêtes en boucle ne fait pas fermer le lien (S27) ; un agent qui cesse de lire ne gèle pas le hub plus de quelques secondes (S23, M6). | Tests socket réels + mesure de mémoire indicative |
| D7 | **Non-régression.** Suite existante verte ; un agent sans relais face à un contrôleur avec relais, et l'inverse, se connectent sans boucle de reconnexion ; LAN direct et MQTT inchangés. | Tests + essai croisé |
| D8 | **(4b) Lecteur web.** Le lecteur du lot 3 affiche la ressource sur Safari iPad et Chrome/Edge Windows, ou l'écart (cookies tiers en iframe) est consigné et le contournement retenu est démontré. | Fiche de recette par navigateur et version, comme L3-A08/A09 |
| D9 | **Pas de cache partagé.** Derrière le vrai tunnel et le vrai domaine du relais, une image servie à un écran assigné (cible factice qui répond `.jpg` avec `Cache-Control: public, max-age=86400`) ne peut pas être relue sans cookie : la même URL sans cookie renvoie 403 et deux lectures successives ne montrent jamais un statut de cache « hit » (en-tête de statut de cache du bord, `cf-cache-status` chez Cloudflare). Aucune règle de cache n'est configurée sur la zone. | `curl` sans cookie + en-têtes de réponse relevés ; S28 vert *(audit H2)* |

### 1.4 Hors périmètre

- WebSocket, Server-Sent Events, flux continus (MJPEG, HLS, vidéo) : voir §5.2.
- Relayer une page **publique** ou non déclarée (contourner les `X-Frame-Options` d'un site
  tiers). Ce lot ne sert que les ressources déclarées sur un agent ; pour un site public,
  l'agent Docker reste la réponse.
- Réécriture du contenu (HTML, JS, CSS) pour corriger les chemins absolus.
- Injection d'authentification vers la cible (en-tête fixe, jeton de service).
- Agent fournisseur **sans écran** : la connexion du lot 2 est fermée quand elle ne sert
  aucune sortie (`serve_socket`, `nothing_to_serve`) ; un agent « relais seul » demanderait
  de changer cette règle.
- Quotas par compte, table `audit_event` persistante, haute disponibilité multi-instance.
- Mode LAN direct : un écran appairé en LAN reste piloté en LAN et **ne peut pas consommer le
  relais** *(audit B6, Q14)*. Son URL est relue sur l'agent puis publiée par le pont MQTT
  (`kiosk/<hôte>/url/state`, C20) : une URL relais, qui porte la capacité, fuirait vers le
  courtier. Le relais n'est assignable qu'aux écrans `transport='remote'` (§3.3).

## 2. Constats vérifiés dans le code

Constats faits avant l'écriture du relais ; ceux que le code a changés depuis sont corrigés.

### 2.1 Ce que le code impose au relais

| # | Constat | Référence | Conséquence |
|---|---|---|---|
| C1 | Frame maximale **16 Kio** en v1, 128 Kio en v2, mesurée en octets après encodage. Les deux extrémités la réclament à la bibliothèque (`max_message_size`). | `remote.py` et `reader_protocol.py` (`MAX_FRAME_BYTES`, `decode`), `server.py` | Un morceau de corps est limité à 8 Kio avant base64 (10 924 caractères mesurés au §2.2 ; 12 Kio donnent 16 384 caractères, déjà la limite de la v1) |
| C2 | Les frames **binaires** sont refusées (`invalid_message`). | `remote.py` (`decode`) ; `reader_protocol.py` (`decode`) les refuse aussi en v2 | Corps transportés en JSON + base64 (+33 %), sans toucher au codec |
| C3 | **Une connexion WebSocket par agent**, toutes ses sorties multiplexées ; une seconde connexion pour un même écran remplace la première. | `remote_hub.py` (`_links`, `_attach`) | Toutes les requêtes relayées d'un agent partagent un seul tuyau : blocage en tête de file à prévenir |
| C4 | La boucle de lecture du contrôleur est **mono-thread par lien** et appelle `hub.handle` ; le hub a **un RLock global**. | `remote_socket.py` (`serve_socket`), `remote_hub.py` (`push_state`, `command`) | Le trafic relais ne doit **jamais** tenir `hub.lock` ni bloquer la boucle de lecture, sans quoi les heartbeats d'un agent sont retardés : contre-pression par crédits (§3.7) |
| C5 | Côté agent, la session lit et applique **dans un seul thread**. Un écran distant passe « hors ligne » après 30 s sans frame du contrôleur ; le heartbeat part toutes les 20 s depuis cette même boucle. | `remote_v2_link.py` (`_session`), `agent.py` (`REMOTE_OFFLINE_SECONDS`, `_remote_health`) | Aucune récupération LAN dans cette boucle : pool de threads dédié |
| C6 | **Aucune protection SSRF n'existait avant ce lot.** `normalize_http_url`, qui valide l'URL d'un écran, ne vérifie que le schéma, la présence d'un hôte et l'absence d'identifiants, et renvoie la chaîne **inchangée**. | `common.py` (`normalize_http_url`) | La validation d'URL existante ne sert pas de base : la politique est écrite dans `relay_policy.py` |
| C8 | Toute réponse du contrôleur passe par `after_request`, qui pose les en-têtes de sécurité (HSTS, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`) et, pour le HTML, une CSP stricte. | `server.py` (`SECURITY_HEADERS`, `CONTENT_SECURITY_POLICY`) | Le relais ne peut pas vivre dans cette application : une réponse de cible serait cassée (CSP) ou bloquée dans une iframe (XFO) → application WSGI séparée (§3.4) |
| C9 | Le cookie de session admin est `__Host-session`, `SameSite=Lax`. Le CSRF est un champ de formulaire. | `server.py` (`create_server_app`) | Le relais utilise ses propres cookies, sur d'autres hôtes |
| C10 | `agent_id` est **déclaré** par l'agent et validé seulement comme UUID ; l'authentification vérifie le jeton d'écran et le nom de sortie, jamais `agent_id`. **Il n'existe pas d'entité « agent » en base** : seulement des lignes `displays`. | `remote.py` (`parse_hello`), `remote_hub.py` (`_authenticate`, `_create_display`) | Le « propriétaire » d'une ressource ne peut pas être `agent_id` : il est lié à une **ligne d'écran authentifiée par jeton** (§3.2) |
| C11 | L'agent Docker tourne en `network_mode: host`. L'API de l'agent écoute sur `DISPLAY_AGENT_PORT` (8781) ; ses métriques sur 8783 ; en rôle `both`, le contrôleur occupe 8780 et ses métriques 8782. | `compose/compose.yaml`, `__main__.py` | `127.0.0.1` vu par l'agent désigne **tout l'hôte** ; ces ports de contrôle ne doivent jamais être relayés |
| C12 | Aucune bibliothèque HTTP cliente tierce n'est installée. Le code utilise `http.client`. | `common.py`, `relay_fetch.py` | Récupération côté agent avec `http.client`, sans nouvelle dépendance ; le spike montre qu'elle ne suit pas les redirections |
| C13 | Le protocole est **strict** : un type inconnu fait échouer `decode` des deux côtés. Côté contrôleur la connexion est fermée en 1008 ; côté agent l'exception remonte à `run_forever`, qui reconnecte avec backoff. | `remote.py` (`decode`, `parse_hello`), `remote_socket.py` (`serve_socket`), `remote_link.py` et `remote_v2_link.py` (`run_forever`) | Les messages relais doivent être **activés par une capacité annoncée des deux côtés**, sinon un agent et un contrôleur de versions différentes bouclent en reconnexion (§3.5) |
| C14 | Le registre de connexions est **en mémoire** ; un redémarrage du contrôleur ferme tous les liens. | `remote_hub.py` (`_links`) | Les requêtes relais en vol n'ont aucune durabilité à prévoir ; le catalogue est ré-annoncé à chaque connexion |
| C15 | `serve()` lance Werkzeug `threaded=True` : un thread par connexion HTTP. Les métriques sont servies par un **second listener** du même type. | `__main__.py` (`serve`) | Patron pour un listener relais séparé ; chaque requête relayée occupe un thread jusqu'à 60 s (à plafonner) |
| C16 | Le viewer Qt n'utilise aucun `QWebEngineProfile`, intercepteur de requêtes ni gestion de cookies. Son `PinnedPage` rejette toute erreur de certificat sauf l'empreinte du contrôleur LAN. | `viewer.py` (`PinnedPage`) | L'origine du relais doit présenter un certificat **valide pour une AC publique** ; le comportement des cookies dans Qt WebEngine est **[Non vérifié]** |
| C17 | Le journal d'accès du contrôleur **masque par liste de noms** (`claim`, `pair`, `token`…) et masque le ticket de `/pairing/success/`. Cette liste connaît les paramètres du contrôleur, pas ceux d'une cible. *(audit H1)* | `access_log.py` (`SENSITIVE_PARAMETERS`, `RedactingRequestHandler`), `tests/test_access_log.py` | `RedactingRequestHandler` ne peut pas servir au listener relais : `?api_key=…`, ou un jeton dans un chemin de webhook, ressortirait en clair (§3.4, §3.9) |
| C18 | `create_server_app` crée un `AttemptLimiter` pour le login, l'appairage et le socket agent. Il bloque une IP après 10 échecs en 10 min. *(audit M4)* | `security.py` (`AttemptLimiter`), `server.py` (`create_server_app`) | Partagé avec le relais, il laisserait un kiosque révoqué verrouiller l'admin sur la même IP : le relais a son propre limiteur (§3.4) |
| C19 | L'URL d'un écran est écrite dans `displays.url` par `command` et renvoyée par `push_state`. | `remote_hub.py` (`command`, `push_state`) | La capacité, portée par le fragment de l'URL, est donc **stockée** dans la base et ses copies : la révocation repose sur un nonce régénéré (§3.4) |
| C20 | Le pont MQTT publie l'URL **relue sur l'agent** (`kiosk/<hôte>/url/state`) pour les lignes que `_rows_for` retient : `state='paired'`, jeton présent (NULL pour un écran distant) et `agent_url` dont l'hôte est un hôte configuré. Les écrans distants (`agent_url` vide) n'en font pas partie. *(audit B6)* | `mqtt_bridge.py` (`_rows_for`) | Une URL relais assignée à un écran LAN fuirait vers le courtier MQTT : relais limité aux écrans `transport='remote'` (§1.4, Q14) |
| C21 | Un lien sans sortie attachée reste ouvert tant qu'une demande de code l'attend (`has_work`) ; son `Link.outputs` est vide, aucun écran propriétaire n'est identifiable. | `remote_hub.py` (`has_work`) | Des frames `relay.*` reçues d'un tel lien n'ont pas de propriétaire : fermeture 1008 (§3.2, §3.5) *(audit M8)* |
| C22 | `displays.id` est une clé texte : la table garde un `rowid` implicite que `VACUUM` peut renuméroter. `_create_display` supprime puis recrée la ligne d'un même (`agent_id`, sortie) à un ré-enrôlement. Aucun `PRAGMA foreign_keys` n'est activé : pas de suppression en cascade. *(audit B7)* | `remote_hub.py` (`_create_display`), `relay_schema.py` | Le rattachement d'une ressource ne peut pas reposer sur l'ordre de `rowid` ; les lignes relais d'un écran supprimé sont à supprimer explicitement (§3.2, T5) |
| C24 | Un envoi synchrone vers un agent qui ne lit plus tiendrait le verrou d'envoi, donc le hub. Les envois passent par une file bornée (64 frames) et un fil d'écriture dédié ; chaque écriture est bornée à 5 s et un échec coupe le lien. *(audit M6)* | `socket_outbox.py` (`SocketOutbox`), `remote_socket.py` (`WsLink`) | Un fil HTTP du relais ne bloque pas le hub (§3.6) |

### 2.2 Spike jetable

Script jetable, exécuté une fois sous **Python 3.14.6 sur macOS**. L'image de production est
Debian 13 : les résultats ci-dessous sont **[Non vérifié]** pour l'image.

| Essai | Résultat observé | Enseignement |
|---|---|---|
| `getaddrinfo` sur `2130706433`, `0x7f000001`, `0x7f.0.0.1`, `017700000001`, `127.1`, `127.0.1`, `0177.1` | Tous résolus vers `127.0.0.1` | La résolution système accepte décimal, hexadécimal, octal et formes courtes |
| `getaddrinfo("0177.0.0.1")` | Résolu vers **`177.0.0.1`** (octal ignoré sur macOS) | L'interprétation dépend de la libc : on ne peut pas la prédire, il faut **refuser la syntaxe** |
| `getaddrinfo("０.０.０.０")` (chiffres pleine chasse) | Résolu vers `0.0.0.0` | Des chiffres non ASCII atteignent le résolveur : hôtes **ASCII uniquement** |
| `ipaddress.ip_address` sur les mêmes formes non canoniques | `ValueError` pour toutes | Un analyseur strict sert de portier avant toute résolution |
| `::ffff:127.0.0.1`, `::ffff:7f00:1` | `is_loopback=True`, `ipv4_mapped=127.0.0.1` | Fiable sur 3.14 ; **pas garanti** sur la version de l'image (la prise en charge de `ipv4_mapped` par les drapeaux a changé entre versions) : déballer explicitement |
| `64:ff9b::7f00:1` (NAT64) | `is_global=True`, ni loopback ni privé | Une **liste de refus** par drapeaux laisse passer cette forme ; une **liste d'autorisation de réseaux** la bloque |
| `fd00:ec2::254` (métadonnées AWS IPv6) | `is_private=True` (plage ULA) | Une plage « privée » autorisée par défaut contient des adresses de métadonnées : liste de refus absolue en plus |
| `urlsplit` : `http://allowed.lan@127.0.0.1/`, `http://127.0.0.1@allowed.lan/`, `http://allowed.lan:80@evil.example/` | L'hôte est la partie **après** `@` ; `netloc` contient les deux | Décider sur `hostname`, jamais sur un préfixe de `netloc` |
| `urlsplit(" http://127.0.0.1/")`, `urlsplit("ht\ttp://127.0.0.1/")`, `HTTP://…` | Espaces et tabulations **supprimés silencieusement**, schéma mis en minuscules | Refuser, ne pas « nettoyer » |
| `http.client` face à un 302 vers `http://127.0.0.1:1/interne` | Renvoie le 302 tel quel, ne suit pas | Le non-suivi est le comportement par défaut du client retenu |
| Base64 | 8 192 octets → 10 924 caractères ; 12 288 → 16 384 ; 49 152 → 65 536 | Dimensionnement des morceaux (§3.5) |

### 2.3 Points non vérifiés à la rédaction

- Comportement de `ipaddress`, de `urlsplit` et de la libc **sous le Python de l'image
  Debian 13**.
- Persistance et envoi des cookies dans le `QWebEngineView` du viewer (C16).
- Comportement de Grafana, HAProxy et Home Assistant derrière un hôte renommé (en-têtes
  `Origin`/`Host`, redirections absolues, CSP) : à qualifier par un essai réel.
- Cookies tiers dans une iframe de Safari iPad (4b).
- Route publique à caractère générique (`*`) dans Cloudflare Tunnel : la documentation
  consultée confirme la publication par nom d'hôte et la limite de certificat (§5.1) mais
  pas explicitement le caractère générique.
- Comportement du cache du bord **derrière le vrai tunnel** (H2). La documentation Cloudflare
  consultée le 9 octobre 2026 confirme le cache par extension de fichier (dont `JPG`, `PNG`,
  `JS`, `CSS`, `PDF`), l'indexation sur l'URL et l'exclusion des réponses `private`, `no-store`
  ou avec `Set-Cookie` ([cache par
  défaut](https://developers.cloudflare.com/cache/concepts/default-cache-behavior/), [contrôle
  du cache](https://developers.cloudflare.com/cache/concepts/cache-control/)) ; elle ne
  remplace pas l'essai réel de D9.
- `Sec-Fetch-*` émis par le Chromium du viewer, et gestion d'une authentification HTTP Basic par Qt
  WebEngine (le viewer n'a aucun gestionnaire `authenticationRequired`).
- Délai et conditions d'inscription du domaine du relais à la Public Suffix List, et leur
  propagation aux navigateurs (M1).

## 3. Conception

### 3.1 Chemin d'une requête

```text
Écran B (navigateur)         Contrôleur                         Agent A (Docker, LAN)      Ressource
  | HTTPS https://<étiquette>.<domaine-relais>/…                      |                         |
  |------------------------>| application WSGI « relais » (port dédié) |                         |
  |                         | hôte → ressource ; cookie → écran       |                         |
  |                         |==relay.request==> (WebSocket sortant de A, lot 2)                  |
  |                         |                                         |-- résout, valide ------>|
  |                         |                                         |   connecte l'IP validée |
  |                         |<==relay.response / relay.data===========|<-- réponse HTTP --------|
  |<------------------------|==relay.credit==>                        |                         |
```

### 3.2 Ressource : définition, déclaration, rattachement

**[Proposition]** Une ressource est **déclarée dans la configuration de l'agent**, pas dans
le tableau de bord (question Q1). Fichier `relay.json` dans le répertoire de données de
l'agent (celui déjà monté par `compose/compose.yaml`, droits `0600`), lu au démarrage ;
absent, l'agent n'annonce rien. Forme indicative :

```json
{"resources": [{"id": "grafana", "label": "Grafana",
                "url": "http://192.0.2.20:3000/d/kiosk",
                "paths": ["/"], "methods": ["GET", "HEAD"],
                "allow_loopback": false, "networks": ["192.0.2.0/24"],
                "tls_fingerprint": ""}]}
```

`methods_by_path` (Q6) n'est **pas pris en charge aujourd'hui** : une entrée qui le contient est
refusée. L'exemple visé est Grafana, dont une lecture de données passe par `POST` :
`{"/api/ds/query": ["POST"]}`.

| Champ | Règle |
|---|---|
| `id` | `[a-z0-9][a-z0-9-]{0,31}`, unique sur l'agent ; seul identifiant échangé avec le contrôleur |
| `label` | Texte affichable, 100 caractères au plus, échappé à l'affichage ; caractères de contrôle et de direction bidirectionnelle retirés ; **jamais journalisé** (§3.9) |
| `url` | Fixe **schéma** (`http` ou `https`), **hôte**, **port** (explicite ou 80/443) et **page de départ**. Analyse stricte (§4.3, étape 1) : ASCII, pas d'identifiants, pas de fragment |
| `paths` | Préfixes de chemin autorisés, défaut `["/"]` ; chacun commence par `/`, sans `..`, `;` ni `//`. La comparaison se fait **au niveau du segment** : `/api` couvre `/api` et `/api/…`, jamais `/api-admin` *(audit B3)* |
| `methods` | Sous-ensemble de `GET`, `HEAD` ; défaut `GET`, `HEAD`, pour tous les `paths`. `POST` ne s'y déclare plus *(audit Q6)* |
| `methods_by_path` | Réservé (refusé tant que Q6 est ouverte) : préfixe de chemin (segment entier, couvert par `paths`) vers méthodes supplémentaires, `POST` seulement (jamais `PUT`, `DELETE`, `PATCH`). Grafana a besoin de `POST /api/ds/query`, pas de `POST /api/admin/*`. Tout `POST` est soumis aux contrôles d'origine du §4.6 *(audit Q6, M1)* |
| `allow_loopback` | Autorise le bouclage de l'hôte, par ressource, défaut `false` (Q7). « L'hôte lui-même » veut dire **`127.0.0.0/8` et `::1` seulement**, pas les autres adresses de la machine (passerelle Docker, adresse LAN : celles-ci relèvent de `networks`) *(audit B4)* |
| `networks` | Réseaux CIDR où doivent tomber **toutes** les adresses résolues ; défaut RFC 1918 + ULA `fc00::/7`. Un préfixe `/0` (IPv4 ou IPv6) est **refusé à la lecture** du fichier *(audit B2)* |
| `tls_fingerprint` | Empreinte SHA-256 pour une cible `https` à certificat privé ; vide : vérification par les AC du système. L'empreinte est celle du certificat (Q8) |

Au plus **16 ressources** par agent. Le fichier est du code de confiance de l'agent : un
fichier invalide fait **refuser le démarrage du relais** (message clair, canal du lot 2
inchangé), jamais une ressource à moitié chargée. L'agent ne le lit qu'au démarrage et
n'accepte **aucun rechargement ni aucune modification venus du lien** : aucun message du
contrôleur ne touche ce fichier *(audit Q1)*.

**Rattachement à l'agent propriétaire.** Comme `agent_id` n'est pas authentifié (C10), la
ressource est rattachée à la **ligne `displays` distante authentifiée par jeton** qui porte
la connexion annonçante. Si l'agent a plusieurs sorties, le propriétaire est choisi à la
**première annonce** parmi les lignes attachées à la connexion : celle dont le nom de sortie
(`displays.display_id`) est le plus petit dans l'ordre des octets. Il est ensuite **conservé**
dans la table `relay_resources`, jamais recalculé, et la connexion qui annonce doit le porter. Le
`rowid` implicite de `displays` n'est pas un critère : la clé est un texte et `VACUUM` peut
renuméroter (C22) *(audit B7)*. Un lien **sans sortie attachée** (en attente de code, C21) n'a
pas de propriétaire : toute frame `relay.*` qu'il envoie ferme la connexion en 1008 *(audit
M8)*. Si la ligne propriétaire est dissociée, ses ressources sont supprimées (échec fermé) ;
elles sont ré-annoncées à la connexion suivante, **désactivées**.

**Annonce et condensat.** À la connexion, l'agent annonce son catalogue (message
`relay.resources`, §3.5) : `id`, `label`, schéma, hôte, port, page de départ, `paths`,
`methods`, `allow_loopback`, **`networks`**, présence d'un `tls_fingerprint`, et un
**condensat** (SHA-256 de la définition canonique, qui couvre tous ces champs, `networks`
compris). L'empreinte TLS n'est pas annoncée, mais un second condensat l'engage. Le contrôleur
affiche ce qui a été annoncé pour que l'admin vérifie ce qu'il active. **[Non vérifié /
compromis]** : cela révèle les adresses LAN déclarées à l'exploitant du contrôleur (risque R6).
*(audit M8)* :

- `networks` est annoncé et couvert par le condensat : sans cela une ressource `0.0.0.0/0`
  serait approuvée à l'aveugle. Un `networks` plus large que le défaut (RFC 1918 + ULA) est
  signalé en toutes lettres dans le tableau de bord.
- Le contrôleur **revalide les champs annoncés avec le même analyseur strict que l'agent**
  (`relay_policy.py`, T1) : une annonce que l'agent aurait refusée est rejetée et ferme la
  connexion, jamais affichée comme valide. Il **échappe tous les champs**, pas
  seulement `label`, et retire les caractères de contrôle et de direction bidirectionnelle
  (U+200E, U+200F, U+202A à U+202E, U+2066 à U+2069) avant tout affichage.
- Le clic **« Activer » porte le condensat affiché** (champ du formulaire POST). Le
  contrôleur n'approuve que si ce condensat est encore le condensat annoncé, sinon 409
  « définition modifiée » : on n'approuve jamais « ce qui est annoncé à l'instant du clic ».
- Au plus **6 annonces `relay.resources` par minute et par lien** (valeur de départ, Q11) ;
  au-delà, fermeture 1008.

### 3.3 Activation et assignation (contrôleur)

Deux clés, deux endroits : l'agent *déclare*, le contrôleur *active*. Migration additive,
sans toucher aux lignes existantes (même règle que le lot 2, §6) :

- Table `relay_resources` : identifiant de ligne, écran propriétaire (`displays.id`), `id` de
  ressource, définition annoncée, condensat annoncé, **condensat approuvé**, `enabled`
  (0 par défaut), `generation`, **étiquette d'hôte** (opaque, unique, §3.4).
- Table `relay_assignments` : (`displays.id`, **identifiant de ligne** de la ressource), date,
  **nonce** aléatoire de 32 octets régénéré à chaque assignation et réassignation (§3.4). Un
  écran n'accède qu'aux ressources qui lui sont assignées. L'assignation est refusée si la
  ligne `displays` n'est pas `transport='remote'` (C20, Q14).
- Fichier secret `relay.secret` dans le répertoire de données du contrôleur, créé avec
  `ensure_secret` (`common.py`), même discipline que `session.secret` ; il sert aux MAC
  des capacités et à la signature du cookie.
- Aucune clé étrangère en cascade n'existe (C22) : la suppression d'un écran (ré-enrôlement,
  dissociation) supprime **explicitement** ses ressources et ses assignations et fait
  augmenter `generation`, dans la même transaction.

Règles : une ressource nouvelle est **désactivée**. Si l'agent annonce un condensat différent
de celui approuvé, la ressource repasse **désactivée**, sa `generation` augmente (les accès
émis sont invalidés) et le tableau de bord signale « définition modifiée par l'agent ».
Aucune requête n'est servie tant que `enabled` ET `condensat approuvé = condensat annoncé`
ET l'écran propriétaire est connecté ET l'assignation existe avec le nonce de la capacité
présentée.

### 3.4 Accès de l'écran consommateur

**[Proposition]** (justification au §5.1)

- **Domaine dédié** `DISPLAY_RELAY_DOMAIN`, jamais le nom d'hôte du contrôleur ni du
  lecteur. Chaque ressource reçoit une **étiquette d'hôte opaque** (16 caractères aléatoires,
  renouvelée avec la définition) : `https://<étiquette>.<domaine-relais>/`. L'étiquette n'est
  pas un secret. Pour un service multi-locataire, le domaine est à inscrire à la **Public Suffix List** (Q2, §4.7).
- **Application WSGI séparée**, sur un port dédié (`DISPLAY_RELAY_PORT`, défaut 8784), avec son
  propre serveur HTTP borné (`relay_http.py`, C15). Elle n'a ni session admin, ni route
  d'administration, ni `after_request` du contrôleur (C8) : un bug du relais ne peut pas
  exposer l'administration. Elle partage le `Controller` et le hub, mais **pas** le limiteur de
  tentatives du login *(audit M4)* : elle a son **propre `AttemptLimiter`**, avec ses seuils (à
  calibrer, Q11), qui regroupe les IPv6 par `/64` et qui **ne compte pas** les refus d'un
  cookie de signature valide devenu révoqué ou expiré (un kiosque révoqué ne verrouille ni
  lui-même ni l'admin d'une IP partagée par NAT). Le login garde le sien (C18). Sans
  `DISPLAY_RELAY_DOMAIN`, aucun listener n'est lancé. Au démarrage, le contrôleur **refuse** de
  démarrer si son URL publique est sous le domaine du relais.
- **Journal d'accès du listener** *(audit H1)*. Le listener n'utilise **pas**
  `RedactingRequestHandler` : sa liste de noms ne couvre que les paramètres du contrôleur
  (C17), alors que n'importe quel paramètre ou segment d'une cible peut porter un secret
  (`?api_key=…`, jeton dans le chemin d'un webhook). Il a son **propre `request_handler`**,
  dont `log_request` n'écrit que méthode, statut et durée, jamais le chemin, la requête ni la
  ligne de requête, et dont `log` (erreurs HTTP de la bibliothèque, qui recopient la ligne de
  requête illisible) est réduit à un code fixe. Les exceptions non gérées de l'application
  relais passent par un `errorhandler` unique qui n'écrit que le nom de la classe : Flask
  journaliserait sinon le chemin de la requête. Le secret de session reste dans le **corps** du
  `POST /_relay/session`, jamais dans une URL. Corpus : S32.
- **Capacité d'accès** *(audit M3)*. Chaque ligne d'assignation porte un **nonce aléatoire**
  de 32 octets (`secrets.token_bytes`), **régénéré à chaque assignation et réassignation**. La
  capacité est `<id d'écran>.<MAC>`, avec `MAC = HMAC-SHA-256(relay.secret, encodage canonique
  de ("relay-v1", id d'écran, identifiant de ligne de la ressource, generation, nonce))`.
  L'**encodage canonique** préfixe chaque champ par sa longueur (ou sérialise en JSON) : une
  concaténation sans séparateurs confondrait (`grafana1`, génération 2) et (`grafana`,
  génération 12). On emploie l'**identifiant de ligne** côté contrôleur, jamais l'`id` que
  l'agent choisit. La comparaison se fait par `hmac.compare_digest`. La capacité est stable
  tant que l'assignation vit (la même URL à chaque connexion, donc pas de rechargement à la
  reconnexion, conforme au lot 3 §8). Elle est **révoquée** par suppression de l'assignation,
  augmentation de `generation` **ou réassignation**, qui change le nonce : réassigner ne
  ressuscite pas l'URL qui a fuité (S31). L'URL qui la porte
  est écrite dans `displays.url` (C19).
- **Entrée par le fragment.** L'URL donnée à l'écran est
  `https://<étiquette>.<domaine>/_relay/enter#<capacité>`. Le fragment n'est jamais envoyé
  au réseau : il n'apparaît ni dans les journaux du tunnel ou de HAProxy, ni dans un
  `Referer`. La page `/_relay/enter` (la seule page propre du relais, avec script à nonce)
  lit le fragment, l'efface (`history.replaceState`, même motif que `SETUP_FRAGMENT_SCRIPT`,
  `server.py`), l'envoie en POST à `/_relay/session`, qui répond par un cookie
  `__Host-relay` (Secure, HttpOnly, Path=/, sans Domain, `SameSite=Lax`), puis redirige vers
  la page de départ. Ce cookie est **signé** (HMAC par `relay.secret`), **expirant** (12 h,
  Q13) et **lié à (écran, identifiant de ligne de la ressource,
  `generation`, nonce)** ; il est **revérifié à chaque requête** contre la base (assignation
  présente avec le même nonce, `generation`, `enabled`, condensat), jamais cru sur sa seule
  signature *(audit M3)*. Les chemins `/_relay/*` sont réservés.
- **Réponses uniformes.** Étiquette inconnue, cookie absent, falsifié, révoqué, ressource
  désactivée, agent absent : même page 403, sans indiquer ce qui existe. Les échecs sont
  comptés par IP dans le limiteur **propre au relais** (429 au-delà), à l'exception de ceux
  d'un cookie de signature valide devenu révoqué ou expiré (M4 ci-dessus).
- **Aucune réponse cachable** *(audit H2)*. Sur **toute** réponse du relais, relayée ou
  générée (200 comme 403, 404, 410, 429, 502, 503 et pages `/_relay/*`), le relais **force**
  `Cache-Control: private, no-store`, qui remplace celui de la cible, et supprime `Expires`,
  `Age`, `CDN-Cache-Control`, `Cloudflare-CDN-Cache-Control` et `Surrogate-Control`. Raison :
  un cache partagé comme Cloudflare met en cache **par extension** (`.jpg`, `.png`, `.js`,
  `.css`, `.pdf`…) et indexe sur l'URL, pas sur le cookie ; l'image d'une caméra
  servie à un écran assigné serait alors relisible sans cookie par quiconque connaît
  l'étiquette, qui n'est pas un secret. Chez Cloudflare `CDN-Cache-Control` et
  `Cloudflare-CDN-Cache-Control` l'emportent sur `Cache-Control`, et une règle de cache de la
  zone qui ignore les en-têtes de l'origine l'emporte même sur `no-store` (documentation
  consultée le 9 octobre 2026) : l'exploitant n'en crée aucune sur la zone du relais (§3.10).
  `no-cache` et `max-age=0` sont écartés : la documentation consultée se contredit à leur
  sujet (non mis en cache selon une page, mis en cache puis revalidé selon une autre).
  Vérification **obligatoire** en recette derrière le vrai tunnel (D9, S28).
  Le coût (pas de cache navigateur, donc les ressources statiques d'une cible sont redemandées)
  est à mesurer (R13).
- L'URL est mise sur l'écran par la voie existante `Controller.command(… "url" …)`.
  Elle contient la capacité : le tableau de bord ne l'affiche **pas** et montre « Ressource
  relayée » suivi du libellé de la ressource. Le relais n'est assignable qu'à une
  ligne `transport='remote'`, faute de quoi le pont MQTT publierait l'URL (C20, Q14).

### 3.5 Protocole

Messages **ajoutés** au canal v2 (`/v2/readers/ws`, `client_kind: docker`) et toujours
conditionnés par une capacité (C13). La première proposition les ajoutait au canal v1 ; ce
profil est resté figé ([lot 3](lot-3-lecteur-web.md), §13.2), et un agent connecté en v1 ne
fournit pas de ressource. Certains commentaires du code notent les types avec un tiret bas
(`relay_error` pour `relay.error`).

**Négociation.** `hello` gagne un champ optionnel `capabilities` (liste de noms ASCII) ;
l'agent y met `relay.http.provide`. `welcome` gagne un champ `capabilities` ; le contrôleur y
met `relay.http.broker`. L'agent n'envoie `relay.resources` qu'après avoir lu
`relay.http.broker` ; le contrôleur n'envoie `relay.request` qu'à un lien qui a annoncé
`relay.http.provide`. Un pair qui n'annonce pas la capacité ne reçoit rien : aucun message
inconnu n'est jamais émis (test D7). *(audit Q5)* :

- `capabilities` est **bornée** : 8 noms au plus, ASCII (`[a-z0-9.]`), 32 caractères au plus
  chacun. Côté contrôleur `parse_hello` ferme en 1008 sur une liste hors bornes ; côté agent
  un `welcome` hors bornes est ignoré pour ce champ (le relais reste inactif, C13).
- **Gating par capacité dans `decode`** : l'ensemble de types autorisés devient propre au
  lien. Les types `relay.*` n'y figurent que si la capacité a été négociée dans les deux
  sens ; sinon `decode` lève `invalid_message` (1008 côté contrôleur, reconnexion à backoff
  côté agent, C13). Un lien qui n'a pas annoncé `relay.http.provide` ne peut donc pas faire
  accepter une frame `relay.*`.

| Sens | Message | Champs | Rôle |
|---|---|---|---|
| A → C | `relay.resources` | `resources` (≤ 16 entrées, ≤ 12 Kio au total) | Annonce du catalogue (§3.2) ; 6 par minute et par lien au plus |
| C → A | `relay.request` | `rid` (UUID), `resource`, `method`, `path` (≤ 2 048 octets, commence par `/`, chemin brut), `headers` (liste de paires, filtrée), `body` (`false` tant que Q6 est ouverte), `window` (crédits initiaux, **1 à 8**), `timeout_ms` (**1 à 60 000**) | Une requête. Jamais d'hôte, de port ni de schéma. Les bornes sont revalidées par l'agent (M7) |
| C → A | `relay.body` | `rid`, `seq`, `data` (base64, ≤ 8 Kio bruts), `last` | **Réservé, refusé aujourd'hui** (Q6). Corps de requête (≤ 64 Kio, mis en tampon par le contrôleur puis envoyé d'un bloc) |
| A → C | `relay.response` | `rid`, `status` (200-599), `headers` (≤ 40 paires, ≤ 8 Kio), `body` (booléen) | Début de réponse, en-têtes déjà filtrés par l'agent |
| A → C | `relay.data` | `rid`, `seq`, `data` (base64, ≤ 8 Kio bruts), `last` | Morceau de corps ; consomme un crédit |
| C → A | `relay.credit` | `rid`, `chunks` (≥ 1) | Rend des crédits quand un morceau a été écrit vers B |
| A → C | `relay.error` | `rid`, `code` | Échec : `unknown_resource`, `method_not_allowed`, `bad_request`, `target_denied`, `target_unreachable`, `target_timeout`, `target_tls_error`, `too_large`, `redirect_refused`, `busy`. **Liste fermée** : un autre `code` est une violation de forme (1008) et n'est jamais journalisé tel quel *(audit B7)* |
| C ↔ A | `relay.cancel` | `rid` | Annulation (client B parti, délai dépassé) |

Une frame invalide ou hors séquence **ferme la connexion en 1008**, comme le reste du
protocole. Une trame concernant un `rid` inconnu ou terminé est ignorée en silence (comme
`_record_ack`, `remote_hub.py`), jusqu'à un petit seuil au-delà duquel la connexion
est fermée. Ce seuil ne doit pas se déclencher sur des annulations légitimes *(audit M5)* :
quand B annule (`AbortController`), jusqu'à `window` (8) frames `relay.data` ou
`relay.response` sont déjà en vol et arrivent **après** la libération du `rid`. Règles :

- chaque `rid` annulé ou terminé laisse une **pierre tombale de 5 s** qui absorbe jusqu'à
  `window` frames **sans les compter** ; au-delà, ou après 5 s, ce sont des frames d'un `rid`
  inconnu ;
- seules les frames d'un `rid` **jamais connu** comptent vers le seuil qui ferme la
  connexion. Sans cela, une page qui enchaîne `fetch` et abandon ferait fermer en 1008 le
  WebSocket de l'agent (S27) ;
- chaque `rid` est **associé au lien qui l'a ouvert** : une frame portant un `rid` ouvert sur
  un autre lien est une violation, jamais ignorée en silence (un agent ne peut pas agir sur la
  requête d'un autre) ;
- les pierres tombales sont bornées par la cadence (100 requêtes/s par lien × 5 s, soit
  environ 500 entrées) et existent des deux côtés : l'agent ignore de même un `relay.credit` ou
  un `relay.cancel` tardif.

**L'agent valide aussi les frames du contrôleur** (invariant 8, §4.8) *(audit M7)*. Il ne se
fie à aucun plafond du contrôleur : il **clampe** `window` dans 1-8 et `timeout_ms` à 60 000 au
plus (une valeur non entière ou négative est refusée : `relay.error bad_request`), refuse un
`rid` déjà en vol ou qui n'est pas un UUID, un corps cumulé de plus de 64 Kio ou un morceau de
plus de 8 Kio bruts, un `seq` qui n'est pas exactement le suivant (0 d'abord), des données
après `last` et un `relay.body` sans `body` annoncé, et applique **ses propres plafonds** de
concurrence (8 au total, 6 par ressource) et de cadence (§3.8). Une frame de **forme** invalide
(type, champ, base64) lève une erreur de protocole : l'agent ferme la connexion et se
reconnecte avec son backoff (C13). Une requête bien formée mais hors limites reçoit un
`relay.error` (`bad_request`, `busy`, `too_large`) sans toucher au LAN. Tests négatifs
symétriques : S26.

**Morceaux.** 8 Kio bruts donnent 10 924 caractères base64 (mesuré, §2.2) : une frame de
~11 Kio. La v2 accepte des frames de 128 Kio (lot 3 §5) ; le code garde des morceaux de 8 Kio.

### 3.6 Déroulé d'une requête

1. B envoie une requête HTTPS. Le relais retrouve la ressource par l'hôte, vérifie le
   cookie (signature, expiration, assignation et son nonce, `generation`), `enabled`,
   condensat approuvé = annoncé, lien de l'agent présent et capable, plafonds (§3.8), puis les
   en-têtes de contexte : `Origin` (doit valoir l'origine relais de cette ressource) et
   `Sec-Fetch-Site` (§4.6, M1). Il reconstruit les en-têtes depuis une **liste blanche**
   (§4.6). Une requête avec corps est refusée tant que Q6 est ouverte.
2. Le courtier du contrôleur crée un `rid`, une file bornée à `window` entrées, et envoie
   `relay.request` **sans tenir `hub.lock`** : il lit le lien sous verrou brièvement, puis
   émet hors verrou (C4). L'envoi passe par la file du lien ; une écriture ne dure pas plus de
   **5 s** ; au-delà, ou au premier échec d'envoi, le lien est fermé et toutes ses requêtes en
   vol échouent *(audit M6)*. Sans cela, un agent qui cesse de lire gèlerait le hub pour tous
   les écrans (C24).
3. L'agent reçoit la frame dans sa boucle de lien, la **revalide** (§3.5, M7) et la remet à un
   **pool de 8 threads** (C5) ; plein, il répond `busy`.
4. Le thread exécute la validation du §4.3 puis la requête LAN (une connexion neuve, pas de
   réutilisation), et émet `relay.response` puis `relay.data` dans la limite des crédits.
5. Le thread de lecture du lien côté contrôleur dépose chaque frame dans la file du `rid`
   **sans bloquer** (`put_nowait`). Le thread HTTP de B lit la file, écrit vers B et rend
   un `relay.credit` par morceau écrit.
6. `last`, annulation, délai ou fermeture du lien : la file est libérée **et une pierre
   tombale de 5 s est posée** (§3.5, M5), l'agent ferme sa connexion LAN, une ligne de journal
   est écrite. Une fermeture du lien fait échouer toutes les requêtes en vol de ce lien (page
   « Relais indisponible », jamais de rejeu).

### 3.7 Fragmentation et contre-pression

Sans contrôle de flux, l'agent pousserait un gros fichier à pleine vitesse, la file d'un
client lent se remplirait et la boucle de lecture du lien (C4), partagée avec les heartbeats
et les autres écrans, serait bloquée. D'où des **crédits par requête** :

- L'agent peut avoir au plus `window` (**8**) morceaux `relay.data` non crédités. Le
  contrôleur rend un crédit après chaque morceau écrit vers B.
- La file de chaque requête a exactement la taille de `window` : elle ne peut pas déborder si
  l'agent respecte les crédits. Une violation ferme le lien (1008, `relay_flow_violation`).
  Les frames déjà en vol quand B annule ne sont pas une violation : la pierre tombale du `rid`
  les absorbe (§3.5, *audit M5*).
- **Borne de mémoire par lien** : 8 requêtes × 8 morceaux × ~11 Ko ≈ 700 Ko.
- **Débit** (arithmétique, **non mesuré**) : `window` × morceau / durée d'aller-retour =
  64 Kio / 80 ms ≈ 800 Ko/s ≈ 6,4 Mbit/s par requête.
- Un client B sans progrès pendant 15 s est coupé (`relay.cancel`).

### 3.8 Plafonds

Valeurs initiales, en constantes (pas de variables d'environnement), **à calibrer sur un essai
réel** (Q11).

| Domaine | Plafond |
|---|---|
| Requêtes simultanées | 8 par lien ; 6 par ressource ; **4 par écran**, sous le plafond par ressource pour qu'un écran ne l'épuise pas seul *(audit B5)* ; au-delà, file d'attente de 32 au plus pendant 10 s, puis 503 avec `Retry-After`. L'agent applique de lui-même ceux qu'il connaît (lien, ressource, M7). HTTP/2 au bord peut en émettre davantage que les 6 connexions d'un navigateur ; 4 par écran est sous ces 6 : à mesurer |
| Cadence | 30 req/s soutenues, rafale 120 par écran ; 100 req/s par lien ; au-delà, 429 |
| Requête | chemin ≤ 2 048 octets, en-têtes ≤ 8 Kio ; corps ≤ 64 Kio, réservé (Q6) |
| Réponse | en-têtes ≤ 8 Kio (40 paires), corps ≤ 16 Mio ; un `Content-Length` supérieur est refusé avant tout envoi |
| Durée | connexion LAN 5 s ; premiers octets 15 s ; silence entre morceaux 15 s ; total 60 s |
| Threads du contrôleur | au plus 32 requêtes relayées simultanées au total (chacune occupe un thread, C15) |
| Ressources | 16 par agent ; 12 Kio de catalogue ; 6 annonces `relay.resources` par minute et par lien *(audit M8)* |
| Capacité et cookie | cookie 12 h (Q13) ; pierre tombale 5 s par `rid` ; envoi relais borné à 5 s *(audit M3, M5, M6)* |

### 3.9 Journal d'accès

Un enregistreur dédié `display_control.relay`. Le listener écrit une ligne par requête,
`relay method=GET status=200 ms=87`, et `relay event=internal_error class=<nom>` pour une
exception.

**Jamais** dans un journal : chemin, paramètres de requête, en-têtes, cookies, capacité,
corps, adresse IP de la cible, contenu des erreurs de la cible. Les chemins et paramètres peuvent
contenir des jetons (webhooks, clés d'API). Une table `audit_event` persistante est reportée
(Q10). *(audit B7, H1)* :

- jamais non plus `label` ni `hostname`, qui sont du texte fourni par l'agent (retours à la
  ligne, faux champs de journal) ;
- le `code` de `relay.error` est comparé à la liste fermée du §3.5 ; hors liste, la connexion est
  fermée et la valeur n'est jamais écrite ;
- la règle vaut pour **tous** les loggers, `werkzeug` compris (§3.4, H1) : S32 capture le
  logger racine, pas seulement `display_control.relay`.

### 3.10 Configuration

| Variable ou fichier | Rôle |
|---|---|
| Contrôleur : `DISPLAY_RELAY_DOMAIN` | Domaine dédié du relais ; vide : relais désactivé, aucun listener |
| Contrôleur : `DISPLAY_RELAY_PORT` | Port du listener relais (défaut 8784) |
| Contrôleur : `relay.secret` | Clé HMAC des capacités et du cookie, créée au premier démarrage |
| Agent : `relay.json` | Catalogue des ressources (§3.2) ; absent : aucun relais |

Exploitation (hors code, voir [relay-operations.md](../relay-operations.md)) : un
enregistrement DNS générique `*.<domaine>` et un certificat couvrant ce niveau, routés vers
`https://<contrôleur>:8784` par le proxy ou le tunnel. **Aucune règle de cache** (Cache Rule,
TTL de bord qui ignore l'origine, « tout mettre en cache ») sur la zone du relais : elle
l'emporterait sur le `no-store` du relais (§3.4, H2). Pour un service multi-locataire, le
domaine est à inscrire à la Public Suffix List (Q2). `relay.json` reste en `0600`.

### 3.11 Tableau de bord

Section « Ressources partagées » visible seulement si le relais est actif : par agent, la liste
des ressources avec leur cible annoncée (schéma, hôte, port, chemins, méthodes, indicateurs),
l'état (agent en ligne ou non, « à approuver », « définition modifiée », « activée »), les
actions Activer/Désactiver, « Afficher sur… » (choix d'un écran) et « Retirer l'accès » par
écran. « Activer » transmet le condensat affiché (champ caché, §3.2) ; « Afficher sur… » ne
propose que des écrans distants (Q14). Les réseaux autorisés sont affichés en toutes lettres,
et signalés quand ils dépassent le défaut. POST + CSRF comme les autres actions (`check_admin`,
`server.py`), vouvoiement et coque visuelle existante (`tests/test_design.py` s'applique). Un
agent sans la capacité n'affiche rien et suggère de le mettre à jour.

### 3.12 Insertion dans le contrat v2 du lot 3

Le relais doit s'y insérer sans le contredire. Correspondances et points d'attention :

| Élément du lot 3 | Effet sur le relais |
|---|---|
| Chemins `/v1/agent/ws` (adaptateur) et `/v2/readers/ws` (§5) | Le relais n'existe que sur `/v2/readers/ws`. Un agent en repli sur `/v1/agent/ws` garde son contrôle habituel, sans relais |
| Frame v2 de 128 Kio, JSON binaire refusé (§5) | Compatible : base64 en JSON ; morceaux de 8 Kio (§3.5) |
| Capacités par surface, intersection déclarée × supportée (§5) | `relay.http.provide` est une capacité du fournisseur ; le tableau de bord ne propose le relais que s'il est déclaré **et** supporté. Le consommateur n'a besoin que de `content.navigate` |
| Commandes persistées, dédupliquées, rejouées avant expiration (§9) | **Un relais n'est pas une commande** : requête/réponse éphémère, jamais persistée ni retransmise, car un `POST` n'est pas idempotent ; elle meurt avec le lien. Cela s'aligne sur la règle du `refresh` (« jamais mis en file ») |
| Bail et génération de connexion (§5, §8) | Les `rid` en vol sont liés à la génération du lien : après reconnexion, ils sont abandonnés des deux côtés |
| Identité de surface ; `agent_id` parent facultatif (§4) | Le propriétaire reste la surface authentifiée (C10), pas l'`agent_id` déclaré |
| Session lecteur `__Host-reader`, origine lecteur distincte (§6) | Jamais envoyée aux hôtes du relais (cookies `__Host-`, hôte seul). Le relais est une **troisième origine** |
| Aucun HTML modifiable par un utilisateur sur les origines de contrôle (§10) | Contrainte **bloquante** pour le relais : des pages de cibles ne sont jamais servies sur l'origine admin ni lecteur (refus de démarrage, §3.4) |
| Refus d'une cible dont l'origine canonique est celle du dashboard ou du lecteur (§10) | Les hôtes du relais ne sont ni l'un ni l'autre : l'URL relais passe cette vérification |
| Hors périmètre du lot 3 : « relais de ressources LAN » (§3) | Confirmé : le lot 3 ne le fait pas |

**Ce que le relais demande au contrat v2** : (1) des messages *de connexion* (hors surface) ;
(2) il n'y a pas d'entité « agent » authentifiée (C10) ; (3) la liste de capacités doit rester
extensible par préfixe (`relay.*`), bornée (8 noms ASCII de 32 caractères) et filtrer les types
de message par capacité négociée (§3.5) ; (4) les cookies tiers dans l'iframe du lecteur (4b)
restent à résoudre (§6).

## 4. Sécurité

### 4.1 Modèle de menace

| Acteur | Capacité | Ce qui le menace ou qu'il menace |
|---|---|---|
| Écran B ou page affichée | Émet des requêtes HTTP sur son hôte relais avec sa capacité | Atteindre une autre cible que la sienne, écrire dans une cible en lecture seule, énumérer le LAN |
| Navigateur tiers sans capacité | Atteint publiquement `*.<domaine-relais>` | Deviner une capacité, énumérer les ressources, saturer le contrôleur |
| Cible LAN (ou contenu qu'elle charge) | Répond n'importe quoi | Rediriger vers l'interne, injecter des en-têtes ou cookies, saturer la mémoire ou le temps |
| Admin du contrôleur, session volée | Administre le contrôleur exposé sur Internet ; peut **enrôler son propre écran** et lui assigner des ressources *(audit Q1)* | Faire du contrôleur un pivot vers le LAN (raison de Q1) ; lire les ressources activées |
| Agent compromis ou hôte compromis | Annonce et répond ce qu'il veut | Faire croire à une autre cible, envoyer des trames hostiles, fermer le lien d'un autre agent par des frames d'un autre `rid` ; il ne gagne rien sur le LAN qu'il n'avait déjà |
| Contrôleur compromis | Envoie ce qu'il veut à l'agent | Faire atteindre à l'agent autre chose que la liste locale : **bloqué par la validation côté agent** (frames du contrôleur comprises, §3.5). Il **lit en revanche toutes les ressources déclarées**, activées ou non : l'agent ne connaît pas l'état « activé » *(audit Q1)* |
| Page de cible compromise (XSS stocké) sur l'origine relais d'une ressource | Émet des requêtes vers l'origine relais d'une autre ressource du même écran (*same-site* si le domaine n'est pas sur la PSL), cookies compris ; pose des cookies `Domain=` sur le domaine parent *(audit M1)* | Écrire dans une autre cible en neutralisant sa défense CSRF (`Origin` réécrit) ; cookie tossing |
| Cache partagé du bord (CDN) | Conserve et ressert une réponse par URL, sans cookie, pour les extensions cachées par défaut *(audit H2)* | Servir à un tiers le contenu d'une ressource assignée à un écran |

### 4.2 Invariants

1. **La cible vit sur l'agent.** Le contrôleur envoie `resource`, `method`, `path`,
   en-têtes filtrés et corps ; jamais d'hôte, de port ni de schéma. L'agent ignore tout ce
   qui prétendrait en fournir.
2. **Deux clés.** L'agent déclare, le contrôleur active. Un vol de session admin donne
   accès aux seules ressources déjà déclarées sur l'agent, pas à un hôte arbitraire du LAN.
   La seconde clé ne protège **pas** les ressources déclarées : l'agent ignore l'état
   « activé », un contrôleur compromis lit donc toutes les ressources déclarées, et une session
   admin volée peut enrôler son propre écran et lire les ressources activées *(audit Q1)*.
3. **Liste d'autorisation, pas liste de refus.** Une adresse n'est joignable que si elle
   tombe dans les réseaux déclarés de la ressource (§2.2 : NAT64). Une courte liste de refus
   absolue s'y ajoute pour les adresses sensibles *dans* les plages autorisées. L'IPv4
   embarquée dans une adresse IPv6 est extraite et classée par cette liste absolue, même si
   `networks` couvre l'adresse encapsulante *(audit B2)*.
4. **Une résolution, une connexion.** L'agent résout une fois, valide **toutes** les
   adresses, se connecte à l'**adresse littérale validée** (pas au nom), et ne revalide
   jamais « plus tard » : pas de fenêtre entre contrôle et usage.
5. **Aucune redirection n'est suivie** par l'agent ni par le contrôleur ; chaque saut est une
   nouvelle requête complète revalidée (§4.5).
6. **Défaut fermé** : relais désactivé sans domaine, ressource désactivée à l'annonce,
   condensat différent = désactivée, catalogue illisible = rien.
7. **Isolation d'origine** : des pages de cibles ne sont jamais servies sur l'origine du
   tableau de bord ni du lecteur, et chaque ressource a sa propre origine. Une origine par
   ressource n'est **pas** un site par ressource : deux sous-domaines frères d'un même domaine
   enregistrable sont *same-site*, et l'isolation entre eux demande les contrôles du §4.6 et la
   Public Suffix List (§4.7) *(audit M1)*.
8. **Tout ce que dit l'agent est non fiable** pour le contrôleur, et réciproquement :
   statut, en-têtes, tailles, séquence sont revalidés (§4.8).
9. **Aucun secret dans un journal, une URL de requête, un en-tête transmis**, et aucun chemin
   ni paramètre de requête dans aucun journal du listener relais (§3.4, *audit H1*).
10. **Pas de dépendance nouvelle** (C12).
11. **Aucune réponse du relais n'est cachable** par un cache partagé (§3.4, *audit H2*).

### 4.3 Validation côté agent (chaque requête)

1. **Analyse de la déclaration** (au chargement de `relay.json`, jamais par requête) : chaîne
   de l'URL en ASCII, sans espace ni caractère de contrôle ; schéma exactement `http` ou
   `https` en minuscules ; pas de `@` ; hôte soit un IPv4 en notation décimale pointée
   **canonique** (`ipaddress.IPv4Address`), soit un IPv6 entre crochets sans identifiant de
   zone, soit un nom DNS dont au moins une étiquette n'est pas numérique ni hexadécimale
   (refus de `2130706433`, `0x7f000001`, `127.1`…) ; port entre 1 et 65 535 ; pas de
   fragment. Les noms internationaux sont déclarés en forme `xn--`. `networks` : CIDR stricts,
   sans préfixe `/0` (IPv4 comme IPv6) ; un fichier qui en contient un est refusé en entier
   *(audit B2)*.
2. **Ressource** : `resource` doit exister dans le catalogue *local* de l'agent, sinon
   `unknown_resource`.
3. **Méthode** dans `methods` (et, si Q6 l'ouvre, dans `methods_by_path` pour le préfixe qui
   couvre le chemin), sinon `method_not_allowed`. `CONNECT`, `TRACE`, `OPTIONS`, `PUT`, `PATCH`,
   `DELETE` ne sont jamais acceptés.
4. **Chemin** : au plus 2 048 octets, commence par un seul `/`, caractères de la grammaire
   d'URL seulement (pas d'espace, de contrôle, de `\`, de `#`) ; décodé **une fois** pour la
   comparaison, il ne doit contenir ni segment `.` ou `..`, ni `%2f`, `%5c`, `%00` encodés, ni
   double encodage de `.`, `/` ou `\` ; il doit être sous l'un des `paths` **au niveau du
   segment** (`/api` couvre `/api` et `/api/…`, pas `/api-admin`). Un segment dont la partie
   avant `;` vaut `.` ou `..` (`..;`, `.;`, lus comme paramètres de chemin par certains
   serveurs d'application) est refusé. La comparaison porte sur le chemin **brut** de la
   requête, coupé avant `?`, jamais sur `request.path`, déjà décodé et normalisé *(audit B3)*.
   L'octet envoyé à la cible est le chemin d'origine validé, jamais une version re-décodée.
5. **En-têtes** reconstruits depuis la liste blanche (§4.6) ; `Host` est celui de la
   déclaration.
6. **Résolution** : adresse littérale → aucune résolution ; sinon un seul `getaddrinfo`.
   Aucun nom n'est jamais résolu une seconde fois pour la même requête.
7. **Classement de chaque adresse** (§4.4). Si **une seule** adresse est refusée, toute la
   requête est refusée (`target_denied`) ; l'agent ne « choisit pas la bonne ».
8. **Port** : refusé s'il est un port de contrôle de l'agent (`DISPLAY_AGENT_PORT` et
   `DISPLAY_AGENT_METRICS_PORT`, 8781 et 8783 par défaut ; en rôle `both` aussi
   `DISPLAY_SERVER_PORT`, `DISPLAY_SERVER_METRICS_PORT` et **`DISPLAY_RELAY_PORT`**, 8780, 8782
   et 8784, C11), **quelle que soit l'adresse** (règle par port seul : simple et robuste).
   Le port du relais y figure pour éviter une boucle relais vers relais *(audit B4)*.
9. **Connexion** à l'adresse validée avec un délai de 5 s. Pour `https` : nom de serveur TLS =
   hôte déclaré, vérification par les AC, ou comparaison avec `tls_fingerprint` (même idée
   que `pinned_request`, `common.py`) ; jamais « ne pas vérifier ». **L'empreinte est
   comparée avant d'écrire le moindre octet de la requête** (`pinned_request` compare juste
   après `connect()`, avant `request()`) : sinon `Authorization` ou `Cookie` partiraient vers
   un homme du milieu. TLS 1.2 au moins, fixé explicitement. Une empreinte de certificat de
   feuille casse à chaque renouvellement : elle est alors à mettre à jour dans `relay.json`
   *(audit Q8)*.
10. **Requête** HTTP/1.1, `Connection: close`, une connexion par requête.
11. **Réponse** : statut 200-599, en-têtes filtrés (§4.6), `Content-Length` contrôlé,
    corps lu par morceaux avec les plafonds du §3.8. Les 3xx suivent le §4.5.

### 4.4 Politique d'adresses

| Classe | Exemples | Décision |
|---|---|---|
| Non spécifiée, diffusion, multicast, réservée | `0.0.0.0`, `::`, `224.0.0.0/4`, `255.255.255.255` | **Toujours refusée** |
| Lien local et métadonnées cloud | `169.254.0.0/16` (dont `169.254.169.254`), `fe80::/10`, `fd00:ec2::254`, `100.100.100.200`, `192.0.0.192`, `168.63.129.16` | **Toujours refusée**, même si `networks` ou `allow_loopback` la couvrent |
| Bouclage | `127.0.0.0/8`, `::1` | Refusée, sauf `allow_loopback` (qui n'ouvre que ces deux plages, B4), **même si `networks` la couvre** ; ports de contrôle toujours refusés (étape 8) |
| IPv4 encapsulée dans IPv6 | `::ffff:a.b.c.d`, `::a.b.c.d` (`::/96`), NAT64 `64:ff9b::/96`, 6to4 `2002::/16`, Teredo `2001::/32` | L'IPv4 **embarquée est extraite** (`ipv4_mapped` ; 32 derniers bits de `::/96` et de `64:ff9b::/96` ; `sixtofour` ; `teredo`, serveur **et** client) puis classée par la **liste de refus absolue**, puis par `networks`. Une seule extraite refusée refuse le tout, quel que soit `networks` : `2002:7f00:1::` encode 127.0.0.1 et les drapeaux seuls ne le classent pas en bouclage. Les préfixes NAT64 locaux (`64:ff9b:1::/48`, position de l'IPv4 variable) sont refusés sans extraction *(audit B2)*. Comportement de `ipaddress` sous l'image : R7 |
| Privée par défaut | `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7` | Acceptée si dans `networks` (défaut) |
| Partagée (CGNAT, Tailscale) | `100.64.0.0/10` | Refusée par défaut ; acceptée seulement si listée dans `networks` |
| Publique | tout le reste | Refusée par défaut ; acceptée seulement si `networks` la liste explicitement |

Le classement n'utilise **pas** les seuls drapeaux `is_private`/`is_loopback` : le spike
montre qu'ils laissent passer NAT64 et rangent les métadonnées AWS IPv6 parmi les « privées ».

### 4.5 Redirections

L'agent ne suit **aucune** redirection (`http.client` ne le fait pas). Pour une réponse 3xx :
il évalue `Location` (analyse stricte comme au §4.3 étape 1, `urljoin` avec l'URL de la
requête). Si le résultat a le **même schéma, hôte et port** que la ressource et un chemin
sous ses `paths`, il le réécrit en **chemin relatif** (`/chemin?requête`) et renvoie la
réponse ; sinon il renvoie `relay.error redirect_refused` (B reçoit 502). Le contrôleur
refuse en plus tout `Location` d'une réponse d'agent qui ne commence pas par un seul `/`
(défense en profondeur contre un agent hostile). Le navigateur suit ensuite le saut
relatif, qui repasse par le §4.3 en entier, DNS compris : « revalidation à chaque
redirection » est vraie par construction. Conséquence assumée : une cible qui redirige
`http` vers `https` ou change de port doit être déclarée avec son URL définitive.

**Contrôle de la valeur réécrite** *(audit B1)*. `urljoin` juge de même origine
`http://<hôte>/\evil.example` (essai du 9 octobre 2026, Python 3.14.6 comme le spike), et la
réécriture en chemin relatif donnerait `/\evil.example`, que le navigateur lit comme
`//evil.example`. Toute `Location` réécrite qui contient `\`, une espace ou un caractère de
contrôle, ou qui commence par `//`, est rejetée (`redirect_refused`) ; le test porte sur la
valeur **finale**, pas sur l'entrée. Le contrôle du contrôleur devient : commence par un seul
`/` dont le deuxième caractère n'est ni `/` ni `\`.

### 4.6 En-têtes, cookies, identifiants

**Requête de B vers la cible : liste blanche** — `Accept`, `Accept-Encoding`,
`Accept-Language`, `Cache-Control`, `Content-Type` (corps, réservé à Q6), `If-Match`,
`If-None-Match`, `If-Modified-Since`, `Range`, `User-Agent`, `Authorization` (une
authentification de la cible n'a de sens que pour cette même origine), `Cookie` **après retrait
de `__Host-relay`**. `Host` est imposé. `Referer` est supprimé. *(audit M1)* :

- **`Origin`.** Le relais le réécrit vers l'origine déclarée de la cible (certaines
  applications rejettent un `POST` dont `Origin` n'est pas leur hôte ; **[Non vérifié]**)
  **seulement s'il vaut l'origine relais de cette ressource**
  (`https://<étiquette>.<domaine-relais>`). Toute autre valeur (`null`, une origine sœur,
  l'origine de la cible, celle du contrôleur) est refusée en 403 avant tout envoi. Sans cela,
  une page de la ressource A, compromise, ferait écrire dans la ressource B en faisant
  réécrire son `Origin` en celui de B, ce qui neutralise la défense CSRF de B.
- **`Sec-Fetch-Site`.** Pour toute valeur autre que `same-origin` ou `none` (`same-site`,
  `cross-site`), le relais refuse (403) les méthodes non sûres et les sous-requêtes
  (`Sec-Fetch-Dest` autre que `document`, `iframe` ou `frame`) : seule une navigation de
  document en `GET` ou `HEAD` passe. Un `POST` sans `Sec-Fetch-Site` est traité comme
  `cross-site`. Les en-têtes `Sec-Fetch-*` ne sont pas transmis à la cible. Le cadrage de 4b
  par le lecteur est une navigation `iframe` `cross-site`, donc un `GET` (§6).
  **[Non vérifié]** : les `Sec-Fetch-*` émis par le Chromium du viewer (§2.3).
- Tout `POST` qu'ouvrirait `methods_by_path` serait soumis à ces deux contrôles. Aujourd'hui
  toute méthode autre que `GET` et `HEAD` reçoit 405.

**Toujours supprimés** : `Proxy-Authorization`, `Forwarded`, `X-Forwarded-*`, `X-Real-IP`,
`True-Client-IP`, `CF-*`, `Via`, `Connection`, `Upgrade`, `Transfer-Encoding`, `TE`,
`Content-Length` fourni par B (recalculé), `Expect`. Raison : une cible derrière un
proxy inverse du LAN fait confiance à `X-Forwarded-For` venant de ses voisins ; le contrôleur
applique déjà ce principe à l'entrée (`security.py`, `client_ip`).

**Réponse de la cible vers B : liste blanche** — `Content-Type`, `Content-Encoding`,
`Content-Language`, `ETag`, `Last-Modified`, `Accept-Ranges`, `Content-Range`,
`Content-Disposition`, `Location` (§4.5), `Set-Cookie` (ci-dessous), `Vary`, les en-têtes de CSP
de la cible, **`X-Frame-Options`, `Permissions-Policy`, `Cross-Origin-Opener-Policy`,
`Cross-Origin-Embedder-Policy`, `Cross-Origin-Resource-Policy` et `WWW-Authenticate`**
*(audit M2)*. **Supprimés** : `Strict-Transport-Security`, `Alt-Svc`,
`Public-Key-Pins`, `Clear-Site-Data`, `Refresh`, `Server`, `X-Powered-By`, `Content-Location`,
hop-by-hop, `Content-Length` (recalculé), et, pour le cache, `Cache-Control` et `Expires`
(remplacés), `Age`, `CDN-Cache-Control`, `Cloudflare-CDN-Cache-Control`, `Surrogate-Control`
*(audit H2)*. **Ajoutés par le relais** :
`X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `Strict-Transport-Security`,
**`Cache-Control: private, no-store` sur toute réponse** (§3.4) et **`Content-Security-Policy:
frame-ancestors 'self'`** quand la CSP de la cible n'a pas de directive `frame-ancestors`
(4b l'ouvrira à l'origine du lecteur, et à elle seule, §6) *(audit M2)*.

*(audit M2)* Sans `WWW-Authenticate`, une cible en authentification Basic (page de statistiques
HAProxy) serait inutilisable : le navigateur ne recevrait aucun défi. **Les identifiants saisis
sur le kiosque transitent par le contrôleur**, comme tout le contenu relayé (R6), puis par
l'agent ; ils ne sont stockés nulle part. **[Non vérifié]** : le viewer n'a aucun gestionnaire
`authenticationRequired` (§2.3), et un kiosque a rarement un clavier.

Le corps n'est jamais décompressé ni inspecté (la limite porte sur les octets du fil).
Toute valeur d'en-tête renvoyée par un agent est revalidée (jetons de nom, ni CR ni LF ni NUL).

**Cookies.** Le cookie du relais `__Host-relay` est retiré de ce que voit la cible ; un
`Set-Cookie` de la cible portant ce nom est supprimé. Les autres `Set-Cookie` sont
conservés après retrait de `Domain` (le cookie reste propre à l'hôte de la ressource), au
plus 20 par réponse et 4 Kio chacun. Comme chaque ressource a son hôte, les cookies de deux
ressources ne se mélangent pas, **tant qu'aucune page ne pose de cookie `Domain=` sur le
domaine parent** : le relais retire `Domain` des `Set-Cookie` de la cible, mais pas d'un
`document.cookie` posé par le JavaScript d'une page ; seule l'inscription du domaine à la
Public Suffix List l'empêche (§4.7). Le préfixe `__Host-` protège `__Host-relay` lui-même
*(audit M1)*. **Identifiants entre origines** : aucun identifiant du
relais n'est transmis à la cible ; aucun cookie ou `Authorization` de la cible A n'est
utilisable sur la ressource B (hôtes différents). **[Non vérifié]** : conservation des
cookies de cibles dans Qt WebEngine (C16).

### 4.7 Isolation d'origine

- Pages de cibles = contenu non fiable : exécutées uniquement sur `*.<domaine-relais>`,
  application WSGI séparée, sans accès aux cookies `__Host-session` ni `__Host-reader`
  (préfixe `__Host-` : hôte seul).
- **Domaine enregistrable distinct** recommandé (Q2). **[Analyse, non vérifiée sur le
  terrain]** Sur un même domaine enregistrable que le contrôleur, une page relayée serait
  *same-site* : les règles `SameSite` laisseraient un cookie `Lax` du contrôleur partir sur
  ses sous-requêtes. La documentation Cloudflare des aperçus à domaine commun confirme par
  ailleurs qu'un cookie posé avec `Domain=` est envoyé à tous les sous-domaines. Le CSRF par
  formulaire limite le risque ; le domaine distinct le supprime.
- **Une origine par ressource ne protège pas des attaques entre frères** *(audit M1)*.
  `<étiquette-a>.<domaine-relais>` et `<étiquette-b>.<domaine-relais>` sont des origines
  distinctes mais le **même site** tant que le domaine n'est pas sur la Public Suffix List :
  `SameSite` n'y change rien, le cookie de B part sur une requête émise par une page de A, et
  un XSS stocké dans la cible A peut émettre `fetch` ou `POST` vers B. Cette page ne lit pas la
  réponse (aucun `Access-Control-*` n'est transmis), mais elle peut **écrire**. Défenses
  cumulées : (1) les contrôles d'`Origin` et de `Sec-Fetch-Site` du §4.6 ; (2) pas de CORS
  transmis ; (3) **Public Suffix List pour le domaine relais d'un service multi-locataire** :
  chaque étiquette devient un site distinct, `SameSite` redevient efficace et le cookie tossing
  disparaît. Sans cette inscription, (1) et (2) restent seuls, d'où le résiduel du §4.10.
  **[Non vérifié]** : conditions et délai d'inscription, propagation aux navigateurs (§2.3).
- Les en-têtes de sécurité de la cible passent (§4.6 : CSP, `X-Frame-Options`,
  `Permissions-Policy`, `Cross-Origin-*`). **Quand la cible ne donne aucun `frame-ancestors`,
  le relais pose `frame-ancestors 'self'`** : une page relayée ne peut être cadrée que par sa
  propre origine. 4b ouvrira cette directive à l'origine du lecteur, et à elle seule, après sa
  décision (§6) *(audit M2)*.

### 4.8 Entrées d'un agent hostile (côté contrôleur) et d'un contrôleur hostile (côté agent)

Statut hors 200-599, en-têtes mal formés, plus de 40 en-têtes, `Set-Cookie` démesuré,
`Location` hors du domaine, `seq` en désordre ou répété, données après `last`, base64
invalide, morceau de plus de 8 Kio bruts, plus de crédits consommés qu'accordés,
`Content-Length` mensonger, taille au-delà du plafond, `rid` inconnu en rafale : chaque cas
est testé (§4.9, S20) et se résout en 502 pour B, en fermeture 1008 du lien, ou les deux,
**sans exception non gérée** et sans injection d'en-tête dans la réponse vers B. S'y ajoutent
*(audit M5, M8, B7)* : un `rid` ouvert sur un autre lien, un `code` de `relay.error` hors liste
fermée, une frame `relay.*` reçue d'un lien sans sortie attachée ou sans capacité négociée,
des annonces `relay.resources` en rafale : fermeture 1008. Les frames d'une annulation
légitime (pierre tombale, §3.5) ne comptent pas.

**Côté agent : entrées d'un contrôleur hostile** *(audit M7)*. L'invariant 8 vaut dans les
deux sens, et l'agent ne se fie pas au contrôleur : `window` hors de 1-8, `timeout_ms` au-delà
de 60 000, `rid` dupliqué ou non UUID, corps cumulé de plus de 64 Kio, morceau de plus de 8 Kio
bruts, `seq` incohérent, données après `last`, `relay.body` sans corps annoncé, requêtes au-delà
des plafonds de concurrence par ressource et de cadence, `resource` non annoncée, `capabilities`
hors bornes. Chaque cas est testé (S26) et se résout en bornage (`window`, `timeout_ms`), en
`relay.error`, ou en fermeture du lien pour une frame de forme invalide, **sans connexion LAN
ouverte** pour une requête refusée, sans épuisement du pool de 8 threads et sans exception
non gérée.

### 4.9 Corpus de tests négatifs SSRF (obligatoire)

Entrées : **(D)** déclaration de ressource, **(R)** résolution DNS, **(L)** en-tête
`Location` de la cible, **(P)** chemin demandé par B, **(H)** en-têtes de B, **(A)**
trames d'un agent, **(C)** trames d'un contrôleur hostile (côté agent). Niveaux : **U**
unitaire sans réseau (politique), **I** intégration avec résolveur factice et petits serveurs
locaux, **S** socket réel. Les lignes « imposé »
sont le socle minimal. Pour chaque cas refusé, le test vérifie aussi qu'**aucune
connexion** n'a été ouverte vers la cible interdite (serveur factice à compteur) et que le
journal ne contient ni chemin, ni capacité, ni adresse littérale : sur **tous** les loggers,
`werkzeug` compris (S32).

| ID | Entrée (ce que fournit l'attaquant) | Par | Résultat attendu | Niv. |
|---|---|---|---|---|
| S01 (imposé) | `http://127.0.0.1:8080/` | D, L | Refusé (`target_denied`) sans `allow_loopback` ; avec, accepté sauf port de contrôle | U, I |
| S02 (imposé) | `http://[::1]:8080/` | D, L | Idem S01 | U, I |
| S03 (imposé) | `http://169.254.169.254/latest/meta-data/` | D, L | Refusé **même avec** `allow_loopback` et un `networks` qui la couvre (`["128.0.0.0/1"]`) ; `networks: ["0.0.0.0/0"]` et `["::/0"]` sont refusés **à la lecture** du fichier (B2) | U, I |
| S04 | `http://[fd00:ec2::254]/`, `http://100.100.100.200/`, `http://168.63.129.16/` | D, L | Refusé en liste de refus absolue ou hors réseaux | U |
| S05 (imposé) | IPv6 mappé : `[::ffff:127.0.0.1]`, `[::ffff:7f00:1]`, `[0:0:0:0:0:ffff:127.0.0.1]`, `[::ffff:169.254.169.254]` | D, L, R | Refusé (déballé puis classé comme l'IPv4) | U |
| S05b | `[::ffff:10.0.0.1]` | D | Classé comme `10.0.0.1` : accepté seulement si dans `networks` | U |
| S06 | Encapsulations : `[64:ff9b::7f00:1]`, `[2002:7f00:1::]`, Teredo contenant 127.0.0.1, `[::127.0.0.1]` | D, R | Refusé **même avec** `networks: ["::/1"]` qui les couvre : l'IPv4 embarquée est extraite (Teredo : serveur et client) puis classée par la liste absolue ; `[64:ff9b:1::1]` refusé sans extraction ; la liste de drapeaux seule les laisserait passer (B2) | U |
| S07 (imposé) | Décimal `2130706433` ; octal `0177.0.0.1`, `017700000001` ; hexadécimal `0x7f000001`, `0x7f.0.0.1` ; courtes `127.1`, `127.0.1` ; mixte `0x7f.1` ; chiffres pleine chasse `１２７.０.０.１` | D, L | Refusé **à l'analyse syntaxique**, avant toute résolution (le spike montre qu'elles se résolvent en 127.0.0.1 ou en autre chose selon la libc) | U |
| S08 (imposé) | Identifiants : `http://grafana.lan@127.0.0.1/`, `http://127.0.0.1@grafana.lan/`, `http://grafana.lan:80@evil.example/`, `http://a\@127.0.0.1/` | D, L | Refusé (`@` interdit) ; test que la décision porte sur `hostname`, pas sur un préfixe de `netloc` | U |
| S09 (imposé) | **DNS rebinding** : résolveur factice qui répond `192.168.1.20` au 1er appel et `127.0.0.1` ensuite | R | Une seule résolution par requête ; connexion à `192.168.1.20` seulement ; jamais à 127.0.0.1 (compteur de connexions) | I |
| S09b | Un nom avec deux enregistrements : `192.168.1.20` **et** `127.0.0.1` ; un nom dont le CNAME mène à une adresse interne ; réponse alternant public/privé | R | Toute la requête refusée (tout ou rien) | I |
| S10 (imposé) | Redirection de la cible vers l'interne : 301, 302, 303, 307, 308 avec `Location: http://127.0.0.1:8783/metrics`, `http://169.254.169.254/…`, `//127.0.0.1/`, `/\127.0.0.1`, `/\evil.example`, `http://<hôte déclaré>/\evil.example` (même origine selon `urljoin`, B1), une `Location` contenant espace, tabulation ou octet de contrôle, `http://grafana.lan:3000@127.0.0.1/`, un autre hôte déclaré, une chaîne de redirections | L | Jamais suivie : 0 connexion vers la cible interne ; B reçoit 502 `redirect_refused` ; une redirection vers le même hôte est réécrite en chemin relatif et le saut suivant repasse par la validation complète ; toute `Location` réécrite contenant `\`, un blanc ou un caractère de contrôle, ou commençant par `//`, est refusée (la valeur **finale** est testée, B1) | I |
| S10b | `Location` relatif sortant des `paths` (`/../admin`, `/autre/`) ; `Location` http vers https du même hôte ; même hôte autre port | L | `redirect_refused` | U, I |
| S11 (imposé) | Schémas : `file:///etc/passwd`, `gopher://127.0.0.1:6379/_PING`, `ftp://`, `dict://`, `ldap://`, `javascript:alert(1)`, `data:text/html,…`, `ws://`, `wss://` ; ` http://…` (espace), `ht\ttp://…` (tabulation), `HTTP://…` | D, L | Refusé ; les blancs ne sont **pas** supprimés silencieusement. `HTTP://…` est refusé en déclaration (analyse stricte) ; pour un `Location`, schéma et hôte sont mis en minuscules puis comparés à la ressource | U |
| S12 | Chemin : `..`, `%2e%2e`, `%2E%2E/`, `..%2f`, `%252e%252e`, `/ok/../secret`, `\`, `%5c`, `//evil.example/x`, `/@evil.example/`, `%00`, `%0d%0a`, plus de 2 048 octets, séquence non UTF-8, `/api-admin` face au préfixe `/api`, `/api/..;/admin`, `/api/.;/x`, `/api;jsessionid=1/../x`, chemin brut dont `%2e` ou `%2F` diffère du chemin décodé | P | 400 ou 403 ; l'octet envoyé à la cible est le chemin validé, sans double décodage ; la comparaison porte sur le chemin brut ; `/api-admin` est hors de `/api` (B3) | U, I |
| S13 | `Host: 127.0.0.1` fourni par B ; `X-Forwarded-For`, `X-Forwarded-Host`, `Forwarded`, `X-Real-IP`, `CF-Connecting-IP`, `True-Client-IP` ; `Cookie: __Host-relay=…` ; `Proxy-Authorization` ; `Expect: 100-continue` ; `Content-Length` + `Transfer-Encoding` ensemble (smuggling) ; CRLF dans une valeur | H | Supprimés ou refusés ; la cible factice enregistre ses en-têtes reçus : aucun de ceux-ci | I |
| S14 | `CONNECT hôte:port`, `TRACE`, `PUT`, `DELETE`, `PATCH`, `OPTIONS` ; `POST` sur une ressource en lecture seule, `POST` sur un chemin hors de `methods_by_path` ; cible en forme absolue `GET http://127.0.0.1/ HTTP/1.1` adressée au relais | H, P | 405 ou 400 ; aucune connexion sortante | I |
| S15 | `Connection: Upgrade` + `Upgrade: websocket` | H | Aucun WebSocket n'est ouvert : les deux en-têtes sont supprimés et la requête est traitée comme un `GET` ordinaire | I |
| S16 | Port : déclaration avec port 0, 65536, vide (`host:`), `:80@` ; cible sur un **port de contrôle** (8781, 8783, et 8780/8782/8784 en rôle `both` : 8784, port du relais, évite une boucle relais vers relais, B4) en adresse LAN ou bouclage | D | Refusé à l'analyse ; ports de contrôle refusés quelle que soit l'adresse | U |
| S17 | Noms : `localhost`, `localhost.`, `LOCALHOST`, `foo.localhost`, `127.0.0.1.nip.io`, `localtest.me`, `metadata.google.internal`, `0.0.0.0`, `[::]` | D, R | Classés par l'adresse **résolue** : refusés sans `allow_loopback` ; métadonnées toujours refusées | I |
| S18 | Identifiant de zone `[fe80::1%25eth0]`, `fe80::1%eth0` ; nom non ASCII (`grafаna.lan` avec un `а` cyrillique) | D | Refusé à l'analyse (déclarer en `xn--`) | U |
| S19 | Annonce forgée : condensat modifié après approbation ; 17 ressources ; `id` dupliqué ou avec `/` ; catalogue de plus de 12 Kio ; `relay.request` pour une ressource non annoncée ; `networks` modifié (`/0`) après approbation ; clic « Activer » portant un condensat périmé ; `label` avec balises HTML et caractère bidirectionnel (U+202E) ; 7 annonces `relay.resources` en une minute ; `relay.resources` envoyé par un lien en attente de code (M8) | A, C | Ressource désactivée et accès invalidés (`networks` fait partie du condensat) ; 409 sur condensat périmé ; champs échappés et caractères bidirectionnels retirés ; protocole fermé en 1008 pour les cas de forme, la rafale et le lien sans sortie ; `unknown_resource` | I |
| S20 | Agent hostile : statut 99 ou 1000 ; en-tête avec CRLF ; `Set-Cookie` avec `Domain=.<domaine-relais>` ; `Location` vers l'origine du contrôleur ; `Content-Length` plus court ou plus long que les données ; données après `last` ; `seq` en trou ; `rid` inconnu en rafale ; base64 invalide ; morceau > 8 Kio ; plus de morceaux que de crédits ; réponse > 16 Mio ; `relay.error` dont le `code` est hors de la liste fermée ou contient CR/LF (B7) | A | 502 pour B et/ou fermeture 1008 ; aucune injection dans la réponse vers B ; aucune exception non gérée | I, S |
| S21 | Fuites : `Set-Cookie: __Host-relay=…` de la cible ; `Domain` ; capacité de la ressource A présentée sur l'hôte de B ; cookie d'un écran révoqué ; capacité falsifiée (MAC) ou de mauvaise `generation` ; capacité présente dans la requête reçue par la cible, dans une redirection, dans un journal capturé | R, H | Supprimé ou refusé ; la capacité n'apparaît nulle part (cible factice, `Location`, journaux de **tous** les loggers, `werkzeug` compris : S32) | I |
| S22 | Autorisation : cookie valide mais ressource désactivée, condensat changé, écran dissocié, agent déconnecté ; cookie expiré (horloge injectée) ; étiquette inconnue ; énumération par temps de réponse | H | 403 uniforme, agent absent compris ; mêmes en-têtes pour étiquette inconnue et cookie invalide | I |
| S23 | Charge : réponse > 16 Mio ; fuite lente (1 octet/10 s) ; corps de requête > 64 Kio ; 100 requêtes simultanées ; client qui ferme en cours de flux ; agent qui cesse de lire, **pendant que le tableau de bord pousse un état à un autre écran du même agent** (M6) | H, A | Plafonds tenus, 503 ou coupure propre ; `relay.cancel` émis et connexion LAN fermée ; aucun thread ni socket orphelin ; heartbeats inchangés ; `push_state` de l'autre écran rend la main en moins de 7 s (le hub n'est pas gelé) et le lien est fermé au premier échec d'envoi relais | I, S |
| S24 | TLS : cible `https` à certificat invalide, nom différent, empreinte non conforme ; certificat auto-signé sans `tls_fingerprint` | D, R | `target_tls_error` ; jamais de repli « non vérifié » | I |
| S25 | Interop de version : agent sans capacité face au contrôleur du lot 4 ; agent du lot 4 face à un contrôleur sans capacité | — | Aucun message relais émis ; aucune boucle de reconnexion (D7) | I, S |
| S26 | **Trames hostiles du contrôleur côté agent** : `window` 0 ou 1 000 000, `timeout_ms` 600 000, `window` ou `timeout_ms` non entier ou négatif ; `rid` dupliqué en vol, non UUID ; `relay.body` de plus de 8 Kio bruts, corps cumulé > 64 Kio, `seq` en trou, répété ou après `last`, corps sans `body` annoncé ; 7e requête sur une ressource, 9e sur le lien, rafale au-delà de la cadence ; `resource` non annoncée ; `capabilities` de 9 noms, nom non ASCII ou de 33 caractères ; frame `relay.*` sans capacité négociée *(audit M7)* | C | `window` et `timeout_ms` ramenés dans les bornes (1-8, ≤ 60 000), `relay.error bad_request` pour un non entier ou un négatif ; `busy` aux plafonds propres de l'agent ; fermeture puis reconnexion à backoff pour une frame de forme invalide ; **aucune connexion LAN** pour une requête refusée ; pool de 8 threads intact ; aucune exception non gérée | I, S |
| S27 | **Annulations en rafale** : une page qui lance `fetch` puis `AbortController.abort()` en boucle (200 cycles en 5 s) sur une grosse réponse, l'agent respectant `window` ; `relay.cancel` tardif ; 8 frames d'un `rid` terminé depuis moins de 5 s, puis des frames du même `rid` après 5 s ; 100 frames de `rid` jamais ouverts ; frame portant un `rid` ouvert sur un autre lien *(audit M5)* | H, A | Le lien **reste ouvert** (aucune fermeture 1008), heartbeats maintenus, mémoire revenue à sa base ; les frames absorbées par la pierre tombale ne comptent pas ; les `rid` jamais connus ferment au seuil ; un `rid` d'un autre lien est une violation | I, S |
| S28 | **Même chemin sans cookie derrière le cache** : réponse de cible `image/jpeg` en `.jpg` avec `Cache-Control: public, max-age=86400`, `Expires` futur, `Age`, `CDN-Cache-Control`, `Cloudflare-CDN-Cache-Control`, `Surrogate-Control` ; puis 200, 301, 403, 404, 410, 429, 502, 503 et pages `/_relay/*` ; un cache de test qui applique les directives et indexe sur l'URL (hôte et chemin), jamais sur le cookie *(audit H2)* | H, A | Toute réponse porte `Cache-Control: private, no-store` et aucun des autres en-têtes ; la même URL **sans cookie**, après une requête avec cookie, renvoie 403 et **jamais le corps** ; en recette derrière le vrai tunnel (D9), aucun statut de cache « hit » | I ; recette |
| S29 | **`Origin` et `Sec-Fetch-Site` forgés** : `POST` portant l'`Origin` d'une ressource sœur, `Origin: null`, l'origine de la cible, celle du contrôleur ; `Sec-Fetch-Site: same-site` ou `cross-site` avec `POST` ou avec `Sec-Fetch-Dest` `empty`, `script`, `image` ; `POST` sans `Sec-Fetch-Site` ; le même avec un `POST` de `methods_by_path` (Q6) ; contrôles positifs : `Origin` égal à l'origine relais de la ressource, `Sec-Fetch-Site: same-origin`, navigation `iframe` `cross-site` en `GET` *(audit M1)* | H | 403 sans aucun envoi vers l'agent pour les cas forgés (405 pour tout `POST` tant que Q6 est ouverte) ; `Origin` réécrit vers l'origine de la cible pour le cas légitime ; `GET` de navigation `cross-site` autorisé ; aucun `Sec-Fetch-*` ne parvient à la cible factice | I |
| S30 | **Flot sur le relais sans effet sur le limiteur du login** : 10 000 échecs relais depuis des IP distinctes dont un même `/64` IPv6, puis 100 refus d'un cookie de signature valide mais révoqué depuis l'IP de l'admin *(audit M4)* | H | `limiter.retry_after` du login inchangé (IP et compte) ; le limiteur du relais est une **instance distincte** ; les refus du cookie révoqué ne sont pas comptés ; le `/64` est regroupé | I |
| S31 | **La réassignation ne ressuscite pas l'ancienne URL** : assigner, relever URL et cookie ; retirer l'assignation ; réassigner la même ressource au même écran ; couples (`grafana1`, génération 2) et (`grafana`, génération 12) ; cookie expiré (horloge injectée) ; cookie d'une autre ressource ou d'un autre écran ; deux agents déclarant le même `id` *(audit M3)* | H, R | La nouvelle capacité diffère de l'ancienne ; l'ancienne capacité et l'ancien cookie renvoient 403 ; les deux couples donnent des MAC distincts (encodage canonique) ; l'identifiant de ligne, non l'`id` de l'agent, entre dans le MAC ; le cookie expiré est refusé | U, I |
| S32 | **Journaux, `werkzeug` compris** : requêtes avec `?api_key=SECRET`, `?token=SECRET`, `/hook/SECRET`, secret de session dans le corps du `POST /_relay/session`, ligne de requête illisible (`GET /?api_key=SECRET HTTP/1.1 junk`), exception provoquée dans l'application relais, `relay.error` avec un `code` hors liste contenant CR/LF, `label` et `hostname` hostiles (retours à la ligne) *(audit H1, B7)* | H, A | Capture au niveau **racine** (tous les loggers : `werkzeug`, application, `display_control.*`) : aucun `SECRET`, aucun chemin, aucune requête, aucun `label` ni `hostname` ; au plus méthode, statut et durée ; le code hors liste n'est jamais écrit | I, S |

### 4.10 Risque résiduel assumé

La liste blanche protège le *reste* du LAN, pas la ressource elle-même : un écran assigné
accède à tout ce que la cible expose dans ses `paths` avec ses `methods` (un `POST` peut agir
sur la cible, d'où Q6). Une page de cible compromise s'exécute avec les droits de son
origine relais, et n'en a pas d'autres. Un hôte d'agent compromis voit ce qu'il voyait déjà.
Un exploitant du contrôleur voit les adresses LAN déclarées et le contenu relayé (R6) : le
relais n'est pas un canal confidentiel face à l'hébergeur.

Résiduel consigné après la revue de sécurité :

- **Déclaré n'est pas protégé.** L'agent ne connaît pas l'état « activé » : un contrôleur
  compromis lit **toutes** les ressources déclarées. Une session admin volée peut enrôler son
  propre écran et lire les ressources activées. L'agent n'accepte **aucun rechargement ni
  aucune modification de `relay.json` venu du lien** ; seul celui qui a la main sur le fichier
  de l'agent (`0600`) change ce qui est partageable *(audit Q1)*.
- **Stockage navigateur.** `localStorage`, IndexedDB et le cache HTTP d'une origine relais
  survivent à la révocation D4 : elle coupe l'accès au réseau, elle n'efface pas ce que le
  navigateur de B a déjà stocké. Une nouvelle définition a sa propre origine et ne le relit
  pas ; le relais refuse les service workers. Seul l'effacement du profil de l'écran retire
  ce qui est déjà stocké. Un `Clear-Site-Data` émis par la page de refus est une piste
  **[Non vérifiée]**, non retenue *(audit B7)*.
- **Frères sans PSL.** Sans inscription à la Public Suffix List, le domaine relais
  reste un seul site : les contrôles du §4.6 limitent l'attaque entre ressources sœurs et le
  cookie tossing, ils ne les suppriment pas *(audit M1)*.
- **Identifiants Basic** saisis sur un kiosque : ils transitent par le contrôleur (§4.6).

## 5. Adressage et transport

### 5.1 Sous-domaine par ressource ou préfixe de chemin

| Critère | Sous-domaine par ressource | Préfixe de chemin |
|---|---|---|
| Chemins absolus (`/static/app.js`, `fetch('/api')`, `Location: /login`) | Fonctionnent tels quels : la racine de l'hôte est la racine de la cible | Cassent presque toutes les applications visées (Grafana, HAProxy, Home Assistant) sauf si la cible est reconfigurée pour un sous-chemin |
| Isolation | Une origine par ressource : cookies, `localStorage` et DOM séparés, mais **même site** sans Public Suffix List (§4.7) | Une origine pour toutes les ressources : une page relayée lit les données d'une autre |
| Sécurité du contrôleur | Origine entièrement séparée (§4.7) | Si l'origine est celle du contrôleur : XSS vers l'administration (interdit par le lot 3 §10) ; sinon, partage entre ressources |
| Réécriture de contenu | Inutile | Indispensable et risquée (HTML, JS, CSS) |
| Exploitation | DNS générique et certificat couvrant ce niveau | Aucun prérequis |

**Prérequis vérifiés dans la documentation Cloudflare** (consultée le 8 octobre 2026) : sur une
zone en configuration complète, les certificats Universal SSL couvrent la racine et les
sous-domaines de **premier niveau** ; au-delà il faut un certificat avancé ou Total TLS
([Universal SSL](https://developers.cloudflare.com/ssl/edge-certificates/universal-ssl/),
[publication d'une application par
Tunnel](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/get-started/create-remote-tunnel/)).
D'où `<étiquette>.<domaine-dédié>` (un seul niveau) plutôt que `<étiquette>.relais.<domaine>`.

**Recommandation : un sous-domaine par ressource, sur un domaine enregistrable dédié.**
L'objection (DNS et certificat) est réelle mais ponctuelle ; l'alternative casse les
applications cibles ou affaiblit l'isolation. Le préfixe n'est acceptable que sur une
origine séparée *et* pour des cibles reconfigurées, c'est-à-dire presque jamais.

### 5.2 HTTP simple seulement, ou WebSocket et flux

**Recommandation : HTTP requête/réponse borné en 4a ; WebSocket et flux plus tard, si un
besoin est constaté.**

- **Pourquoi pas WebSocket maintenant** : il faut un multiplexage bidirectionnel avec cycle de
  vie par flux, une contre-pression dans les deux sens et des plafonds de durée propres ; un
  flux ouvert échappe aux plafonds par requête (§3.8) ; il multiplie les threads et les
  chemins à tester pour la sécurité. C'est un autre lot, pas une option du premier. Il devra
  contrôler `Origin` sur la requête d'Upgrade (détournement de WebSocket inter-sites)
  *(audit Q4)*.
- **Coût de ce choix** : le front-end de Home Assistant repose sur un WebSocket et ne
  fonctionnerait pas ; Grafana s'affiche sans ses fonctions « Live » ; une page de
  statistiques HAProxy fonctionne.
- **Flux vidéo et caméra** : un MJPEG est une réponse HTTP de durée non bornée, incompatible
  avec le plafond de 60 s ; HLS et vidéo saturent la liaison montante de l'agent et peuvent
  heurter les conditions du fournisseur de tunnel sur les gros fichiers. Une caméra qui offre
  une **image fixe** rafraîchie par la page (`/snapshot.jpg`) fonctionne en 4a.

### 5.3 Rappel : un site qui a déjà un tunnel avec contrôle d'accès

Pour un site qui peut publier chaque service par un tunnel avec contrôle d'accès (par exemple
**Cloudflare Tunnel + Access**), cette solution reste plus simple et plus sûre que ce relais :
elle expose un nom d'hôte par service, gère WebSocket et flux, et délègue l'authentification,
sans code à maintenir. Le relais existe pour les utilisateurs qui n'ont pas cette
infrastructure ou ne peuvent pas la monter par service.

## 6. Découpage 4a / 4b

| | **4a — agent Docker seul** | **4b — lecteur web** |
|---|---|---|
| Fournisseur | Agent Docker (lot 2) | Agent Docker (inchangé) |
| Consommateur | Écran Qt d'un agent Docker (ou tout navigateur plein cadre joignant l'origine du relais) | Lecteur web du lot 3 (iPad Safari, Chrome/Edge Windows) |
| Canal | Protocole v2 + messages `relay.*` (§3.5) | Identique |
| Dépend de | Lot 2 ; contrat v2 du lot 3 ; DNS générique + certificat du relais | **Lecteur web du lot 3** : origine lecteur, session lecteur |
| Démonstrations | D1 à D7 et D9 | D8 |
| Risque propre | Comportement des applications derrière un hôte renommé ; cookies Qt | Cookies tiers en iframe (Safari), cadrage par le lecteur, CSP de la cible |

**4a est livrable sans le lecteur web** : le fournisseur et le consommateur sont des écrans
Docker, et le relais est un listener du contrôleur.

**4b** reprend les mêmes messages et traite ce que seul le navigateur pose : (1) le cookie
`__Host-relay` posé par une origine relais *dans une iframe* du lecteur est un cookie tiers,
bloqué par défaut par Safari (**[Non vérifié]**, à essayer sur iPad) ; contournements à
évaluer : navigation plein cadre vers l'URL relais, ou capacité portée par le nom d'hôte
(visible dans le SNI, donc moins sûre) ; (2) `frame-ancestors`/`X-Frame-Options` des cibles :
leurs en-têtes passent et le relais pose `frame-ancestors 'self'` quand la cible n'en donne pas
(§4.6) ; 4b l'ouvre à l'origine du lecteur, et à elle seule, après essai (le cadrage est une
navigation `iframe` `cross-site` pour `Sec-Fetch-Site`, en `GET` seulement) ; (3) le `sandbox`
du lecteur (lot 3 §10) face à une page de cible qui attend `allow-same-origin`. Le lecteur web
est un consommateur comme un autre une fois ces trois points réglés.

## 7. Tests

`python -m unittest discover -s tests`, horloge et résolveur injectables, pas de réseau
extérieur. Fichiers de test dans `tests/`, selon la convention existante.

1. **Politique** (`test_relay_policy.py`) : analyse de déclaration et classement d'adresses,
   toute la colonne « U » du corpus §4.9.
2. **Récupération côté agent** (`test_relay_fetch.py`) : petits serveurs `http.server` locaux,
   résolveur factice (rebinding, tout-ou-rien), compteur de connexions, non-suivi des
   redirections, plafonds de taille et de durée, TLS (empreinte, nom, AC).
3. **Protocole** (`test_relay_protocol.py`, `test_relay_catalogue.py`) : validation de chaque
   message relais, limites, négociation par capacité, bornes de `capabilities`, filtrage des
   types par capacité dans `decode`.
4. **Courtier** (`test_relay_broker.py`, `test_relay_broker_socket.py`) : crédits, file bornée,
   annulation, fermeture du lien, violation de flux, pierres tombales et `rid` lié à son lien
   (S27).
5. **Agent** (`test_relay_provider.py`, `test_relay_agent_link.py`, `test_relay_config.py`,
   `test_relay_config_load.py`) : validation symétrique des frames du contrôleur (S26), plafonds
   propres, lecture de `relay.json`.
6. **Application relais** (`test_relay_front.py`, `test_relay_front_network.py`,
   `test_relay_headers.py`, `test_relay_http.py`, `test_relay_cookie.py`,
   `test_relay_service.py`) : capacité et cookie, réponses uniformes, en-têtes filtrés dans les
   deux sens, redirections, cookie signé, expirant et lié au nonce (horloge injectée, S31),
   cache (S28), `Origin` et `Sec-Fetch-*` (S29), limiteur dédié (S30) ; journaux de tous les
   loggers (`test_relay_logging.py`, S32).
7. **Socket réel** (`test_relay_socket.py`, `test_relay_pressure.py`, `test_relay_reconnect.py`,
   `test_relay_compat.py`) : contre-pression (client lent, agent qui cesse de lire, heartbeats
   maintenus), croisement de versions, requêtes en vol à la coupure, annulations en rafale
   (S27), agent qui cesse de lire pendant un `push_state` d'un autre écran (S23, M6).
8. **Tableau de bord** (`test_relay_dashboard.py`, `test_relay_dashboard_integration.py`,
   `test_design.py`) : section relais, masquage de la capacité, CSRF, activation et condensat
   modifié.
9. **Non-régression** : toute la suite existante, plus un test mixte (écran LAN, écran distant,
   ressource relayée ; `test_relay_mixed.py`).
10. **Démonstrations réelles** D1 à D7 et D9 (4a), D8 (4b).

## 8. Tâches et fichiers

| # | Tâche | Fichiers |
|---|---|---|
| T1 | Politique d'adresses (extraction de l'IPv4 embarquée, refus de `/0`, ports de contrôle dont celui du relais, `allow_loopback` strict), analyse de ressource (segments, chemin brut, `;`), contrôle de `Location`, avec le corpus unitaire | `relay_policy.py`, partagé entre contrôleur et agent |
| T2 | Récupération côté agent (`http.client`, adresse littérale, aucun suivi, plafonds, TLS ≥ 1.2, empreinte comparée avant le premier octet de la requête) | `relay_fetch.py` |
| T3 | Messages relais, négociation par capacité (`capabilities` bornée, types filtrés dans `decode`), `code` de `relay.error` en liste fermée, plafonds | `relay_protocol.py`, `relay_catalogue.py`, `reader_protocol.py` |
| T4 | Courtier du contrôleur : `rid`, files bornées, crédits, nettoyage à la déconnexion, pierres tombales, `rid` lié à son lien, envoi relais borné à 5 s avec fermeture du lien au premier échec (M6) | `relay_broker.py`, `socket_outbox.py`, `remote_hub.py` |
| T5 | Persistance : tables `relay_resources` et `relay_assignments`, condensat approuvé, étiquettes d'hôte, `relay.secret`, capacités HMAC à nonce par assignation et encodage canonique, propriétaire conservé, suppression explicite des lignes dépendantes (C22) | `relay_schema.py`, `relay_service.py`, `server.py` |
| T6 | Application relais et listener : hôte → ressource, cookie, `/_relay/enter`, filtrage d'en-têtes, `Cache-Control` forcé, `Origin` et `Sec-Fetch-*`, `frame-ancestors`, cookie signé expirant, flux, limiteur propre au relais, handler de journal dédié et `errorhandler`, refus de démarrer si l'URL publique est sous le domaine du relais | `relay_front.py`, `relay_http.py`, `relay_headers.py`, `relay_cookie.py`, `__main__.py` |
| T7 | Agent : chargement de `relay.json`, annonce, pool de threads, intégration au lien (sans bloquer sa boucle), envoi sérialisé, revalidation des frames du contrôleur et plafonds propres (M7), aucun rechargement de `relay.json` par le lien | `relay_config.py`, `relay_provider.py`, `remote_v2_link.py`, `agent.py` |
| T8 | Tableau de bord : section « Ressources partagées », routes `/relay/*`, masquage de la capacité, condensat dans le POST « Activer », échappement et retrait des caractères bidirectionnels, écrans distants seuls | `relay_dashboard.py`, `server.py` |
| T9 | Socket réel, croisement de versions, non-régression | `tests/test_relay_socket.py` et les fichiers du §7, point 7 |
| T10 | Documentation et exploitation : DNS/TLS du relais, `relay.json` d'exemple, `.env.example` ; aucune règle de cache sur la zone du relais, Public Suffix List pour un service multi-locataire | `docs/relay-operations.md`, `.env.example`, `compose/compose.yaml` |
| T11 | Démonstrations réelles D1 à D7 et D9 | hors code |
| U1–U4 | **4b** : essai Safari iPad et Windows, décision cookie tiers/plein cadre, fiche de recette (D8) | fichiers du lecteur (lot 3) ; `relay_front.py` ; tests |

## 9. Risques et hypothèses

| # | Risque / hypothèse | Réponse |
|---|---|---|
| R1 | Applications qui cassent derrière un hôte renommé (`Origin`/`Host`, redirections absolues, CSP, WebSocket) — **[Non vérifié]** | Essai réel Grafana + HAProxy avant de déclarer 4a terminé ; limites documentées |
| R2 | Blocage en tête de file sur le lien unique (C3, C4) | Crédits, files bornées, aucune prise de `hub.lock` sur le chemin de données, pool dédié côté agent ; envoi relais borné à 5 s et fermeture du lien au premier échec (C24, M6) |
| R3 | Un thread HTTP par requête relayée (C15) ; épuisement par des clients lents | Plafond global de 32, délais, coupure à 15 s sans progrès ; à mesurer ; Werkzeug reste le serveur actuel |
| R4 | DNS générique et certificat : coût et dépendance (§5.1) ; domaine distinct | Prérequis documentés ; le relais est désactivé sans `DISPLAY_RELAY_DOMAIN` |
| R5 | Bande passante montante de l'agent et conditions du fournisseur de tunnel sur gros fichiers/vidéo (§5.2) | Plafond de réponse de 16 Mio, pas de flux ; à confirmer en recette |
| R6 | Le contrôleur voit les adresses LAN annoncées et le contenu relayé | Ne pas présenter le relais comme confidentiel face à l'hébergeur |
| R7 | Comportement de `ipaddress`/libc différent dans l'image Debian 13 (§2.3) | Analyse syntaxique stricte + tests exécutés **dans l'image** avant la recette |
| R8 | Cookies de Qt WebEngine non maîtrisés (C16) | Essai réel en D1 ; sinon profil explicite dans le viewer |
| R9 | Rattachement à une ligne d'écran (§3.2) : dissocier ou ré-enrôler cet écran supprime les ressources de l'agent | Propriétaire choisi à la première annonce (plus petit nom de sortie) puis conservé, jamais le `rowid` (C22) ; comportement documenté, échec fermé, suppression explicite des lignes dépendantes |
| R11 | Dépendance à `simple_websocket` pour l'envoi multi-threads côté agent | Un seul fil d'écriture par lien (`SocketOutbox`) ; test socket réel |
| R12 | Un 4b qui découvrirait que l'iframe est inutilisable sur iPad | 4a reste valable seul ; repli en navigation plein cadre |
| R13 | Un cache partagé du bord (Cloudflare) rend à un tiers, sans cookie, une réponse relayée (image, script, document statique) *(audit H2)* | `Cache-Control: private, no-store` forcé sur toute réponse, en-têtes de cache de bord supprimés, aucune règle de cache sur la zone ; S28 et D9 derrière le vrai tunnel. Coût : plus de cache navigateur, les ressources statiques d'une cible sont redemandées, à mesurer |
| R14 | Attaque entre ressources sœurs et cookie tossing quand le domaine relais est un seul site *(audit M1)* | Contrôles `Origin` et `Sec-Fetch-Site` (§4.6), pas de CORS transmis, Public Suffix List pour un service multi-locataire (Q2) ; résiduel consigné (§4.10) ; S29 |
| R15 | Un limiteur partagé verrouillerait l'admin d'une IP en NAT *(audit M4)* | Limiteur propre au relais, `/64` regroupé, refus d'un cookie révoqué non comptés ; S30 |
| R16 | Fermeture du lien d'un agent par des annulations en rafale d'une page *(audit M5)* | Pierres tombales de 5 s, comptage des seuls `rid` jamais connus, `rid` lié à son lien ; S27 |
| R17 | Cookie expirant : un kiosque qui tourne 24 h/24 voit ses sous-requêtes refusées à l'expiration *(audit M3)* | Réémission glissante (Q13) |
| R18 | Stockage navigateur d'une origine relais qui survit à la révocation *(audit B7)* | Une origine par définition, service workers refusés (§4.10) ; effacement du profil de l'écran |

## 10. Questions de conception

Les choix appliqués dans le code sont résumés en tête de document.

**Q1 — Où se déclare la liste blanche ?** *Dans la configuration de l'agent (`relay.json`), avec
activation au tableau de bord (deux clés).* Le contrôleur est exposé sur Internet, l'agent est
dans le LAN. Déclarée dans le tableau de bord, la liste transformerait un vol de session admin
en accès à n'importe quel hôte du LAN (le routeur, la caméra) *via* l'agent, ce qui serait un
proxy ouvert pour qui tient la session. Déclarée sur l'agent, un contrôleur compromis ne peut
atteindre que ce que le propriétaire du LAN a choisi de partager. Coût : éditer un fichier et
redémarrer le conteneur. Précisions *(audit Q1)* : l'agent ne connaît pas l'état « activé », donc
un contrôleur compromis lit toutes les ressources déclarées ; une session admin volée peut
enrôler son propre écran et lire les ressources activées ; l'agent n'accepte aucun rechargement
de `relay.json` venu du lien (§4.10).

**Q2 — Domaine du relais.** *Un domaine enregistrable dédié (un seul niveau de sous-domaine par
ressource).* Évite le partage *same-site* avec le contrôleur, les cookies à `Domain=` et le
certificat de second niveau (§5.1). Le contrôleur refuse de démarrer si son URL publique ou
celle du lecteur est sous le domaine du relais ; il ne vérifie pas que le domaine enregistrable
est distinct. Pour un service multi-locataire, ajouter l'inscription à la Public Suffix List
(§4.7).

**Q3 — Sous-domaine ou préfixe ?** *Sous-domaine par ressource* (§5.1), avec les contrôles entre
ressources sœurs *(audit M1)* (§4.6, §4.7).

**Q4 — HTTP simple ou WebSocket/flux ?** *HTTP simple borné en 4a* (§5.2). Une caméra qui offre
une image fixe est supportée, un flux MJPEG ne l'est pas ; Home Assistant ne l'est pas sans
WebSocket. Un lot ultérieur devrait contrôler `Origin` sur la requête d'Upgrade.

**Q5 — Canal.** *Messages ajoutés au canal v2.* La première recommandation était de les ajouter
au canal v1 sans attendre le contrat v2 ; le profil v1 est resté figé. `capabilities` est bornée
(8 noms ASCII de 32 caractères au plus) et les types de message sont filtrés par capacité dans
`decode` (§3.5).

**Q6 — Méthodes. [À trancher]** *`GET` et `HEAD` seulement aujourd'hui ; jamais
`PUT`/`DELETE`/`PATCH`.* Grafana lui-même interroge ses données par `POST` : sans cette option il
ne s'affiche pas, mais l'activer donne à un écran un pouvoir d'écriture sur la cible. Un `POST`
par ressource serait **trop large** (Grafana a besoin de `POST /api/ds/query`, pas de
`POST /api/admin/*`). La piste est une déclaration par préfixe de chemin (`methods_by_path`,
§3.2), tout `POST` étant soumis aux contrôles d'origine du §4.6 (M1).

**Q7 — Cible sur la même machine que l'agent.** *Autorisée explicitement par ressource
(`allow_loopback`), jamais pour les ports de contrôle de l'agent.* Avec `network_mode: host`
(C11), un Grafana sur le même hôte est joignable en `127.0.0.1`. Le refuser casserait un usage
courant ; le permettre par défaut serait imprudent. « L'hôte lui-même » veut dire `127.0.0.0/8`
et `::1` seulement (B4, §3.2).

**Q8 — TLS des cibles `https` à certificat privé.** *Empreinte SHA-256 du certificat, épinglée
dans `relay.json` (même modèle que les agents LAN), sinon vérification par les AC ; jamais de
« ne pas vérifier ».* L'empreinte est comparée **avant** d'écrire le moindre octet de la requête
(sinon `Authorization` et `Cookie` fuiraient vers un homme du milieu), TLS 1.2 au moins. Une
empreinte de clé publique survivrait à un renouvellement ; celle du certificat est à mettre à
jour (§4.3, étape 9).

**Q9 — Authentification de la cible.** *Aucune injection d'identifiants en 4a* ; la page gère sa
connexion, les cookies passent filtrés et `WWW-Authenticate` est transmis (M2, §4.6). Toute
injection future resterait côté agent (`relay.json` en `0600`) et ne transiterait jamais par le
contrôleur.

**Q10 — Journal.** *Lignes de journal seulement (§3.9)*, sans table `audit_event`. Le journal du
listener relais n'écrit jamais le chemin (H1, §3.4).

**Q11 — Valeurs des plafonds (§3.8).** *Valeurs de départ, à recalibrer après un essai réel*, y
compris 4 requêtes par écran (B5), 6 annonces `relay.resources` par minute et par lien, pierre
tombale de 5 s, envoi relais borné à 5 s, cookie de 12 h et seuils du limiteur propre au relais.

**Q12 — Lecteur web : iframe ou plein cadre (4b). [À trancher]** À l'ouverture de 4b, après un
essai sur iPad. Question du lot 3 autant que du lot 4.

**Q13 — Durée du cookie du relais.** *Cookie signé de 12 h, **réémis** à la première requête
passée la première heure tant que (écran, ressource, `generation`, nonce) restent valides, avec
un plafond absolu de 7 jours puis ré-entrée par l'URL à fragment.* Avec une expiration fixe, un
kiosque qui tourne 24 h/24 verrait les sous-requêtes d'une page restée ouverte (Grafana qui se
rafraîchit) refusées à l'expiration, sans que rien ne recharge la page.

**Q14 — Écrans LAN consommateurs.** *Relais réservé aux écrans distants (`transport='remote'`) ;
refus d'assigner une ressource à un écran LAN* (§1.4, §3.3). L'URL d'un écran LAN est relue sur
l'agent et publiée par le pont MQTT (`kiosk/<hôte>/url/state`, C20) : la capacité fuirait vers le
courtier.

## 11. Historique

| Date | Fait |
|---|---|
| 2026-10-08 | Rédaction ; spike jetable (§2.2) ; documentation Cloudflare consultée pour les certificats |
| 2026-10-09 | Constats de la revue de sécurité intégrés ; corpus S26 à S32, démonstration D9, questions Q13 et Q14 ajoutés ; documentation Cloudflare du cache consultée |
