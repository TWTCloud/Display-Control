# SPDX-License-Identifier: AGPL-3.0-only
ARG APPLICATION_IMAGE=display-control-qualification:local
FROM ${APPLICATION_IMAGE}

USER root
# These dependencies exercise the archived Python controller and its headless LAN agent.
RUN apt-get update && apt-get install -y --no-install-recommends \
    nodejs npm mosquitto mosquitto-clients openssl sqlite3 \
    python3 python3-flask python3-cryptography python3-werkzeug python3-paho-mqtt \
    python3-segno python3-simple-websocket python3-zeroconf && \
    rm -rf /var/lib/apt/lists/*
COPY package.json package-lock.json /contract-tests/blackbox/
RUN npm ci --prefix /contract-tests/blackbox --ignore-scripts --no-audit --no-fund
COPY *.mjs /contract-tests/blackbox/
COPY fixtures/lan_agent.py /contract-tests/blackbox/fixtures/
COPY fixtures/reader /contract-tests/fixtures/reader/
COPY fixtures/legacy /contract-tests/fixtures/legacy/

WORKDIR /app
USER display
ENTRYPOINT ["/bin/sh", "-c", "exec node --test --test-concurrency=1 /contract-tests/blackbox/*.test.mjs"]
CMD []
