# Lot 1 — Accès distant du contrôleur

Cette spécification décrit le contrat technique de l'accès distant au contrôleur. Elle a été
rédigée avant l'implémentation : les constats du §2 décrivent le code de départ, et les règles
modifiées depuis sont signalées. Ce document ne constitue pas un reçu d'exploitation.

## 1. Objectif

Permettre à l'administrateur d'appairer et de piloter ses écrans depuis son téléphone,
hors du réseau local, par une URL publique (`https://display.example.org`), sans exposer
le contrôleur à un simple mot de passe partagé et sans rien changer au
fonctionnement LAN actuel.

### Démonstrations d'acceptation (une preuve réelle par ligne)

| # | Démonstration | Preuve attendue |
|---|---|---|
| D1 | `https://display.example.org/` depuis Internet affiche la page de connexion | `curl` : 200 et page de connexion |
| D2 | Connexion email + mot de passe depuis le téléphone hors Wi-Fi ; avec le TOTP activé, le code est exigé | Test manuel, journal d'authentification |
| D3 | Scan du QR d'un écran non appairé, avec le téléphone en 4G : formulaire prérempli sur l'URL publique, appairage réussi (le contrôleur, sur le LAN, joint l'agent) | Test manuel + écran de succès sur l'écran |
| D4 | Depuis le téléphone hors du réseau local : changer l'URL d'un écran et l'éteindre | Observation sur un écran piloté (capture `scrot`) |
| D5 | Échecs de connexion répétés : réponse 429 avec `Retry-After` ; un en-tête `CF-Connecting-IP` forgé par un pair non déclaré est ignoré | Tests automatisés + `curl` |
| D6 | Sans aucune nouvelle variable, le comportement LAN est inchangé : connexion par mot de passe seul, QR local, tous les tests actuels verts | `python -m unittest discover -s tests` |

### Hors périmètre

Inscription et multi-utilisateurs (lot 5), canal sortant des agents (lot 2),
Cloudflare Access ou vérification de jeton Access, réinitialisation du mot de
passe par e-mail, codes de secours TOTP, relais de pages (lot 4).

## 2. Constats sur le code de départ

- `server.py` : connexion par **mot de passe partagé** (`secrets.compare_digest`),
  aucune limitation des tentatives, cookie `SameSite=Strict`, pas d'en-têtes de
  sécurité, pas de gestion `X-Forwarded-*`.
- `Controller.public_url` sert à la fois au QR/affichage **et** de `server_url`
  envoyé à l'agent, qui épingle le certificat du contrôleur. Il ne faut pas lui
  substituer l'URL publique : le certificat public change et n'est pas celui épinglé.
- L'URL du QR est construite en **deux endroits** : `agent.py` (`pairing_html`) et
  `viewer.py` (`_perform`, action `pairing`).
- `index()` enregistre le préremplissage (`?pair=…`) dans la session **avant**
  vérification de la connexion.
- `Strict` + scan de QR : une navigation lancée depuis une autre application est
  traitée comme inter-sites, le cookie de session n'est pas envoyé, et la réponse
  (qui pose une session vide) écrase la session existante : mot de passe à retaper
  à chaque scan. À vérifier en conditions réelles (D2, D3).

## 3. Chaîne réseau, TLS et reverse proxy

```text
Téléphone ──HTTPS──> Cloudflare ──> (tunnel) ──HTTP──> reverse proxy 192.0.2.2
   ──HTTPS──> contrôleur https://192.0.2.10:8780 (auto-signé)
```

Les adresses sont des exemples. Comportement attendu de la chaîne :

- `https://display.example.org/v1/health` → **200** `{"ok":true,"api_version":1}` ;
  `/` → 302 vers `/login`.
- Le contrôleur reçoit un `ClientHello` TLS : le reverse proxy se connecte à lui en HTTPS.
- L'adresse source vue par le contrôleur est celle du reverse proxy (**`192.0.2.2`** ici).
  C'est la valeur de `DISPLAY_TRUSTED_PROXIES`.
- Si l'entrée HTTP du reverse proxy est **joignable depuis le LAN**, un hôte du LAN peut forger
  `CF-Connecting-IP` à travers lui, et le contrôleur (qui fait confiance à `192.0.2.2`) le
  croirait. Risque accepté sur un LAN de confiance, consigné au §6 ; le limiteur **par
  compte** subsiste.
- Le contrôleur journalise l'absence de `CF-Connecting-IP` dans les requêtes venues d'un proxy
  déclaré et se replie sur l'adresse du pair.

Retenu pour ce lot :

- **TLS de bout en bout conservé** ; terminer TLS au reverse proxy n'est pas nécessaire. Le
  contrôleur reste **HTTPS uniquement**, pas de mode HTTP clair (YAGNI).
- Ne pas déduire d'une absence de journal côté contrôleur qu'une requête n'est pas
  arrivée : Werkzeug abandonne sans trace une poignée de main qui échoue.

## 4. Conception

### 4.1 URL publique et QR

- `DISPLAY_PUBLIC_URL` (lue par l'agent, rôles `client` et `both`) : HTTPS
  obligatoire, sans chemin, sans identifiants, sans fragment ; validée au démarrage
  (refus de démarrer si invalide).
- Si définie, le QR encode `<publique>/?pair=<code>&agent_url=<url
  agent>&agent_fingerprint=<empreinte>&display_id=<sortie>` (paramètres actuels de
  `pairing_prefill`). L'empreinte est conservée : la lire sur l'écran physique est plus sûr
  que la confiance à la première connexion.
- Sinon, comportement actuel (QR vers la page de l'agent sur le LAN).
- Le texte à l'écran affiche l'adresse publique quand elle existe, et conserve
  l'adresse LAN de l'agent dans le bloc technique.
- **Une seule fonction** construit l'URL du QR (`AgentState`), utilisée par
  `pairing_html` et par `viewer.py` ; ce qui supprime la duplication.
- Longueur : URL d'environ 250 caractères, QR de niveau de correction M : lisible à
  l'échelle actuelle (test de génération et de décodage).

### 4.2 Comptes et connexion

- Table `users` : `id`, `email` (unique, minuscules), `password_hash` (scrypt de
  `werkzeug.security`), `totp_secret` (chiffré Fernet, nul si non activé),
  `totp_last_step`, `created_at`. Aucune colonne de workspace au lot 1.
- **Mode e-mail** activé par `DISPLAY_ADMIN_EMAIL`. Au démarrage : création du compte
  s'il n'existe pas ; le mot de passe (`DISPLAY_ADMIN_PASSWORD[_B64]`) reste la
  source de vérité et remplace le hash si celui-ci ne correspond plus. Mot de passe
  de moins de 12 caractères : le contrôleur refuse de démarrer.
- **Sans `DISPLAY_ADMIN_EMAIL` mais avec un mot de passe** : mode actuel (mot de passe
  seul), inchangé.
- **Sans e-mail ni mot de passe** : onboarding. Voir la section 10.
- La connexion vérifie le mot de passe **en temps constant**, y compris pour un
  e-mail inconnu (hash factice), et renvoie le même message dans tous les cas
  d'échec. Le formulaire de connexion porte un jeton CSRF.
- Session : cookie `__Host-session` (Secure, HttpOnly, `SameSite=Lax`, chemin `/`),
  nouvelle session à chaque connexion. `Lax` est sûr ici : toutes les mutations
  sont des POST protégés par jeton CSRF.
- **Sessions côté serveur.** Le cookie ne porte qu'un identifiant aléatoire ; la
  session est une ligne de la table `auth_sessions` (`id_hash`, `account`,
  `created_at`, `expires_at`). L'identifiant n'est stocké que **haché** (SHA-256) :
  une copie de la base ne contient aucun identifiant utilisable. La ligne désigne son
  compte : une session ouverte dans l'autre mode est refusée. Le compte du mode mot
  de passe seul est le compte fixe `admin`.
- **Durée glissante** : **12 h** d'inactivité en mode e-mail (`DISPLAY_SESSION_HOURS`,
  1 à 168) et **31 jours** en mode mot de passe seul (le kiosque du contrôleur
  `both` n'y est pas déconnecté plus tôt qu'avant). L'échéance est prolongée au plus
  une fois par minute, pas à chaque requête.
- **Révocation** : la déconnexion supprime la session de l'appareil seulement ; en
  mode e-mail, un changement de mot de passe (au démarrage, dans la même transaction
  que le nouveau hash) et l'activation ou la désactivation du TOTP suppriment les
  **autres** sessions du compte.
- Une session expirée ou révoquée est renvoyée vers `/login` par une redirection
  **303** (hors API `/v1/`, qui répond 401 en JSON).
- Le code de `?pair=` est retiré de l'URL par une redirection 303 vers `/` dès la
  première réponse ; le préremplissage vit dans la session.

### 4.3 Limitation des tentatives

- En mémoire, dans le processus (un seul processus) ; aucune persistance.
- Par IP cliente : au-delà de 10 échecs en 10 minutes → 429 avec `Retry-After`.
- Par **couple (compte, IP)** : délai exponentiel à partir de 5 échecs en 15 minutes,
  plafonné à 60 s ; le couple est remis à zéro après un succès. Un succès ne lève ni
  le blocage par IP ni le compteur global du compte. Des échecs venus d'autres
  adresses n'allongent donc pas le délai du propriétaire.
- **Compteur global du compte**, toutes adresses confondues : à partir de **100
  échecs en 15 minutes**, un délai **fixe de 60 s** (pas d'escalade).
- S'applique à la connexion (mode mot de passe seul compris), à l'étape TOTP, à la
  désactivation du TOTP et à `POST /pair` (par IP seulement). Taille des compteurs
  bornée (purge des entrées anciennes).
- Limite connue : un attaquant qui envoie 100 échecs en 15 minutes impose au compte
  un délai de 60 s, sans blocage définitif. Accepté (§6).

### 4.4 Adresse IP cliente et proxys

- `DISPLAY_TRUSTED_PROXIES` : liste de CIDR des pairs autorisés à fournir l'IP
  cliente (par défaut vide : aucun en-tête n'est cru).
- `DISPLAY_CLIENT_IP_HEADER` : en-tête à lire (par défaut `CF-Connecting-IP`).
  Lu **uniquement** si l'adresse du pair TCP est dans `DISPLAY_TRUSTED_PROXIES` ;
  valeur invalide ou absente : repli sur l'adresse du pair, avec journalisation.
- L'adresse cliente ne sert qu'à la limitation et aux journaux. Aucun `ProxyFix`
  pour l'hôte ou le protocole : le cookie est toujours `Secure`, les redirections
  sont relatives. `X-Forwarded-*` n'est donc pas nécessaire au fonctionnement.
- Condition de sécurité : la valeur de `CF-Connecting-IP` n'est fiable que si seuls
  Cloudflare (ou `cloudflared`) peuvent joindre le reverse proxy. Sinon un client direct la
  forge et contourne la limite **par IP** (la limite **par compte** subsiste).

### 4.5 Second facteur TOTP (facultatif)

- RFC 6238 : HMAC-SHA1, 6 chiffres, pas de 30 s, fenêtre ±1 pas, comparaison en
  temps constant, refus du rejeu (`totp_last_step`). Implémentation stdlib.
- Activation depuis une page « Compte » : secret en QR (`otpauth://`, `segno` déjà
  présent) et code de confirmation avant activation. Désactivation : mot de passe
  **et** code exigés.
- Connexion en deux étapes : mot de passe, puis `/login/totp`, limité comme en 4.3.
  L'état intermédiaire est **côté serveur** : une ligne de `auth_challenges`
  (`id_hash`, `account`, `expires_at`, `attempts`), identifiant haché, valable
  5 minutes. Les **5 essais sont comptés en base**, avant la vérification du code :
  rejouer un ancien cookie ne remet pas le compteur à zéro et des requêtes
  simultanées ne dépassent pas 5 codes. Le 5e essai **supprime la ligne, que le code
  soit bon ou non** ; un 5e code faux renvoie à la connexion, un 5e code juste ouvre
  encore la session.
- Perte du téléphone : `docker exec … python3 -m display_control reset-totp <e-mail>`
  (sous-commande de `__main__`). Les codes de secours ne font pas partie de ce lot ; ils sont
  décrits dans la [spec du lot 5](lot-5-comptes.md), §3.6.

### 4.6 En-têtes et journaux

- Toutes les réponses : `Strict-Transport-Security: max-age=31536000`,
  `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer`, `Cache-Control: no-store` sur les pages
  authentifiées.
- Pages de l'interface : CSP `default-src 'none'; style-src 'unsafe-inline';
  img-src 'self' data:; form-action 'self'; base-uri 'none'; frame-ancestors 'none';
  script-src 'nonce-…'; connect-src 'self'`. Le `confirm()` inline de
  « Dissocier » utilise le nonce.
- `/pairing/success/<ticket>` (affiché sur l'écran physique, avec horloge en
  script) reçoit la même CSP et les mêmes en-têtes : son script porte le nonce.
- Journaux d'authentification (`auth event=…`) : événement, IP cliente, empreinte du
  compte, jamais de mot de passe, de code, de jeton ni d'e-mail en clair.
  L'empreinte est un **HMAC-SHA-256** de l'e-mail, clé = secret de session du
  volume, tronqué à 16 caractères : un simple hash d'une adresse devinable serait
  inversé en essayant des adresses. Événements : `login_ok`, `login_failed`,
  `login_blocked`, `password_ok`, `totp_ok`, `totp_failed`, `totp_enabled`,
  `totp_disabled`, `account_created`, `account_removed`, `client_ip_header_missing`,
  `client_ip_header_invalid`.
- La configuration du journal (niveau INFO) est faite au lancement du processus, pas
  à l'import ni dans `main()`.

## 5. Configuration

| Variable | Rôle | Défaut |
|---|---|---|
| `DISPLAY_PUBLIC_URL` | URL publique pour le QR (agent) | vide : comportement local |
| `DISPLAY_ADMIN_EMAIL` | Active le mode e-mail (contrôleur) | vide : mot de passe seul |
| `DISPLAY_ADMIN_PASSWORD[_B64]` | Mot de passe du compte (≥ 12 car. en mode e-mail) | existant |
| `DISPLAY_TRUSTED_PROXIES` | CIDR des proxys de confiance | vide |
| `DISPLAY_CLIENT_IP_HEADER` | En-tête de l'IP cliente | `CF-Connecting-IP` |
| `DISPLAY_SESSION_HOURS` | Inactivité maximale de la session (mode e-mail ; 31 jours en mot de passe seul) | `12` |

Ces variables sont transmises par `compose/compose.yaml`. Aucun secret n'est écrit dans le
dépôt.

## 6. Sécurité : risques et risques résiduels

| Risque | Réponse | Résiduel |
|---|---|---|
| Force brute / bourrage d'identifiants | Limites par IP et par compte, 12 caractères minimum, TOTP facultatif | Attaque distribuée ; TOTP non activé = un seul facteur. Règle de limitation Cloudflare recommandée |
| Verrouillage du compte par un tiers | Délai exponentiel par couple (compte, IP), plafonné à 60 s ; compteur global à 100 échecs / 15 min avec un délai fixe de 60 s ; jamais de blocage définitif | Au plus 60 s de ralentissement après 100 échecs en 15 min |
| Usurpation de `CF-Connecting-IP` | Lu seulement depuis un pair déclaré | Reverse proxy joignable hors Cloudflare : limite par IP contournable |
| Vol de session | `__Host-`, HttpOnly, Secure, sessions côté serveur (identifiant haché en base), 12 h d'inactivité en mode e-mail, déconnexion et changements de mot de passe ou de TOTP qui ferment les autres sessions | Téléphone compromis ; en mode mot de passe seul, sessions de 31 jours, fermées au redémarrage qui suit un changement de mot de passe |
| CSRF / XSS | Jeton CSRF sur tous les POST, CSP à nonce, échappement existant | `style-src 'unsafe-inline'` (CSS intégré) |
| Code d'appairage dans l'URL du QR | Expire en 5 min, 5 essais, retiré de l'URL au 1er passage | Visible dans les journaux de Cloudflare et du reverse proxy pendant sa validité |
| `agent_url` du QR choisi par l'auteur du lien | Simple préremplissage, confirmation de l'admin authentifié | Un admin trompé peut faire joindre un hôte HTTPS arbitraire au contrôleur (déjà vrai du formulaire manuel). Le lot 5 réserve cet appairage à l'espace d'origine (§3.10) |
| Cloudflare voit le trafic en clair (TLS terminé chez lui) | Accepté pour ce mode d'accès | Cookie et mot de passe visibles de Cloudflare |
| Reverse proxy → contrôleur sans vérification du certificat | Vérification avec le certificat importé, si possible | Interception sur le LAN |
| Secrets TOTP | Chiffrés (Fernet) | Clé Fernet sur le même volume que la base |
| `CF-Connecting-IP` absent des requêtes reçues | Repli sur l'adresse du pair, journal `client_ip_header_missing` | **Risque accepté** : la limite par IP compte alors tous les clients ensemble ; à vérifier au déploiement dans le journal |
| Panneau public capable d'éteindre des écrans et de charger des URL | Auth obligatoire + limitation + TOTP ; aucun rôle secondaire | Compte unique dans ce lot (plusieurs comptes au lot 5) ; pas de journal d'audit persistant |

## 7. Plan de test

- **Unitaires** : vecteurs RFC 6238 ; limiteur (fenêtres, plafond, purge) ;
  résolution de l'IP cliente (pair de confiance ou non, en-tête invalide) ;
  validation de `DISPLAY_PUBLIC_URL` ; construction et longueur de l'URL du QR ;
  politique de mot de passe ; en-têtes.
- **Intégration** (modèle de `tests/test_integration.py`, sockets HTTPS locaux) :
  connexion e-mail réussie et échouée ; parcours TOTP complet (activation,
  connexion, rejeu refusé, désactivation) ; 429 ; QR public → formulaire prérempli
  → appairage → commande ; **mode legacy inchangé** ; `pair` retiré de l'URL.
- **Réel sur une machine d'écran** : `curl` sur l'URL publique, scan de QR depuis le téléphone
  hors Wi-Fi, capture `scrot` de l'écran piloté (D1 à D4). Sortie honnête : « non vérifié »
  pour tout ce qui exige un téléphone et n'a pas été essayé.

## 8. Découpage en commits (une responsabilité chacun)

1. URL du QR unique et `DISPLAY_PUBLIC_URL`.
2. Adresse IP cliente et proxys de confiance, limiteur de tentatives.
3. Table `users`, connexion e-mail, cookie `__Host-session` en `Lax`.
4. TOTP (activation, connexion, sous-commande `reset-totp`).
5. En-têtes, CSP à nonce, redirection propre du préremplissage.
6. `compose.yaml` et documentation.

## 9. Points ouverts

1. Machine qui héberge le tunnel : sans incidence sur ce lot, le pair TCP vu par le contrôleur
   est le reverse proxy.
2. Accès au reverse proxy autrement que par Cloudflare : à vérifier à chaque déploiement
   (voir §3 et §6).
3. Valeur de `DISPLAY_ADMIN_EMAIL` : fournie au déploiement, jamais écrite dans le dépôt.

## 10. Divergences assumées par rapport à la version initiale

- **Onboarding (ajouté après la première version).** Sans
  `DISPLAY_ADMIN_EMAIL` ni mot de passe, le contrôleur crée le premier compte depuis
  `/setup`. Le contrôleur étant public, la page exige un code à usage unique, généré
  au démarrage tant qu'aucun compte n'existe et écrit dans `setup.code` (0600) du
  dossier de données, **pas dans les journaux** (règle « aucun secret dans un log »).
  Création atomique (une seule transaction), limiteur de tentatives sous la clé fixe
  `setup`, `/setup` fermé dès qu'un compte existe. La base devient alors la source de vérité
  du mot de passe, d'où le formulaire de changement dans « Compte » (masqué quand le
  mot de passe vient de la configuration). La récupération d'un mot de passe perdu est
  décrite au lot 5 (§3.5).
- **Identité visuelle et ton** : les pages du contrôleur utilisent la même coque que les
  écrans pilotés (`screen_page`), le même logo SVG et la même feuille de style ; français au
  vouvoiement partout ; aucun logo ni style nouveau. Chaque page garde un seul `<script>` à
  nonce.
- **Pas de connexion automatique après la création du compte** : détenir le code prouve la
  présence à la machine, pas les identifiants. Redirection vers `/login`, message unique «
  Compte créé », aucune ligne dans `auth_sessions`. Une fois le compte créé, `GET`/`HEAD
  /setup` répondent 303 vers `/login` en mode onboarding (404 hors onboarding, et pour
  `POST`).
- **Code d'installation affiché sur l'écran de la machine.** Pour une requête locale,
  `/setup` est un écran dédié centré, sans formulaire (code en grand, QR
  `DISPLAY_PUBLIC_URL/setup#code=…`, bouton « Configurer manuellement » vers
  `/setup?manual=1` : formulaire avec code prérempli). Le code n'est fourni qu'à une requête
  dont l'adresse source est `127.0.0.1`, `::1` ou `DISPLAY_PUBLIC_HOST`, sans en-tête
  `CF-Connecting-IP`/`X-Forwarded-For`/`X-Real-IP`/ `Forwarded` et hors
  `DISPLAY_TRUSTED_PROXIES`. Le code est dans le **fragment** et non dans la requête : il ne
  parvient ni à Cloudflare, ni au reverse proxy, ni aux journaux (règle « aucun identifiant
  en query string »). Risque résiduel : un reverse proxy sur la machine elle-même qui ne
  relaie aucun de ces en-têtes et n'est pas déclaré serait pris pour la machine : il faut le
  déclarer dans `DISPLAY_TRUSTED_PROXIES`.
- `sync_admin` **supprime les autres comptes** dans ce lot : une seule adresse y est valide.
  Depuis le lot 5 (§3.3), il ne touche qu'aux comptes gérés par la configuration. Changer
  `DISPLAY_ADMIN_EMAIL` supprime l'ancien compte et son secret TOTP (journal
  `account_removed`) ; le second facteur disparaît jusqu'à sa réactivation.
- En **mode mot de passe seul**, un changement de mot de passe ferme les sessions
  ouvertes au redémarrage. Le compte `admin` n'a pas de hash en base : l'empreinte du
  dernier mot de passe est dans `shared-password.hash`, dans le dossier de données.
- Les sessions ouvertes dans **l'autre mode** restent en base jusqu'à leur échéance ;
  elles sont refusées (la ligne désigne son compte) mais pas supprimées.

## 11. Historique de statut

Le lot 1 est présent dans le code depuis la première version publique (`0.8.3-beta.1`).
