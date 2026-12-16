# The config kit's image (`gd-config`), the one `qd config seed` runs on an
# installation's master: Python, the kit's locked dependencies (hashes
# checked, wheels only) and its sources (modes set here, not the
# checkout's); no build tools.
# Built reproducibly by tools/config-kit/image.sh (SOURCE_DATE_EPOCH,
# rewritten timestamps): the same commit gives the same digest, the one
# the agent pins (crates/agent/src/config_kit.rs, CONFIG_KIT_DIGEST).
FROM python:3.12-slim@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    PIP_NO_CACHE_DIR=1 \
    PIP_DISABLE_PIP_VERSION_CHECK=1 \
    PYTHONPATH=/opt/config-kit

COPY --chmod=0644 requirements.lock /tmp/requirements.lock
RUN pip install --no-compile --require-hashes --only-binary=:all: -r /tmp/requirements.lock \
    && rm /tmp/requirements.lock
COPY --chmod=0755 src/gd_config_kit /opt/config-kit/gd_config_kit

USER 65532:65532
ENTRYPOINT ["python", "-m", "gd_config_kit.cli"]
