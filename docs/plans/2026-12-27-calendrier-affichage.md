# Calendrier d’affichage de TWT Cast

État au 27/12/2026 : proposition, rien n’est codé. Constats relevés sur `main` à `6e4868f`.
Maquette : [`docs/maquettes/calendrier/`](../maquettes/calendrier/README.md).

## But

Choisir à l’avance ce que chaque écran affiche, et quand, sans toucher aux écrans. Aujourd’hui, un écran
garde une seule page jusqu’à ce que quelqu’un en envoie une autre.

## Règles

**Pages enregistrées.** Un nom et un lien. Dans le calendrier, on choisit une page par son nom. Changer le
lien le change partout où la page est utilisée.

**Page habituelle.** Celle que l’écran affiche en dehors des créneaux. C’est la page unique d’aujourd’hui :
un écran sans calendrier ne change pas de comportement.

**Créneau.** Un début, une fin et une action : afficher une page, alterner plusieurs pages (une durée
chacune) ou éteindre l’écran. Il se répète chaque semaine, les jours choisis, avec une date de fin
facultative, ou il n’a lieu qu’une fois. Il peut passer minuit : il appartient alors au jour où il commence.

**Rafraîchissement.** Recharger la page à une heure choisie, sans changer de lien. C’est un instant, pas une
durée : il n’entre jamais en conflit avec un créneau.

**Priorité.** Date précise, puis créneau de la semaine, puis page habituelle. Deux créneaux de même niveau ne
peuvent pas se chevaucher : l’interface montre le conflit et propose une correction.

**Changement à la main.** Il tient jusqu’au début du créneau suivant. La fiche de l’écran le dit et propose
« Reprendre le programme ».

**Copie.** Une semaine vers la suivante, ou vers d’autres écrans. Avant de remplacer des créneaux,
l’interface montre lesquels.

**Heure.** Le fuseau horaire se règle une fois et s’affiche dans le calendrier. Les changements d’heure sont
traités.

**Calcul.** Le contrôleur calcule ce que l’écran doit afficher maintenant. Il ne rejoue pas une suite
d’événements : après une coupure, l’écran reprend la bonne page.

### Précisions apportées par la maquette

- **Modifier un créneau répété** demande la portée : ce jour seulement (un créneau d’un seul jour passe
  devant), à partir de ce jour (l’ancien reçoit une date de fin, un nouveau commence, par exemple pour de
  nouveaux tarifs), ou toutes les semaines.
- **Annuler un seul jour** crée un créneau d’un seul jour qui affiche la page habituelle.
- **Conflit** : « commencer le nouveau à la fin de l’ancien » est choisi d’avance ; « terminer l’ancien plus
  tôt les jours concernés » est la seconde proposition ; sinon, on revient changer les heures.
- **Copie vers la semaine suivante** : seuls les créneaux d’un seul jour sont copiés, puisque les autres s’y
  répètent déjà.
- **Copie vers un autre écran** : les créneaux de la semaine et ceux d’un seul jour. La page habituelle de
  l’écran d’arrivée ne change pas. « Écran éteint » n’est pas copié vers un écran qui ne sait pas s’éteindre.
- **Écran sans créneau** : « Changer la page » change sa page habituelle, comme aujourd’hui.

## Ce que dit le code

