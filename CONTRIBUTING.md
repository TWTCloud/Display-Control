# Contribuer à Display Control

Le projet est sous [GNU AGPL version 3](LICENSE).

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

Les commandes sont dans la section [Développer](README.md#développer) du README. Elles
n’essaient ni Qt WebEngine, ni un écran réel : le dire dans la PR quand le changement en
dépend.

Chaque PR passe par le contrôle `Public source qualification`, qui construit aussi
l’image Docker et les paquets Debian.

## Signaler une vulnérabilité

Ne pas ouvrir d’issue publique avec les détails.

## Accord de contribution

Le choix entre CLA et DCO n’est pas arrêté. D’ici là, une contribution externe peut être
discutée, mais pas fusionnée. Ouvrir une issue avant d’y passer du temps.
