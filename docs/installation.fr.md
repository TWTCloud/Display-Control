# Display Control

[English version](https://github.com/TWTCloud/.github/tree/main/display-control)

Display Control permet de gérer des bornes Linux et des écrans d’affichage dynamique depuis un contrôleur web. Le contrôleur gère les écrans et leurs contenus. Un agent installé sur chaque machine d’affichage lance le lecteur de la borne et remonte son état.

## Télécharger la bêta

La bêta publique est disponible pour **Linux sur x86-64** (`linux/amd64`). La même image contient le contrôleur et l’agent d’affichage. Utilisez `DISPLAY_ROLE=server` pour le contrôleur ou `DISPLAY_ROLE=client` pour l’agent.

```sh
docker pull ghcr.io/twtcloud/display-control:beta
```

Le tag `0.8.3-beta.1` sélectionne cette édition. Son empreinte figure dans la publication pour les déploiements qui doivent rester figés.

```sh
docker pull ghcr.io/twtcloud/display-control:0.8.3-beta.1
```

## Code source et licences

L’application Display Control est distribuée sous licence **AGPL-3.0-only**. Les composants tiers conservent leurs licences respectives. Les sources de l’application et des paquets Debian, les notices et les sommes SHA-256 sont disponibles dans la [publication `0.8.3-beta.1`](https://github.com/TWTCloud/.github/releases/tag/display-control-v0.8.3-beta.1). [Sources de l’édition précédente](https://github.com/TWTCloud/.github/releases/tag/display-control-dev-v26.48.1)

[GitHub Container Registry](https://github.com/orgs/TWTCloud/packages/container/package/display-control) · [Contacter TWT Cloud](https://www.twtcloud.com/fr/)
