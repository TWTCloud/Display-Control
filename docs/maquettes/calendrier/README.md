# Maquette du calendrier d’affichage

Ouvrez [`index.html`](index.html) d’un double-clic. Rien à installer, aucun accès au réseau.

Cette maquette sert à juger l’écran avant de l’écrire. Les règles et l’ordre des travaux sont dans le
[plan](../../plans/2026-12-27-calendrier-affichage.md).

## Les écrans

La barre en pointillés, tout en haut, n’existe pas dans TWT Cast : elle passe d’un écran à l’autre et
du clair au sombre. Sans choix, la maquette suit le réglage de votre appareil.

| N° | Adresse | Ce qu’on y voit |
| --- | --- | --- |
| 1 | `#semaine` | La semaine d’un écran, l’heure actuelle et la page affichée en ce moment |
| 2 | `#journee` | Tous les écrans sur une journée |
| 3 | `#ajout` | L’ajout d’un créneau ; choisissez une autre action ou « Une seule fois », le formulaire change |
| 4 | `#conflit` | Deux créneaux qui se chevauchent, et deux corrections proposées |
| 5 | `#copie` | La copie vers un autre écran ou vers la semaine suivante, avec ce qui sera remplacé |
| 6 | `#pages` | Les pages enregistrées |
| 7 | `#fiche` | La fiche d’un écran dont la page a été changée à la main |
| 8 | `#vide` | Un écran sans créneau, et la première action |
| 9 | `#repete` | La modification d’un créneau répété : ce jour, à partir de ce jour, ou toujours |
| 10 | `#page` | Le nom, le lien et la couleur d’une page enregistrée |

Au téléphone et sur une fenêtre étroite, la semaine devient une liste, un jour à la fois.

Chaque page garde sa couleur partout. Un carré ou une barre signale une page ; un point rond, un état.

## Ce que la maquette ne fait pas

- Rien n’est enregistré et rien n’est calculé : la phrase de résumé, le conflit et la liste des créneaux
  remplacés sont écrits à l’avance.
- Les listes d’écrans, les flèches de semaine et la recherche ne changent rien.
- Une fenêtre se ferme avec son bouton, pas avec la touche Échap.
- Les heures et les dates des champs suivent la langue du navigateur.
- Sur la fiche, les réglages avancés et la remise à zéro restent ceux de la console ; ils ne sont pas
  redessinés ici.

## D’où vient le style

De la console de `console/` : mêmes couleurs, mêmes polices, mêmes tailles, mêmes boutons. Les sept couleurs
de page sont nouvelles ; leurs valeurs et leurs contrastes sont dans le plan. Deux entrées
s’ajoutent au menu : « Calendrier » et « Pages enregistrées ». Le bouton « Rafraîchir » garde son nom.

L’exemple est inventé : un restaurant, trois écrans, une semaine de janvier 2027. Tous les liens sont en
`example.org`.

Licences : Hanken Grotesk et JetBrains Mono sous OFL 1.1 (textes dans `polices/`), icônes
[Phosphor](https://phosphoricons.com) sous licence MIT.
