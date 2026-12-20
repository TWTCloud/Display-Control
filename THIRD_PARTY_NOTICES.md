# Notices des composants tiers de Display Control

Display Control est sous GNU AGPLv3. Voir [LICENSE](LICENSE).

L’image Rust contient `/app/THIRD_PARTY_DEBIAN_RUNTIME.tsv` avec les versions
binaires et sources installées. Les notices Debian sont sous `/usr/share/doc`
et les versions exactes des sources sont accessibles dans le snapshot
sélectionné par le Dockerfile. Le paquet client utilise le navigateur et son
sandbox depuis Debian, ainsi que l’outil NSS `certutil`.
[Sources de Chromium et de son sandbox](https://packages.debian.org/source/trixie/chromium) ·
[Sources de NSS](https://packages.debian.org/source/trixie/nss)

Les profils seccomp et AppArmor du rôle kiosque dérivent des profils Docker
de Moby v26.1.5 sous Apache-2.0. Ils autorisent les espaces de noms utilisés
par le sandbox Chromium. [Sources de Moby](https://github.com/moby/moby/tree/v26.1.5/profiles) ·
[Licence du profil](compose/kiosk/LICENSE-APACHE-2.0)

## Distribution Python historique

L’image historique est `ghcr.io/twtcloud/display-control-preview@sha256:4dde7cdd37cc76518b577ab37caf56d677bd9575e6ddf8496b60ae1a63b4c917` (`linux/amd64`).
Les [sources de l’application](https://github.com/TWTCloud/.github/releases/tag/display-control-v0.8.3-beta.1)
accompagnent cette version.

L’inventaire `THIRD_PARTY_PACKAGES.tsv` associe les 300 paquets binaires
effectivement installés aux 193 versions de paquets source Debian
correspondantes. Le champ `copyright` pointe vers les avis individuels dans
`display-control-dev-v26.48.1-debian-notices.tar.gz`. Ce fichier conserve aussi les textes de
licence communs livrés dans l’image. Les paquets gardent leurs propres licences
et copyrights.

Les archives `display-control-dev-v26.48.1-debian-sources-*.tar` contiennent les fichiers `.dsc`
et leurs composants. Elles sont disponibles dans
[le dépôt des sources Debian correspondantes](https://github.com/TWTCloud/.github/releases/tag/display-control-dev-v26.48.1). L’index `display-control-dev-v26.48.1-debian-source-files.tsv` associe chaque
fichier à son archive, son empreinte SHA-256 et l’URL Debian de téléchargement
utilisée pour la vérification. Les métadonnées de contrôle proviennent de
[Debian Snapshot](https://snapshot.debian.org/) à `20261125T000000Z` (trixie,
trixie-updates et trixie-security).

## Qt, Chromium et PyQt6

La [documentation Qt WebEngine 6.8](https://doc.qt.io/qt-6.8/qtwebengine-licensing.html)
décrit les licences de Qt WebEngine et des parties de Chromium qu’il incorpore.
Voir aussi le fichier de copyright de `libqt6webenginecore6` et les avis
présents dans les sources Debian de `qt6-webengine`.

Les avis Debian de PyQt6 et PyQt6-WebEngine déclarent GPL-3 pour l’ensemble.
Voir aussi les [options de licence publiées par Riverbank](https://www.riverbankcomputing.com/software/pyqt/).
Les avis détaillés des différents paquets, dont le texte d’attribution des
icônes *Silk* (Mark James) livrées par Werkzeug, sont dans l’archive des notices.
Les bibliothèques chargées dynamiquement peuvent être remplacées en
reconstruisant l’image avec les paquets choisis. Le Dockerfile documente
les dépendances installées.

## Paho MQTT

Les sources primaires donnent, pour la version 2.1.0 :

| Source | Ce qu'elle dit |
|---|---|
| [`LICENSE.txt` amont, tag v2.1.0](https://github.com/eclipse-paho/paho.mqtt.python/blob/v2.1.0/LICENSE.txt) | « dual licensed under the Eclipse Public License 2.0 and the Eclipse Distribution License 1.0 », avec les fichiers `epl-v20` et `edl-v10`. |
| [`pyproject.toml` amont, tag v2.1.0](https://github.com/eclipse-paho/paho.mqtt.python/blob/v2.1.0/pyproject.toml) | `license = { text = "EPL-2.0 OR BSD-3-Clause" }`, avec un commentaire expliquant que l'EDL-1.0 y est déclarée comme BSD-3-Clause. |
| [PyPI, version 2.1.0](https://pypi.org/pypi/paho-mqtt/2.1.0/json) | `EPL-2.0 OR BSD-3-Clause`. |
| `client.py` livré dans l'image (`/usr/lib/python3/dist-packages/paho/mqtt/`) | En-tête : « Eclipse Public License v2.0 and Eclipse Distribution License v1.0 ». |
| `METADATA` du paquet livré (`paho_mqtt-2.1.0.dist-info`) | `License: EPL-2.0 OR BSD-3-Clause`. |
| [Fichier `copyright` Debian 2.1.0-1](https://metadata.ftp-master.debian.org/changelogs/main/p/python-paho-mqtt/python-paho-mqtt_2.1.0-1_copyright), identique à celui de l'image | `EPL-1.0 or BSD-3-Clause`. |

**Lecture.** L'écart ne porte que sur le volet *Eclipse Public License* : Debian
écrit EPL-1.0, alors que l'amont, le paquet PyPI et les en-têtes des fichiers
livrés disent EPL-2.0. La version réellement livrée est bien celle de l'amont
2.1.0 (le `METADATA` et les en-têtes le montrent). Le fichier Debian ne
corrige pas les en-têtes : il est vraisemblablement resté à une mention héritée,
mais cette hypothèse n'est pas démontrée. **Aucune des deux lectures ne change
l'option permissive, qui est la même partout : EDL-1.0 / BSD-3-Clause.**

**Décision retenue : display-control utilise paho-mqtt sous l'option
Eclipse Distribution License 1.0 (BSD-3-Clause).** Elle s'applique à la version
livrée, car toutes les sources ci-dessus l'offrent, y compris la copie Debian.
Conséquences :

- on ne s'appuie pas sur l'EPL (copyleft faible, 1.0 ou 2.0) : on n'a donc pas à
  trancher entre EPL-1.0 et EPL-2.0, ni à examiner sa compatibilité avec l'AGPLv3 ;
- la seule obligation est celle de la clause BSD : conserver copyright, liste de
  conditions et clause de garantie, y compris dans une distribution binaire. Le
  texte de l'EDL-1.0 est reproduit en annexe A, d'après le dépôt amont.

Nuance à connaître : le texte BSD-3 du fichier `copyright` Debian désigne « Sun
Microsystems, Inc. » dans la clause de non-endossement, alors que l'EDL-1.0 de
l'amont désigne « Eclipse Foundation, Inc. ». Le texte de référence est ici
celui de l'amont (annexe A).

## Fernet dans le port Rust

Le port des comptes lit et écrit les mêmes données Fernet avec la crate
`fernet` 0.2.2 et son moteur RustCrypto. Les sources de cette version sont
sous MPL-2.0 et ne portent pas la mention de l'annexe B. La MPL désigne
l'AGPLv3 comme licence secondaire et permet la combinaison selon son §3.3.
[Sources de fernet 0.2.2](https://github.com/mozilla-services/fernet-rs/tree/0.2.2) · [MPL 2.0](https://www.mozilla.org/en-US/MPL/2.0/)

À la bascule de la distribution, joindre aux binaires les avis de la version
verrouillée et l'accès aux sources correspondantes. Distribuer ces fichiers
aux conditions de la MPL-2.0 ainsi qu'aux conditions de la licence secondaire
applicable à l'œuvre combinée.
[Conditions Mozilla pour la distribution](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)

## Dépendances du kiosque Rust

L’agent pilote le navigateur fourni par les paquets Debian `chromium`,
`chromium-common` et `chromium-sandbox`. Il utilise `certutil`, fourni par
`libnss3-tools`, pour préparer le profil de confiance isolé du contrôleur local.
À la bascule, conserver les avis Debian des paquets effectivement installés
dans l’image et identifier leurs versions dans l’inventaire de distribution.
[Paquets Chromium Debian](https://packages.debian.org/trixie/source/chromium)
· [Paquet libnss3-tools](https://packages.debian.org/trixie/libnss3-tools)

`target-lexicon` 0.12.16 intervient dans la résolution des dépendances système
à la compilation sous licence Apache-2.0 avec exception LLVM.
[Licence et exception LLVM](https://llvm.org/docs/DeveloperPolicy.html#license)

## Données de certificats de la dépendance SMTP

Le verrou Cargo répertorie `webpki-root-certs` 1.0.12 pour le vérificateur de
la chaîne SMTP sur Android. Le graphe d'exécution Linux utilise le magasin
de confiance système. Le jeu de certificats relève de la CDLA-Permissive-2.0,
qui autorise sa redistribution avec le texte de la licence. Le contrôle Cargo
conserve cette dépendance dans le graphe audité et autorise cette version précise.
[CDLA-Permissive-2.0, §§2–3](https://cdla.dev/permissive-2-0/)

## Annexe A. Eclipse Distribution License 1.0 (paho-mqtt)

Texte du fichier `edl-v10` du tag v2.1.0 de
[`eclipse-paho/paho.mqtt.python`](https://github.com/eclipse-paho/paho.mqtt.python/blob/v2.1.0/edl-v10).
Titulaires de copyright listés dans le fichier `copyright` du paquet livré :
Pierre Fersing (2017), Roger Light (2013-2019), Michael Boulton (2017), James
Myatt (2016-2017), Moisés Guimarães (2017), Yoch Melk (2016), IBM Corp.
(2013-2019), Frank Pagliughi (2020), Jon Levell (2017).

```text
Eclipse Distribution License - v 1.0

Copyright (c) 2007, Eclipse Foundation, Inc. and its licensors.

All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

  Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

  Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.

  Neither the name of the Eclipse Foundation, Inc. nor the names of its
  contributors may be used to endorse or promote products derived from this
  software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```
