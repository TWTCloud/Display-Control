# Installer la bêta 0.8.3 avec Docker

Cette bêta a été publiée sous l’ancien nom de TWT Cast, Display Control : son interface, son image et son service Compose le portent encore. La suivante, [0.9.0-beta1](notes-0.9.0-beta1.md), n’est pas encore publiée ; elle ouvre une nouvelle console à la même adresse. Pour y passer, voir [passer à TWT Cast](passage-twt-cast.md).

[Préversion v0.8.3-beta1](https://github.com/TWTCloud/twt-cast/releases/tag/v0.8.3-beta1) · [Paquet GHCR](https://github.com/orgs/TWTCloud/packages/container/package/display-control)

Cette préversion distribue l’image publique historique **0.8.3-beta.1**, pour **Linux x86-64 (`linux/amd64`)**. Docker installe le contrôleur web et l’agent Python dans un conteneur Debian 13. Il n’installe ni service natif, ni paquet APT sur l’hôte.

## Démarrer le contrôleur

Prérequis : un hôte Linux x86-64, Docker Engine et le plugin Docker Compose v2.
Depuis un dossier de travail vide :

```bash
git clone --branch v0.8.3-beta1 --depth 1 https://github.com/TWTCloud/twt-cast.git
cd twt-cast
docker compose -f compose/controller.yaml pull
docker compose -f compose/controller.yaml up -d
docker compose -f compose/controller.yaml logs --tail 20
```

Sur cette machine, ouvrir **https://127.0.0.1:8780/setup**. L’exemple limite l’écoute publiée à la boucle locale ; il ne rend pas le contrôleur accessible depuis Internet ou le LAN. Le certificat est auto-signé. Son empreinte figure dans les journaux : la vérifier avant de lui accorder confiance pour cette installation.

Le premier compte est protégé par un code privé, à lire sur cette machine :

```bash
docker compose -f compose/controller.yaml exec display-control cat /var/lib/display-control/setup.code
```

Saisir ce code dans la page de configuration et créer son compte. Le fichier disparaît une fois le compte créé. Ne pas partager le code. L’inscription publique, SMTP, MQTT et le relais expérimental restent désactivés dans cet exemple.

Les données, le certificat et les clés restent dans le volume Docker nommé du projet. `docker compose -f compose/controller.yaml down` arrête et retire le conteneur sans retirer ce volume. **Ne pas ajouter `--volumes` pour conserver les données.** Sauvegarder le volume à froid avant une mise à jour.

## Image et version exactes

```bash
docker pull --platform linux/amd64 ghcr.io/twtcloud/display-control:v0.8.3-beta1
```

Le Compose du contrôleur utilise directement la référence immuable :

```text
ghcr.io/twtcloud/display-control@sha256:4dde7cdd37cc76518b577ab37caf56d677bd9575e6ddf8496b60ae1a63b4c917
```

`v0.8.3-beta1` et l’ancien tag `0.8.3-beta.1` désignent ce même manifeste `linux/amd64`. La version embarquée reste `0.8.3-beta.1`. Il s’agit d’un alias de distribution de l’image historique, sans reconstruction. Ses sources exactes (révision historique `3481a9e7540c719580bd4fde0f2e7684e5911e64`) sont sous le tag Git `v0.8.3-beta1` et dans l’archive source historique ; la branche `main` continue le développement et peut en différer. Les métadonnées OCI historiques pointent toujours vers le catalogue TWTCloud. Le tag Git de cette préversion inclut aussi les tests, les guides et les fichiers Compose publics.

## Installer un agent d’affichage

La même image contient l’agent, sélectionné par `DISPLAY_ROLE=client`, et le mode combiné `both`. Le [Compose complet](../compose/compose.yaml) est destiné à une machine Linux avec une session **X11** et un écran ; il monte le socket X11 et le fichier Xauthority. Le [fichier d’exemple](../.env.example) décrit les adresses, les sorties et l’appairage.

Depuis la racine du dépôt, copier `.env.example` vers `.env`, protéger ce fichier avec `chmod 600 .env`, puis adapter notamment l’adresse du contrôleur, l’identité de l’agent, les sorties, Xauthority, les UID/GID et un chemin de données absolu accessible à cet utilisateur. Lancer ensuite :

```bash
docker compose --env-file .env -f compose/compose.yaml config --quiet
docker compose --env-file .env -f compose/compose.yaml pull
docker compose --env-file .env -f compose/compose.yaml up -d
```

Le contrôleur seul n’affiche pas automatiquement du contenu sur un écran. L’appairage, le rendu graphique et les périphériques doivent être qualifiés sur la machine d’affichage. La recette Linux du contrôleur ne vaut pas essai d’un écran physique, d’ARM, de Windows ou de macOS.

## Et ensuite

Le [guide d’exploitation](exploitation.md) décrit l’appairage, les écrans hors du réseau local, les comptes, l’accès depuis Internet, MQTT, la restauration et les commandes.

## Sources et licences

[Dépôt public](https://github.com/TWTCloud/twt-cast) · [Sources historiques](https://github.com/TWTCloud/.github/releases/tag/display-control-v0.8.3-beta.1).
TWT Cast est sous [AGPL-3.0-only](../LICENSE) ; les composants tiers gardent leurs licences, décrites dans les [notices](../THIRD_PARTY_NOTICES.md).

Une installation APT native n’est pas distribuée par cette Release Docker.
