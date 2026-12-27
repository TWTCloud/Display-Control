# TWT Cast 0.9.0-beta1

**Version préparée, pas encore publiée.**

Display Control devient TWT Cast. C’est la première version sous ce nom, et la première
dont le contrôleur et l’agent sont écrits en Rust.

## Vous utilisez la 0.8.3 : mettez à jour

Faites-le dès la publication de cette version. La 0.8.3 ne recevra plus de correctif.

Vos comptes, votre second facteur, vos réglages, vos écrans appairés et leurs pages sont
conservés. Suivez [passer à TWT Cast](passage-twt-cast.md), et faites la sauvegarde
demandée : elle sert au retour arrière.

## Nouveautés

- **Calendrier d’affichage.** Choisissez à l’avance la page de chaque écran, par créneau,
  une fois ou chaque semaine, et l’heure à laquelle la recharger. Alterner plusieurs pages
  ou éteindre un écran par le calendrier viendra plus tard.
- **Nouvelle console web**, facultative, sous `/app/`. Le calendrier, les pages
  enregistrées, les sessions ouvertes et les jetons d’API ne se trouvent que là. Elle est
  désactivée par défaut : ajoutez `TWT_CAST_CONSOLE_APP=1` aux réglages du contrôleur.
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
- **Agent dans Docker** : l’affichage demande deux profils de sécurité sur la machine.
  [Installation](exploitation.md#utiliser-les-artefacts-rust)
- **Nouveaux noms** : image `ghcr.io/twtcloud/twt-cast`, paquets `twt-cast`, `-server` et
  `-client`, service `twt-cast-server.service`. Les réglages `DISPLAY_*` ne changent pas.
- **Retour arrière** : la 0.8.3 n’ouvre pas une base déjà mise à jour. Il passe par la
  sauvegarde ou par l’ancien volume Docker, et perd ce qui a changé depuis.

## Ce qui a été essayé

À chaque changement, la CI installe la vraie 0.8.3, y crée un compte et un écran simulé,
fait la mise à jour, puis vérifie le compte, le certificat, l’écran et sa page :

| Installation | Mise à jour | Retour arrière |
|---|---|---|
| Contrôleur Docker, avec second facteur | essayée | essayé |
| Contrôleur Debian 13, avec mot de passe partagé | essayée | essayé |
| Rôle Ansible | essayée | non essayé |

Reste à essayer sur du vrai matériel :

- la mise à jour d’une machine 0.8.3 qui affiche un écran ;
- la détection d’un écran sur le réseau local, son extinction et son rallumage ;
- un créneau du calendrier du début à la fin ;
- le rôle Ansible sur une machine physique ;
- le lecteur web sur iPhone et iPad, et avec une télécommande de téléviseur.
