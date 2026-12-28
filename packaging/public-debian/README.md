# Paquets Debian de TWT Cast public

## Installer sur Debian 13 amd64

Une fois Stable publié, installez le contrôleur depuis le dépôt signé :

```bash
curl -fsSL https://www.twtcast.com/install.sh | sudo bash
```

Ajoutez `-s -- --client` à `sudo bash` pour le poste d’affichage ou `-s -- --test` pour Test. Vous pouvez combiner `--client` et `--test`. Les fichiers `.deb` des [préversions](https://github.com/TWTCloud/twt-cast/releases) restent téléchargeables séparément.

Avec la source APT, lancez `sudo apt update` puis `sudo apt upgrade`. Après une mise à niveau du contrôleur en service, utilisez `sudo systemctl restart twt-cast-server.service`. Les scripts du paquet arrêtent le service pendant la mise à niveau. Relancez le client depuis sa session X11. Si vous purgez le trousseau, retirez aussi `/etc/apt/sources.list.d/twt-cast.sources`.

## État et provenance

`build.sh` assemble les trois archives Debian locales. La publication APT reprend ces archives depuis le bundle OCI de qualification, avec le reçu qui les relie au digest de l’image.

Les exécutables sont construits avec `cargo build --release --locked` à partir
des sources Rust et des ressources web de `git archive HEAD`. Le manifeste
enregistre le commit, l'arbre Rust, le compilateur et les empreintes des sources,
des exécutables et des archives.

Un assemblage local porte la date et le commit de ses sources, par exemple
`0.9.0~beta1+git20261217.g1a2b3c4-1` pour Debian et `0.9.0-beta1.git20261217.g1a2b3c4`
pour l'application. Cette version se classe après la bêta 0.8.3 (`0.8.3~beta1-1`)
et avant `0.9.0~beta2-1`. L'édition suivante demandera de changer ce numéro dans
`build.sh`, `qualify.sh` et `scripts/public/qualify.sh`.
Un candidat de qualification utilise le numéro de run avant le commit, par
exemple `0.9.0~beta1+r724.g1a2b3c4-1`. Ce numéro ordonne les candidats
successifs sur `main`. Voir les [canaux et le mode d’essai](../../docs/update-channels.md).

Les paquets joints à la release `v0.8.3-beta1` viennent de la recette du commit
`6cf442baf9a0bc7ca07fdbd54dbbda443bf3182a`, indiqué dans leur manifeste. Pour les
reproduire, utiliser ce commit. L'ancien alias `0.8.3-beta.1` désigne la même bêta
historique. Le mainteneur utilise l'adresse GitHub
noreply déjà publique dans le commit source ; aucune nouvelle boîte de contact
n'est supposée.

## Composants et limites de plateforme

| Paquet | Contenu | Dépendances particulières |
|---|---|---|
| `twt-cast` | Exécutable Rust sans interface graphique, ressources intégrées, notices et commande `twt-cast` | OpenSSL et autorités de certification système |
| `twt-cast-server` | Unité systemd du contrôleur HTTPS | systemd |
| `twt-cast-client` | Exécutable Rust qui pilote Chromium, lanceur et entrée de menu de l'agent | GTK3, Chromium et son paquet de sandbox Debian, outils NSS, polices, session X11 existante et `xrandr` |

Les archives contenant un exécutable portent `Architecture: amd64`. Le paquet
qui fournit l'unité systemd porte `Architecture: all`.
La plateforme de qualification est **Debian 13, Linux amd64 natif**.
La qualification existante de l'application porte sur le contexte public décrit
par ses preuves ; la qualification des `.deb` est liée séparément au run exact
et au manifeste de la recette Debian.
ARM64, ARMv5, Debian 12, Ubuntu, Wayland et la recette physique du kiosque restent
hors des plateformes qualifiées par cette recette. Aucun QEMU n'est prévu.

## Assemblage reproductible

La compilation utilise Rust 1.95 ou ultérieur, GCC, CMake, `pkg-config` et le
paquet Debian `libgtk-3-dev`. La console web, embarquée dans l'exécutable, est
construite juste avant avec Node 26 et npm. L'assemblage utilise Git,
`jq`, gzip et `dpkg-deb` avec `--root-owner-group` et XZ. Le répertoire de sortie
doit être nouveau.

```bash
bash packaging/public-debian/build.sh /chemin/nouveau-sortie
cd /chemin/nouveau-sortie
sha256sum --check SHA256SUMS
dpkg-deb --info twt-cast_*_amd64.deb
dpkg-deb --contents twt-cast_*_amd64.deb
```

Un second répertoire passé à `build.sh` déclenche un deuxième assemblage à
partir des mêmes exécutables. La comparaison des trois SHA-256 vérifie la
reproductibilité de l'assemblage pour ce commit et ces versions de `dpkg-deb`
et XZ. Une comparaison entre deux compilations utilise deux invocations
indépendantes dans la même image de construction. `SOURCE_DATE_EPOCH`, les dates
de fichiers et de changelogs, les propriétaires root et la compression sont
fixés. Le manifeste contient les empreintes de ces exécutables et des archives.

## Qualification à réaliser hors du Mac

Utiliser un environnement Debian 13 amd64 natif jetable, autorisé, sans donnée ni
identifiant réel. Passez par la qualification du dépôt public.

Le script `packaging/public-debian/qualify.sh` est prêt pour ce runner public.
Il refuse un lancement hors GitHub Actions et toute architecture autre qu'amd64.
Il compile les deux exécutables dans un conteneur Debian 13, assemble deux fois,
puis installe les archives dans des conteneurs Debian 13 natifs. Les smokes du
serveur non privilégié et du lanceur client tournent sans réseau ni port publié.
Les images de qualification sont locales au job et supprimées ; rien ne part
dans un registre. Le manifeste et les empreintes exactes figurent dans les logs.
`scripts/public/qualify.sh` appelle également l’essai du dépôt local signé. Il affiche la durée ajoutée dans les logs et le résumé du job.

1. Assembler deux fois et comparer les SHA-256, puis exécuter Lintian et examiner
   les contrôles, chemins, permissions et `md5sums`. Aucune dérogation ne doit
   masquer une erreur de packaging.
2. Dans un premier environnement neuf, simuler puis installer les seuls paquets
   commun et serveur avec `apt install ./twt-cast_…deb
   ./twt-cast-server_…deb`. Vérifier la résolution signée des dépendances
   Debian, le binaire headless et l'absence de paquets Chromium, l'installation sous
   `/usr/lib/twt-cast` et la sortie exacte de `twt-cast --version`.
3. Vérifier l'unité avec `systemd-analyze verify`. Dans un banc systemd adapté,
   prouver que l'installation ne l'active ni ne la démarre, puis l'activer
   explicitement sur données synthétiques. Vérifier utilisateur dynamique,
   permissions de `/var/lib/twt-cast`, HTTPS `/v1/health`, premier compte
   protégé par le code local, arrêt/reprise et conservation des données. Relever
   les écoutes : cette version applicative écoute son HTTPS sur toutes les
   interfaces ; `DISPLAY_PUBLIC_HOST` règle l'identité, pas l'adresse d'écoute.
4. Sur une copie neuve, installer le client et vérifier le lien GTK3, les
   exécutables Chromium et NSS, la présence du programme de sandbox, le refus
   du lanceur sous root, le choix du rôle client, les réglages XDG et le
   masque de création `077`. La recette locale sous Xvfb vérifie le démarrage
   de Chromium avec sa sandbox active, l'état privé de l'utilisateur sous
   `${XDG_STATE_HOME:-$HOME/.local/state}/twt-cast`, l'écran d'appairage
   et la fermeture.
5. Vérifier désinstallation/réinstallation et mise à niveau sur données
   synthétiques. La base et les réglages créés par l'opérateur doivent rester
   conservés. Une purge de données est une action explicite séparée.

La suite Rust et les contrôles frontend habituels du projet restent requis
sur la tête exacte de toute PR introduisant ce packaging. Ne pas transférer leur
vert depuis le commit source vers un nouveau candidat. Les essais ci-dessus
sont des contrôles supplémentaires du paquet et des deux rôles.

## Installation locale après qualification

`apt install ./fichier.deb` utilise une archive locale et résout ses dépendances.
Ce n'est pas l'équivalent de `apt install twt-cast-server` depuis un dépôt
TWT Cloud authentifié. Ne pas employer `trusted=yes`, `--allow-unauthenticated`,
ni importer une clé dans le trousseau global.

Le serveur n'est ni activé ni démarré par l'installation. L'opérateur prépare
éventuellement `/etc/twt-cast/server.env` (root, mode 0600), avec les seuls
réglages nécessaires, puis active explicitement
`twt-cast-server.service`. Les scripts du paquet rechargent les unités
et arrêtent le serveur avant retrait ou mise à niveau, sans le redémarrer
automatiquement. Après mise à niveau, l'opérateur vérifie les données et le
redémarre explicitement. Les valeurs SMTP et autres secrets ne vont
jamais dans le paquet. Le premier compte local utilise le code généré dans le
répertoire privé d'état ; aucun compte ni mot de passe n'est livré.

Sur une machine où sont installés les paquets `display-control` de la bêta 0.8.3, les
paquets `twt-cast` les remplacent et reprennent leurs données :
[passer à TWT Cast](https://github.com/TWTCloud/twt-cast/blob/main/docs/passage-twt-cast.md).

La console web est incluse dans l'exécutable et s'ouvre par défaut. Pour garder
les anciennes pages, écrire `TWT_CAST_CONSOLE_APP=0` dans `server.env` puis
redémarrer le service.

Le client se lance explicitement dans la session X11 de l'utilisateur avec
`twt-cast-client`, et récupère ses réglages d'environnement. Aucun
autologin, autostart, écran, pare-feu, serveur graphique ou autre service n'est
configuré. Les données ne sont pas supprimées par ce packaging.

## Dépôt APT signé

Le Worker `packages-twtcast-com` sert `https://packages.twtcast.com/apt`, suites `stable` et `test`, composant `main`. L’index amd64 contient aussi les paquets `all`. Le paquet `twt-cast-archive-keyring` installe les certificats publics dans `/usr/share/keyrings/twt-cast-{stable,test}-archive-keyring.gpg`.

Le workflow `Public distribution channels` publie Test après l’image du candidat qualifié, puis Stable après une promotion. Stable reprend dans Test les mêmes fichiers et le même reçu. Le reçu de chaque version est signé par l’intermédiaire du fichier `Release` de sa suite et accessible sous `dists/<suite>/receipts/`. Chaque suite conserve jusqu’à cinq versions et utilise sa propre sous-clé de signature. Lors d’un retour arrière de Stable, les versions plus récentes sont retirées de cette suite afin que les nouvelles installations reçoivent la version promue. Le candidat doit toujours être disponible dans Test.

Avant toute annonce d'un canal, vérifier sur une machine jetable :

- `InRelease` (ou `Release` + `Release.gpg`) signé par la clé attendue ; le fichier
  de source client utilise un `Signed-By` dédié et HTTPS ;
- les index `Packages` et leurs empreintes attestées par `Release`, puis le
  SHA-256, la version et les dépendances de chaque `.deb` ;
- `apt update` sans avertissement d'authenticité et `apt-cache policy` montrant
  l'origine/suite/composant et la sélection exacte de la version publiée ;
- installation par nom des deux rôles, mise à niveau depuis la bêta, rejet d'un
  index altéré et absence de sélection d'une édition privée ou de préproduction.

Avant la première publication validée, annoncez les archives disponibles et leur niveau de qualification. Vérifiez Test avant la première promotion Stable.