| Sujet | Constat | Fichiers |
| --- | --- | --- |
| Ordres | Le choix entre écran local, écran distant et lecteur web est fait dans le gestionnaire de la page web. Le calendrier ne peut pas s’en servir tel quel. | `rust/src/web/dashboard.rs:775-975` |
| Écran distant, lecteur web | Le contrôleur garde la page et l’alimentation voulues, puis les applique au retour de l’écran. | `rust/src/remote/store.rs:497`, `rust/src/reader/hub.rs` |
| Écran du réseau local | L’ordre part directement vers l’agent. S’il ne répond pas, l’ordre échoue et rien n’est gardé : le calendrier devra réessayer. | `rust/src/controller/displays.rs:291` |
| Rafraîchir | Refusé si l’écran est hors ligne ou éteint, jamais rejoué. | `rust/src/remote/store.rs:558`, `docs/exploitation.md:166` |
| Éteindre | Possible avec les agents Linux seulement (`xrandr` ou `wlopm`). Le lecteur web ne le propose pas et le contrôleur le lui refuse. | `rust/src/agent/outputs.rs:109-137`, `rust/src/remote/agent_link.rs:34`, `rust/src/reader/hub.rs:352` |
| Page envoyée à un écran éteint | Gardée, puis affichée au rallumage. | `rust/src/agent/lan.rs:457` |
| Lecteur web | N’accepte que des liens `https`, et la page doit accepter d’être intégrée dans une autre. | `rust/src/reader/hub.rs:984` |
| Domotique | MQTT change la page et l’alimentation des écrans locaux sans passer par la page web. | `rust/src/mqtt/bridge.rs:145-185` |
| Jetons d’API | Une liste ferme de routes leur est ouverte. Une route nouvelle leur est fermée tant qu’on ne l’ajoute pas. | `rust/src/web/api_tokens.rs:49` |
| Fuseau | `DISPLAY_TIMEZONE`, `Europe/Paris` par défaut, ne sert qu’à l’horloge des écrans d’attente. | `rust/src/web/runtime.rs:313`, `rust/src/agent/config.rs:103` |
| Dates | Aucun outil de fuseaux en dépendance directe : `chrono` est présent sans fuseaux, `jiff` seulement par d’autres paquets. | `rust/Cargo.toml:19` |
| Base | Schéma en version 12, copie vérifiée avant chaque migration. Le calendrier serait la version 13. | `rust/src/storage/schema.rs:17` |

### Quand le contrôleur ne répond plus

| Écran | Aujourd’hui |
| --- | --- |
| Agent du réseau local | Contrôle toutes les 10 secondes ; après trois échecs, « Contrôleur indisponible » remplace la page (`rust/src/agent/runtime.rs:282`, `rust/src/agent/lan.rs:481`) |
| Agent distant | Même écran après 30 secondes (`rust/src/agent/remote.rs:24`) |
| Lecteur web | La page reste, avec un bandeau, puis « Contrôleur indisponible » après 120 secondes (`display_control/reader/connection.js:8`) ; rechargé pendant la panne, il n’a plus de page |

Un écran éteint reste éteint dans tous les cas.

## Fonctionnement proposé

### Calcul

Une fonction sans effet reçoit les créneaux, le changement à la main, le fuseau et l’instant. Elle rend ce que
l’écran doit faire et l’heure du prochain changement. Elle porte toutes les règles et se teste sans serveur,
sans écran et sans attendre.

1. Changement à la main, si aucun créneau n’a commencé depuis.
2. Créneau d’un seul jour en cours.
3. Créneau de la semaine en cours.
4. Page habituelle.

### Envoi

Une seule tâche de fond, dans le contrôleur :

- elle se réveille au prochain changement, à chaque modification du calendrier, et au moins une fois par
  minute pour rattraper une mise en veille ou une horloge corrigée ;
- elle compare ce que l’écran doit faire avec ce qui lui a été demandé, et n’envoie que la différence ;
- elle réessaie un écran local qui ne répond pas, avec une attente qui s’allonge jusqu’à une minute ;
- elle ne touche jamais un écran sans créneau ni rafraîchissement.

L’aiguillage de `dashboard.rs` devient un service commun à la console, à MQTT, aux jetons d’API et au
calendrier. Chaque ordre dit d’où il vient : tout ce qui ne vient pas du calendrier est un changement à la
main.

### Changements d’heure

Les heures sont gardées comme on les lit sur une horloge. Le début et la fin de chaque créneau sont convertis
en instants, puis comparés à l’instant présent :

- une heure qui n’existe pas (passage à l’heure d’été) devient le premier instant qui suit le saut ;
- une heure qui existe deux fois (retour à l’heure d’hiver) désigne son premier passage.

L’ordre des heures est ainsi conservé : deux créneaux qui se suivent ne se chevauchent pas et ne laissent pas
de trou. Un créneau entièrement compris dans l’heure sautée n’a pas lieu ce jour-là. Un rafraîchissement a
lieu une fois.

