# Paquets Debian de Display Control public

## État et provenance

Cette recette prépare des fichiers `.deb` locaux. Elle n'installe rien, ne démarre
aucun service, ne signe rien et ne publie aucun dépôt. Un fichier `.deb` et ses
sommes de contrôle ne prouvent pas qu'un canal APT existe ou est authentifié.

La seule source applicative est le dépôt public
<https://github.com/TWTCloud/Display-Control>, commit
`fee1ef9f35113f1731adf83a0874f0e0f34637cc`, arbre applicatif
`0f2a6e121a0865aaae197890e494b62c59f8fd33`.
Sa [qualification publique](https://github.com/TWTCloud/Display-Control/actions/runs/48617711782)
est réussie. Cela ne qualifie pas à elle seule cette forme de paquet : les
preuves du run Linux correspondant et son manifeste restent nécessaires.
La recette ne copie aucun fichier depuis un dépôt privé, aucun `.env`, donnée,
clé, workflow ou historique Git. Les sources Python et les ressources web sont
prises par `git show` dans le checkout, dont l'arbre applicatif doit être
identique à cet arbre public immuable (y compris dans un checkout CI peu profond).
Le commit exact de recette est enregistré séparément. Le fichier de version est généré
comme pendant la construction de l'image publiée.

Version TWT : `0.8.3-beta1` (tag `v0.8.3-beta1`). Version Debian :
`0.8.3~beta1-1`, où `~beta1` précède la version finale `0.8.3` et `-1` désigne la
révision de paquet. L'ancien alias `0.8.3-beta.1` désigne la même bêta historique,
pas une nouvelle édition applicative. Le mainteneur utilise l'adresse GitHub
noreply déjà publique dans le commit source ; aucune nouvelle boîte de contact
n'est supposée.

## Composants et limites de plateforme

| Paquet | Contenu | Dépendances particulières |
|---|---|---|
| `display-control` | Python, ressources web, notices, commande `display-control` | Python 3.13 et modules Debian, sans installation par pip |
| `display-control-server` | Unité systemd du contrôleur HTTPS | Aucun Qt ni environnement graphique |
| `display-control-client` | Lanceur et entrée de menu de l'agent | Qt6 WebEngine, polices, session X11 existante et `xrandr` |

Les archives portent `Architecture: all` parce que leur contenu est Python et
données. Cela ne prouve pas une compatibilité testée sur toutes les machines.
La première cible de recette est **Debian 13, Linux amd64 natif**, Python 3.13.
La qualification existante de l'application porte sur le contexte public décrit
par ses preuves ; la qualification des `.deb` est liée séparément au run exact
et au manifeste de la recette Debian.
ARM64, ARMv5, Debian 12, Ubuntu, Wayland et la recette physique du kiosque restent
hors des plateformes qualifiées par cette recette. Aucun QEMU n'est prévu.

## Assemblage reproductible

Prérequis de construction : Git, Python 3 et `dpkg-deb` prenant en charge
`--root-owner-group` et XZ. Aucune dépendance applicative n'est exécutée pendant
l'assemblage. Le répertoire de sortie doit être nouveau.

```bash
python3 packaging/public-debian/build.py /chemin/nouveau-sortie
cd /chemin/nouveau-sortie
sha256sum --check SHA256SUMS
dpkg-deb --info display-control_0.8.3~beta1-1_all.deb
dpkg-deb --contents display-control_0.8.3~beta1-1_all.deb
```

Construire une seconde fois dans un autre répertoire et comparer les trois
SHA-256 vérifie la reproductibilité de l'assemblage avec la même version de
`dpkg-deb`/XZ. Le manifeste lie les empreintes des fichiers source, le commit,
la version et les archives. `SOURCE_DATE_EPOCH`, les dates des fichiers et des
changelogs, les propriétaires root et la compression sont fixés. Une autre
version du compresseur doit être qualifiée avant d'affirmer une identité binaire
entre deux environnements.

## Qualification à réaliser hors du Mac

Utiliser un environnement Debian 13 amd64 natif jetable, autorisé, sans donnée ni
identifiant réel. Le dépôt public possède sa CI standard ; aucun nouveau workflow
de packaging ni droit de publication n'est activé par ce lot.

Le script `packaging/public-debian/qualify.sh` est prêt pour ce runner public.
Il refuse un lancement hors GitHub Actions et toute architecture autre qu'amd64.
Il assemble deux fois, utilise des conteneurs Debian 13 natifs sans port publié,
puis teste le serveur non privilégié sans réseau et les dépendances du client.
Les images de qualification sont locales au job et supprimées ; rien ne part
dans un registre. Le manifeste et les empreintes exactes figurent dans les logs.
Le script est raccordé à l'appel déjà présent dans `scripts/public/qualify.sh`,
après réception du lot Docker distinct, sans changement du YAML ni permission.

1. Assembler deux fois et comparer les SHA-256, puis exécuter Lintian et examiner
   les contrôles, chemins, permissions et `md5sums`. Aucune dérogation ne doit
   masquer une erreur de packaging.
2. Dans un premier environnement neuf, simuler puis installer les seuls paquets
   commun et serveur avec `apt install ./display-control_…deb
   ./display-control-server_…deb`. Vérifier la résolution signée des dépendances
   Debian, l'absence de Qt, les versions exactes, l'origine du module importé
   (`/usr/share/display-control`) et `display-control --version`.
3. Vérifier l'unité avec `systemd-analyze verify`. Dans un banc systemd adapté,
   prouver que l'installation ne l'active ni ne la démarre, puis l'activer
   explicitement sur données synthétiques. Vérifier utilisateur dynamique,
   permissions de `/var/lib/display-control`, HTTPS `/v1/health`, premier compte
   protégé par le code local, arrêt/reprise et conservation des données. Relever
   les écoutes : cette version applicative écoute son HTTPS sur toutes les
   interfaces ; `DISPLAY_PUBLIC_HOST` règle l'identité, pas l'adresse d'écoute.
4. Sur une copie neuve, installer le client et vérifier imports PyQt6/WebEngine,
   refus du lanceur sous root, utilisateur graphique non privilégié, état privé
   sous `${XDG_STATE_HOME:-$HOME/.local/state}/display-control`, X11, écran
   d'appairage et fermeture. Aucun `--no-sandbox` n'est ajouté par le paquet.
   Un test de simple import Qt ne vaut pas recette réelle du kiosque.
5. Vérifier désinstallation/réinstallation et mise à niveau sur données
   synthétiques. La base et les réglages créés par l'opérateur doivent rester
   conservés. Une purge de données est une action explicite séparée.

La suite Python et les contrôles frontend habituels du projet restent requis
sur la tête exacte de toute PR introduisant ce packaging. Ne pas transférer leur
vert depuis le commit source vers un nouveau candidat. Les essais ci-dessus
sont des contrôles supplémentaires du paquet et des deux rôles.

## Installation locale après qualification

`apt install ./fichier.deb` utilise une archive locale et résout ses dépendances.
Ce n'est pas l'équivalent de `apt install display-control-server` depuis un dépôt
TWT Cloud authentifié. Ne pas employer `trusted=yes`, `--allow-unauthenticated`,
ni importer une clé dans le trousseau global.

Le serveur n'est ni activé ni démarré par l'installation. L'opérateur prépare
éventuellement `/etc/display-control/server.env` (root, mode 0600), avec les seuls
réglages nécessaires, puis active explicitement
`display-control-server.service`. Les scripts du paquet rechargent les unités
et arrêtent le serveur avant retrait ou mise à niveau, sans le redémarrer
automatiquement. Après mise à niveau, l'opérateur vérifie les données et le
redémarre explicitement. Les valeurs SMTP et autres secrets ne vont
jamais dans le paquet. Le premier compte local utilise le code généré dans le
répertoire privé d'état ; aucun compte ni mot de passe n'est livré.

Le client se lance explicitement dans la session X11 de l'utilisateur avec
`display-control-client`, et récupère ses réglages d'environnement. Aucun
autologin, autostart, écran, pare-feu, serveur graphique ou autre service n'est
configuré. Les données ne sont pas supprimées par ce packaging.

## Étape distincte : vrai canal APT signé

Il faut une destination publique et son propriétaire, la suite et le composant,
la clé publique et son empreinte approuvée, et une voie autorisée de signature
et publication. Cette recette ne choisit pas un hôte APT et ne réutilise aucune
clé ou permission privée de préproduction.

Avant toute annonce d'un canal, vérifier sur une machine jetable :

- `InRelease` (ou `Release` + `Release.gpg`) signé par la clé attendue ; le fichier
  de source client utilise un `Signed-By` dédié et HTTPS ;
- les index `Packages` et leurs empreintes attestées par `Release`, puis le
  SHA-256, la version et les dépendances de chaque `.deb` ;
- `apt update` sans avertissement d'authenticité et `apt-cache policy` montrant
  l'origine/suite/composant et la sélection exacte de `0.8.3~beta1-1` ;
- installation par nom des deux rôles, mise à niveau depuis la bêta, rejet d'un
  index altéré et absence de sélection d'une édition privée ou de préproduction.

Tant que ces preuves n'existent pas, annoncer seulement des **archives `.deb`
préparées**, et leur niveau réel de qualification.
