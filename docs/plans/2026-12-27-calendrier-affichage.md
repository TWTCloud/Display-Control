# Calendrier d’affichage de TWT Cast

État au 27/12/2026 : étapes 1 et 2 écrites. Aucun essai sur un vrai écran. Constats relevés avant
le codage, sur `main` à `6e4868f`. Ce qui a été fait autrement est dans [Écarts](#écarts-avec-ce-plan).
Maquette : [`docs/maquettes/calendrier/`](../maquettes/calendrier/README.md).

## But

Choisir à l’avance ce que chaque écran affiche, et quand, sans toucher aux écrans. Aujourd’hui, un écran
garde une seule page jusqu’à ce que quelqu’un en envoie une autre.

## Règles

**Pages enregistrées.** Un nom et un lien. Dans le calendrier, on choisit une page par son nom. Changer le
lien le change partout où la page est utilisée.

**Couleur.** Chaque page enregistrée a une couleur discrète, attribuée automatiquement et modifiable. Elle
suit la page partout : semaine, journée, liste du téléphone, pages enregistrées. Le nom reste toujours écrit.

**Page habituelle.** Celle que l’écran affiche en dehors des créneaux. C’est la page unique d’aujourd’hui :
un écran sans calendrier ne change pas de comportement.

**Créneau.** Un début, une fin et une action : afficher une page, alterner plusieurs pages (une durée
chacune) ou éteindre l’écran. Il se répète chaque semaine, les jours choisis, avec une date de fin
facultative, ou il n’a lieu qu’une fois. Il peut passer minuit : il appartient alors au jour où il commence.

**Rafraîchissement.** Recharger la page à une heure choisie, sans changer de lien. C’est un instant, pas une
durée : il n’entre jamais en conflit avec un créneau.

**Priorité.** Date précise, puis créneau de la semaine, puis page habituelle. Deux créneaux de même niveau ne
peuvent pas se chevaucher : l’interface montre le conflit et propose une correction.

**Changement à la main.** Il tient jusqu’au prochain changement prévu : le début ou la fin d’un créneau. Une
page mise à 14:00 pendant « Menu du midi » laisse donc la place à l’accueil à 14:30. Sans changement à venir,
il dure sans limite. La fiche de l’écran dit jusqu’à quand, ou qu’il n’y a pas de limite, et propose
« Reprendre le programme ».

**Copie.** Une semaine vers la suivante, ou vers d’autres écrans. Avant de remplacer des créneaux,
l’interface montre lesquels.

**Heure.** Le fuseau horaire se règle une fois et s’affiche dans le calendrier. Les changements d’heure sont
traités.

**Panne du contrôleur.** L’écran garde la dernière page, avec un signe discret. La console continue de
signaler l’écran injoignable. Un écran qui n’a jamais eu de page garde l’écran d’attente actuel.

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

### Couleurs des pages

Une palette fixe de sept couleurs. À l’enregistrement, la page reçoit la moins utilisée de l’espace, dans
l’ordre du tableau ; au-delà de sept pages, les couleurs se répètent.

| Couleur | Fond clair | Repère clair | Fond sombre | Repère sombre |
| --- | --- | --- | --- | --- |
| Sauge | `#e2f6ea` | `#4b916e` | `#192d22` | `#93d6b1` |
| Ocre | `#fbeedd` | `#a9792b` | `#302615` | `#e5ba6f` |
| Violet | `#efeeff` | `#6652b5` | `#282536` | `#9383d9` |
| Brun | `#ffebe1` | `#6a391e` | `#352319` | `#a77254` |
| Olive | `#eff3df` | `#616a1c` | `#262a17` | `#97a451` |
| Framboise | `#ffe9f1` | `#9e3263` | `#352128` | `#dc7c9e` |
| Mauve | `#fbeaf8` | `#b06fa7` | `#302230` | `#eac2ea` |

Contrastes calculés, au plus bas des deux thèmes : 13,4 pour le nom, 4,68 pour l’heure, 3,2 pour le repère. Les sept repères
restent distincts dans les deux daltonismes rouge-vert, par le calcul. Le bleu est réservé aux actions et à
« En ce moment ».

La couleur ne porte jamais seule une information :

- « En ce moment » : contour bleu, point rond et texte ;
- « Un seul jour » : contour noir ou blanc, étoile et texte ;
- « Écran éteint » : fond à points et icône, sans couleur de page ;
- plusieurs pages en alternance : fond neutre et repère à trois couleurs.

Une page habituelle donnée par un simple lien, sans page enregistrée, n’a pas de couleur.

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

Écrit en premier, avant le calendrier : la page choisie reste, avec « Connexion au contrôleur… » en bas à
gauche. Les délais par sorte d’écran et la limite du lecteur web sont dans
[exploitation.md](../exploitation.md#quand-le-contrôleur-ne-répond-plus). La règle est dans
`rust/src/agent/state.rs` (`connection_effect`), et la fenêtre dans `rust/src/agent/kiosk/window.rs` (`keep`).

## Fonctionnement proposé

### Calcul

Une fonction sans effet reçoit les créneaux, le changement à la main, le fuseau et l’instant. Elle rend ce que
l’écran doit faire et l’heure du prochain changement. Elle porte toutes les règles et se teste sans serveur,
sans écran et sans attendre.

1. Changement à la main, si le programme n’a pas changé depuis.
2. Créneau d’un seul jour en cours.
3. Créneau de la semaine en cours.
4. Page habituelle.

Le programme change quand le créneau suivi change, ou quand on passe d’un créneau à la page habituelle et
inversement. Un créneau de la semaine caché par un créneau d’un seul jour ne compte donc pas. Un
rafraîchissement non plus.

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

Migration 13, puis 14 pour l’extinction. Les noms sont indicatifs. Tout est rattaché à l’espace, comme les écrans.

| Table | Contenu |
| --- | --- |
| `saved_pages` | espace, nom (unique dans l’espace), lien, couleur (une des sept) |
| `schedule_slots` | écran, genre (semaine ou date), jours, premier jour, dernier jour facultatif, début et fin en minutes depuis minuit, action (`page`, `rotation`, `off`, `usual`) |
| `schedule_slot_pages` | créneau, rang, page enregistrée, durée en secondes ; une seule ligne sans durée pour « afficher une page » |
| `schedule_refreshes` | écran, jours ou date, premier et dernier jour, minute |
| `display_programs` | écran, page habituelle (page enregistrée ou lien), changement à la main (page, alimentation, instant), dernier rafraîchissement fait |
| `workspaces` | une colonne pour le fuseau, remplie au départ avec `DISPLAY_TIMEZONE` |

- La migration ne copie rien. La page affichée devient la page habituelle au premier créneau de l’écran.
- Une fin inférieure ou égale au début veut dire « le lendemain » ; début et fin égaux, 24 heures.
- Supprimer un écran supprime ses créneaux. Supprimer une page encore utilisée est refusé, avec la liste des
  endroits.
- La fin d’un changement à la main n’est pas gardée : elle est recalculée, pour rester juste si le calendrier
  change entre-temps.
- Le contrôle du chevauchement se fait sur le serveur, dans la même transaction que l’écriture. La console
  affiche sa réponse.

## Panne du contrôleur

**Décision : l’écran garde la dernière page.** Elle vaut pour l’agent du réseau local, l’agent distant et le
lecteur web, et se fait avant le calendrier.

- L’agent ne remplace plus la page. Il ajoute un signe discret, qui ne cache pas le contenu et disparaît au
  retour du contrôleur, sans recharger la page.
- Un écran sans page garde l’écran d’attente actuel. Un écran éteint reste éteint.
- Un appareil redémarré pendant la panne reprend la page gardée dans son fichier d’état.
- Lecteur web : la page reste au-delà de 120 secondes. Le lecteur est lui-même servi par le contrôleur : s’il
  est rechargé pendant la panne, il ne retrouve pas sa page. Limite acceptée le 27/12/2026.
- La console et ses délais ne changent pas : l’écran y reste signalé injoignable.

### Le programme doit-il aussi être gardé par l’agent ?

**Avis : non pour les deux étapes.** Deux calculs, l’un dans le contrôleur et l’autre dans l’agent, peuvent se
contredire : versions différentes, horloge de l’appareil fausse, changement à la main non reçu.

Conséquence : pendant une panne, un écran garde sa page même si un créneau commence, et un écran allumé ne
s’éteint pas à l’heure prévue. Si cela gêne, l’étape d’après serait d’envoyer à l’agent les prochaines
48 heures déjà calculées, plutôt que les règles : il n’aurait qu’à suivre une liste.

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
| Changement à la main | S’arrête au début d’un créneau comme à la fin : mis à 14:00 pendant un créneau qui finit à 14:30, il laisse la place à la page habituelle à 14:30. Un créneau caché ou un rafraîchissement ne l’arrête pas. Sans changement à venir, il reste. Il survit à un redémarrage. « Reprendre le programme » l’efface. Même résultat depuis la console, MQTT et un jeton d’API. |
| Panne du contrôleur | La page reste sur les trois sortes d’écran, avec le signe, puis le signe disparaît sans rechargement. Sans page : écran d’attente. Éteint : reste éteint. |
| Écran sans calendrier | Aucun ordre envoyé par le calendrier. Les tests actuels passent sans être modifiés. |
| Couleur | La moins utilisée est attribuée ; une valeur hors de la palette est refusée. |
| Copie | La liste montrée est exactement ce qui est remplacé. Un échec n’efface rien. |
| Séparation | Un espace ne lit ni ne modifie les pages et les créneaux d’un autre. |
| Migration | De la version 12 à la version 13 sans perte de page. |

Essais réels avant publication : un agent du réseau local, un agent distant et un lecteur web, avec une vraie
coupure du réseau.

Le 31 décembre 2026, le lecteur web a été essayé avec les images Test du contrôleur `f1b36abf` sur le Mac mini
ARM64 et sous Hyper-V AMD64. Après une coupure de la liaison TCP vers le contrôleur, Chromium a affiché le signe
de reconnexion puis d’indisponibilité. La page est restée à l’écran pendant que le créneau suivant devenait
actif. Le retour de la liaison a fait disparaître le signe et afficher la page prévue. Une seconde coupure,
pendant ce même créneau, a laissé la page en place sans la recharger. Les pages témoins restaient accessibles
par une liaison distincte pendant les deux coupures.

Le même jour, un agent du réseau local a été essayé sous Hyper-V AMD64, avec l’image Test du contrôleur
`f1b36abf` et une sortie X11 virtuelle. Après la coupure du pont réseau dans les deux sens, l’agent a gardé
le document affiché et les pages témoins sont restées accessibles par une liaison distincte. L’envoi de
la page suivante a échoué alors que son créneau était devenu actif. Au rétablissement du pont, le calendrier
a réessayé et l’agent a affiché et acquitté la page du nouveau créneau, sans intervention ni réassociation.

Un agent distant v2 a aussi été essayé sous Hyper-V AMD64, avec l’image Test du contrôleur `f1b36abf` et une
sortie X11 virtuelle. Pendant 96 secondes de coupure du canal dans les deux sens, le contrôleur est resté
actif et les pages témoins sont restées accessibles par une liaison distincte. L’agent a gardé le document
affiché avec le bandeau GTK, tandis que le contrôleur mettait en attente la page du nouveau créneau.
À la reconnexion, le bandeau a disparu. Le même agent a affiché et acquitté la page prévue sans intervention
ni réassociation.

## Ordre des travaux

Les travaux commencent une fois le renommage de l’outil fusionné. Une PR à la fois, chacune relisible seule.

### Avant le calendrier : garder la dernière page

Les trois sortes d’écran, avec leurs tests. Utile même sans calendrier. **Écrit**, essai sur un vrai écran à
faire.

### Étape 1 : programmer des pages

**Écrite**, essai sur un vrai écran à faire.

1. Le calcul et ses tests.
2. Le service d’ordres commun, sans changement visible.
3. La migration, les pages enregistrées et la page habituelle.
4. La tâche de fond : créneaux « afficher une page », rafraîchissement, changement à la main.
5. La console : pages enregistrées, semaine, tous les écrans, ajout, conflit, fiche, calendrier vide.
6. La modification d’un créneau répété et la copie.
7. La documentation : exploitation, sauvegarde, jetons d’API.

À la fin de l’étape 1, « Alterner des pages » et « S’éteindre » ne sont pas affichés dans le formulaire.

### Étape 2 : alterner et éteindre

1. **Éteindre**, pour les écrans qui le permettent. **Écrit**, essai sur un vrai écran à faire. Le calendrier ne commande l’alimentation que d’un écran
   ayant au moins un créneau « Écran éteint » ; sinon, un écran éteint à la main le reste.
2. **Alterner.** **Écrit**, essai sur un vrai écran à faire. La page en cours se déduit de l’heure de début, sans compteur à garder. Le contrôleur envoie
   chaque changement ; à mesurer sur un petit appareil, car la page est rechargée à chaque tour. Si le résultat
   n’est pas assez fluide, l’agent et le lecteur web devront recevoir la suite de pages en une fois. Durée
   minimale : 10 secondes.

## Décisions prises le 27/12/2026

1. **Changement à la main** : il s’arrête au prochain changement prévu, début ou fin d’un créneau. Sans
   changement à venir, il dure sans limite et la fiche le dit.
2. **Écran éteint à la main** : il se rallume au prochain changement prévu, seulement si le calendrier commande
   déjà son alimentation.
3. **Fuseau** : un par espace.
4. **Copie vers un autre écran** : elle remplace pour toujours, à partir de la semaine choisie. Les anciens
   créneaux reçoivent une date de fin et le passé reste lisible.
5. **Jetons d’API** : pas d’accès au calendrier au départ.
6. **Panne du contrôleur** : l’écran garde la dernière page, avec un signe discret.

## Écarts avec ce plan

- **Limite** : 200 créneaux par écran, pour que le contrôle des chevauchements reste immédiat.
- **Fuseau** : vide tant que personne ne le règle ; c’est alors celui du contrôleur.
- **Conflit** : l’ancien créneau « laisse sa place ». Supprimer le nouveau ensuite ne la lui rend pas.
- **Modifier un seul jour** : le créneau de ce jour passe devant, et les heures libérées affichent la page
  habituelle. Les autres jours ne changent pas.
- **Jour annulé** : il le reste quand les heures du créneau répété changent. Supprimer le créneau d’un seul jour
  rend ce jour au programme de la semaine.
- **Changement à la main** : une fois terminé, une modification du calendrier ne le fait pas revenir. Quand plus
  rien n’est prévu, il devient la page habituelle.
- **Copie vers un autre écran** : elle part du lundi affiché, ou d’aujourd’hui si la semaine est commencée. Elle
  comprend les rafraîchissements. Elle est refusée si le programme remplacé a changé depuis sa lecture.
- **Copie vers la semaine suivante** : elle évite les créneaux déjà prévus ces jours-là. La refaire n’ajoute rien.
- **Téléphone** : les rafraîchissements sont des lignes de la liste du jour.
- **Ressource partagée** : elle ne devient pas une page enregistrée, car son lien dépend de l’écran. L’afficher
  est un changement à la main.
- **Écran local éteint ou débranché** : un ordre qui part au même moment peut attendre une dizaine de secondes,
  le temps que l’essai en cours échoue.
- **Rallumage** : le calendrier rallume ce qu’il a éteint, même si le créneau est supprimé entre-temps. Un écran
  éteint à la main reste éteint si son dernier créneau « Écran éteint » est supprimé ou terminé. La page est
  envoyée avant l’allumage, pour ne pas revoir la précédente.
- **Alternance** : la console dit « 3 pages en alternance », sans nommer celle du moment, qui change plus vite
  que la console ne se relit. Un écran injoignable n’est pas réessayé à chaque tour. Une page changée à la main
  arrête l’alternance jusqu’au prochain début ou à la prochaine fin de créneau.
- **Dernière nuit** : après minuit, un créneau commencé la veille ne se modifie plus « seulement ce jour-là ».
  Si une nuit est coupée en morceaux par un autre créneau, le morceau d’après minuit compte pour le lendemain :
  une copie qui commence ce jour-là le remplace. L’aperçu de la copie le montre.

## Restauration

Le 31 décembre 2026 sur ARM64, une sauvegarde à froid du contrôleur Test `f1b36abf` a été prise pendant
qu’un créneau était actif. Le lecteur a ensuite affiché une autre page. Après restauration en volume neuf et
`restore-invalidate`, l’ancienne session du lecteur a été refusée. La réassociation a gardé le même écran et
rétabli la page prévue à une révision supérieure à celle de la page affichée après la sauvegarde.

Le même jour, un agent distant v2 a aussi été essayé avec l’image Test `f1b36abf` sur ARM64 et une sortie
X11 virtuelle. Chromium a gardé la dernière page pendant l’arrêt du contrôleur. Après restauration du
calendrier dans un volume neuf, l’agent s’est reconnecté par HTTPS, a gardé son association et a affiché
la page du créneau restauré. Le contrôleur a reçu l’acquittement d’une révision supérieure à celle de la
page envoyée après la sauvegarde.
Le même parcours a réussi sous Debian 13 AMD64 sur Hyper-V, avec l’image Test du même commit et les profils
AppArmor et seccomp du kiosque.
