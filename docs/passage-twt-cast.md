# Passer de Display Control 0.8.3 à TWT Cast

Display Control s’appelle désormais TWT Cast. Vos comptes, vos écrans appairés et leurs
pages sont conservés.

**Mettez à jour vers la [0.9.0-beta1](notes-0.9.0-beta1.md)**, première version
de TWT Cast : la 0.8.3 ne reçoit plus de correctif. La CI joue ce passage à chaque
changement, depuis la vraie 0.8.3.

Faites la mise à jour du contrôleur d’abord, puis celle des agents. Un agent 0.8.3 reste
utilisable avec un contrôleur TWT Cast. Avec un mot de passe partagé, vous vous reconnectez
une fois.

L’adresse du contrôleur ouvre ensuite la nouvelle console, avec les mêmes comptes. Pour
garder les anciennes pages, ajoutez `TWT_CAST_CONSOLE_APP=0` à ses réglages.

Un retour arrière rend les données telles qu’elles étaient avant la mise à jour : ce qui a
changé depuis est perdu, y compris un mot de passe changé ou un accès retiré.

Avant de relancer la 0.8.3, la commande `restore-invalidate` prépare ces données. Sans
elle, un écran distant ou un lecteur web dont la page a changé depuis serait refusé.
Lisez ensuite [Après un retour arrière](#après-un-retour-arrière).

## Contrôleur avec Docker

Dans l’ancien dossier, arrêtez le contrôleur. Son volume est conservé :

```bash
docker compose -f compose/controller.yaml down
```

Dans le nouveau dossier, désignez l’image TWT Cast, puis copiez les données dans le nouveau
volume avant de démarrer :

```bash
export DISPLAY_IMAGE=ghcr.io/twtcloud/twt-cast@sha256:76cb77ef43eb196757ab334f1989c5eb1483ea0066725144ce8b707fe53b1ed0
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

Connectez-vous et vérifiez vos écrans.

**Revenir en arrière.** Arrêtez le nouveau contrôleur. L’ancien volume n’a pas changé ; ne
faites jamais tourner les deux en même temps. Dans l’ancien dossier :

```bash
docker compose -f compose/controller.yaml run --rm --no-deps display-control python3 -m display_control restore-invalidate
```

```bash
docker compose -f compose/controller.yaml up -d
```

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

**Revenir en arrière.** La 0.8.3 n’ouvre pas la base d’un contrôleur TWT Cast. Arrêtez-le,
remettez la sauvegarde complète à la place du dossier `DISPLAY_DATA_PATH`. En mode `both`,
préparez les données depuis l’ancien dossier :

```bash
docker compose --env-file .env -f compose/compose.yaml run --rm --no-deps display-control python3 -m display_control restore-invalidate
```

Relancez ensuite l’ancien Compose.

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

**Revenir en arrière.** Réinstallez les paquets 0.8.3 ; `apt` retire ceux de TWT Cast :

```bash
sudo systemctl stop twt-cast-server.service
```

```bash
sudo apt install ./display-control_0.8.3.beta1-1_all.deb ./display-control-server_0.8.3.beta1-1_all.deb
```

Mettez les nouvelles données de côté, puis remettez la sauvegarde :

```bash
sudo mv /var/lib/private/twt-cast /var/lib/private/twt-cast-retire
```

```bash
sudo rm -f /var/lib/twt-cast /var/lib/display-control
```

```bash
sudo tar -C /var/lib/private -xpf display-control-0.8.3.tar
```

```bash
sudo DISPLAY_DATA_DIR=/var/lib/private/display-control display-control restore-invalidate
```

```bash
sudo systemctl enable --now display-control-server.service
```

## Ansible

Voir [Reprendre une installation Display Control](../ansible/README.md#reprendre-une-installation-display-control).

**Revenir en arrière.** Arrêtez le nouveau conteneur, remettez les sauvegardes de
`/opt/display-control` et du dossier de données à leur place. Sur le contrôleur, lancez
`restore-invalidate` depuis `/opt/display-control`, comme pour le mode `both`. Relancez
ensuite votre ancien déploiement.

## Après un retour arrière

`restore-invalidate` ferme les sessions, annule les codes de secours et les appairages en
attente, et désactive les ressources publiées. Sur l’ancien tableau de bord :

- reconnectez-vous et régénérez vos codes de secours ;
- choisissez de nouveau la page de chaque écran du réseau local, ou rallumez-le : il garde
  la dernière page reçue, même si le tableau de bord en indique une autre ;
- réassociez chaque lecteur web avec « Réassocier ce lecteur » ;
- réactivez vos ressources.

## Ce qui garde l’ancien nom

Quelques noms techniques ne changent pas, pour ne pas perdre un appairage ni créer des
entités en double dans Home Assistant : voir le
[relevé du changement de nom](plans/2026-12-27-twt-cast.md#ce-qui-garde-lancien-nom).
Votre application d’authentification affiche aussi l’ancien nom pour un second facteur déjà
activé ; ses codes restent valables.
