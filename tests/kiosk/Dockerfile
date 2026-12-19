# SPDX-License-Identifier: AGPL-3.0-only
ARG PYTHON_IMAGE=display-control-qualification:local
FROM ${PYTHON_IMAGE}

ARG KIOSK_CANDIDATE=chromium
USER root
RUN case "$KIOSK_CANDIDATE" in \
        chromium) set -- chromium ;; \
        webkitgtk) set -- gir1.2-webkit2-4.1 python3-gi ;; \
        *) exit 2 ;; \
    esac && apt-get update && apt-get install -y --no-install-recommends \
    "$@" dbus-daemon openbox python3-pil python3-xlib xvfb zbar-tools && \
    rm -rf /var/lib/apt/lists/* && \
    install -d -o display -g display /results && install -d -m 1777 /tmp/.X11-unix
COPY measure.py ready.js qt_view.py webkit_view.py report.py /kiosk-pilot/
ENV PYTHONPATH=/app KIOSK_CANDIDATE=${KIOSK_CANDIDATE}
USER display
ENTRYPOINT ["dbus-run-session", "--", "python3", "/kiosk-pilot/measure.py"]
CMD []
