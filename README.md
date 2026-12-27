# TWT Cast

**Diffusez sur tous vos écrans.** Contrôleur web et agent Linux pour des écrans d’affichage dynamique.

**[www.twtcast.com](https://www.twtcast.com)** : présentation, captures et installation.

TWT Cast s’appelait Display Control. La seule version publiée, la bêta 0.8.3, porte encore ce nom, comme son image et ses paquets. La prochaine, [0.9.0-beta1](docs/notes-0.9.0-beta1.md), la remplacera : [mettez à jour dès sa publication](docs/passage-twt-cast.md).

**[Télécharger v0.8.3-beta1](https://github.com/TWTCloud/twt-cast/releases/tag/v0.8.3-beta1)** · **[Installer avec Docker](docs/installation.fr.md)** · [Paquet GHCR](https://github.com/orgs/TWTCloud/packages/container/package/display-control)

## Installation Docker de la bêta publiée

La bêta publique est disponible pour **Linux x86-64 (`linux/amd64`)** :

```bash
docker pull --platform linux/amd64 ghcr.io/twtcloud/display-control:v0.8.3-beta1
```

Pour démarrer le contrôleur web avec stockage persistant :

```bash
git clone --branch v0.8.3-beta1 --depth 1 https://github.com/TWTCloud/twt-cast.git
cd twt-cast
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

Les sources exactes de cette image (révision historique `3481a9e7540c719580bd4fde0f2e7684e5911e64`) sont sous le tag Git [`v0.8.3-beta1`](https://github.com/TWTCloud/twt-cast/tree/v0.8.3-beta1) de ce dépôt et dans l’archive source de la [publication historique](https://github.com/TWTCloud/.github/releases/tag/display-control-v0.8.3-beta.1). La branche `main` continue le développement : elle peut différer de l’image publiée. Les métadonnées OCI historiques pointent toujours vers le catalogue TWTCloud. La Release de ce dépôt fournit également les guides, Compose et tests publics qualifiés.

TWT Cast est sous [GNU AGPLv3](LICENSE). Voir les [notices et licences tierces](THIRD_PARTY_NOTICES.md).

## Développer

La branche `main` contient le contrôleur Rust et l’agent Linux qui pilote Chromium.
Le lecteur web reste en JavaScript dans `twt_cast/reader` et ses fichiers
sont embarqués avec les autres ressources web. L’historique Git commence à la
bêta publique `0.8.3-beta.1`. Les exemples Compose sélectionnent par défaut le
digest de cette bêta.

Voir le [guide public](docs/installation.fr.md), la [mise à jour de l’image et des dépendances](docs/mise-a-jour-image.md), l’exemple [.env.example](.env.example)
et le [contrat lecteur](contracts/reader-v2-tables.md).
Ne pas enregistrer les fichiers `.env`, les données ni les identifiants réels.
Avant de proposer un changement, lire [CONTRIBUTING.md](CONTRIBUTING.md).

La nouvelle interface web est dans `console` (React). Cargo l’embarque quand
`console/dist` existe, et se passe de Node sinon. Elle n’est servie sous `/app/`
qu’avec `TWT_CAST_CONSOLE_APP=1`.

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
