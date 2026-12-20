# Portage de Display Control vers Rust

La référence de développement est le dépôt public `TWTCloud/Display-Control` sur `main`. Les comparaisons partent de la révision Python `f54e45e98e44f1f244618ac9bf4c55cb340b1735` du 19 décembre 2026. La référence de migration est la source Python de `v0.8.3-beta1`, à la révision publique `f5b649e470021d58e3e82a3fc35201d091ab75fd`. Le lecteur navigateur conserve ses fichiers JavaScript sous `display_control/reader/`.

Le projet Cargo commence dans `rust/`. Il suit les versions de la pile de [status-page](https://github.com/TWTCloud/status-page/blob/main/Cargo.toml) avec Axum 0.8, Askama 0.16, rusqlite 0.43 avec l'API de sauvegarde, rustls 0.23 et Rust 1.95 au minimum. Le lot d'identité verrouille `one-auth` 0.2.0 avec ses fonctionnalités par défaut désactivées. Le `Cargo.lock` est versionné dès le premier lot Rust. Le serveur, l'agent et les commandes partagent les mêmes types de configuration, de protocole et de stockage là où leurs contrats se recouvrent.

## Ordre de livraison

Chaque ligne correspond à une PR vers `main`. Le processus Python reste le point d'entrée de l'image et des paquets jusqu'au lot 13. Pour les lots intermédiaires, le workflow exécute explicitement le binaire Rust sur les scénarios que le lot rend utilisables, et continue d'exécuter toute la référence Python.

| Lot | Périmètre | Preuve avant fusion |
| --- | --- | --- |
| 1 | Cette spec et la comparaison des moteurs de kiosque | Qualification Python du commit, relevés sous Xvfb et choix du moteur à intégrer. Documenter les contrôles de certificat à reprendre dans l'agent Rust. |
| 2 | Référence boîte noire sur le serveur et l'agent Python | Parcours HTTP, CLI, WebSocket, lecteur v2, agent, relais et MQTT sur des instances fictives. Conserver les captures et le générateur de fixture v0.8.3-beta1. |
| 3 | Socle Cargo, configuration, migration SQLite et restauration | Ouvrir la base historique, comparer son schéma et ses données, restaurer sa sauvegarde. Vérifier la réouverture et le refus propre d'une migration inconnue ou interrompue. |
| 4 | Comptes maison, sessions, sécurité et commandes | Rejouer création de compte, trois modes historiques de démarrage, CSRF, expiration, TOTP, codes de secours et révocation. Qualifier les premiers composants Askama. |
| 5 | Contrôleur, métriques, écrans et opérations LAN | Appairer, afficher, rafraîchir, éteindre et révoquer un agent Python depuis Rust. Comparer les captures du contrôleur et vérifier les en-têtes et réponses d'erreur. |
| 6 | Lecteur web | Rejouer le contrat v2, les parcours HTTP et WebSocket, l'interruption et la reprise HTTP. Charger les mêmes fichiers JavaScript dans les deux contrôleurs. |
| 7 | Relais | Vérifier le catalogue, les politiques et affectations, le cookie par origine, la transmission de la ressource et la révocation avec un fournisseur fictif. |
| 8 | Docker v2 et canal agent sortant | Tester négociation v1/v2, enrollement, reprise, acquittements, refus et repli avec agents Python et Rust dans les deux sens. |
| 9 | MQTT et intégration Home Assistant | Comparer sujets, QoS, publications retenues, commande et retrait de découverte avec un broker Mosquitto jetable. |
| 10 | E-mail | Jouer inscription, vérification, récupération, délais et modes TLS avec un SMTP de test. Vérifier les messages et liens reçus avec les mêmes scénarios. |
| 11 | Agent kiosque, sorties et alimentation | Intégrer Chromium piloté via le paquet Debian, retenu par William après le panel et les deux rotations. Qualifier les deux contrôleurs, les transitions et le lecteur complet sous Xvfb avant la fusion. |
| 12 | Identité one-auth ([#40](https://github.com/TWTCloud/Display-Control/issues/40)) | Prouver la connexion Keycloak, la confirmation sensible et la déconnexion. Qualifier le mode proxy et le mode local. Consigner la décision dans la [spec des comptes](lot-5-comptes.md#4-choix-didentité-q1). |
| 13 | Bascule de la distribution | Après décision sur le moteur, qualifier l'image Debian 13 et les paquets Rust. Depuis `main`, alimenter le canal test. Promouvoir les fichiers testés et le même digest vers stable sur décision de William. Choisir le canal par écran, stable par défaut, avec accord explicite pour tout retour à une version antérieure. Prévoir un mode d'essai sans publication et la documentation fr/en. |

Le lot 13 conserve les noms des exécutables et des paquets publics, l'unité systemd, les pages de manuel et les chemins de configuration. L'image de qualification et les paquets proviennent des mêmes sources Rust et du même verrou Cargo. Adapter les recettes de construction, `scripts/public/qualify.sh`, les smoke tests et la veille Dependabot, puis retirer le produit Python, ses dépendances et ses tests. La recette historique de promotion et les contrôles qui lui sont propres restent gérés par leur workflow. Les fixtures de compatibilité utilisent les révisions Python historiques en CI. Le [guide fr/en des canaux](../update-channels.md) décrit le reçu, la promotion du même digest, la préférence par écran et le mode d'essai.

## Correspondance des modules

Les chemins de la deuxième colonne sont relatifs à `rust/src/`. Le numéro indique le lot responsable de la première livraison fonctionnelle du module.

| Source dans `display_control/` | Cible Rust | Lot |
| --- | --- | --- |
| `__init__.py` | `version.rs` | 3 |
| `__main__.py` | `main.rs`, `config.rs`, `cli.rs` | 3–11 |
| `common.py` | `data_dir.rs`, `tls.rs`, `error.rs`, `http_client.rs` | 3–5 |
| `schema.py` | `storage/schema.rs` | 3 |
| `reader_schema.py` | `storage/reader_schema.rs` | 3 |
| `relay_schema.py` | `storage/relay_schema.rs` | 3 |
| `entitlement_schema.py` | `storage/entitlement_schema.rs` | 3 |
| `restore_schema.py` | `storage/restore_schema.rs` | 3 |
| `restore.py` | `storage/restore.rs` | 3 |
| `access_log.py` | `http/access_log.rs` | 4 |
| `account_commands.py` | `accounts/commands.rs` | 4 |
| `account_security.py` | `accounts/security.rs` | 4 |
| `recovery_codes.py` | `accounts/recovery_codes.rs` | 4 |
| `security.py` | `http/security.rs`, `http/rate_limit.rs` | 4 |
| `totp.py` | `accounts/totp.rs` | 4 |
| `entitlements.py` | `entitlements.rs` | 5 |
| `server.py` | `controller/mod.rs`, `controller/displays.rs`, `http/admin.rs`, `http/metrics.rs`, `accounts/routes.rs` | 4–10 |
| `screens.py` | `ui/mod.rs`, `ui/screens.rs`, `rust/templates/` depuis la racine du dépôt | 4–5 |
| `discovery.py` | `discovery.rs` | 5, 11 |
| `usage.py` | `usage.rs` | 5 |
| `reader_hub.py` | `reader/hub.rs` | 6 |
| `reader_protocol.py` | `reader/protocol.rs` | 6 |
| `reader_routes.py` | `reader/routes.rs` | 6 |
| `reader_service.py` | `reader/service.rs` | 6 |
| `reader_socket.py` | `reader/socket.rs` | 6 |
| `socket_outbox.py` | `socket/outbox.rs` | 6 |
| `socket_writes.py` | `socket/writes.rs` | 6 |
| `relay_broker.py` | `relay/broker.rs` | 7 |
| `relay_catalogue.py` | `relay/catalogue.rs` | 7 |
| `relay_config.py` | `relay/config.rs` | 7 |
| `relay_cookie.py` | `relay/cookie.rs` | 7 |
| `relay_dashboard.py` | `relay/dashboard.rs` | 7 |
| `relay_fetch.py` | `relay/fetch.rs` | 7 |
| `relay_front.py` | `relay/front.rs` | 7 |
| `relay_headers.py` | `relay/headers.rs` | 7 |
| `relay_http.py` | `relay/http.rs` | 7 |
| `relay_policy.py` | `relay/policy.rs` | 7 |
| `relay_protocol.py` | `relay/protocol.rs` | 7 |
| `relay_provider.py` | `relay/provider.rs` | 7, 11 |
| `relay_service.py` | `relay/service.rs` | 7 |
| `docker_control.py` | `docker/control.rs` | 8 |
| `docker_socket.py` | `docker/socket.rs` | 8 |
| `remote.py` | `remote/protocol.rs` | 8 |
| `remote_connector.py` | `remote/connector.rs` | 8 |
| `remote_hub.py` | `remote/hub.rs` | 8 |
| `remote_link.py` | `remote/link.rs` | 8 |
| `remote_socket.py` | `remote/socket.rs` | 8 |
| `remote_v2_link.py` | `remote/negotiation.rs` | 8 |
| `surface_control.py` | `surfaces.rs` | 8 |
| `mqtt_bridge.py` | `mqtt.rs` | 9 |
| `email_accounts.py` | `accounts/email.rs` | 10 |
| `mail.py` | `mail.rs` | 10 |
| `agent.py` | `agent/mod.rs`, `agent/routes.rs` | 11 |
| `outputs.py` | `agent/outputs.rs` | 11 |
| `power.py` | `agent/power.rs` | 11 |
| `viewer.py` | `agent/kiosk.rs`, `agent/kiosk/window.rs`, `agent/kiosk/chromium.rs`, `agent/kiosk/monitors.rs` | 11 |

Les fonctions web de `server.py` rejoignent les modules clients des features correspondantes par lots. L'audit autonome `scripts/check-workspace-integrity.py` rejoint une commande de stockage au lot 3 en gardant son interface et ses codes de sortie. L'assemblage `packaging/public-debian/build.py` change au lot 13.

## Contrats de compatibilité

- **Configuration et CLI.** Recenser les variables du code, de Compose, des unités systemd et de `.env.example`. Conserver les valeurs vides et par défaut, le traitement des secrets fichier ou Base64 lorsque prévu, les réseaux de confiance, les rôles `server`, `client` et `both`. Vérifier les arguments, stdout, stderr et codes de sortie de `create-account`, `reset-password`, `reset-totp`, `delete-account`, `set-plan`, `show-plan`, `usage-report` et `restore-invalidate`. Les sorties de commande qui contiennent une date ou un identifiant utilisent un oracle de test pour la partie variable.
- **Réseau et stockage.** Conserver HTTPS 8780/8781, les métriques sur la boucle locale 8782/8783, le relais 8784 lorsqu'il est activé et la découverte mDNS optionnelle. Conserver `/var/lib/display-control`, `DISPLAY_DATA_DIR`, le montage Compose, `/etc/display-control/server.env`, les permissions des fichiers, le certificat et la clé par rôle, l'empreinte déjà appairée, la base `controller.sqlite3` et l'état de l'agent.
- **Cookie et HTTP.** Vérifier les noms, domaines, chemins, attributs, durées et renouvellements de `__Host-session`, `__Host-reader`, `__Host-reader-pairing` et `__Host-relay`. Vérifier la continuité d'une session émise par Python lorsque sa base et ses clés sont préservées. Conserver les redirections, les types de réponse, les en-têtes de sécurité et les cas d'expiration. Réutiliser les bibliothèques éprouvées pour les primitives et comparer leur interopérabilité à partir des entrées/sorties de Python.
- **SQLite et restauration.** Garder `PRAGMA user_version`, tables, index, triggers, contraintes, options de connexion et ordre des migrations. Comparer le schéma par introspection et les lignes métier par identifiants sur les copies historiques. Vérifier `integrity_check`, les clés étrangères, les codes et permissions de sauvegarde. Une ouverture ordinaire préserve les sessions, appairages et affectations existants. Une restauration suit le comportement de `restore-invalidate` pour la génération, les sessions et les jetons concernés. Garder séparés le contrôle des données préservées et celui des révocations attendues.
- **Agents et lecteurs.** Exécuter la matrice contrôleur Python/Rust × client Python/Rust pour l'agent LAN, le canal sortant et Docker v2, et le lecteur JavaScript inchangé contre chacun des deux contrôleurs. Vérifier enrollement, refus, version/états, reconnexion, révisions et non-rejeu des commandes. Garder les validations des [tables du lecteur v2](../../contracts/reader-v2-tables.md) et les sous-protocoles du relais.

### Référence boîte noire et fixture

Le pilote Node utilise `node:test` et une commande de lancement paramétrable. Les requêtes HTTP, WebSocket et MQTT sont de vrais échanges dans un environnement de test isolé. Le pilote lit les preuves de l'instance par le système de fichiers de test, HTTP, le DOM et la ligne de commande. Les tests de compatibilité de stockage peuvent aussi interroger des copies SQLite isolées. Les cibles sont des ports éphémères, des hôtes fictifs et des certificats générés pour la CI.

Pour la fixture, extraire le code public du commit v0.8.3-beta1 en CI et créer la base via les parcours de l'application Python. Peupler au moins un compte et son espace, un écran appairé, un lecteur, un plan et une ressource de relais affectée. Fermer le serveur, garder un exemplaire de la base fermée et faire produire une sauvegarde par `restore-invalidate` sur une seconde copie. Vérifier en Rust l'ouverture de l'original et une restauration séparée depuis la sauvegarde. Publier le rapport de comparaison et la provenance, et nettoyer les copies, clés et jetons temporaires.

Les assertions couvrent le parcours d'installation et de connexion, la commande d'un écran, la demande puis la confirmation d'appairage, le passage par WebSocket et sa reprise, le flux d'une ressource du relais, les commandes MQTT et l'envoi d'un e-mail. Les valeurs d'horloge, ports, nonce et identifiants sont rapprochées par leur rôle dans le flux. Les réponses et traces conservées restent reproductibles et utilisent uniquement des valeurs fictives.

## Interface

Dès le lot comptes, `rust/templates/components/` contient le catalogue Askama partagé par la connexion, les comptes, le contrôleur, le relais et le kiosque. Les layouts, formulaires, navigation, cartes, états et retours d'action sont des composants utilisés par les pages. Un même catalogue de messages `ui/` alimente les gabarits. `screens.css` reste la feuille de référence pendant la transition.

Les captures locales utilisent un navigateur et une police fixés, un état et une horloge déterministes, et quatre variantes par langue et par page (1440 et 390 px, clair et sombre). Les pages couvrent installation, connexion, tableau de bord vide et peuplé, compte, erreurs, lecteur et appairage. La PR documente la comparaison entre Python et Rust. Chaque différence acceptée est accompagnée de la page, du thème, de la largeur et de sa raison. Conserver aussi les libellés accessibles, l'ordre de navigation et les contrastes.

Le contrôleur Python sert les pages HTML en français. Préserver les chaînes françaises et les sorties anglaises déjà présentes. Pour les écrans sans traduction anglaise dans la référence, capturer le repli français et consigner les libellés anglais comme ajout explicite. Le choix réversible garde le français par défaut. Le texte du lecteur JavaScript reste celui des fichiers existants.

## Choix du moteur de kiosque

Lors de l'essai préliminaire de la page d'appairage, Chromium piloté utilise 19,2 Mio de PSS de plus en médiane que sa référence QtWebEngine à 720p. WebKitGTK réduit la mémoire et le délai médian d'affichage aux deux résolutions de sa série. William a retenu Chromium piloté via le paquet Debian après l'essai du lecteur complet et les deux rotations. Le pilote final utilise une fenêtre d'application légère pour les états locaux du kiosque. [Mesures de l'agent final](https://github.com/TWTCloud/Display-Control/pull/53)

Réutiliser les scénarios de [kiosk-performance.md](../kiosk-performance.md) avec Xvfb en 1280 × 720 et 1920 × 1080. Comparer dans le même environnement local la page d'appairage avec QR et compteur, le pied de page, le responsive, l'absence de barre de défilement et l'état hors ligne. Garder les animations bornées et tester `DISPLAY_LOW_POWER=1`. Épingler le navigateur, les polices et la configuration de rendu dans le rapport. Les valeurs historiques de l'Atom donnent le contexte. Les mesures comparables sous Xvfb proviennent d'une paire QtWebEngine/candidat du même environnement.

Alterner au moins cinq lancements de chaque moteur, avec profils jetables et scène identique. Pour chaque lancement, relever le délai monotone jusqu'à la première image utile, la somme des PSS du processus du kiosque et des processus du navigateur, puis cinq échantillons CPU à trois secondes d'intervalle après stabilisation. Consigner les séries, leurs médianes et leurs valeurs maximales. Un candidat est retenu lorsque ses captures et les usages du lecteur sont conformes et que les mesures de mémoire et de démarrage restent au niveau de la référence ou en dessous aux deux résolutions. En cas de dispersion, répéter dans le même environnement local pour établir la comparaison. Qualifier de nouveau avec l'agent Rust complet au lot 11.

L'essai de l'agent couvre le plein écran par sortie, les commandes de page et d'alimentation dans un environnement X11 fictif, la perte et le retour du contrôleur, la navigation et les exceptions TLS. Le certificat d'un agent ou contrôleur déjà appairé est reconnu uniquement pour l'origine prévue et l'empreinte enregistrée. Préserver cette vérification dans le backend retenu. Les essais sous Xvfb documentent le rendu logiciel et le comportement X11 simulé.

Le prototype WebKitGTK fournit l'URI et le certificat lors d'une erreur TLS et son API d'exception prend un hôte. Le pilote Chromium utilise le tunnel de boucle locale pour vérifier le certificat amont de l'origine complète, port compris. Le certificat éphémère du tunnel est le seul pair ajouté à la base de confiance du profil Chromium dédié. Le lot 11 vérifie le confinement des navigations et des ressources et le refus d'un certificat remplacé. [Gestion des certificats Chromium sous Linux](https://chromium.googlesource.com/chromium/src.git/+/refs/heads/main/docs/linux/cert_management.md)

### Relevés locaux du 19 décembre 2026

Debian 13 arm64 sous Xvfb en rendu logiciel, à partir de la source Python de référence. Cinq lancements alternés par moteur et par résolution. Les cellules indiquent la médiane et le maximum. Le CPU est rapporté à un cœur.

| Série | Résolution | Moteur | Image utile (ms) | PSS (Mio) | CPU (%) |
| --- | --- | --- | ---: | ---: | ---: |
| Chromium | 1280 × 720 | QtWebEngine 6.8.2 | 1610,2 / 2041,2 | 383,3 / 386,2 | 3,65 / 5,94 |
| Chromium | 1280 × 720 | Chromium 156.0.8078.129 | 1390,5 / 1813,1 | 402,5 / 405,6 | 0,66 / 40,94 |
| Chromium | 1920 × 1080 | QtWebEngine 6.8.2 | 1171,6 / 1263,2 | 431,5 / 434,0 | 5,32 / 8,95 |
| Chromium | 1920 × 1080 | Chromium 156.0.8078.129 | 1098,7 / 1695,4 | 418,2 / 420,9 | 0,67 / 2,00 |
| WebKitGTK | 1280 × 720 | QtWebEngine 6.8.2 | 1241,7 / 1688,7 | 383,3 / 385,6 | 2,66 / 4,65 |
| WebKitGTK | 1280 × 720 | WebKitGTK 2.54.3 | 1087,7 / 1120,7 | 244,2 / 247,1 | 2,00 / 2,99 |
| WebKitGTK | 1920 × 1080 | QtWebEngine 6.8.2 | 1165,2 / 1181,3 | 430,6 / 439,8 | 8,27 / 9,29 |
| WebKitGTK | 1920 × 1080 | WebKitGTK 2.54.3 | 1093,0 / 1127,1 | 260,4 / 265,2 | 4,33 / 5,32 |

La page fictive conserve son cadrage, ses retours à la ligne, son pied de page et un QR décodable aux deux résolutions. Après masquage de l'horloge, de la date et du compteur, les écarts Chromium se concentrent sur le lissage des glyphes. Avec WebKitGTK, on relève aussi de petits écarts de métriques typographiques et de lissage des bordures et du fond. Le premier essai WebKitGTK sans bus de session a rencontré une fenêtre noire au-delà du délai de 15 secondes. La série complète avec un bus de session jetable a rendu chaque fenêtre. Les mesures WebKitGTK utilisent un lanceur GTK3 et PyGObject. Le lot 11 mesure le lanceur Wry Rust avec l'agent complet.

Avec `DISPLAY_LOW_POWER=1`, une paire à chaque résolution a aussi affiché le code, le QR et le pied de page en plein écran. À 720p, WebKitGTK a rendu l'image utile en 244,5 ms contre 361,6 ms pour QtWebEngine. À 1080p, les délais ont été de 251,2 et 380,8 ms.

Le pilote local historique prend une image Python construite depuis la source et un répertoire vide. Il produit les captures, les différences et les relevés bruts. Depuis le [commit du lot 1](https://github.com/TWTCloud/Display-Control/tree/06fd626/scripts/public), lancer la série avec l'architecture native et un contexte Docker Unix local.

```sh
DOCKER_CONTEXT="$contexte_local" KIOSK_PILOT_ENGINE=webkitgtk \
  bash scripts/public/kiosk-pilot.sh "$image_python" "$repertoire_vide"
```

### URL du panel du lecteur

| Contenu | URL |
| --- | --- |
| Tableau de bord Grafana | [Panneau Memory / CPU de Grafana Play](https://snapshots.raintank.io/dashboard-solo/snapshot/y7zwi2bZ7FcoTlB93WN7yWO4aMiz3pZb?from=1493369923321&to=1493377123321&panelId=4) |
| Tableau de bord Home Assistant | [Démo publique](https://demo.home-assistant.io/) |
| Google Slides | [Présentation publiée « Autumn 2013 – Dingbats »](https://docs.google.com/presentation/d/e/2PACX-1vQ8vduecgPIAz_4m_RdHb9V9pAZzV24-kquFaZ76gX5slGKZfhj5OHhot7G-kQ-mvlPSLuIJh4iQ91y/embed?start=true&loop=true&delayms=3000) |
| YouTube | [Lecteur d'exemple YouTube Developers](https://www.youtube.com/embed/M7lc1UVf-VE?autoplay=1&mute=1&loop=1&playlist=M7lc1UVf-VE) |
| WebGL | [WebGL Aquarium](https://webglsamples.org/aquarium/aquarium.html) |
| Lecture H.264, VP9 et HLS | `https://contents-kiosk.test:18443/stage.html?scene=h264`, `?scene=vp9`, `?scene=hls` |
| Vidéo YouTube dans une page synthétique | `https://contents-kiosk.test:18443/stage.html?scene=youtube-imbrique` |
| Animations, français, menu et planning | `https://contents-kiosk.test:18443/stage.html?scene=animations`, `?scene=francais`, `?scene=menu`, `?scene=sport` |

### Résultats du panel du lecteur

| Conditions | Banc testé |
| --- | --- |
| Système et écran | Debian 13, Xvfb, 1280 × 720, lecteur JavaScript complet appairé au contrôleur de référence, contenus affichés dans son iframe |
| Moteurs | Wry 0.57.4 avec WebKitGTK 2.54.3 et Chromium 156.0.8078.129 en rendu logiciel |
| Architectures | ARM64 sur Lima/VZ, amd64 sur Hyper-V avec un hôte x86-64. CPU exprimé en pourcentage d’un cœur de l’invité. |

| Contenu | ARM64 Wry | ARM64 Chromium | amd64 Wry | amd64 Chromium |
| --- | --- | --- | --- | --- |
| Grafana | Échec, route du tableau invalide | Échec, même erreur | Échec, même erreur | Échec, même erreur |
| Home Assistant | Affiché correctement | Différences visibles, bandeau de traduction et barre de défilement | Affiché correctement | Différences visibles, bandeau de traduction et barre de défilement |
| Google Slides | Affiché correctement, boucle observée | Différence visible, bandeau de traduction, boucle observée | Affiché correctement, boucle observée | Différence visible, bandeau de traduction, boucle observée |
| YouTube direct | Échec, erreur 153 | Échec, erreur 153 | Échec, erreur 153 | Échec, erreur 153 |
| YouTube dans une page synthétique | Échec, erreur 153 | Différence visible, lecture confirmée avec bandeau de traduction | Échec, erreur 153 | Différence visible, lecture confirmée avec bandeau de traduction |
| MP4 H.264 | Affiché correctement, lecture muette en boucle | Affiché correctement, lecture muette en boucle | Affiché correctement, lecture muette en boucle | Affiché correctement, lecture muette en boucle |
| WebM VP9 | Différence visible, timecode animé, compteur de boucles à zéro | Affiché correctement, lecture muette en boucle | Différence visible, timecode animé, compteur de boucles à zéro | Affiché correctement, lecture muette en boucle |
| HLS | Affiché correctement via HLS.js et MSE | Affiché correctement, HLS natif | Affiché correctement via HLS.js et MSE | Affiché correctement, HLS natif |
| Animations CSS et JavaScript | Différence visible, 15 animations, environ 29 rappels par seconde | Affiché correctement, 15 animations, environ 59 rappels par seconde | Différence visible, 15 animations, environ 19 rappels par seconde | Affiché correctement, 15 animations, environ 63 rappels par seconde |
| WebGL | Affiché correctement, Aquarium à 19–20 i/s | Échec de création du contexte | Affiché correctement, Aquarium à 15–16 i/s | Échec de création du contexte |
| Français, émojis et police web | Différences visibles, trois émojis manquants | Différences visibles, trois émojis manquants et léger écart de mise en page | Différences visibles, trois émojis manquants | Différences visibles, trois émojis manquants, décalage vertical et bandeau de traduction |
| Menu de restaurant | Affiché correctement | Différence visible, bandeau de traduction | Affiché correctement | Différence visible, bandeau de traduction |
| Planning de salle de sport | Affiché correctement | Différence visible, bandeau de traduction | Affiché correctement | Différence visible, bandeau de traduction |

| PSS médiane (Mio) et CPU médian (% d’un cœur) | ARM64 Wry | ARM64 Chromium | amd64 Wry | amd64 Chromium |
| --- | ---: | ---: | ---: | ---: |
| Menu de restaurant | 212,8 / 0,33 | 397,5 / 0,82 | 256,9 / 0,99 | 408,4 / 1,31 |
| MP4 H.264 | 268,4 / 20,93 | 439,1 / 14,72 | 320,0 / 48,50 | 424,6 / 32,94 |
| WebM VP9 | 273,1 / 22,30 | 436,5 / 9,02 | 323,8 / 47,52 | 447,4 / 17,49 |
| HLS | 293,3 / 21,09 | 438,9 / 7,27 | 343,0 / 47,12 | 449,5 / 16,16 |
| Animations | 287,9 / 73,58 | 511,6 / 31,17 | 337,4 / 103,50 | 523,7 / 60,13 |
| Français | 284,2 / 0,00 | 431,7 / 0,00 | 329,4 / 0,33 | 443,0 / 0,00 |
| Planning | 284,2 / 0,33 | 435,7 / 0,49 | 329,9 / 0,99 | 446,2 / 0,98 |
| Grafana | 473,6 / 0,33 | 503,5 / 0,33 | 494,7 / 0,65 | 516,4 / 0,66 |
| Google Slides | 565,8 / 1,33 | 490,2 / 0,66 | 587,0 / 3,46 | 501,4 / 1,62 |
| YouTube direct | 527,0 / 0,49 | 496,2 / 0,66 | 590,5 / 1,44 | 524,5 / 1,95 |
| YouTube dans une page synthétique | 487,9 / 0,98 | 539,5 / 10,28 | 562,1 / 1,92 | 575,3 / 35,39 |
| WebGL | 639,0 / 187,76 | 409,6 / 0,15 | 841,1 / 214,16 | 469,1 / 0,17 |
| Home Assistant | 397,5 / 0,33 | 427,3 / 0,17 | 743,2 / 0,80 | 570,1 / 0,49 |

Chaque médiane de PSS utilise cinq relevés. Chaque médiane CPU utilise les quatre relevés qui suivent le premier prélèvement de chargement.

| Paquet GStreamer installé pour WebKitGTK | Éléments répertoriés pour le banc | amd64 (Kio) | ARM64 (Kio) |
| --- | --- | ---: | ---: |
| `gstreamer1.0-plugins-base` | Lecture et conversion de base | 2 610 | 3 156 |
| `gstreamer1.0-libav` | `avdec_h264` | 293 | 281 |
| `gstreamer1.0-plugins-good` | `vp9dec`, démultiplexeurs MP4 et WebM, `hlsdemux2`, HTTPS | 8 139 | 10 138 |
| `gstreamer1.0-plugins-bad` | `hlsdemux`, `tsdemux`, `h264parse` | 11 984 | 15 721 |
| Total installé hors dépendances | Quatre paquets | 23 026 | 29 296 |

| PSS sur le menu pendant la rotation (Mio) | Début après le panel | 1 h | 2 h |
| --- | ---: | ---: | ---: |
| ARM64 Wry | 327,61 | 415,71 | 906,96 |
| ARM64 Chromium | 345,29 | 357,28 | 361,16 |
| amd64 Hyper-V Wry | 742,01 | 1 052,63 | 1 104,00 |
| amd64 Hyper-V Chromium | 469,33 | 479,70 | 487,26 |

## Qualification des PR

La qualification publique utilise les runners GitHub Hosted avec `runs-on: ubuntu-24.04`. Les tests complets, la construction Docker et Debian, le smoke et le scénario Keycloak passent dans ce workflow. Les mesures sous Xvfb, la comparaison des moteurs et les captures se font localement. Les services de test utilisent des espaces isolés et des données fictives. Supprimer les conteneurs et volumes de test à la fin de chaque exécution, y compris sur échec.

À partir du premier lot Rust, exécuter depuis `rust/` les commandes suivantes en CI.

```sh
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo deny check licenses
```

Conserver `node --test tests/reader_frontend_checks.mjs`, la boîte noire et `scripts/public/qualify.sh` sur le SHA à fusionner. Vérifier de nouveau le SHA de `main` après fusion. La qualification construit localement dans le runner l'image Debian 13 et les paquets à installer, avec archivage de preuves de CI. Pour préparer les canaux au lot 13, prendre la promotion du digest exact comme référence. Le portage se qualifie sans lancer `public-promote.yml`, ajouter d'entrée à `release/public-promotions.json` ni publier de version ou d'image. Les PR #39, #41 et #42 restent hors périmètre.

## Choix à confirmer

- Le français demeure la langue par défaut. La traduction anglaise explicite complète les écrans qui n'en ont pas dans la référence.
- Le mode local reste activé par défaut avec one-auth. Le provisionnement par domaine et la désactivation du mode local se règlent à l'instance comme prévu dans la spec des comptes.
