# Mettre à jour l’image et les dépendances

Monter de version est une décision volontaire, correctifs de sécurité compris :
l’épinglage fige les paquets, donc aussi leurs vulnérabilités connues.

## Base Debian et paquets APT

Deux épingles du `Dockerfile` vont ensemble : le digest de `debian:13-slim` et
`DEBIAN_SNAPSHOT`, l’horodatage de `snapshot.debian.org`.

1. Lire le digest actuel de la base :

   ```bash
   docker buildx imagetools inspect debian:13-slim
   ```

2. Si le digest a changé, actualiser le `FROM` et `DEBIAN_SNAPSHOT` ensemble.
   L’horodatage de la base est dans son fichier
   `/etc/apt/sources.list.d/debian.sources`.
3. Si le digest n’a pas changé mais que Debian publie un correctif utile, avancer
   seulement `DEBIAN_SNAPSHOT`.
4. Un paquet déjà présent dans la base n’est pas mis à jour si les dépendances de
   l’application acceptent sa version : le nommer dans la ligne `apt-get install`.
5. Ouvrir une PR. Le contrôle `Public source qualification` construit l’image et
   l’essaie ; son journal donne la version de chaque paquet installé.

`snapshot.debian.org` est un service tiers, parfois lent. Si un téléchargement
échoue, relancer le contrôle plus tard.

## Dépendances Python

Les versions suivent celles des paquets Debian que l’image installe. Quand elles
changent, aligner `requirements.in`, puis régénérer `requirements.lock` avec la
commande de son en-tête. La CI installe le verrou, pas `requirements.in`.

## Avant de publier une image

`THIRD_PARTY_NOTICES.md` et `THIRD_PARTY_PACKAGES.tsv` décrivent la dernière image
**publiée**, pas celle que construit `main`. Les régénérer depuis l’image finale,
avec les sources Debian correspondantes, avant toute publication :

```bash
docker run --rm --entrypoint dpkg-query IMAGE \
  -W -f '${binary:Package}\t${Version}\t${source:Package}\t${source:Version}\n'
```

## Correctifs intégrés

| `DEBIAN_SNAPSHOT` | Correctifs ajoutés |
|---|---|
| `20261211T000000Z` | [glibc](https://security-tracker.debian.org/tracker/DSA-6693-1), [D-Bus](https://security-tracker.debian.org/tracker/DSA-6692-1), [OpenSSL](https://security-tracker.debian.org/tracker/DSA-6682-1) |