Outil conseillé : `jiff`, qui expose les heures sautées et les heures doubles. À vérifier : la présence des
fuseaux dans l’image du contrôleur ; sinon, les embarquer avec son option `tzdb-bundle-always`.

### Rafraîchissement manqué

L’heure du dernier rafraîchissement fait est gardée. Au retour d’un écran, au plus un rattrapage, et seulement
si la même page est encore affichée. Un écran éteint n’en a pas besoin : il recharge sa page au rallumage.

## Modèle de données

Migration 13. Les noms sont indicatifs. Tout est rattaché à l’espace, comme les écrans.

| Table | Contenu |
| --- | --- |
| `saved_pages` | espace, nom (unique dans l’espace), lien |
| `schedule_slots` | écran, genre (semaine ou date), jours, premier jour, dernier jour facultatif, début et fin en minutes depuis minuit, action (`page`, `rotation`, `off`, `usual`) |
| `schedule_slot_pages` | créneau, rang, page enregistrée, durée en secondes ; une seule ligne sans durée pour « afficher une page » |
| `schedule_refreshes` | écran, jours ou date, premier et dernier jour, minute |
| `display_programs` | écran, page habituelle (page enregistrée ou lien), changement à la main (page, alimentation, instant), dernier rafraîchissement fait |
| `workspaces` | une colonne pour le fuseau, remplie au départ avec `DISPLAY_TIMEZONE` |

- La migration copie la page actuelle de chaque écran dans sa page habituelle. Elle ne crée aucune page
  enregistrée.
- Une fin inférieure ou égale au début veut dire « le lendemain » ; début et fin égaux, 24 heures.
- Supprimer un écran supprime ses créneaux. Supprimer une page encore utilisée est refusé, avec la liste des
  endroits.
- La fin d’un changement à la main n’est pas gardée : elle est recalculée, pour rester juste si le calendrier
  change entre-temps.
- Le contrôle du chevauchement se fait sur le serveur, dans la même transaction que l’écriture. La console
  affiche sa réponse.

## Le programme doit-il aussi être gardé par l’agent ?

**Avis : non pour les deux premières étapes.** Le contrôleur suffit.

- Garder le programme dans l’agent ne sert à rien tant que l’agent remplace la page par « Contrôleur
  indisponible » après une trentaine de secondes. C’est ce comportement qu’il faut revoir en premier.
- Deux calculs, l’un dans le contrôleur et l’autre dans l’agent, peuvent se contredire : versions
  différentes, horloge de l’appareil fausse, changement à la main non reçu.
- Le lecteur web ne pourrait pas suivre de la même façon : rechargé pendant la panne, il n’a plus rien.

Suite conseillée, dans une tâche à part : d’abord garder la dernière page affichée pendant une panne, avec un
signe discret. Ensuite, si les pannes durent assez pour gêner, envoyer à l’agent les prochaines 48 heures déjà
calculées, plutôt que les règles : l’agent n’aurait qu’à suivre une liste.

Conséquence à accepter d’ici là : pendant une panne du contrôleur, un écran ne change pas de page et un écran
allumé ne s’éteint pas à l’heure prévue.

## Tests indispensables

