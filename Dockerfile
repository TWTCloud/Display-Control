# SPDX-License-Identifier: AGPL-3.0-only

ARG APP_VERSION=0.1.0-dev
ARG APP_BUILD_ID
ARG DEBIAN_SNAPSHOT=20261227T000000Z

# Digests d’index Linux amd64 et arm64. Lors d’une mise à jour, revoir les
# images de base et le snapshot ensemble (docs/mise-a-jour-image.md).
FROM debian:13-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS debian
ARG DEBIAN_SNAPSHOT

# L’archive historique conserve ses signatures Debian. Seule l’expiration
# des métadonnées Valid-Until est suspendue pour ce snapshot épinglé.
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
    printf '%s\n' 'Acquire::Check-Valid-Until "false";' > /etc/apt/apt.conf.d/99snapshot

FROM node:26-trixie-slim@sha256:a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e AS console
WORKDIR /src/console
COPY console/package.json console/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY console ./
RUN npm run build

FROM rust:1.101-slim-trixie@sha256:80ef3a39857119e38e07dec5b547e64e0834a0454a94786fd3b4addf82d18f97 AS builder
ARG APP_VERSION
ARG APP_BUILD_ID
COPY --from=debian /etc/apt/sources.list.d/debian.sources /etc/apt/sources.list.d/debian.sources
COPY --from=debian /etc/apt/apt.conf.d/99snapshot /etc/apt/apt.conf.d/99snapshot
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates cmake libgtk-3-dev pkg-config python3 && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY rust ./rust
COPY twt_cast/reader ./twt_cast/reader
COPY twt_cast/fonts ./twt_cast/fonts
COPY twt_cast/screens.css ./twt_cast/screens.css
COPY --from=console /src/console/dist ./console/dist
WORKDIR /src/rust
ENV CARGO_TARGET_DIR=/build/target \
    CARGO_INCREMENTAL=0 \
    CARGO_PROFILE_RELEASE_STRIP=symbols \
    TWT_CAST_REQUIRE_CONSOLE=1
RUN APP_VERSION="$APP_VERSION" APP_BUILD_ID="$APP_BUILD_ID" \
    cargo build --release --locked --bin twt-cast
COPY scripts/public/rust_notices.py /src/rust_notices.py
RUN python3 -B /src/rust_notices.py Cargo.toml /build/notices

FROM debian AS runtime
ARG APP_VERSION
ARG DISPLAY_UID=1000
ARG DISPLAY_GID=1000
LABEL org.opencontainers.image.title="TWT Cast" \
      org.opencontainers.image.description="Diffusez sur tous vos écrans" \
      org.opencontainers.image.source="https://github.com/TWTCloud/twt-cast" \
      org.opencontainers.image.licenses="AGPL-3.0-only" \
      org.opencontainers.image.version="$APP_VERSION"

# Les bibliothèques de base sont aussi actualisées lorsque les dépendances
# acceptent encore les versions présentes dans l’image Debian.
RUN apt-get update && apt-get install -y --no-install-recommends \
    apt libapt-pkg7.0 zlib1g libzstd1 \
    libc-bin libc6 libgcc-s1 libdbus-1-3 libssl3t64 openssl ca-certificates \
    chromium chromium-sandbox libnss3-tools dbus-daemon \
    libgtk-3-0t64 libegl-mesa0 libgl1-mesa-dri \
    x11-xserver-utils fonts-dejavu-core fonts-noto-core && \
    apt-get clean && rm -rf /var/lib/apt/lists/* && \
    ! command -v python && ! command -v python3

# Les fichiers Compose et les réglages de la bêta 0.8.3 désignent les données par
# /var/lib/display-control : ce lien garde ce chemin valable.
RUN groupadd --gid "$DISPLAY_GID" display && \
    useradd --uid "$DISPLAY_UID" --gid display --create-home --shell /usr/sbin/nologin display && \
    install -d -o display -g display /var/lib/twt-cast && \
    ln -s twt-cast /var/lib/display-control && \
    mkdir -p /app/twt_cast && \
    printf '%s\n' "$APP_VERSION" > /app/twt_cast/build_version.txt

COPY --from=builder /build/target/release/twt-cast /usr/local/bin/twt-cast
COPY LICENSE LICENSE_ADDITIONAL_TERMS THIRD_PARTY_NOTICES.md THIRD_PARTY_PACKAGES.tsv /app/
COPY --from=builder /build/notices/ /app/
RUN { printf 'binary\tbinary_version\tsource\tsource_version\n'; \
      dpkg-query -W -f='${binary:Package}\t${Version}\t${source:Package}\t${source:Version}\n'; } \
    > /app/THIRD_PARTY_DEBIAN_RUNTIME.tsv

# Une session D-Bus privée couvre les rôles graphiques sous X11. Le processus
# TWT Cast reçoit directement les signaux du conteneur après exec.
RUN printf '%s\n' \
    '#!/bin/sh' \
    'set -eu' \
    'case "${DISPLAY_ROLE-client}" in' \
    '  [Cc][Ll][Ii][Ee][Nn][Tt]|[Bb][Oo][Tt][Hh])' \
    '    if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then' \
    '      DBUS_SESSION_BUS_ADDRESS="$(dbus-daemon --session --fork --nopidfile --print-address=1)"' \
    '      export DBUS_SESSION_BUS_ADDRESS' \
    '    fi' \
    '    ;;' \
    'esac' \
    'exec /usr/local/bin/twt-cast "$@"' \
    > /usr/local/bin/twt-cast-container && \
    chmod 0755 /usr/local/bin/twt-cast-container

ENV LIBGL_ALWAYS_SOFTWARE=true
WORKDIR /app
USER display
CMD ["/usr/local/bin/twt-cast-container"]
