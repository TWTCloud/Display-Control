# Display Control

Contrôleur web et agent Linux pour des écrans d’affichage dynamique.

**[Télécharger v0.8.3-beta1](https://github.com/TWTCloud/Display-Control/releases/tag/v0.8.3-beta1)** · **[Installer avec Docker](docs/installation.fr.md)** · [Paquet GHCR](https://github.com/orgs/TWTCloud/packages/container/package/display-control)

## Installation Docker

La bêta publique est disponible pour **Linux x86-64 (`linux/amd64`)** :

```bash
docker pull --platform linux/amd64 ghcr.io/twtcloud/display-control:v0.8.3-beta1
```

Pour démarrer le contrôleur web avec stockage persistant :

```bash
git clone --branch v0.8.3-beta1 --depth 1 https://github.com/TWTCloud/Display-Control.git
cd Display-Control
docker compose -f compose/controller.yaml pull
docker compose -f compose/controller.yaml up -d
```

Ouvrir **https://127.0.0.1:8780/setup** sur l’hôte Linux. Le [guide d’installation](docs/installation.fr.md) explique le certificat auto-signé, le code privé du premier compte, les données persistantes et l’agent d’affichage X11. Le [guide d’exploitation](docs/exploitation.md) couvre ensuite l’appairage, l’accès distant, les comptes, MQTT, la restauration et les commandes. L’exemple démarre uniquement le contrôleur, accessible sur la boucle locale.

L’image contient l’application Python, son interface web et l’agent dans Debian 13. Cette installation Docker n’installe pas de paquet APT ni de service natif sur l’hôte.

## Version et provenance

Le tag de distribution **v0.8.3-beta1** désigne l’image historique **0.8.3-beta.1**, sans reconstruction. Le Compose utilise son digest immuable :

```text
ghcr.io/twtcloud/display-control@sha256:4dde7cdd37cc76518b577ab37caf56d677bd9575e6ddf8496b60ae1a63b4c917
```

Les sources exactes de cette image (révision historique `3481a9e7540c719580bd4fde0f2e7684e5911e64`) sont sous le tag Git [`v0.8.3-beta1`](https://github.com/TWTCloud/Display-Control/tree/v0.8.3-beta1) de ce dépôt et dans l’archive source de la [publication historique](https://github.com/TWTCloud/.github/releases/tag/display-control-v0.8.3-beta.1). La branche `main` continue le développement : elle peut différer de l’image publiée. Les métadonnées OCI historiques pointent toujours vers le catalogue TWTCloud. La Release de ce dépôt fournit également les guides, Compose et tests publics qualifiés.

Display Control est sous [GNU AGPLv3](LICENSE). Voir les [notices et licences tierces](THIRD_PARTY_NOTICES.md).

## Développer

Ce dépôt est la ligne de développement de Display Control : contrôleur et agent
Python, fichiers web embarqués, tests et recettes Docker et Debian. Son historique
Git commence à la bêta publique `0.8.3-beta.1`. Les exemples Compose utilisent le
digest de la dernière image publiée, pas le code de `main`.

Voir le [guide public](docs/installation.fr.md), la [mise à jour de l’image et des dépendances](docs/mise-a-jour-image.md), l’exemple [.env.example](.env.example)
et le [contrat lecteur](contracts/reader-v2-tables.md).
Ne pas enregistrer les fichiers `.env`, les données ni les identifiants réels.
Avant de proposer un changement, lire [CONTRIBUTING.md](CONTRIBUTING.md).

Dans un environnement Python 3.13 jetable :

```bash
python -m pip install --require-hashes -r requirements.lock
python -W default -m unittest discover -s tests -v
node --test tests/reader_frontend_checks.mjs
```

Chaque PR passe par le workflow `Public source qualification`, sur un runner Linux
x86-64 : tests Python et frontend, essai du contrôleur avec l’image publiée puis avec
l’image construite depuis le commit, tests du relais dans cette image, assemblage et
installation des paquets Debian. Le rendu graphique de l’agent, un écran physique et
les scans d’image restent des vérifications séparées.
