# Maquette de l’interface de Display Control

Prototype cliquable de la prochaine interface du contrôleur : React, Tailwind et
[Kumo](https://github.com/cloudflare/kumo). Toutes les données sont fictives, la maquette n’appelle aucun serveur
et rien dans le produit n’en dépend.

**Pour la voir :** ouvrez [`maquette.html`](maquette.html) dans un navigateur, tout est dans ce fichier.
Le bouton « Outils », en bas de l’écran, change de situation ; la page `#/plan` liste tous les écrans.

Les choix, ce qui reste rendu par le serveur, les API à créer et les questions ouvertes sont dans
[`NOTES.md`](NOTES.md).

## Paramètres d’ancre

| Paramètre | Effet |
|---|---|
| `?montrer=vide` | Affiche une situation. Plusieurs se combinent avec une virgule ; `normal` revient au départ. |
| `?mode=clair`, `?mode=sombre` | Force le thème. Sans lui, la maquette suit le système. |
| `?menu=reduit` | Ouvre la page avec le menu latéral réduit. |

Exemple : `maquette.html#/?montrer=vide&mode=sombre`. Les situations les plus utiles : `vide`, `chargement`,
`panne` (contrôleur injoignable), `injoignable` (écran qui ne répond pas), `limite`, `agent-hors-ligne`,
`sans-relais`, `sans-local`, `partage`.

## Reconstruire

```bash
npm ci
npm run build      # vérifie les types, puis écrit maquette.html
npm run captures   # refait captures/ avec le Google Chrome installé
```

## Dossiers

| Chemin | Contenu |
|---|---|
| `src/` | Console React |
| `agent/` | Pages affichées sur l’appareil : HTML et CSS autonomes, sans JavaScript de bibliothèque. Ouvertes seules, elles prennent une police du système ; la maquette leur fournit Hanken Grotesk |
| `captures/` | Chaque écran à 1440 et 390 px, en clair et en sombre, et le script qui les produit |

Les polices Hanken Grotesk et JetBrains Mono sont sous licence OFL, jointe dans `src/assets/fonts/`.