| Cas | Ce qui doit être vrai |
| --- | --- |
| Minuit | Un créneau de 18:30 à 2:00 est actif à 1:59, plus à 2:00. Le dimanche soir déborde sur le lundi. Avec un dernier jour, la nuit qui commence ce jour-là va au bout. |
| Heure d’été | Le 28 mars 2027 à Paris : 2:30 devient 3:00 ; un créneau de 2:00 à 2:30 n’a pas lieu ; 2:30 – 5:00 et 5:00 – 7:00 se suivent sans trou. |
| Heure d’hiver | Le 31 octobre 2027 à Paris : un créneau de 2:00 à 2:30 a lieu une seule fois, un rafraîchissement à 2:30 aussi. |
| Redémarrage | Contrôleur arrêté avant un changement, relancé après : l’écran reçoit la bonne page, une fois. Rien n’est envoyé si rien n’a changé. |
| Priorité | Une soirée d’un seul jour passe devant le menu du soir, puis « Écran éteint » reprend à 2:00. |
| Conflit | Refusé sur le serveur, même avec deux demandes au même moment. Deux créneaux bout à bout sont acceptés. Des périodes de validité séparées aussi. |
| Écran hors ligne | Distant et web : la bonne page au retour, pas les précédentes. Local : nouvel essai jusqu’à réussite. Au plus un rafraîchissement rattrapé. |
| Changement à la main | Tient jusqu’au créneau suivant, y compris après un redémarrage. « Reprendre le programme » l’efface. Même résultat depuis la console, MQTT et un jeton d’API. |
| Écran sans calendrier | Aucun ordre envoyé par le calendrier. Les tests actuels passent sans être modifiés. |
| Copie | La liste montrée est exactement ce qui est remplacé. Un échec n’efface rien. |
| Séparation | Un espace ne lit ni ne modifie les pages et les créneaux d’un autre. |
| Migration | De la version 12 à la version 13 sans perte de page. |

Essais réels avant publication : un agent du réseau local, un agent distant et un lecteur web, avec une vraie
coupure du réseau.

## Ordre des travaux

### Étape 1 : programmer des pages

1. Le calcul et ses tests.
2. Le service d’ordres commun, sans changement visible.
3. La migration, les pages enregistrées et la page habituelle.
4. La tâche de fond : créneaux « afficher une page », rafraîchissement, changement à la main.
5. La console : pages enregistrées, semaine, tous les écrans, ajout, conflit, fiche, calendrier vide.
6. La modification d’un créneau répété et la copie.
7. La documentation : exploitation, sauvegarde, jetons d’API.

À la fin de l’étape 1, « Alterner des pages » et « S’éteindre » ne sont pas affichés dans le formulaire.

### Étape 2 : alterner et éteindre

1. **Éteindre**, pour les écrans qui le permettent. Le calendrier ne commande l’alimentation que d’un écran
   ayant au moins un créneau « Écran éteint » ; sinon, un écran éteint à la main le reste.
2. **Alterner.** La page en cours se déduit de l’heure de début, sans compteur à garder. Le contrôleur envoie
   chaque changement ; à mesurer sur un petit appareil, car la page est rechargée à chaque tour. Si le résultat
   n’est pas assez fluide, l’agent et le lecteur web devront recevoir la suite de pages en une fois. Durée
   minimale proposée : 10 secondes.

## Questions restantes

1. **Le retour à la page habituelle met-il fin à un changement à la main ?** Proposition : non, seul le début
   d’un créneau le fait. Une page mise à 14:00 pendant « Menu du midi » reste donc après 14:30, jusqu’au menu du
   soir. L’autre choix ferait revenir l’accueil dès 14:30.
2. **Sans créneau à venir, un changement à la main dure-t-il sans limite ?** Proposition : oui, la fiche le dit
   et garde le bouton « Reprendre le programme ».
3. **Un écran éteint à la main doit-il se rallumer au créneau suivant ?** Proposition : oui, seulement si le
   calendrier commande déjà son alimentation.
4. **Un fuseau par espace ou un seul pour tout le contrôleur ?** Proposition : un par espace. Des écrans dans
   plusieurs pays demanderaient un fuseau par écran, à ne pas prévoir maintenant.
5. **Copie vers un autre écran : remplacer pour toujours ou pour une semaine ?** Proposition : pour toujours,
   à partir de la semaine choisie. Les anciens créneaux reçoivent une date de fin et le passé reste lisible.
6. **Les jetons d’API doivent-ils modifier le calendrier ?** Proposition : pas au départ.
7. **Faut-il proposer une ressource partagée comme page enregistrée ?** À regarder à l’étape 1 : son lien dépend
   d’un accès accordé écran par écran.

À vérifier pendant le codage : l’ordre envoyé à un écran dont la base vient d’être restaurée
(`restore_pending`, `rust/src/surfaces.rs:59`).
