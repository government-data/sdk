# shellcheck shell=bash
# The core's images from a checkout (`up --core-checkout DIR`), sourced by
# platform.sh after lib/modules.sh. Not the core's Dockerfiles: they build
# Rust with every core of the machine and pull node and nginx from Docker
# Hub, which limits pulls. Here:
#
# - the API: `server` and `node-agent` built in $RUST_BUILDER capped at
#   2 CPUs and QD_DEV_BUILD_MEMORY (cache volumes qd-dev-cargo and
#   qd-dev-target-core), on the distroless base the core's api.Dockerfile
#   names, with its settings and metrics folders;
# - the web: the pnpm workspace built on this host with the pnpm the core
#   pins (corepack's cache, QD_DEV_CORE_PNPM), served by the newest local
#   qd-web image's nginx with the checkout's nginx.conf (QD_DEV_WEB_BASE).
#
# The core's files (compose, Traefik's) are read from the checkout too.

core_checkout_images() { # DIR: QD_API_IMAGE, CORE_WEB_IMAGE, CORE_FILES_DIR
  local dir=$1 v ctx="$DEV/build/core" tag
  v="$(tr -d '[:space:]' <"$dir/version.txt")"
  tag="local-$(git -C "$dir" rev-parse --short=12 HEAD)"
  wait_for_builds
  docker image inspect "$RUST_BUILDER" >/dev/null 2>&1 || docker pull -q "$RUST_BUILDER" >/dev/null
  say "building the core's server and node-agent from $dir in a container (2 CPUs, ${QD_DEV_BUILD_MEMORY:-4g})"
  nice -n 19 ionice -c3 docker run --rm --name qd-dev-build-core --cpus 2 --memory "${QD_DEV_BUILD_MEMORY:-4g}" \
    -e CARGO_BUILD_JOBS=2 -e CARGO_HOME=/cargo -e "APP_VERSION=$v" -v "$dir:/src:ro" -v qd-dev-cargo:/cargo \
    -v qd-dev-target-core:/target -w /src "$RUST_BUILDER" \
    cargo build --release --locked -p server -p node-agent --target-dir /target >&2 ||
    die "the core's server did not build"
  rm -rf -- "${ctx:?}" && mkdir -p "$ctx/api/settings" "$ctx/api/qd-metrics"
  local b
  for b in server qd-node; do
    docker run --rm -v qd-dev-target-core:/target:ro "$PIN_BUSYBOX" cat "/target/release/$b" >"$ctx/api/$b"
    chmod 0755 "$ctx/api/$b"
  done
  cat >"$ctx/api/Dockerfile" <<EOF
FROM $DISTROLESS
WORKDIR /app
COPY server qd-node /usr/local/bin/
COPY --chown=65532:65532 settings /var/lib/quality-data/settings
COPY --chown=65532:65532 qd-metrics /run/qd-metrics
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/server"]
CMD ["serve"]
EOF
  docker build -q -t "qd-dev/core-api:$tag" "$ctx/api" >/dev/null || die "the core's API image did not build"
  core_checkout_web "$dir" "$v" "$tag"
  QD_API_IMAGE="qd-dev/core-api:$tag" CORE_WEB_IMAGE="qd-dev/core-web:$tag" CORE_FILES_DIR="$dir"
}

core_checkout_web() { # DIR VERSION TAG: qd-dev/core-web:TAG
  local dir=$1 v=$2 tag=$3 ctx="$DEV/build/core/web" base pnpm
  base="${QD_DEV_WEB_BASE:-$(docker image ls --format '{{.Repository}}:{{.Tag}}' qd-web | head -1)}"
  [ -n "$base" ] || die "no local qd-web image to take nginx from: --core-image REF once, or QD_DEV_WEB_BASE"
  pnpm="${QD_DEV_CORE_PNPM:-$HOME/.cache/node/corepack/v1/pnpm/9.15.4/bin/pnpm.cjs}"
  [ -f "$pnpm" ] || die "no pnpm at $pnpm (QD_DEV_CORE_PNPM)"
  say "building the core's web from $dir on this host (pnpm $(node "$pnpm" --version))"
  mkdir -p "$ctx/src"
  tar -C "$dir" --exclude=node_modules --exclude=dist --exclude=target --exclude=.git -cf - . | tar -C "$ctx/src" -xf -
  wait_for_builds
  # The workspace's scripts call pnpm by name: that pnpm first on PATH.
  mkdir -p "$ctx/bin"
  printf '#!/bin/sh\nexec node %q "$@"\n' "$pnpm" >"$ctx/bin/pnpm" && chmod 0755 "$ctx/bin/pnpm"
  (cd "$ctx/src" && export APP_VERSION="$v" PATH="$ctx/bin:$PATH" &&
    nice -n 19 ionice -c3 pnpm install --frozen-lockfile --silent &&
    nice -n 19 ionice -c3 pnpm run build) >&2 || die "the core's web did not build"
  cp "$dir/infra/web/nginx.conf" "$ctx/nginx.conf"
  mv "$ctx/src/apps/web/dist" "$ctx/dist" && rm -rf "$ctx/src"
  chmod -R a+rX "$ctx/dist" "$ctx/nginx.conf"
  cat >"$ctx/Dockerfile" <<EOF
FROM $base
USER root
RUN rm -rf /usr/share/nginx/html && mkdir /usr/share/nginx/html
COPY --chown=101:101 nginx.conf /etc/nginx/conf.d/default.conf
COPY --chown=101:101 dist /usr/share/nginx/html
USER 101
EOF
  docker build -q -t "qd-dev/core-web:$tag" "$ctx" >/dev/null || die "the core's web image did not build"
}
