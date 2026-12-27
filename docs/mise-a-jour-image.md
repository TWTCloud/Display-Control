# Mettre à jour l’image et les dépendances

Monter de version est une décision volontaire, correctifs de sécurité compris :
l’épinglage fige les paquets, donc aussi leurs vulnérabilités connues.

## Base Debian et paquets APT

Le `Dockerfile` compile l’application dans l’image de construction Rust et
copie le binaire dans l’image d’exécution Debian 13. Le digest de
`debian:13-slim` et l’horodatage `DEBIAN_SNAPSHOT` vont ensemble. Les deux
étages utilisent ce même instantané pour les paquets APT.

1. Lire le digest actuel de la base.

   ```bash
   docker buildx imagetools inspect debian:13-slim
   ```

2. Si le digest a changé, actualiser le `FROM` Debian et `DEBIAN_SNAPSHOT` ensemble.
   L’horodatage de la base est dans son fichier
   `/etc/apt/sources.list.d/debian.sources`.
3. Si le digest n’a pas changé mais que Debian publie un correctif utile, avancer
   seulement `DEBIAN_SNAPSHOT`.
4. Un paquet déjà présent dans la base n’est pas mis à jour si les dépendances de
   l’application acceptent sa version : le nommer dans la ligne `apt-get install`.
5. Si la chaîne Rust change, actualiser aussi le digest de l’image de construction
   et les versions utilisées par la recette Debian et `rust/rust-toolchain.toml`.
   Ce dernier nomme la version exacte contenue dans l’image (`RUST_VERSION`, par
   exemple `1.99.1`) : au moindre écart, rustup en télécharge une autre et compile
   avec elle. Dependabot ne met à jour que le `Dockerfile`.
6. Si Node change, actualiser ensemble le digest de l’étape `console` du
   `Dockerfile`, celui de la recette Debian (`packaging/public-debian/qualify.sh`),
   `.node-version` et la version du workflow `Public source qualification`.
7. Ouvrir une PR. Sur GitHub hébergé `ubuntu-24.04`, le contrôle
   `Public source qualification` construit l’image et exécute la qualification
   depuis ce commit. Son journal donne les versions installées.

`snapshot.debian.org` est un service tiers, parfois lent. Si un téléchargement
échoue, relancer le contrôle plus tard.

## Dépendances Rust

Déclarer les dépendances dans `rust/Cargo.toml` et enregistrer avec elles
`rust/Cargo.lock`. Dependabot suit cet écosystème. Pour une mise à jour ciblée,
utiliser `cargo update -p` depuis `rust/` avec le nom de la dépendance.
La construction Docker et la recette Debian utilisent le verrou avec `--locked`.
La CI contrôle les licences des dépendances Cargo avec
`cargo deny --locked check licenses`. Le lecteur JavaScript reste embarqué
depuis `twt_cast/reader` et conserve sa suite `node --test`.

## Dépendances de la console

Les versions sont exactes dans `console/package.json` et verrouillées dans
`console/package-lock.json`. Dependabot suit cet écosystème. Avant de fusionner
une mise à jour, relire `THIRD_PARTY_NOTICES.md` et, pour Kumo, les règles de
`console/src/theme.css` qui dépendent de son code. Vérifier ensuite dans un
navigateur que la politique de contenu ne refuse rien.

## Avant de publier une image

`THIRD_PARTY_NOTICES.md` et `THIRD_PARTY_PACKAGES.tsv` conservent la provenance
de la dernière image publiée. Pour préparer les notices d’un nouveau candidat,
utiliser l’image finale et les sources Debian correspondantes, puis ajouter
l’inventaire et les licences issus du verrou Cargo du même commit.
Le job qui a construit l’image peut relever les paquets Debian avec cette commande.

```bash
docker run --rm --network none --entrypoint dpkg-query IMAGE \
  -W -f '${binary:Package}\t${Version}\t${source:Package}\t${source:Version}\n'
```

## Correctifs intégrés

| `DEBIAN_SNAPSHOT` | Correctifs ajoutés |
|---|---|
| `20261227T000000Z` | [Chromium](https://security-tracker.debian.org/tracker/DSA-6723-1) |
| `20261218T000000Z` | [shadow](https://security-tracker.debian.org/tracker/DSA-6714-1) |
| `20261211T000000Z` | [glibc](https://security-tracker.debian.org/tracker/DSA-6693-1), [D-Bus](https://security-tracker.debian.org/tracker/DSA-6692-1), [OpenSSL](https://security-tracker.debian.org/tracker/DSA-6682-1) |
