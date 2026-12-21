# shellcheck shell=bash
# The core's images from a checkout (`up --core-checkout DIR`), sourced by
# platform.sh after lib/modules.sh. Not the core's Dockerfiles: they build
# Rust with every core of the machine and pull node and nginx from Docker
# Hub, which limits pulls. Here:
#
# - the API: `server` and `node-agent` built in $RUST_BUILDER capped at
#   QD_DEV_BUILD_CPUS (2) and QD_DEV_BUILD_MEMORY (cache volumes qd-dev-cargo and
#   qd-dev-target-core), on the distroless base the core's api.Dockerfile
#   names, with its settings folder;
# - the web: the pnpm workspace built on this host with the pnpm the core
#   pins (corepack's cache, QD_DEV_CORE_PNPM), served by the newest local
#   qd-web image's nginx with the checkout's nginx.conf (QD_DEV_WEB_BASE).
#
# The core's files (compose, Traefik's) are read from the checkout too.
#
# Also: the core's labelled metrics ports (core_metrics) and `core-update`,
# which puts a running platform's core on a checkout's images.

# QD_DEV_CORE_BUILD=TAG names the build of qd-node (`qd-node version`,
# what a joined machine reports), so two builds of one version are told apart.
# The lake's DRBD kit (core decision 0109), as the core's api.Dockerfile
# serves it: the debs infra/lake/kit/SOURCES names, checked against its
# SHA256SUMS, kept under $DEV/lake-kit/<the sums' hash> so a rebuild does not
# fetch them again. Copied into DEST (an empty folder when the checkout
# names no kit: the image then serves none, as before).
core_lake_kit() { # DIR DEST
  local dir=$1 dest=$2 sums cache url
  mkdir -p "$dest"
  sums="$dir/infra/lake/kit/SHA256SUMS"
  [ -f "$sums" ] || return 0
  cache="$DEV/lake-kit/$(sha256sum "$sums" | cut -c1-16)"
  if ! (cd "$cache" 2>/dev/null && sha256sum -c --strict --quiet SHA256SUMS >/dev/null 2>&1); then
    rm -rf -- "$cache" && mkdir -p "$cache" && cp "$sums" "$cache/"
    grep -v '^#' "$dir/infra/lake/kit/SOURCES" | grep . | while read -r url; do
      curl -fsSL --retry 3 -o "$cache/$(basename "$url")" "$url" || die "the lake kit's $url did not download"
    done
    (cd "$cache" && sha256sum -c --strict --quiet SHA256SUMS) || die "the lake kit does not match $sums"
  fi
  cp "$cache"/* "$dest/" && chmod 0644 "$dest"/*
}

core_checkout_images() { # DIR: QD_API_IMAGE, CORE_WEB_IMAGE, CORE_FILES_DIR
  local dir=$1 v ctx="$DEV/build/core" tag src
  v="$(tr -d '[:space:]' <"$dir/version.txt")"
  tag="local-$(git -C "$dir" rev-parse --short=12 HEAD)"
  # Built from a staged copy (see `staged`): qd-dev-target-core serves every
  # core checkout and worktree, and cargo judges its cache by file times.
  src="$(staged "$dir" core)" || die "the core's checkout could not be staged"
  wait_for_builds
  docker image inspect "$RUST_BUILDER" >/dev/null 2>&1 || docker pull -q "$RUST_BUILDER" >/dev/null
  local cpus="${QD_DEV_BUILD_CPUS:-2}"
  say "building the core's server and node-agent from $dir in a container ($cpus CPUs, ${QD_DEV_BUILD_MEMORY:-4g})"
  nice -n 19 ionice -c3 docker run --rm --name qd-dev-build-core --cpus "$cpus" --memory "${QD_DEV_BUILD_MEMORY:-4g}" \
    -e "CARGO_BUILD_JOBS=$cpus" -e CARGO_HOME=/cargo -e "APP_VERSION=$v" -e "QD_BUILD=${QD_DEV_CORE_BUILD:-}" -v "$src:/src:ro" -v qd-dev-cargo:/cargo \
    -v qd-dev-target-core:/target -w /src "$RUST_BUILDER" \
    cargo build --release --locked -p server -p node-agent --target-dir /target >&2 ||
    die "the core's server did not build"
  rm -rf -- "${ctx:?}" && mkdir -p "$ctx/api/settings"
  local b
  for b in server qd-node; do
    docker run --rm -v qd-dev-target-core:/target:ro "$PIN_BUSYBOX" cat "/target/release/$b" >"$ctx/api/$b"
    chmod 0755 "$ctx/api/$b"
  done
  core_lake_kit "$dir" "$ctx/api/lake-kit"
  cat >"$ctx/api/Dockerfile" <<EOF
FROM $DISTROLESS
WORKDIR /app
COPY server qd-node /usr/local/bin/
COPY lake-kit /usr/share/qd/lake-kit
COPY --chown=65532:65532 settings /var/lib/government-data/settings
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/server"]
CMD ["serve"]
EOF
  docker build -q -t "qd-dev/core-api:$tag" "$ctx/api" >/dev/null || die "the core's API image did not build"
  core_checkout_web "$dir" "$v" "$tag"
  QD_API_IMAGE="qd-dev/core-api:$tag" CORE_WEB_IMAGE="qd-dev/core-web:$tag" CORE_FILES_DIR="$dir"
}

# The nginx the checkout's own web image runs on (infra/docker/web.Dockerfile's
# runtime stage, pinned by digest), with Alpine's packages upgraded as that
# Dockerfile does: qd-dev/core-web-base:<its digest's first 12>. Nothing when
# the checkout has no such stage (an older core: the local qd-web then).
core_web_base() { # DIR
  local from tag ctx="$DEV/build/core/web-base"
  from="$(sed -n 's/^FROM \([^ ]*\) AS runtime$/\1/p' "$1/infra/docker/web.Dockerfile" 2>/dev/null | head -1)"
  [ -n "$from" ] || return 0
  tag="qd-dev/core-web-base:$(printf '%s' "${from##*:}" | cut -c1-12)"
  if ! docker image inspect "$tag" >/dev/null 2>&1; then
    mkdir -p "$ctx"
    printf 'FROM %s\nUSER root\nRUN apk upgrade --no-cache\nUSER 101\n' "$from" >"$ctx/Dockerfile"
    docker build -q -t "$tag" "$ctx" >/dev/null || return 0
  fi
  printf '%s\n' "$tag"
}

core_checkout_web() { # DIR VERSION TAG: qd-dev/core-web:TAG
  local dir=$1 v=$2 tag=$3 ctx="$DEV/build/core/web" base pnpm
  base="${QD_DEV_WEB_BASE:-$(core_web_base "$dir")}"
  [ -n "$base" ] || base="$(docker image ls --format '{{.Repository}}:{{.Tag}}' qd-web | head -1)"
  [ -n "$base" ] || die "no local qd-web image to take nginx from: --core-image REF once, or QD_DEV_WEB_BASE"
  pnpm="${QD_DEV_CORE_PNPM:-$HOME/.cache/node/corepack/v1/pnpm/9.15.4/bin/pnpm.cjs}"
  [ -f "$pnpm" ] || die "no pnpm at $pnpm (QD_DEV_CORE_PNPM)"
  say "building the core's web from $dir on this host (pnpm $(node "$pnpm" --version))"
  rm -rf -- "${ctx:?}/src" && mkdir -p "$ctx/src"
  tar -C "$dir" --exclude=node_modules --exclude=dist --exclude=target --exclude=.git -cf - . | tar -C "$ctx/src" -xf -
  wait_for_builds
  # The workspace's scripts call pnpm by name: that pnpm first on PATH.
  mkdir -p "$ctx/bin"
  printf '#!/bin/sh\nexec node %q "$@"\n' "$pnpm" >"$ctx/bin/pnpm" && chmod 0755 "$ctx/bin/pnpm"
  (cd "$ctx/src" && export APP_VERSION="$v" PATH="$ctx/bin:$PATH" &&
    nice -n 19 ionice -c3 pnpm install --frozen-lockfile --silent &&
    nice -n 19 ionice -c3 pnpm run build) >&2 || die "the core's web did not build"
  cp "$dir/infra/web/nginx.conf" "$ctx/nginx.conf"
  # A dist left by an earlier build would take this one inside it.
  rm -rf -- "${ctx:?}/dist" && mv "$ctx/src/apps/web/dist" "$ctx/dist" && rm -rf "$ctx/src"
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

# --- the labelled metrics ports ------------------------------------------------
# As the core's package compose (infra/package/compose.yml): the labels
# qd.metrics.port and qd.metrics.scheme the observability module's Alloy
# scrapes (sdk decision 0019; core decision 0093), with the master's machine
# certificate ($DEV/app, ca.crt and machine.pem) presented and a client
# certificate of the CA asked (API, Traefik). Dolt keeps its plain listener
# here (no TLS on 3306); only its metrics get the certificate.
core_metrics() {
  API_METRICS=(--label qd.metrics.port=9464 --label qd.metrics.scheme=https
    -e QD_METRICS_ADDR=0.0.0.0:9464 -e QD_METRICS_TLS_DIR=/run/qd-app)
  TRAEFIK_METRICS=(--label qd.metrics.port=9445 --label qd.metrics.scheme=https)
  DOLT_METRICS=(--label qd.metrics.port=11228 --label qd.metrics.scheme=https -v "$DEV/app:/run/dolt-tls:ro")
  # The entry points internal.yml's `metrics` TCP router and `metrics-local` use.
  METRICS_ENTRYPOINTS="  metrics: { address: \":9445\" }"$'\n'"  metricslocal: { address: \"127.0.0.1:9447\" }"
  TRAEFIK_STATIC="metrics: { prometheus: { manualRouting: true, addEntryPointsLabels: true, addServicesLabels: true, addRoutersLabels: false } }"
}

dolt_metrics_tls() { # FILE: Dolt's metrics over HTTPS with the machine's certificate
  grep -q 'tls_cert: /run/dolt-tls/' "$1" && return
  sed -i '/^  port: 11228$/a\  tls_cert: /run/dolt-tls/machine.pem\n  tls_key: /run/dolt-tls/machine.pem\n  tls_ca: /run/dolt-tls/ca.crt' "$1"
}

traefik_metrics_static() { # FILE: a traefik.yml core_up wrote, with the metrics entry points
  grep -q metricslocal "$1" && return
  awk -v eps="$METRICS_ENTRYPOINTS" '{ print } /^entryPoints:$/ { print eps }' "$1" >"$1.new" &&
    printf '%s\n' "$TRAEFIK_STATIC" >>"$1.new" && mv "$1.new" "$1"
}

# --- core-update: the running core on new images ---------------------------------
# core_recreate NAME IMAGE [ARGS...]: the container NAME made again on IMAGE
# with what it had (its environment less its old image's, mounts, networks
# and aliases, published ports, extra hosts, restart policy) plus ARGS. Its
# labels are not copied: ARGS give them. Never `rm -v`: volumes stay. The
# old container is kept stopped until the new one runs, and started again
# if it does not.
core_recreate() {
  local name=$1 image=$2 old envf type src dst rw net aliases first="" a p
  shift 2
  local args=() extra=" $* " nets=()
  old="$(docker inspect -f '{{.Config.Image}}' "$name")" || return 1
  envf="$(mktemp "$DEV/.recreate-env-XXXXXX")" && chmod 0600 "$envf"
  comm -23 <(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$name" | sort) \
    <(docker image inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$old" | sort) |
    grep -v -e '^QD_METRICS_' -e '^$' >"$envf"
  args+=(--env-file "$envf")
  while read -r type src dst rw; do
    [[ "$extra" == *":$dst "* || "$extra" == *":$dst:ro "* ]] && continue # ARGS mount it again
    case "$type" in bind | volume) args+=(-v "$src:$dst$([ "$rw" = true ] || echo :ro)") ;; esac
  done < <(docker inspect -f '{{range .Mounts}}{{.Type}} {{if eq .Type "volume"}}{{.Name}}{{else}}{{.Source}}{{end}} {{.Destination}} {{.RW}}{{println}}{{end}}' "$name")
  p="$(docker inspect -f '{{.HostConfig.RestartPolicy.Name}}' "$name")"
  [ -n "$p" ] && [ "$p" != no ] && args+=(--restart "$p")
  for p in $(docker inspect -f '{{range $p, $b := .HostConfig.PortBindings}}{{range $b}}{{.HostIp}}:{{.HostPort}}:{{$p}}{{println}}{{end}}{{end}}' "$name"); do
    args+=(-p "$p")
  done
  for p in $(docker inspect -f '{{range .HostConfig.ExtraHosts}}{{println .}}{{end}}' "$name"); do args+=(--add-host "$p"); done
  mapfile -t nets < <(docker inspect -f '{{range $k, $v := .NetworkSettings.Networks}}{{$k}} {{join $v.Aliases ","}}{{println}}{{end}}' "$name" | sed '/^$/d')
  local cmd=()
  [ "$(docker inspect -f '{{json .Config.Cmd}}' "$name")" = "$(docker image inspect -f '{{json .Config.Cmd}}' "$old")" ] ||
    mapfile -t cmd < <(docker inspect -f '{{range .Config.Cmd}}{{println .}}{{end}}' "$name" | sed '/^$/d')
  for net in "${nets[@]}"; do # the first network at create, the others before start
    read -r net aliases <<<"$net"
    [ -n "$first" ] && continue
    first=$net
    args+=(--network "$net")
    for a in ${aliases//,/ }; do args+=(--network-alias "$a"); done
  done
  # Its whole configuration first, 0600 beside the platform's secrets: the
  # API's settings key and database password exist nowhere else.
  mkdir -p "$DEV/recreated" && (umask 077 && docker inspect "$name" >"$DEV/recreated/$name.json")
  docker rm -f "$name-new" >/dev/null 2>&1
  local id
  id="$(docker create --name "$name-new" "${args[@]}" "$@" "$image" ${cmd[@]+"${cmd[@]}"})" ||
    { rm -f "$envf"; say "$name: not created on $image"; return 1; }
  rm -f "$envf"
  for net in "${nets[@]}"; do
    read -r net aliases <<<"$net"
    [ "$net" = "$first" ] && continue
    local al=()
    for a in ${aliases//,/ }; do al+=(--alias "$a"); done
    docker network connect ${al[@]+"${al[@]}"} "$net" "$id" || { docker rm "$id" >/dev/null; return 1; }
  done
  docker stop "$name" >/dev/null || { docker rm "$id" >/dev/null; return 1; }
  docker rename "$name" "$name-old" || { docker rm "$id" >/dev/null; docker start "$name" >/dev/null; return 1; }
  if docker rename "$id" "$name" && docker start "$id" >/dev/null && sleep 3 &&
    [ "$(docker inspect -f '{{.State.Running}}' "$id")" = true ]; then
    docker rm "$name-old" >/dev/null # no -v
    return 0
  fi
  say "$name did not start on $image: $(docker logs --tail 5 "$id" 2>&1); the old one started again"
  docker rm -f "$id" >/dev/null 2>&1 # the new one, by its id: no volume of its own
  docker rename "$name-old" "$name" && docker start "$name" >/dev/null
  return 1
}

# core-update --core-checkout DIR: the running platform's core on images
# built from DIR (core_checkout_images), with the labelled metrics ports:
# Dolt, the API, the web and Traefik made again one by one with what they
# had (the API with module-core.sh's ORCHESTRATOR_URL too); PostgreSQL, every volume and the modules are not touched. The API
# runs the checkout's migrations at its start.
cmd_core_update() {
  local dir="" c
  while [ $# -gt 0 ]; do
    case "$1" in
      --core-checkout) dir="$(cd "${2:?}" && pwd)" || die "no folder $2"; shift ;;
      *) die "core-update: unknown option $1" ;;
    esac
    shift
  done
  [ -n "$dir" ] || die "core-update --core-checkout DIR"
  [ -f "$STATE" ] || die "no platform: up first"
  for c in api web traefik dolt; do docker container inspect "$CN-$c" >/dev/null 2>&1 || die "no $CN-$c: up first"; done
  wait_alone
  core_checkout_images "$dir"
  say "core: $QD_API_IMAGE, $CORE_WEB_IMAGE"
  core_metrics
  dolt_metrics_tls "$DEV/dolt/config.yaml"
  core_recreate "$CN-dolt" "$(docker inspect -f '{{.Config.Image}}' "$CN-dolt")" "${DOLT_METRICS[@]}" ||
    die "Dolt was not made again (the old one runs)"
  core_recreate "$CN-api" "$QD_API_IMAGE" "${API_METRICS[@]}" -e "ORCHESTRATOR_INTERNAL_URL=$ORCHESTRATOR_URL" ||
    die "the API was not made again (the old one runs)"
  for _ in $(seq 60); do
    core_agent_call GET /updater/v1/version | jq -e .version >/dev/null 2>&1 && break
    sleep 1
  done
  core_recreate "$CN-web" "$CORE_WEB_IMAGE" || die "the web was not made again (the old one runs)"
  traefik_metrics_static "$DEV/traefik/traefik.yml"
  core_recreate "$CN-traefik" "$(docker inspect -f '{{.Config.Image}}' "$CN-traefik")" "${TRAEFIK_METRICS[@]}" ||
    die "Traefik was not made again (the old one runs)"
  sed -i -e "s#^QD_API_IMAGE=.*#QD_API_IMAGE=$QD_API_IMAGE#" -e "s#^CORE_WEB_IMAGE=.*#CORE_WEB_IMAGE=$CORE_WEB_IMAGE#" \
    -e "s#^CORE_FILES_REF=.*#CORE_FILES_REF=$dir#" "$STATE"
  core_agent_call GET /updater/v1/version | jq -e .version >/dev/null 2>&1 || die "the API does not answer the agent"
  say "the core runs $QD_API_IMAGE and $CORE_WEB_IMAGE (reload the browser)"
}
