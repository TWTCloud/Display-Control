# Notices des composants tiers de TWT Cast

TWT Cast est sous GNU AGPLv3. Voir [LICENSE](LICENSE) et [LICENSE_ADDITIONAL_TERMS](LICENSE_ADDITIONAL_TERMS).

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

## Bibliothèques Rust

La construction écrit deux fichiers, livrés dans l’image sous `/app` et dans les paquets
sous `/usr/share/doc/twt-cast` :

- `THIRD_PARTY_RUST.txt` : chaque bibliothèque liée aux exécutables, sa licence, ses
  sources exactes et ses avis ;
- `THIRD_PARTY_RUST_STD.html` : les avis de la bibliothèque standard de Rust.

[Script de collecte](scripts/public/rust_notices.py)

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

**Décision retenue : TWT Cast utilise paho-mqtt sous l'option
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

`target-lexicon` 0.13.5 intervient dans la résolution des dépendances système
à la compilation sous licence Apache-2.0 avec exception LLVM.
[Licence et exception LLVM](https://llvm.org/docs/DeveloperPolicy.html#license)

## Données de certificats de la dépendance SMTP

Le verrou Cargo répertorie `webpki-root-certs` 1.0.12 pour le vérificateur de
la chaîne SMTP sur Android. Le graphe d'exécution Linux utilise le magasin
de confiance système. Le jeu de certificats relève de la CDLA-Permissive-2.0,
qui autorise sa redistribution avec le texte de la licence. Le contrôle Cargo
conserve cette dépendance dans le graphe audité et autorise cette version précise.
[CDLA-Permissive-2.0, §§2–3](https://cdla.dev/permissive-2-0/)

## Console web embarquée

L’exécutable Rust embarque les fichiers construits de `console`. Ils contiennent
ces composants, tous sous licence MIT (texte en annexe B). Kumo livre sa propre
copie de Base UI, de Floating UI et de cn : les versions indiquées sont celles
de ces copies.

| Composant | Version | Copyright |
|---|---|---|
| [React](https://github.com/facebook/react) : `react`, `react-dom` | 19.3.1 | © Meta Platforms, Inc. and affiliates |
| `scheduler`, `use-sync-external-store` | 0.28.0, 1.7.0 | © Meta Platforms, Inc. and affiliates |
| [Kumo](https://github.com/cloudflare/kumo) : `@cloudflare/kumo` | 2.22.0 | © 2026 Cloudflare, Inc. |
| [Base UI](https://github.com/mui/base-ui) : `@base-ui/react`, `@base-ui/utils` | 1.9.0, 0.5.0 | © 2019 Material-UI SAS |
| [Floating UI](https://github.com/floating-ui/floating-ui) : `core`, `dom`, `react-dom`, `utils` | 1.8.0, 1.8.0, 2.1.9, 0.2.12 | © 2021-present Floating UI contributors |
| `cn` | 0.4.0 | © 2026 shadcn |
| [Phosphor Icons](https://github.com/phosphor-icons/react) : `@phosphor-icons/react` | 2.1.10 | © 2020 Phosphor Icons |
| [Tailwind CSS](https://github.com/tailwindlabs/tailwindcss) : styles générés | 4.3.5 | © Tailwind Labs, Inc. |

Elle embarque aussi deux polices sous SIL Open Font License 1.1 (texte en
annexe C), dans des fichiers limités aux caractères latins :

- Hanken Grotesk, © 2021 The Hanken Grotesk Project Authors
  (<https://github.com/marcologous/hanken-grotesk>) ;
- JetBrains Mono, © 2020 The JetBrains Mono Project Authors
  (<https://github.com/JetBrains/JetBrainsMono>).

## Police des pages rendues par le serveur

L’exécutable embarque aussi, même construit sans la console, le fichier latin de Hanken Grotesk
placé dans `twt_cast/fonts`, pour les pages du contrôleur et de l’agent : même auteur et même
licence que ci-dessus (texte en annexe C).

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

## Annexe B. Licence MIT (console web)

Les titulaires de copyright sont listés dans « Console web embarquée ».

```text
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Annexe C. SIL Open Font License 1.1 (polices embarquées)

```text
This Font Software is licensed under the SIL Open Font License, Version 1.1.
This license is copied below, and is also available with a FAQ at:
http://scripts.sil.org/OFL


-----------------------------------------------------------
SIL OPEN FONT LICENSE Version 1.1 - 26 February 2007
-----------------------------------------------------------

PREAMBLE
The goals of the Open Font License (OFL) are to stimulate worldwide
development of collaborative font projects, to support the font creation
efforts of academic and linguistic communities, and to provide a free and
open framework in which fonts may be shared and improved in partnership
with others.

The OFL allows the licensed fonts to be used, studied, modified and
redistributed freely as long as they are not sold by themselves. The
fonts, including any derivative works, can be bundled, embedded,
redistributed and/or sold with any software provided that any reserved
names are not used by derivative works. The fonts and derivatives,
however, cannot be released under any other type of license. The
requirement for fonts to remain under this license does not apply
to any document created using the fonts or their derivatives.

DEFINITIONS
"Font Software" refers to the set of files released by the Copyright
Holder(s) under this license and clearly marked as such. This may
include source files, build scripts and documentation.

"Reserved Font Name" refers to any names specified as such after the
copyright statement(s).

"Original Version" refers to the collection of Font Software components as
distributed by the Copyright Holder(s).

"Modified Version" refers to any derivative made by adding to, deleting,
or substituting -- in part or in whole -- any of the components of the
Original Version, by changing formats or by porting the Font Software to a
new environment.

"Author" refers to any designer, engineer, programmer, technical
writer or other person who contributed to the Font Software.

PERMISSION & CONDITIONS
Permission is hereby granted, free of charge, to any person obtaining
a copy of the Font Software, to use, study, copy, merge, embed, modify,
redistribute, and sell modified and unmodified copies of the Font
Software, subject to the following conditions:

1) Neither the Font Software nor any of its individual components,
in Original or Modified Versions, may be sold by itself.

2) Original or Modified Versions of the Font Software may be bundled,
redistributed and/or sold with any software, provided that each copy
contains the above copyright notice and this license. These can be
included either as stand-alone text files, human-readable headers or
in the appropriate machine-readable metadata fields within text or
binary files as long as those fields can be easily viewed by the user.

3) No Modified Version of the Font Software may use the Reserved Font
Name(s) unless explicit written permission is granted by the corresponding
Copyright Holder. This restriction only applies to the primary font name as
presented to the users.

4) The name(s) of the Copyright Holder(s) or the Author(s) of the Font
Software shall not be used to promote, endorse or advertise any
Modified Version, except to acknowledge the contribution(s) of the
Copyright Holder(s) and the Author(s) or with their explicit written
permission.

5) The Font Software, modified or unmodified, in part or in whole,
must be distributed entirely under this license, and must not be
distributed under any other license. The requirement for fonts to
remain under this license does not apply to any document created
using the Font Software.

TERMINATION
This license becomes null and void if any of the above conditions are
not met.

DISCLAIMER
THE FONT SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO ANY WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT
OF COPYRIGHT, PATENT, TRADEMARK, OR OTHER RIGHT. IN NO EVENT SHALL THE
COPYRIGHT HOLDER BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
INCLUDING ANY GENERAL, SPECIAL, INDIRECT, INCIDENTAL, OR CONSEQUENTIAL
DAMAGES, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF THE USE OR INABILITY TO USE THE FONT SOFTWARE OR FROM
OTHER DEALINGS IN THE FONT SOFTWARE.
```
