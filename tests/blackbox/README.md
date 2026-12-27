# Référence boîte noire

La qualification publique exécute ces scénarios depuis l'image construite par
`scripts/public/qualify.sh`. Le pilote passe par les interfaces du produit.
Il vérifie HTTP, les commandes, les sessions, l'appairage, WebSocket v1 et v2,
le relais, MQTT, l'e-mail et la livraison de la console web. Les trames du lecteur s'appuient sur les fixtures du
[contrat lecteur v2](../../contracts/reader-v2-tables.md).

`console-browser.test.mjs` ouvre la console dans le Chromium de l'image, avec
Playwright : QR codes, lecteur web, page affichée et remise à zéro, ressources, jetons
d'API, sessions et chevauchement au format téléphone. Chaque appareil a son contexte, sans
session partagée. Les scénarios des anciennes pages utilisent `TWT_CAST_CONSOLE_APP=0`.

La commande de démarrage et celle de la CLI sont choisies par
`TWT_CAST_COMMAND`. Ce réglage de test contient les arguments au format
JSON et prend par défaut la valeur `["twt-cast"]`, le binaire livré
dans l'image candidate.

Le conteneur de qualification utilise sa propre boucle locale et des fichiers
de données jetables. Le broker Mosquitto et l'agent LAN de test y tournent avec
des certificats et des identifiants fictifs. Le contrôleur et l'agent Python
de `v0.8.3-beta1` proviennent de la révision publique
`f5b649e470021d58e3e82a3fc35201d091ab75fd`. Leurs sources et dépendances
résident dans le conteneur de test.

Le scénario historique compare les objets SQLite d'une base Rust vierge
et d'une base Python migrée. Il vérifie les données après l'ouverture et
la restauration par le binaire livré. La CI Rust exerce aussi cette
compatibilité via le binaire de test `twt-cast-storage`.
