# Display Control v0.8.3-beta.1

Dépôt public : [TWTCloud/Display-Control](https://github.com/TWTCloud/Display-Control).

Source de l’image `ghcr.io/twtcloud/display-control-preview@sha256:4dde7cdd37cc76518b577ab37caf56d677bd9575e6ddf8496b60ae1a63b4c917` (`linux/amd64`) au commit `3481a9e7540c719580bd4fde0f2e7684e5911e64`.
Les fichiers de l’application, le Dockerfile, le contexte Docker et le texte
de licence proviennent de ce commit. L’inventaire des paquets et la notice
de distribution sont générés pour cette image. Dans l’image, le fichier
`display_control/build_version.txt` est généré durant le build.

Depuis la racine de l’archive, construire le conteneur avec les paramètres
de cette version.

```sh
docker build --platform linux/amd64 --build-arg APP_VERSION=0.8.3-beta.1 \
  -t display-control:v0.8.3-beta.1 .
```

Les [archives Debian correspondantes](https://github.com/TWTCloud/.github/releases/tag/display-control-dev-v26.48.1) comprennent
l’index et les textes de licence. Voir aussi la [page de cette version](https://github.com/TWTCloud/.github/releases/tag/display-control-v0.8.3-beta.1).
Voir [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Display Control est sous GNU AGPLv3. Voir [LICENSE](LICENSE).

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
