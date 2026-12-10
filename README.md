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

Ouvrir **https://127.0.0.1:8780/setup** sur l’hôte Linux. Le [guide d’installation](docs/installation.fr.md) explique le certificat auto-signé, le code privé du premier compte, les données persistantes et l’agent d’affichage X11. L’exemple démarre uniquement le contrôleur, accessible sur la boucle locale.

L’image contient l’application Python, son interface web et l’agent dans Debian 13. Cette installation Docker n’installe pas de paquet APT ni de service natif sur l’hôte.

## Version et provenance

Le tag de distribution **v0.8.3-beta1** désigne l’image historique **0.8.3-beta.1**, sans reconstruction. Le Compose utilise son digest immuable :

```text
ghcr.io/twtcloud/display-control@sha256:4dde7cdd37cc76518b577ab37caf56d677bd9575e6ddf8496b60ae1a63b4c917
```

Les sources applicatives et le Dockerfile correspondent à la révision historique `3481a9e7540c719580bd4fde0f2e7684e5911e64`. La [publication historique](https://github.com/TWTCloud/.github/releases/tag/display-control-v0.8.3-beta.1) conserve son archive source. Les métadonnées OCI historiques pointent toujours vers le catalogue TWTCloud. La Release de ce dépôt fournit également les guides, Compose et tests publics qualifiés.

Display Control est sous [GNU AGPLv3](LICENSE). Voir les [notices et licences tierces](THIRD_PARTY_NOTICES.md).

## Développer et vérifier ce snapshot

Ce dépôt contient le contrôleur et l’agent Python de la bêta publique historique
`0.8.3-beta.1`, avec ses fichiers web embarqués, sa licence et les notices de
sa distribution. Il ne contient aucun historique Git ni procédure d’exploitation.
Les sources de l’application et le Dockerfile sont inchangés par rapport à
l’archive publique de cette édition. Les exemples Compose utilisent son digest.

Voir le [guide public](docs/installation.fr.md), l’exemple [.env.example](.env.example)
et le [contrat lecteur](contracts/reader-v2-tables.md).
Ne pas enregistrer les fichiers `.env`, les données ni les identifiants réels.

Les tests doivent tourner sur un runner Linux isolé. Dans un environnement Python
3.13 jetable, installer `requirements.lock` avec `pip --require-hashes`, puis lancer
`python -W default -m unittest discover -s tests -v`. Le contrat frontend se vérifie
avec `node tests/reader_frontend_checks.mjs`. La compilation et les essais du
conteneur amd64, les vérifications Qt/agent et les scans d’image restent des
qualifications distinctes sur runner ; un contrôle statique ne les remplace pas.
Les anciens tests du système privé de livraison, d’APT et de gouvernance CI ne
font pas partie de cette sélection autonome.
