# TWT Cast 0.9.0-beta1

Display Control devient TWT Cast. C’est la première version sous ce nom, et la première
dont le contrôleur et l’agent sont écrits en Rust.

## Vous utilisez la 0.8.3 : mettez à jour

La 0.8.3 ne reçoit plus de correctif.

Vos comptes, votre second facteur, vos réglages, vos écrans appairés et leurs pages sont
conservés. Suivez [passer à TWT Cast](passage-twt-cast.md), et faites la sauvegarde
demandée : elle sert au retour arrière.

## Nouveautés

- **Calendrier d’affichage.** Choisissez à l’avance la page de chaque écran, par créneau,
  une fois ou chaque semaine, et l’heure à laquelle la recharger. Un créneau peut aussi
  faire alterner plusieurs pages, ou éteindre l’écran puis le rallumer.
  [Calendrier](exploitation.md#calendrier-daffichage)
- **Nouvelle console web**, ouverte par défaut, à la même adresse que l’ancien tableau de
  bord. Le calendrier, les pages enregistrées, les sessions ouvertes et les jetons d’API ne
  se trouvent que là. `TWT_CAST_CONSOLE_APP=0` garde les anciennes pages.
- **Corrections de sécurité** : mettez à jour.
- **La page reste à l’écran** quand le contrôleur ne répond plus, avec un signe discret.
- **Connexion par un fournisseur d’identité** : Keycloak, Authentik, Authelia ou Cloudflare
  Access. [Réglages](authentification.md)
- **Chromium** affiche désormais les pages de l’agent.
- **Nom d’un écran** choisi dès son ajout par adresse et code.
- **Rôle Ansible** pour installer le contrôleur et les écrans. [Rôle](../ansible/README.md)

## À savoir avant de mettre à jour

- **Linux x86-64 (`amd64`) seulement.** Les paquets demandent Debian 13.
- **Mettez à jour le contrôleur d’abord**, puis les agents. Un agent 0.8.3 reste utilisable
  avec le nouveau contrôleur.
- **Mot de passe partagé** : tout le monde se reconnecte une fois.
- **La console remplace le tableau de bord** à l’adresse du contrôleur, aussi après une
  mise à jour. Les QR codes des écrans y mènent.
- **Agent dans Docker** : l’affichage demande deux profils de sécurité sur la machine.
  [Installation](exploitation.md#utiliser-les-artefacts-rust)
- **Nouveaux noms** : image `ghcr.io/twtcloud/twt-cast`, paquets `twt-cast`, `-server` et
  `-client`, service `twt-cast-server.service`. Les réglages `DISPLAY_*` ne changent pas.
- **Retour arrière** : la 0.8.3 n’ouvre pas une base déjà mise à jour. Il passe par la
  sauvegarde ou par l’ancien volume Docker, et perd ce qui a changé depuis. Quelques
  gestes suivent : [après un retour arrière](passage-twt-cast.md#après-un-retour-arrière).

## Ce qui a été essayé

À chaque changement, la CI installe la vraie 0.8.3, y crée un compte et un écran simulé,
fait la mise à jour, puis vérifie le compte, le certificat, l’écran et sa page. Avant un
retour arrière, elle change la page de l’écran :

| Installation | Mise à jour | Retour arrière |
|---|---|---|
| Contrôleur Docker, avec second facteur | essayée | essayé |
| Contrôleur Debian 13, avec mot de passe partagé | essayée | essayé |
| Rôle Ansible | essayée | non essayé |

Elle ouvre aussi la console dans Chromium : ajout d’un écran par QR code, page affichée,
calendrier au format téléphone, ressources, jetons d’API et sessions.

Un essai complet a aussi eu lieu dans une machine virtuelle Debian 13 x86-64 : installation
neuve, mise à jour depuis la 0.8.3, retour arrière, seconde mise à jour, un créneau à
l’heure et plus d’une heure de pages en alternance. Il portait sur le commit `bf002c5` ;
quelques corrections du contrôleur ont suivi, vérifiées par la CI.

Essai réel à faire :

- l’extinction et le rallumage d’un vrai écran, à la main et par le calendrier ;
- la détection d’un écran sur le réseau local, y compris d’un écran installé sur la même
  machine que le contrôleur ;
- le rôle Ansible sur une machine physique ;
- le lecteur web sur iPhone et iPad, et avec une télécommande de téléviseur.
