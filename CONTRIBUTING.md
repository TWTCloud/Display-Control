# Contribuer à TWT Cast

Le projet est sous [GNU AGPL version 3](LICENSE), avec une
[clause d’attribution](LICENSE_ADDITIONAL_TERMS).

Les signalements et les idées sont bienvenus. Nous ne fusionnons pas encore de code
extérieur : l’accord de contribution est en préparation. Ouvrez une issue avant d’y
passer du temps.

## Proposer un changement

Pour un changement de comportement, décrire d’abord le besoin dans une issue. Une PR
explique le problème, le résultat attendu et les vérifications faites. Elle porte une
seule responsabilité.

Créer la branche depuis `main` et cibler `main`. Les messages de commit suivent les
[Conventional Commits](https://www.conventionalcommits.org/fr/) : `feat:`, `fix:`,
`docs:`, etc.

Ne jamais ajouter de secret, de configuration réelle, de donnée d’utilisateur ni de
capture qui contient un identifiant. Les exemples utilisent des valeurs fictives :
adresses `192.0.2.x`, domaines `example.org` ou `.invalid`.

## Vérifier

La section [Développer](README.md#développer) du README donne les commandes de
la CI. Vérifier le formatage, les lints, les tests et les licences Cargo ainsi que
les tests JavaScript du lecteur.

Chaque PR passe par la qualification GitHub hébergée sur `ubuntu-24.04`.
Le contrôle `Public source qualification` utilise `scripts/public/qualify.sh`
pour construire l’image Docker et les paquets Debian depuis Rust. Il lance le
smoke HTTPS, les scénarios boîte noire et le scénario Keycloak dans des conteneurs
jetables sur données fictives. Les résultats s’appliquent au commit testé.

Pour un changement qui affecte le kiosque, consigner dans la PR les captures et
les mesures sous Xvfb. La spec décrit les résolutions, le rendu et la comparaison
de la mémoire et du démarrage avec la référence. [Qualification du kiosque](docs/specs/portage-rust.md#choix-du-moteur-de-kiosque)

## Signaler une vulnérabilité

Ne pas ouvrir d’issue publique avec les détails.
