# Authentification par un fournisseur d’identité

TWT Cast suit le standard `one-auth` 0.2. Les modes OIDC, proxy de confiance
et comptes locaux peuvent coexister dans le mode comptes du contrôleur.
`AUTH_LOCAL_ENABLED` vaut `true` par défaut. L'exploitant peut le réactiver depuis
la configuration pour retrouver l'accès local en cas de panne du fournisseur.
[Référence des variables `AUTH_*`](https://github.com/TWTCloud/one-auth/blob/v0.2.0/docs/standard.md#settings)

## Keycloak

Créez un client OpenID Connect confidentiel avec le flux d'autorisation standard
et `S256` pour PKCE. Autorisez exactement
`https://display.example.test/login/oidc/keycloak/callback` dans le client.
Enregistrez le secret dans le fichier monté dans le contrôleur.

```dotenv
DISPLAY_PUBLIC_URL=https://display.example.test
AUTH_OIDC_PROVIDERS=keycloak
AUTH_OIDC_KEYCLOAK_ISSUER=https://sso.example.test/realms/display
AUTH_OIDC_KEYCLOAK_CLIENT_ID=twt-cast
AUTH_OIDC_KEYCLOAK_CLIENT_SECRET_FILE=/run/secrets/keycloak-client-secret
AUTH_OIDC_KEYCLOAK_LABEL=Keycloak
```

## Authentik

Créez un fournisseur OAuth2/OpenID pour l'application `twt-cast` et
autorisez `https://display.example.test/login/oidc/authentik/callback`. Récupérez
l'adresse de l'émetteur depuis la configuration du fournisseur. Avec le chemin
d'exemple ci-dessous, le document de découverte se trouve sous l'application.

```dotenv
DISPLAY_PUBLIC_URL=https://display.example.test
AUTH_OIDC_PROVIDERS=authentik
AUTH_OIDC_AUTHENTIK_ISSUER=https://sso.example.test/application/o/twt-cast/
AUTH_OIDC_AUTHENTIK_CLIENT_ID=twt-cast
AUTH_OIDC_AUTHENTIK_CLIENT_SECRET_FILE=/run/secrets/authentik-client-secret
AUTH_OIDC_AUTHENTIK_LABEL=Authentik
```

Un résultat explicite `email_verified=false` reste négatif. Configurez la
correspondance de l'adresse chez le fournisseur avant d'autoriser le
provisionnement automatique.

## Authelia

Déclarez un client confidentiel avec le rappel
`https://display.example.test/login/oidc/authelia/callback`. La bibliothèque
peut lire l'adresse dans `userinfo` si le jeton d'identité n'en contient pas.

```dotenv
DISPLAY_PUBLIC_URL=https://display.example.test
AUTH_OIDC_PROVIDERS=authelia
AUTH_OIDC_AUTHELIA_ISSUER=https://sso.example.test
AUTH_OIDC_AUTHELIA_CLIENT_ID=twt-cast
AUTH_OIDC_AUTHELIA_CLIENT_SECRET_FILE=/run/secrets/authelia-client-secret
AUTH_OIDC_AUTHELIA_SCOPES=openid,email
AUTH_OIDC_AUTHELIA_LABEL=Authelia
```

Authelia et Authentik peuvent aussi être utilisés en mode proxy. Restreignez le
réseau au pair TCP qui transmet les en-têtes et configurez ce proxy pour écraser
toute valeur du client portant les mêmes noms.

```dotenv
AUTH_PROXY_TRUSTED_NETWORKS=192.0.2.7/32
AUTH_PROXY_USER_HEADER=Remote-User
AUTH_PROXY_EMAIL_HEADER=Remote-Email
```

## Cloudflare Access

Renseignez le domaine de l'équipe et le tag d'audience de l'application Access.
Le contrôleur vérifie l'assertion signée `Cf-Access-Jwt-Assertion` et son audience.

```dotenv
AUTH_PROXY_CLOUDFLARE_ACCESS_TEAM_DOMAIN=https://equipe-exemple.cloudflareaccess.com
AUTH_PROXY_CLOUDFLARE_ACCESS_AUDIENCE=tag-audience-de-l-application
```

## Liaison et preuves

Depuis une session locale, ouvrez **Compte** et choisissez **Lier**. Présentez
le mot de passe de ce compte et son second facteur lorsqu'il est actif, puis
confirmez chez le fournisseur. La paire émetteur et sujet détermine le compte.
Par défaut une identité inconnue est refusée. Pour autoriser la création de
nouveaux comptes OIDC, utilisez une liste exacte de domaines par fournisseur,
par exemple `AUTH_OIDC_KEYCLOAK_PROVISION_DOMAINS=example.test`. La création exige
une adresse vérifiée et libre. Les espaces et droits se règlent dans TWT Cast.

Pour un changement sensible depuis une session OIDC, choisissez **Confirmer mon
identité** puis envoyez le formulaire après le retour. Le fournisseur reçoit
`prompt=login` avec `max_age=60`. La preuve du même sujet est consommée avec la
mutation. En mode proxy, une preuve locale reste disponible si elle est permise
pour le compte. La déconnexion ferme la session TWT Cast.

## Jetons d’API personnels

Un programme peut piloter vos écrans avec un jeton, créé dans **Compte et accès**
de la console (`TWT_CAST_CONSOLE_APP=1`) après la même preuve que les autres
changements sensibles. Le jeton n’est montré qu’une fois : le contrôleur n’en garde
que l’empreinte. Placez l’en-tête dans un fichier privé, hors de l’historique du terminal :

```text
Authorization: Bearer dct_…
```

```bash
curl --header @jeton.txt https://controleur.example.test/app/api/state
```

Les commandes sont les formulaires de la console, sans champ `csrf`, et leurs
réponses sont en JSON :

| Route | Usage |
|---|---|
| `GET /app/api/state` | Lire les écrans et les ressources |
| `POST /displays/{id}/{action}` | Page (`url`), `refresh`, `power`, `update-channel`, `revoke` |
| `POST /pair`, `/pair/discovered`, `/remote/claim`, `/reader/claim` et leur confirmation | Ajouter un écran |
| `POST /relay/{resource}/{action}` | Ressources partagées |

Partout ailleurs, le jeton est refusé : il ne donne accès ni au compte, ni aux jetons
d’API, ni aux jetons d’enrôlement, ni aux pages enregistrées, ni au calendrier. Une page
envoyée avec un jeton compte comme un changement à la main : elle reste jusqu’au
prochain changement prévu par le [calendrier](exploitation.md#calendrier-daffichage).

Le jeton cesse de fonctionner à sa date de fin, à sa révocation, à la suppression du
compte ou après `restore-invalidate`. Reprendre le compte révoque tous ses jetons :
récupération par e-mail, `reset-password`, ou nouveau `DISPLAY_ADMIN_PASSWORD` dans la
configuration. Changer soi-même de mot de passe dans la console ne les révoque pas. Les
jetons ne sont pas disponibles avec un mot de passe partagé.

## Migration et retour à la version Python

À l'ouverture d'une base v8, le contrôleur Rust conserve une sauvegarde
`controller.sqlite3.v8-*.bak` avant de migrer la base vers le schéma v9.
Les sessions locales Python encore valides restent utilisables après la
migration et le redémarrage du contrôleur Rust avec les mêmes données et clés.
Avec un mot de passe partagé, il faut se reconnecter une fois.

Pour revenir au contrôleur Python v0.8.3-beta1, arrêtez le contrôleur Rust puis
restaurez le jeu de données v8 dans un répertoire distinct, en plaçant la
sauvegarde v8 sous le nom `controller.sqlite3` avec les clés correspondantes.
Utilisez ce répertoire dans `DISPLAY_DATA_DIR` pour exécuter `restore-invalidate`
avec la version Python avant de la redémarrer. Le fichier v9 et les données
écrites depuis la migration restent dans le répertoire du contrôleur Rust.
[Procédure de restauration](exploitation.md#sauvegarde-et-restauration)
