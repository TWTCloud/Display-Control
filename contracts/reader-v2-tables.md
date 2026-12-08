# Tables du contrat lecteur v2

Les tests des fixtures lisent ces deux tables. La [spécification du lot 3](../docs/specs/lot-3-lecteur-web.md) définit les champs, les plafonds et le parcours.

## Messages v2

| Message | Champs / signification |
|---|---|
| `hello` | `protocol_minor=0`, `client_kind`, version/build, `instance` (identifiant d’instance du client, §5.5) et liste d’**annonces** de surface : clé de sortie, capacités, `applied_revision`. Web : ticket à usage unique, le cookie lecteur ayant déjà été exigé à l’upgrade (§6). Docker : jeton d’écran par sortie, ou jeton d’enrôlement, ou rien (voie du code). Aucun cookie admin accepté. |
| `welcome` | Heure serveur, heartbeat 20 s, silence maximal toléré 60 s (§5.5), identifiants résolus, générations et capacités acceptées. |
| `code` | Contrôleur vers Docker, repris du v1 (**[Existant]** `remote.py:31`, `remote_hub.py:162`) : sortie, code d’enrôlement de 8 caractères, `expires_at`. Seule la voie « code sur l’écran » du lot 2 l’emploie; le navigateur obtient son code par l’API d’appairage (§7.1). |
| `enrolled` | Contrôleur vers Docker, repris du v1 (**[Existant]** `remote.py:31`, `remote_hub.py:189-191`) : par sortie, `screen_token` et `success_url`. L’agent n’en retient que le chemin (§5.6). |
| `snapshot` / `state` | État complet des surfaces autorisées : génération, révision, contenu `{kind:web_url,url}` et `power` seulement si supporté. Un snapshot suit chaque connexion; un state suit une modification. |
| `heartbeat` / `heartbeat_ack` | Messages de connexion, sans clé de sortie : le `heartbeat` n’a pas de champ propre, le `heartbeat_ack` porte l’heure serveur. Ils renouvellent le bail et la présence de toutes les surfaces de la connexion; la génération voyage dans les messages de surface, chacune ayant la sienne (**[Proposition]** T0 : le texte du 9 octobre leur attribuait « la génération courante », ce qu’une connexion à 16 surfaces ne peut pas porter). |
| `release` | Le client libère le bail et la génération de son instance (arrêt propre, `pagehide`). Envoyé au mieux : son absence n’est jamais supposée (§5.5). |
| `state_ack` | Surface, génération, révision appliquée, résultat, statut de rendu et erreur normalisée; aucune révision supérieure à la dernière poussée. |
| `command` | Surface/génération, UUID, action, révision cible, échéance serveur. |
| `command_received` / `execute_grant` | Le client enregistre l’UUID localement **avant** de demander la consommation. Le serveur marque atomiquement la réception avant d’autoriser l’effet. Un doublon ne reçoit pas un second grant. Transitions et points de défaillance en §9. |
| `command_result` | UUID, génération et `applied/failed/unknown`; résultat idempotent, résultat contradictoire refusé. |
| `revoked` / `error` | Surface concernée ou code stable du catalogue §5.4; retrait de session/contenu ou fermeture selon l’erreur. |

## Codes du protocole v2

| Code | Contexte | Effet |
|---|---|---|
| `invalid_message` (**[Existant]**) | Frame mal formée, type inconnu ou interdit | Fermeture 1008 |
| `message_too_large` (**[Existant]**) | Frame ou enregistrement au-delà des plafonds | Fermeture 1008 |
| `unsupported_version` (**[Existant]**) | Majeure inconnue | Fermeture; l’agent Docker se replie (§5.6), la coque passe en `error` (§10.2) |
| `hello_timeout`, `nothing_to_serve`, `too_many_pending` (**[Existant]**) | Voies du lot 2 | Fermeture, comme en v1 |
| `enrolment_token_invalid` (**[Existant]**) | Jeton d’enrôlement refusé | Connexion conservée, comme en v1 |
| `screen_limit_reached`, `subscription_lapsed`, `entitlements_unavailable` | Admission Docker refusée par le lot 6 ; repris dans le catalogue v2 de la reprise du 23 octobre | Aucun jeton consommé ni sortie créée ; sorties déjà authentifiées conservées |
| `origin_refused` | Origin/credentials refusés avant upgrade, ou `client_kind` incohérent avec le profil candidat au hello (§6) | Avant upgrade : HTTP 403. Après upgrade : frame `error` avec ce code puis fermeture 1008, sans aucune opération applicative |
| `invalid_ticket` | Ticket absent, expiré ou rejoué | Fermeture 1008 |
| `session_expired` | Cookie lecteur inconnu ou expiré | HTTP 401; coque `expired` |
| `revoked` | Surface ou session révoquée, pierre tombale (§6.1) | HTTP 403 ou message; coque `revoked` |
| `already_open` | Bail tenu par une autre instance (§5.5) | HTTP 409 ou fermeture; coque `already_open` |
| `stale_generation` | Message d’une génération remplacée | Message ignoré, connexion fermée |
| `invalid_csrf` (**[Existant]**, `server.py:41`) | CSRF absent ou invalide | HTTP 403 |
| `too_many_attempts` (**[Existant]**) | Limiteur d’échecs | HTTP 429 avec `Retry-After` |
| `too_many_pairings` | Réserve d’appairage web pleine (§7.1) | HTTP 429 |
| `capability_missing` | Action non déclarée par la surface ou non reconnue | Refus avant écriture |
| `stale_revision` | Révision attendue périmée (§8) | HTTP 409 |
| `invalid_url`, `url_credentials_forbidden` (**[Existant]**, `common.py:185,187`), `https_url_required` (**[Existant]** mais levé aujourd’hui pour l’adresse d’un agent LAN, `common.py:135` ; il prend ici le sens « schéma autre que `https` », §10.5), `url_forbidden_origin` | Cible refusée (§10.5) | HTTP 422 |
| `display_offline`, `display_off` (**[Existant]**) | Création de commande refusée (§9) | HTTP 409 |
| `command_conflict` | Même UUID avec une autre charge, ou résultat contradictoire | HTTP 409 |
| `command_unknown` | UUID inconnu de cette surface | HTTP 404 |
