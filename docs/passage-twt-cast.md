# Passer de Display Control 0.8.3 à TWT Cast

Display Control s’appelle désormais TWT Cast. Vos comptes, vos écrans appairés et leurs
pages sont conservés.

**Aucune version TWT Cast n’est encore publiée.** D’ici là, gardez la 0.8.3 : elle continue
de fonctionner. La CI joue ce passage à chaque changement, depuis la vraie 0.8.3.

Faites la mise à jour du contrôleur d’abord, puis celle des agents. Un agent 0.8.3 reste
utilisable avec un contrôleur TWT Cast.

## Contrôleur avec Docker

Dans l’ancien dossier, arrêtez le contrôleur. Son volume est conservé :

```bash
docker compose -f compose/controller.yaml down
```

Dans le nouveau dossier, désignez l’image TWT Cast, puis copiez les données dans le nouveau
volume avant de démarrer :

```bash
export DISPLAY_IMAGE=ghcr.io/twtcloud/twt-cast:VERSION
```

```bash
docker compose -f compose/controller.yaml create
```

```bash
docker run --rm --volume display-control-controller_controller-data:/avant:ro --volume twt-cast-controller_controller-data:/apres "$DISPLAY_IMAGE" cp -a /avant/. /apres/
```

```bash
docker compose -f compose/controller.yaml up -d
```

Connectez-vous et vérifiez vos écrans. Pour revenir en arrière, arrêtez le nouveau
contrôleur et relancez l’ancien : son volume n’a pas changé. Ne faites jamais tourner les
deux en même temps.

## Agent ou mode `both` avec Docker

Vérifiez que `DISPLAY_DATA_PATH` est un chemin absolu dans votre `.env`, et sauvegardez ce
dossier. Dans l’ancien dossier :

```bash
docker compose --env-file .env -f compose/compose.yaml down
```

Copiez `.env` dans le nouveau dossier sans changer `DISPLAY_DATA_PATH`, remplacez
`DISPLAY_IMAGE`, puis :

```bash
docker compose --env-file .env -f compose/compose.yaml up -d
```

L’affichage de TWT Cast demande deux profils de sécurité : voir
[Utiliser les artefacts Rust](exploitation.md#utiliser-les-artefacts-rust).

## Paquets Debian

Sauvegardez d’abord les données, service arrêté :

```bash
sudo systemctl stop display-control-server.service
```

```bash
sudo tar -C /var/lib/private -cpf display-control-0.8.3.tar display-control
```

Installez ensuite les paquets `twt-cast` des mêmes rôles ; `apt` retire les anciens :

```bash
sudo apt install ./twt-cast_*_amd64.deb ./twt-cast-server_*_all.deb
```

```bash
sudo systemctl start twt-cast-server.service
```

Les données passent dans `/var/lib/twt-cast`. Le service reste activé s’il l’était. Les
réglages de `/etc/display-control/server.env` sont toujours lus ; ceux de
`/etc/twt-cast/server.env` ont priorité. Les commandes `display-control` et
`display-control-client` lancent TWT Cast. Un agent garde son dossier
`~/.local/state/display-control`.

## Ansible

Voir [Reprendre une installation Display Control](../ansible/README.md#reprendre-une-installation-display-control).

## Ce qui garde l’ancien nom

Quelques noms techniques ne changent pas, pour ne pas perdre un appairage ni créer des
entités en double dans Home Assistant : voir le
[relevé du changement de nom](plans/2026-12-27-twt-cast.md#ce-qui-garde-lancien-nom).
Votre application d’authentification affiche aussi l’ancien nom pour un second facteur déjà
activé ; ses codes restent valables.
