# TWT Cast

**Diffusez sur tous vos écrans.** Contrôleur web et agent Linux pour des écrans d’affichage dynamique.

**[twtcast.com](https://twtcast.com)** : présentation, captures et installation.

TWT Cast s’appelait Display Control. La bêta 0.8.3, publiée sous ce nom, ne reçoit plus de correctif : [mettez à jour](docs/passage-twt-cast.md).

**[Télécharger v0.9.0-beta1](https://github.com/TWTCloud/twt-cast/releases/tag/v0.9.0-beta1)** · **[Installer](docs/installation.fr.md)** ([English](docs/installation.en.md)) · [Nouveautés](docs/notes-0.9.0-beta1.md) · [Paquet GHCR](https://github.com/orgs/TWTCloud/packages/container/package/twt-cast)

## Installer avec Docker

La bêta est disponible pour **Linux x86-64 (`linux/amd64`)**. Pour démarrer le contrôleur web avec un stockage persistant :

```bash
git clone --branch v0.9.0-beta1 --depth 1 https://github.com/TWTCloud/twt-cast.git
cd twt-cast
docker compose -f compose/controller.yaml pull
docker compose -f compose/controller.yaml up -d
```

Ouvrez **https://127.0.0.1:8780/setup** sur l’hôte Linux. Le [guide d’installation](docs/installation.fr.md) explique le certificat auto-signé, le code privé du premier compte, les données persistantes, l’agent d’affichage et les paquets Debian 13. Le [guide d’exploitation](docs/exploitation.md) couvre ensuite l’appairage, l’accès distant, les comptes, MQTT, la restauration et les commandes. L’exemple démarre uniquement le contrôleur, accessible sur la boucle locale.

Pour qualifier un contrôleur sur Linux ARM64, utilisez l’[image Test ARM64](docs/update-channels.md#image-test-arm64) issue de `main`.

## Version et provenance

Le Compose désigne l’image par son empreinte, qui est aussi celle du tag `v0.9.0-beta1` :

```text
ghcr.io/twtcloud/twt-cast@sha256:76cb77ef43eb196757ab334f1989c5eb1483ea0066725144ce8b707fe53b1ed0
```

L’image et les paquets Debian viennent du commit [`3124c31`](https://github.com/TWTCloud/twt-cast/commit/3124c3108982d1d4a06ec618192d9e0a76d08eb2). Le code de l’application est identique sous le tag Git `v0.9.0-beta1`. La branche `main` continue le développement.

La bêta précédente reste disponible sous [`v0.8.3-beta1`](https://github.com/TWTCloud/twt-cast/releases/tag/v0.8.3-beta1), sans correctif.

`Copyright (C) 2026 TWT Cloud`. TWT Cast est sous [GNU AGPLv3](LICENSE), avec une [clause d’attribution](LICENSE_ADDITIONAL_TERMS). Voir les [notices et licences tierces](THIRD_PARTY_NOTICES.md).
La console donne le lien vers le code source de la version qui tourne. Pour une version modifiée,
indiquer l’adresse de son code dans `repository` ([rust/Cargo.toml](rust/Cargo.toml)).

## Développer

La branche `main` contient le contrôleur Rust et l’agent Linux qui pilote Chromium.
Le lecteur web reste en JavaScript dans `twt_cast/reader` et ses fichiers
sont embarqués avec les autres ressources web. L’historique Git commence à la
bêta publique `0.8.3-beta.1`. Les exemples Compose désignent la dernière bêta
publiée par son empreinte.

Voir le [guide public](docs/installation.fr.md), la [mise à jour de l’image et des dépendances](docs/mise-a-jour-image.md), l’exemple [.env.example](.env.example)
et le [contrat lecteur](contracts/reader-v2-tables.md).
Ne pas enregistrer les fichiers `.env`, les données ni les identifiants réels.
Avant de proposer un changement, lire [CONTRIBUTING.md](CONTRIBUTING.md).

La console web est dans `console` (React). Cargo l’embarque quand `console/dist`
existe, et se passe de Node sinon : le contrôleur sert alors les anciennes pages. Elle
s’ouvre sous `/app/`, sauf avec `TWT_CAST_CONSOLE_APP=0`.

La CI publique utilise des runners GitHub hébergés `ubuntu-24.04`, Rust 1.99 et Node 26.
Elle exécute ces vérifications sur le commit qualifié.

```bash
cd console
npm ci
npm test
npm run build
cd ../rust
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo deny --locked check licenses
cd ..
node --test tests/reader_frontend_checks.mjs
```

Le workflow `Public source qualification` lance `scripts/public/qualify.sh`.
Il construit l’image Debian 13 depuis les sources Rust, vérifie le démarrage HTTPS,
exécute les scénarios boîte noire et Keycloak, puis assemble et teste les paquets
Debian 13 amd64. La qualification vérifie aussi l’ouverture et la restauration
d’une base créée par la bêta Python. Les mesures graphiques du kiosque sous Xvfb
sont consignées dans les PR concernées. [Script de qualification](scripts/public/qualify.sh) · [Plan du portage](docs/specs/portage-rust.md)

Pour démarrer avec une image Rust locale, suivre le [guide d’exploitation](docs/exploitation.md#utiliser-les-artefacts-rust).
L’assemblage et l’installation des archives `.deb` sont décrits dans la [recette Debian](packaging/public-debian/README.md).
Le lot de bascule documente les [canaux test et stable](docs/update-channels.md) en français et en anglais.
