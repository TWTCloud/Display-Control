# Référence boîte noire

La qualification publique exécute ces scénarios depuis l'image construite par
`scripts/public/qualify.sh`. Le pilote passe par les interfaces du produit.
Il vérifie HTTP, les commandes, les sessions, l'appairage, WebSocket v1 et v2,
le relais et MQTT. Les trames du lecteur s'appuient sur les fixtures du
[contrat lecteur v2](../../contracts/reader-v2-tables.md).

La commande de démarrage et celle de la CLI sont choisies par
`DISPLAY_CONTROL_COMMAND`. Ce réglage de test contient les arguments au format
JSON et prend par défaut la valeur `["python3","-m","display_control"]`. Le
pilote Node peut ainsi conserver les mêmes assertions lors du passage à
l'exécutable Rust.

Le conteneur de qualification utilise sa propre boucle locale et des fichiers
de données jetables. Le broker Mosquitto et l'agent LAN de test y tournent avec
des certificats et des identifiants fictifs. La source publique
`f5b649e470021d58e3e82a3fc35201d091ab75fd` sert à produire les données de
compatibilité de `v0.8.3-beta1`.

La qualification Rust réutilise le scénario historique avec le binaire
`display-control-storage`. Elle compare les objets SQLite d'une base Rust
vierge et d'une base Python, vérifie les données après l'ouverture et la
restauration en Rust, puis exerce la reprise avec le contrôleur Python.
