# Base épinglée par digest d'index multi-architecture (linux/amd64 et linux/arm64) ;
# `debian:13-slim` seul est un tag mobile. Revoir le digest ET DEBIAN_SNAPSHOT
# à chaque mise à jour (procédure dans docs/mise-a-jour-image.md).
FROM debian:13-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0

# Snapshot Debian épinglé séparément du digest pour figer les paquets APT et
# permettre l'intégration des correctifs de sécurité sans rendre le build mobile.
ARG DEBIAN_SNAPSHOT=20261211T000000Z

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    QTWEBENGINE_CHROMIUM_FLAGS="--no-sandbox --disable-gpu --disable-dev-shm-usage"

# Les Release de snapshot expirent (Valid-Until) : la signature reste vérifiée,
# seule la date de validité ne l'est pas. HTTP : ca-certificates n'est pas encore
# installé à ce stade, l'authenticité vient de la signature GPG des Release.
RUN printf '%s\n' \
      'Types: deb' \
      "URIs: http://snapshot.debian.org/archive/debian/${DEBIAN_SNAPSHOT}" \
      'Suites: trixie trixie-updates' \
      'Components: main' \
      'Signed-By: /usr/share/keyrings/debian-archive-keyring.pgp' \
      '' \
      'Types: deb' \
      "URIs: http://snapshot.debian.org/archive/debian-security/${DEBIAN_SNAPSHOT}" \
      'Suites: trixie-security' \
      'Components: main' \
      'Signed-By: /usr/share/keyrings/debian-archive-keyring.pgp' \
      > /etc/apt/sources.list.d/debian.sources && \
    echo 'Acquire::Check-Valid-Until "false";' > /etc/apt/apt.conf.d/99snapshot

# Les paquets de base listés ici sont aussi mis à jour quand les dépendances
# de l'application acceptent encore les versions déjà installées.
RUN apt-get update && apt-get install -y --no-install-recommends \
    apt libapt-pkg7.0 zlib1g libminizip1t64 libzstd1 \
    libc-bin libc6 libdbus-1-3 libssl3t64 openssl openssl-provider-legacy \
    python3 python3-flask python3-cryptography python3-pyqt6.qtwebengine \
    python3-werkzeug python3-paho-mqtt python3-segno python3-simple-websocket python3-zeroconf x11-xserver-utils ca-certificates \
    fonts-dejavu-core fonts-noto-core && \
    apt-get clean && rm -rf /var/lib/apt/lists/*

ARG DISPLAY_UID=1000
RUN useradd --uid ${DISPLAY_UID} --create-home --shell /usr/sbin/nologin display
WORKDIR /app
COPY display_control /app/display_control
COPY LICENSE THIRD_PARTY_NOTICES.md THIRD_PARTY_PACKAGES.tsv /app/
ARG APP_VERSION=0.1.0-dev
RUN printf '%s\n' "$APP_VERSION" > /app/display_control/build_version.txt
RUN mkdir -p /var/lib/display-control && chown display:display /var/lib/display-control
USER display
CMD ["python3", "-m", "display_control"]
