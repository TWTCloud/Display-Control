# Installer TWT Cast 0.9.0-beta1

Français · [English](installation.en.md)

[Préversion v0.9.0-beta1](https://github.com/TWTCloud/twt-cast/releases/tag/v0.9.0-beta1) · [Nouveautés et essais](notes-0.9.0-beta1.md) · [Paquet GHCR](https://github.com/orgs/TWTCloud/packages/container/package/twt-cast)

Pour **Linux x86-64 (`linux/amd64`)**. Vous utilisez déjà la 0.8.3, publiée sous le nom Display Control : suivez plutôt [passer à TWT Cast](passage-twt-cast.md).

## Démarrer le contrôleur avec Docker

Prérequis : un hôte Linux x86-64, Docker Engine et le plugin Docker Compose v2.
Depuis un dossier de travail vide :

```bash
git clone --branch v0.9.0-beta1 --depth 1 https://github.com/TWTCloud/twt-cast.git
cd twt-cast
docker compose -f compose/controller.yaml pull
docker compose -f compose/controller.yaml up -d
docker compose -f compose/controller.yaml logs --tail 20
```

Sur cette machine, ouvrez **https://127.0.0.1:8780/setup**. L’exemple limite l’écoute publiée à la boucle locale ; il ne rend pas le contrôleur accessible depuis Internet ou le réseau local. Le certificat est auto-signé. Son empreinte figure dans les journaux : vérifiez-la avant de lui accorder confiance pour cette installation.

Le premier compte est protégé par un code privé, à lire sur cette machine :

```bash
docker compose -f compose/controller.yaml exec twt-cast cat /var/lib/display-control/setup.code
```

Saisissez ce code dans la page de configuration et créez votre compte. Le fichier disparaît une fois le compte créé. Ne partagez pas le code. L’inscription publique, SMTP, MQTT et le relais expérimental restent désactivés dans cet exemple.

Les données, le certificat et les clés restent dans le volume Docker nommé du projet. `docker compose -f compose/controller.yaml down` arrête et retire le conteneur sans retirer ce volume. **N’ajoutez pas `--volumes` si vous voulez conserver les données.** Sauvegardez le volume à froid avant une mise à jour.

## Image et version exactes

Le Compose utilise directement la référence immuable :

```text
ghcr.io/twtcloud/twt-cast@sha256:76cb77ef43eb196757ab334f1989c5eb1483ea0066725144ce8b707fe53b1ed0
```

Le tag `v0.9.0-beta1` désigne ce même manifeste `linux/amd64`. L’image et les paquets Debian viennent du commit [`3124c31`](https://github.com/TWTCloud/twt-cast/commit/3124c3108982d1d4a06ec618192d9e0a76d08eb2) ; le code de l’application est identique sous le tag Git `v0.9.0-beta1`.

## Installer un agent d’affichage avec Docker

La même image contient l’agent, sélectionné par `DISPLAY_ROLE=client`, et le mode combiné `both`. Le [Compose complet](../compose/compose.yaml) est destiné à une machine Linux avec une session **X11** et un écran ; il monte le socket X11 et le fichier Xauthority. Le [fichier d’exemple](../.env.example) décrit les adresses, les sorties et l’appairage.

Depuis la racine du dépôt, copiez `.env.example` vers `.env`, protégez ce fichier avec `chmod 600 .env`, puis adaptez notamment l’adresse du contrôleur, l’identité de l’agent, les sorties, Xauthority, les UID/GID et un chemin de données absolu accessible à cet utilisateur. L’affichage demande aussi deux profils de sécurité, fournis dans `compose/kiosk`. Sur un hôte Debian 13 avec AppArmor :

```bash
sudo apparmor_parser -r -W compose/kiosk/twt-cast-kiosk
docker compose --env-file .env -f compose/compose.yaml -f compose/kiosk-rust.yaml config --quiet
docker compose --env-file .env -f compose/compose.yaml -f compose/kiosk-rust.yaml pull
docker compose --env-file .env -f compose/compose.yaml -f compose/kiosk-rust.yaml up -d
```

Le contrôleur seul n’affiche pas automatiquement du contenu sur un écran : [associez d’abord l’écran](exploitation.md#découverte-et-appairage-sur-le-réseau-local).

## Installer les paquets Debian 13

Téléchargez depuis la [préversion](https://github.com/TWTCloud/twt-cast/releases/tag/v0.9.0-beta1) les trois fichiers `.deb` et `SHA256SUMS` dans un même dossier, puis vérifiez-les :

```bash
sha256sum --check SHA256SUMS
```

Pour le contrôleur :

```bash
sudo apt install ./twt-cast_*_amd64.deb ./twt-cast-server_*_all.deb
sudo systemctl enable --now twt-cast-server.service
```

Ouvrez ensuite `https://ADRESSE:8780/setup`. Le code du premier compte se lit ainsi :

```bash
sudo cat /var/lib/twt-cast/setup.code
```

Le service écoute sur toutes les interfaces de la machine : réglez son pare-feu.

Pour l’agent, dans la session X11 de l’utilisateur :

```bash
sudo apt install ./twt-cast_*_amd64.deb ./twt-cast-client_*_amd64.deb
twt-cast-client
```

Ce sont des fichiers à télécharger, pas un dépôt APT : `apt upgrade` ne les mettra pas à jour.

## Langue de l’écran

La 0.9.0-beta1 affiche ses messages en français seulement. À partir de la version suivante, `DISPLAY_LANGUAGE` choisit la langue des messages de l’agent, dont le code d’appairage : `fr`, par défaut, ou `en`.

- **Docker** : ajoutez `DISPLAY_LANGUAGE=en` au fichier `.env`, puis relancez la commande `up -d`.
- **Paquet Debian** : lancez `DISPLAY_LANGUAGE=en twt-cast-client`, ou définissez la variable dans l’environnement de la session graphique.

Le lecteur web suit la langue du navigateur : français ou anglais, et français pour toute autre langue.

## Et ensuite

Le [guide d’exploitation](exploitation.md) décrit l’appairage, les écrans hors du réseau local, les comptes, l’accès depuis Internet, MQTT, la restauration et les commandes.

## Sources et licences

[Dépôt public](https://github.com/TWTCloud/twt-cast). TWT Cast est sous [AGPL-3.0-only](../LICENSE) ; les composants tiers gardent leurs licences, décrites dans les [notices](../THIRD_PARTY_NOTICES.md) et, pour les bibliothèques Rust, dans le fichier `THIRD_PARTY_RUST.txt` de la préversion.
