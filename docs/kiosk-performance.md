# Performances d’affichage sur une machine lente

Date de référence : 23 septembre 2026
Matériel de référence : Atom N570, Intel GMA 3150, sortie VGA.

## Réglage retenu

Ce matériel est exploité en **1920 × 1080 à 60 Hz**.

Le conteneur utilise Qt WebEngine en rendu logiciel : le `Dockerfile` conserve
`--disable-gpu`. Le pilote Intel GMA 3150 n'a pas fourni une accélération
OpenGL suffisamment stable lors de l'essai ; ne pas monter `/dev/dri` ni retirer
ce drapeau sans un essai visuel et une série de mesures sur l'écran physique.

## Mesures de référence

Les valeurs ci-dessous ont été relevées sur la page locale d'appairage avec le
responsive actif, dans le conteneur Docker.

| Résolution VGA | CPU du conteneur `display-control` | Moyenne |
| --- | --- | ---: |
| 1280 × 720 à 60 Hz | 34,97 %, 35,20 %, 36,19 %, 34,97 %, 35,43 % | 35,6 % |
| 1920 × 1080 à 60 Hz | 72,28 %, 73,03 %, 72,24 %, 72,19 %, 74,09 % | 72,8 % |

À 1080p, le rendu logiciel traite 2,25 fois plus de pixels : une charge proche
de deux fois celle de 720p est attendue. Cette résolution est retenue pour la
qualité d'affichage, la charge mesurée restant acceptable. La comparaison sert
à détecter une régression, pas à fixer un seuil universel : relever plusieurs
échantillons, l'écran étant actif et stable, avant de conclure.

## Cause du pic historique et garde-fous

Un pic de **250–280 % CPU** avait été observé à 1080p. La cause était
l'animation CSS infinie `breathe` du point d'état d'appairage. Dans Qt
WebEngine sans accélération matérielle, même ce très petit élément forçait des
repeints continus du rendu logiciel.

Les règles suivantes sont donc à respecter :

- Ne pas ajouter d'animation CSS ou JavaScript infinie sur les pages affichées
  en kiosque, y compris pour un point, un spinner ou une ombre. L'état doit
  rester lisible avec du texte et une couleur statiques.
- Les animations d'entrée courtes restent acceptables ; elles doivent se
  terminer. Le profil `DISPLAY_LOW_POWER=1` désactive toutes les animations et
  transitions.
- Employer des *breakpoints* de largeur pour le responsive. Ne pas faire
  dépendre la mise en page compacte de la hauteur de la fenêtre : cette
  combinaison avait elle aussi provoqué des repeints continus sous Qt
  WebEngine.
- Préserver le test `tests/test_pairing_kiosk.py`, qui interdit explicitement
  `animation: breathe` et le breakpoint `max-height: 800px` à l'origine de la
  régression.

Le responsive doit rester actif : à `max-width: 1400px`, il compacte les
espacements et la carte ; sous `1000px`, il passe à une colonne ; sous `700px`,
il applique les adaptations mobile. Vérifier également visuellement l'absence
de barre de défilement et la visibilité du pied de page à 1920 × 1080 comme à
1280 × 720.

## Procédure de vérification après une modification visuelle

1. Lancer le test ciblé :

   ```sh
   python3 -m unittest tests.test_pairing_kiosk -v
   ```

2. Installer la version à tester sur une machine lente, puis vérifier visuellement la page
   d'appairage à 1920 × 1080 : contenu centré, pied de page visible, aucune
   barre de défilement.
3. Relever cinq échantillons espacés de quelques secondes :

   ```sh
   for n in 1 2 3 4 5; do docker compose --env-file .env -f compose/compose.yaml stats --no-stream; sleep 3; done
   ```

4. Si une modification peut affecter le rendu, effectuer le même relevé à
   1280 × 720 pour disposer d'un point de comparaison, puis revenir
   à 1920 × 1080.

Toute valeur durablement nettement supérieure à la référence, ou toute charge
qui augmente continuellement, doit être investiguée avant publication :
rechercher d'abord les animations infinies, changements de mise en page selon
la hauteur, gradients/ombres animés et boucles JavaScript trop fréquentes.
