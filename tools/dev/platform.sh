#!/usr/bin/env bash
# A local development platform that stays up: the core, PostgreSQL, a lake
# machine and every module from the checkouts beside this repository,
# installed and updated by the agent's own code (the examples
# module_offline and update_offline: the signed index replaced by local
# packages and images). No AWS, no ECR, no account. See tools/dev/README.md.
#
#   tools/dev/platform.sh up [--without-trino] [--core-image REF | --core-checkout DIR]
#   tools/dev/platform.sh up --floci [--no-install]   # the release path against Floci (README)
#   tools/dev/platform.sh floci-release [VERSION]     # a version made from the checkouts, for Floci
#   tools/dev/platform.sh floci-publish [VERSION]     # that version's images to Floci's ECR, published
#   tools/dev/platform.sh floci-withdraw VERSION [REASON] [--purge]   # withdrawn from Floci's index
#   tools/dev/platform.sh floci-support VERSION YYYY-MM-DD|none       # its last supported day
#   tools/dev/platform.sh floci-publish-second [--same-key] [VERSION] # a published version at a second origin
#   tools/dev/platform.sh floci-move [--same-key] [--cancel]          # the move to it announced (or taken back)
#   tools/dev/platform.sh https-origin-up | https-origin-down [--purge]  # an origin over HTTPS (nginx) and
#                                                     # a TLS registry (registry:2), beside Floci
#   tools/dev/platform.sh https-origin-publish [VERSION]  # a version Floci has, published there too
#   tools/dev/platform.sh https-origin-move [--mtls] [--cancel]  # the move from Floci to it announced
#   tools/dev/platform.sh reload MODULE [--no-build] [--full]
#   tools/dev/platform.sh core-update --core-checkout DIR   # the running core on that checkout's images
#   tools/dev/platform.sh config init OWNER/REPO | apply ARCHIVE --sums SHA256SUMS [--dry-run] | status | round
#   tools/dev/platform.sh status | logs MODULE|core|lake [ARGS] | web-dev on|off
#   tools/dev/platform.sh renew [--force]   # the lake machine's and the Trino worker's certificates
#   tools/dev/platform.sh down [--purge]
#
# Names: containers, networks and volumes qd-dev-…, except the Compose
# projects the agent names itself: core (the core's PostgreSQL)
# and each module's own (observability, docs, …). Ports, on 127.0.0.1:
# QD_DEV_PORT (443, and 80 beside it), QD_DEV_INTERNAL_PORT (8444),
# QD_DEV_LAKE_PORT (8445). State: QD_DEV_HOME (~/.local/state/qd-dev).

set -uo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SDK="$(cd "$HERE/../.." && pwd)"
# The checkouts: beside this repository's main checkout (also from a worktree).
SRC="${QD_DEV_SOURCES:-$(cd "$(git -C "$SDK" rev-parse --path-format=absolute --git-common-dir)/../.." && pwd)}"
DEV="${QD_DEV_HOME:-${XDG_STATE_HOME:-$HOME/.local/state}/qd-dev}"
export QS_VERIFY_PORT="${QD_DEV_PORT:-443}" QS_VERIFY_INTERNAL_PORT="${QD_DEV_INTERNAL_PORT:-8444}"
export QS_VERIFY_DOMAIN="${QD_DEV_DOMAIN:-localhost}" QS_VERIFY_INTERNAL_DOMAIN=qd-dev-master
export QS_VERIFY_CORE_NAME=qd-dev-core QS_VERIFY_EDGE=qd-dev-edge QD_DEV_PLATFORM=1 CORE_APP_MACHINE=1
LAKE_PORT="${QD_DEV_LAKE_PORT:-8445}"
VITE_PORT="${QD_DEV_VITE_PORT:-5174}"
WORK="$DEV"
# shellcheck source=tools/verify/module-core.sh
. "$SDK/tools/verify/module-core.sh"
# shellcheck source=tools/dev/lib/modules.sh
. "$HERE/lib/modules.sh"
# shellcheck source=tools/dev/lib/lake.sh
. "$HERE/lib/lake.sh"
# shellcheck source=tools/dev/lib/node.sh
. "$HERE/lib/node.sh"
# shellcheck source=tools/dev/lib/renew.sh
. "$HERE/lib/renew.sh"
# shellcheck source=tools/dev/lib/core.sh
. "$HERE/lib/core.sh"
# shellcheck source=tools/dev/lib/floci.sh
. "$HERE/lib/floci.sh"
# shellcheck source=tools/dev/lib/floci_release.sh
. "$HERE/lib/floci_release.sh"
# shellcheck source=tools/dev/lib/https_origin.sh
. "$HERE/lib/https_origin.sh"
WORKER=qd-dev-trino-1
R="$DEV/root"
CORE="$R/opt/government-data/core"
DBNET=qd-dev-db
CATNET=qd-dev-catalog
DOLT_IMAGE=docker.io/dolthub/dolt-sql-server:2.6.1
GW="$(docker network inspect bridge -f '{{(index .IPAM.Config 0).Gateway}}')" # host-gateway
PGVOL=qd-dev-core-pgdata
BIN="$DEV/bin"
STATE="$DEV/platform.env"
EXAMPLES_DIR="${QD_DEV_EXAMPLES:-${CARGO_TARGET_DIR:-$SDK/target}/debug/examples}"
ADMIN_EMAIL=qd-dev-setup@example.test
ADMIN_PASSWORD="Qd-Dev-$(openssl rand -hex 12)-Pw1"

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }
installed_modules() { sudo -n jq -r '.modules | keys[] | select(. != "core")' "$R/var/lib/government-data/updater/installed.json" 2>/dev/null; }
# The agent reads Docker's group from the socket under its root and writes
# it into every module's .env as QD_DOCKER_GID; under $R there is none, so
# Alloy got the compose file's default group and could not read the
# containers' logs. A link to the host's socket gives the agent its group.
docker_socket_link() { mkdir -p "$R/var/run" && ln -sfn /var/run/docker.sock "$R/var/run/docker.sock"; }
# shellcheck disable=SC2024 # the log is this user's, written by this shell
agent() { sudo -n "$BIN/module_offline" --root "$R" --api "$API_URL" --connect "127.0.0.1:$IPORT" "$@" >>"$DEV/logs/agent" 2>&1; }

# --- checks before anything starts -------------------------------------------
wait_alone() { # no build and no verification on the machine (AGENTS.md)
  local why
  while :; do
    why=""
    pgrep -x rustc >/dev/null && why="rustc runs"
    pgrep -x cc1plus >/dev/null && why="cc1plus runs"
    [ -n "$(docker ps -q --filter name=qs-verify-)" ] && why="a verification (qs-verify-…) runs"
    [ -z "$why" ] && return
    say "waiting: $why"
    sleep 60
  done
}

check_ports() { # PORTS...: free, or say who holds them
  local p who project
  for p in "$@"; do
    ss -Hltn "sport = :$p" | grep -q . || continue
    who="$(docker ps --format '{{.Names}} {{.Label "com.docker.compose.project"}} {{.Ports}}' | grep -E ":$p->" | head -1)"
    project="$(cut -d' ' -f2 <<<"$who")"
    if [ "$project" = data-quality ]; then
      die "port $p is held by the Compose project data-quality (the core's dev stack, $(cut -d' ' -f1 <<<"$who")).
Stop it first: cd ~/compose/calidad && task down    (this script never stops another stack)"
    elif [ -n "$who" ]; then
      die "port $p is held by the container $(cut -d' ' -f1 <<<"$who") (project ${project:-none}): stop it first"
    fi
    die "port $p is in use by a process of this machine: free it, or set QD_DEV_PORT / QD_DEV_INTERNAL_PORT / QD_DEV_LAKE_PORT"
  done
}

check_memory() { # what the profile needs must be available beside what runs now
  local need=$1 avail
  avail="$(awk '/^MemAvailable:/ { print int($2 / 1024) }' /proc/meminfo)"
  [ "$avail" -ge "$need" ] || die "${avail} MiB available, this profile needs about ${need} MiB (QD_DEV_MIN_FREE_MB).
Stop something first (the user's stack with Trino holds several GiB); nothing was started"
  say "memory: ${avail} MiB available, the profile needs about ${need} MiB"
}

WEB_PORTS=("$PORT")
[ "$PORT" = 443 ] && WEB_PORTS=(80 443)

# --- the core's images --------------------------------------------------------
ci_images() { # SHA: core's CI artifacts image-api and image-web of that commit, loaded
  local sha=$1 run
  for run in $(gh api "repos/government-data/core/actions/runs?head_sha=$sha&per_page=30" --jq '.workflow_runs[].id'); do
    rm -rf "$DEV/build/core" && mkdir -p "$DEV/build/core"
    gh run download "$run" -R government-data/core -n image-api -n image-web -D "$DEV/build/core" >/dev/null 2>&1 || continue
    for f in "$DEV"/build/core/*/*.tar; do docker load -i "$f" >/dev/null || return 1; done
    rm -rf "$DEV/build/core"
    return 0
  done
  return 1
}

core_images() { # [--core-image REF | --core-checkout DIR]: QD_API_IMAGE, CORE_WEB_IMAGE, CORE_FILES_REF|DIR
  if [ -n "${CORE_CHECKOUT:-}" ]; then # lib/core.sh: capped, no Docker Hub pull
    core_checkout_images "$CORE_CHECKOUT"
    return
  fi
  local ref="${CORE_IMAGE:-latest}" sha
  if docker image inspect "qd-api:$ref" "qd-web:$ref" >/dev/null 2>&1; then
    QD_API_IMAGE="qd-api:$ref" CORE_WEB_IMAGE="qd-web:$ref" CORE_FILES_REF=main
    [[ "$ref" =~ ^[0-9a-f]{40}$ ]] && CORE_FILES_REF=$ref
    return
  fi
  if [ "$ref" = latest ]; then
    ref="$(gh api repos/government-data/core/tags --jq '.[].name' | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -1)"
    [ -n "$ref" ] || die "no release tag of government-data/core found"
  fi
  [[ "$ref" =~ ^v?[0-9]+\.[0-9]+\.[0-9]+$ ]] && ref="v${ref#v}"
  sha="$(gh api "repos/government-data/core/commits/$ref" --jq .sha)" || die "no core commit $ref"
  if ! docker image inspect "qd-api:$sha" "qd-web:$sha" >/dev/null 2>&1; then
    say "downloading the core's images of $ref ($sha) from its CI"
    ci_images "$sha" || die "no CI images of core $ref (kept a week): use --core-image TAG of local qd-api:TAG and qd-web:TAG, or --core-checkout DIR"
  fi
  QD_API_IMAGE="qd-api:$sha" CORE_WEB_IMAGE="qd-web:$sha" CORE_FILES_REF=$sha
}

# --- the core's settings for module-core.sh -------------------------------------
core_settings() {
  CORE_RESTART=unless-stopped CORE_PG_VOLUME=$PGVOL CORE_CERT_DAYS=825
  CORE_API_ARGS=(-e "LAKE_ADMIN_URL=https://admin.$LAKE:9000" -e "LAKE_ENDPOINT=https://$LAKE:9000"
    -e LAKE_CLIENT_CERT_FILE=/run/qd-app/machine.pem -e LAKE_CA_FILE=/run/qd-app/ca.crt -v "$DEV/app:/run/qd-app:ro")
  CORE_ENTRYPOINTS="  lakegate: { address: \":9446\", forwardedHeaders: { insecure: true } }"
  # The modules reach the master as in an installation: its names are
  # host-gateway (extra_hosts), this host's address on Docker's bridge,
  # where Traefik is published too (not beyond this host).
  CORE_TRAEFIK_ARGS=(--add-host host.docker.internal:host-gateway -p "$GW:$PORT:$PORT")
  [ "$PORT" = 443 ] || CORE_TRAEFIK_ARGS+=(-p "$GW:443:$PORT")
  CORE_EDGE_ALIASES=("$INTERNAL_DOMAIN")
  if [ "$PORT" = 443 ]; then
    CORE_ENTRYPOINTS+=$'\n'"  web: { address: \":80\", http: { redirections: { entryPoint: { to: websecure, scheme: https } } } }"
    CORE_TRAEFIK_ARGS+=(-p 127.0.0.1:80:80)
  fi
  core_metrics # lib/core.sh: the labelled metrics ports, as the core's package
  CORE_API_ARGS+=("${API_METRICS[@]}")
  CORE_TRAEFIK_ARGS+=("${TRAEFIK_METRICS[@]}")
  CORE_ENTRYPOINTS+=$'\n'"$METRICS_ENTRYPOINTS"
  CORE_TRAEFIK_STATIC=$TRAEFIK_STATIC
}

# Dolt, the catalog, as the core's infra/dolt (without its TLS): the API
# reaches it on qd-dev-catalog as qd-dev-core-dolt. Without it the API
# serves no quality route Trino's rules ask (job-grants).
dolt_up() {
  local d="$DEV/dolt" pw
  mkdir -p "$d/init"
  for f in init/10-app-user.sh init/20-catalog.sh config.yaml; do core_file "infra/dolt/$f" "$d/$f"; done
  dolt_metrics_tls "$d/config.yaml"
  chmod 0755 "$d" "$d/init" "$d"/init/* && chmod 0644 "$d/config.yaml"
  pw="$(openssl rand -hex 16)"
  docker network create --internal "$CATNET" >/dev/null
  docker run -d --name "$CN-dolt" --restart unless-stopped --network "$CATNET" \
    -e "DOLT_ROOT_PASSWORD=$(openssl rand -hex 16)" -e DOLT_ROOT_HOST=localhost -e DOLT_APP_USER=qd_app \
    -e "DOLT_APP_PASSWORD=$pw" -e DOLT_LOG_LEVEL=warning -e DOLT_MAX_CONNECTIONS=200 \
    "${DOLT_METRICS[@]}" -v "$CN-dolt:/var/lib/dolt" -v "$d/config.yaml:/etc/dolt/servercfg.d/config.yaml:ro" \
    -v "$d/init:/docker-entrypoint-initdb.d:ro" "$DOLT_IMAGE" >/dev/null || return 1
  for _ in $(seq 60); do
    docker exec "$CN-dolt" dolt sql -q 'SELECT 1' >/dev/null 2>&1 && break
    sleep 2
  done
  CORE_API_ARGS+=(-e "DOLT_URL=mysql://qd_app:$pw@$CN-dolt:3306")
}

core_dev_routes() { # the core's name by SNI to the internal entry point, as internal-sni.yml
  local eps="[websecure]"
  cat >"$CORE/internal/dev.yml" <<EOF
tcp:
  routers:
    qd-dev-internal:
      rule: "HostSNI(\`$INTERNAL_DOMAIN\`)"
      entryPoints: $eps
      tls: { passthrough: true }
      service: qd-dev-internal
  services:
    qd-dev-internal: { loadBalancer: { servers: [{ address: "127.0.0.1:$IPORT" }] } }
EOF
}

# The web's certificate signed by the installation's CA (core_up's is
# self-signed): the modules trust the CA, so they accept the issuer's
# certificate, and a browser trusts one file, traefik/machines-ca.crt.
web_cert() {
  local t="$DEV/traefik"
  as_root "cat '$DEV/ca/ca.key'" >"$t/ca.key" && chmod 0600 "$t/ca.key"
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=$DOMAIN" \
    -keyout "$t/web.key" -out "$t/web.csr" 2>/dev/null
  printf 'subjectAltName=DNS:%s,DNS:*.%s\nextendedKeyUsage=serverAuth\n' "$DOMAIN" "$DOMAIN" >"$t/web.ext"
  openssl x509 -req -in "$t/web.csr" -CA "$t/machines-ca.crt" -CAkey "$t/ca.key" -CAcreateserial \
    -days 825 -extfile "$t/web.ext" -out "$t/web.crt" 2>/dev/null
  rm -f "$t/ca.key" "$t/web.csr" "$t/web.ext"
  chmod 0644 "$t/web.crt" "$t/web.key"
  touch "$CORE/internal/core.yml" # Traefik reads the files again
}

# --- the web's name inside the modules ------------------------------------------
# With the domain `localhost` (the default), the OIDC issuer is
# https://localhost: inside a container that is the container itself. Each
# module container on qd-dev-edge gets a forwarder in its own network
# namespace, 127.0.0.1:443 to the core's Traefik on host-gateway (TLS
# passed through), so the module reaches the issuer as a browser does. Not
# where a service listens on 443 itself (Trino's coordinator: see
# coordinator_issuer), nor on the host's network (Alloy: the host's
# 127.0.0.1:443 is the core's Traefik already). Made
# again after anything recreates or restarts a module's containers.
loopbacks() {
  # What an update or a restart undoes, made again first (every caller is after one).
  db_net
  gate_routes
  lake_oidc
  [ "$DOMAIN" = localhost ] || return 0
  mkdir -p "$DEV/loop" && chmod 0755 "$DEV/loop"
  cat >"$DEV/loop/loop.yml" <<EOF
tcp:
  routers: { web: { entryPoints: [loop], rule: "HostSNI(\`*\`)", service: web, tls: { passthrough: true } } }
  services: { web: { loadBalancer: { servers: [{ address: "$GW:$PORT" }] } } }
EOF
  chmod 0644 "$DEV/loop/loop.yml"
  local c m
  for c in $(docker ps -a --filter name=^qd-dev-loop- --format '{{.Names}}'); do # one whose module container is gone or was made again
    [ "$(docker inspect -f '{{index .Config.Labels "qd-dev.joins"}}' "$c")" = \
      "$(docker inspect -f '{{.Id}}' "${c#qd-dev-loop-}" 2>/dev/null)" ] || docker rm -f "$c" >/dev/null 2>&1
  done
  for m in $(installed_modules) "${1:-}" "$LAKEP"; do
    [ -n "$m" ] || continue
    for c in $(docker ps --filter "label=com.docker.compose.project=$m" --format '{{.Names}}'); do
      case "$m:$c" in "$LAKEP:$LAKEP-rustfs-"*) ;; "$LAKEP:"*) continue ;; esac # the lake: RustFS's sign-in only
      case "$(docker inspect -f '{{.HostConfig.NetworkMode}}' "$c")" in host | container:*) continue ;; esac
      case "$c" in engine-trino-coordinator-*) coordinator_issuer "$c"; continue ;; esac
      docker container inspect "qd-dev-loop-$c" >/dev/null 2>&1 && continue
      docker run -d --name "qd-dev-loop-$c" --restart unless-stopped --network "container:$c" \
        --label "qd-dev.joins=$(docker inspect -f '{{.Id}}' "$c")" -v "$DEV/loop:/etc/loop:ro" "$PIN_TRAEFIK" \
        --entrypoints.loop.address=127.0.0.1:"$PORT" --providers.file.directory=/etc/loop >/dev/null ||
        say "no forwarder for $c"
    done
  done
}

# Trino's coordinator listens on 443 itself, so it gets no forwarder, and curl
# takes `localhost` for the loopback whatever /etc/hosts says: the
# coordinator could not fetch the issuer's keys (https://localhost/api/oauth/jwks)
# and refused every job token. Its entrypoint fetches them with curl, as the
# image's user, whose HOME is /tmp: a .curlrc there connects `localhost` on
# the web's port to the core's Traefik on host-gateway, the way an
# installation maps the issuer's host (QD_OIDC_HOST) to host-gateway. Only
# that curl reads it (Trino itself is Java); the name, its certificate and
# the Host header stay the issuer's. In the container's own layer: made
# again with each round of forwarders; the keys load at the entrypoint's
# next refresh (TRINO_JWKS_REFRESH_SECONDS, 300 s).
coordinator_issuer() { # CONTAINER
  local rc="connect-to = \"localhost:$PORT:$GW:$PORT\""
  [ "$(docker exec "$1" cat /tmp/.curlrc 2>/dev/null)" = "$rc" ] && return 0
  docker exec -i "$1" bash -c 'cat >/tmp/.curlrc' <<<"$rc" || say "no issuer route for $1"
}

# --- up -------------------------------------------------------------------------
module_env() { # MODULE: what a development machine adds to its .env before the agent's lines
  local d="$R/opt/government-data/$1"
  mkdir -p "$d"
  case "$1" in
    bi-superset) printf 'QD_DB_SSLMODE=disable\nQD_WEB_CA_FILE=%s\n' "$DEV/traefik/machines-ca.crt" >>"$d/.env" ;;
    # Grafana exchanges the sign-in code with the core over the web entry
    # point, whose certificate the development CA signs.
    observability) printf 'QD_WEB_CA_FILE=%s\n' "$DEV/traefik/machines-ca.crt" >>"$d/.env" ;;
    orchestrator) printf 'QD_DB_SSLMODE=disable\n' >>"$d/.env" ;;
    # The smallest tier: Trino's heap at most 6 GB (the module exposes no
    # smaller knob in its compose; what it takes idle is measured in README).
    engine-trino) printf 'TRINO_TIER=xs\n' >>"$d/.env" ;;
  esac
}

add_module() { # MODULE
  local m=$1 pkg imgs=()
  pkg="$(echo "$DEV/packages/out/$m"/*.tar.gz)"
  mapfile -t imgs <"$DEV/images/$m"
  module_env "$m"
  say "adding $m"
  if [ "$m" = observability ] || [ "$m" = engine-trino ]; then # its networks get the lake's name (LAKE_FWD)
    agent add "$m" "$pkg" "${imgs[@]}" &
    local pid=$! net
    for i in $(seq 1500); do
      for net in $(docker network ls -q --filter "label=com.docker.compose.project=$m"); do
        docker network connect --alias "$LAKE" "$net" "$LAKE_FWD" >/dev/null 2>&1
      done
      [ $((i % 25)) = 0 ] && loopbacks "$m" # its services may sign in while it starts
      kill -0 "$pid" 2>/dev/null || break
      sleep 0.2
    done
    wait "$pid"
  else
    agent add "$m" "$pkg" "${imgs[@]}"
  fi || { say "$m was not added: $(tail -3 "$DEV/logs/agent")"; return 1; }
}

fresh_up() {
  [ -x "${EXAMPLES:=${QD_DEV_EXAMPLES:-${CARGO_TARGET_DIR:-$SDK/target}/debug/examples}}/module_offline" ] &&
    [ -x "$EXAMPLES/update_offline" ] ||
    die "build the agent's examples first: cargo build -j 2 -p agent --example module_offline --example update_offline"
  local m
  for m in $(modules_of "$WITH_TRINO") core "$LAKEP"; do
    [ -z "$(docker ps -aq --filter "label=com.docker.compose.project=$m")" ] || die "a Compose project $m exists: not touching it"
  done
  for n in "$DBNET" "$CATNET"; do docker network inspect "$n" >/dev/null 2>&1 && die "the network $n exists"; done
  mkdir -p "$DEV/logs" "$BIN" "$DEV/packages"
  cp "$EXAMPLES/module_offline" "$EXAMPLES/update_offline" "$BIN/"
  core_images
  say "core: $QD_API_IMAGE, $CORE_WEB_IMAGE"
  for m in $(modules_of "$WITH_TRINO"); do # every package and image first: nothing runs while they build
    package "$m" >/dev/null || die "the package of $m"
    images "$m" --build >/dev/null || die "the images of $m"
  done
  printf 'QD_API_IMAGE=%s\nCORE_WEB_IMAGE=%s\nCORE_FILES_REF=%s\nWITH_TRINO=%s\n' \
    "$QD_API_IMAGE" "$CORE_WEB_IMAGE" "${CORE_FILES_REF:-${CORE_FILES_DIR:-}}" "$WITH_TRINO" >"$STATE"
  core_settings
  core_preflight || die "the core's names or ports are taken"
  say "starting the core"
  dolt_up || die "Dolt did not start"
  core_up || die "the core did not start"
  docker network connect "$CATNET" "$CN-api" && docker restart "$CN-api" >/dev/null # it reaches Dolt from its start
  for _ in $(seq 60); do
    core_agent_call GET /updater/v1/version | jq -e .version >/dev/null 2>&1 && break
    sleep 1
  done
  core_dev_routes
  printf 'APP_DOMAIN=%s\nINTERNAL_DOMAIN=%s\nQD_MACHINE_DIR=%s\nQD_TLS_MODE=file\n' \
    "$DOMAIN" "$INTERNAL_DOMAIN" "$DEV/app" >>"$CORE/.env"
  local api
  api="$(core_agent_call GET /updater/v1/version | jq -r .version)"
  cat >"$R/var/lib/government-data/updater/installed.json" <<EOF
{"version": "1.0.0", "modules": {"core": {"version": "$api", "images": {}}}, "order": ["core"]}
EOF
  docker_socket_link
  # Its files as the agent lays a module out (a backup packs them): the
  # version's folder and `current` a link to it.
  mv "$CORE/current" "$CORE/$api" && ln -s "$api" "$CORE/current"
  docker network create "$DBNET" >/dev/null && docker network connect --alias "$CN-postgres" "$DBNET" "$CN-postgres"
  say "joining the lake machine"
  lake_join || die "the lake machine did not join"
  if [ "$WITH_TRINO" = 1 ]; then machine_join "$WORKER" trino-worker || die "the Trino worker did not join"; fi
  core_sql "delete from admin_users where email = '$ADMIN_EMAIL'" >/dev/null # the person makes the first administrator
  lake_up "$DEV/packages/lake-rustfs" "$DEV/images/lake-rustfs" || die "the lake machine's role did not start"
  web_cert
  for m in $(modules_of "$WITH_TRINO"); do
    add_module "$m" || die "stopped at $m (the rest is up: status, logs $m)"
    if [ "$m" = query-trino ]; then
      say "placing query-trino's trino-worker role on $WORKER"
      ATTACH_TO=engine-trino_engine NODE_ENV=TRINO_TIER=s SECRETS_FROM=engine-trino node_place "$WORKER" query-trino ||
        die "the Trino worker did not start (logs: $DEV/logs/node-$WORKER)"
    fi
    loopbacks # before the next module, which may need this one's sign-in
  done
}

gate_routes() { # the routes via a role machine's gate (lake-rustfs's console), as the service round writes them
  # A build of the examples that has gate-routes (the shared target may hold an older one).
  grep -qa 'gate-routes needs --api' "$EXAMPLES_DIR/module_offline" 2>/dev/null &&
    ! cmp -s "$EXAMPLES_DIR/module_offline" "$BIN/module_offline" &&
    cp "$EXAMPLES_DIR/module_offline" "$EXAMPLES_DIR/update_offline" "$BIN/" 2>/dev/null
  grep -qa 'gate-routes needs --api' "$BIN/module_offline" ||
    { say "module_offline has no gate-routes: cargo build -j 2 -p agent --example module_offline"; return 0; }
  lake_address
  # The master's machine certificate, which the core's Traefik presents to a gate (on an
  # installation the core's package copies it there at each start).
  [ -s "$DEV/app/machine.pem" ] && install -m 0600 "$DEV/app/machine.pem" "$CORE/internal/.app-machine.pem.new" &&
    mv -f "$CORE/internal/.app-machine.pem.new" "$CORE/internal/app-machine.pem"
  # Its own log: reload's last line is the agent log's.
  sudo -n "$BIN/module_offline" --root "$R" --api "$API_URL" --connect "127.0.0.1:$IPORT" gate-routes \
    >"$DEV/logs/gate-routes" 2>&1 || say "the routes through a gate were not written: $(tail -1 "$DEV/logs/gate-routes")"
}

db_net() { # the core's PostgreSQL on the modules' database network, by its name:
  # an update recreates it on its own project's network only (Compose).
  docker inspect -f '{{json .NetworkSettings.Networks}}' "$CN-postgres" 2>/dev/null | grep -q "\"$DBNET\"" ||
    docker network connect --alias "$CN-postgres" "$DBNET" "$CN-postgres" || say "PostgreSQL is not on $DBNET"
}

start_all() { # a platform made before: start what down stopped
  check_ports "${WEB_PORTS[@]}" "$IPORT" "$LAKE_PORT"
  docker start "$CN-postgres" >/dev/null
  for _ in $(seq 60); do
    [ "$(docker inspect -f '{{.State.Health.Status}}' "$CN-postgres")" = healthy ] && break
    sleep 1
  done
  docker start "$CN-dolt" "$CN-api" "$CN-web" "$CN-traefik" >/dev/null
  lake_compose start >/dev/null 2>&1
  lake_fwd
  docker start "$LAKE_FWD" >/dev/null
  local m
  for m in $(installed_modules); do docker compose -p "$m" start >/dev/null 2>&1 || say "$m did not start: logs $m"; done
  docker compose -p "$WORKER" start >/dev/null 2>&1
  loopbacks
}

cmd_up() {
  WITH_TRINO=1 CORE_IMAGE="" CORE_CHECKOUT="" FLOCI_MODE="" FLOCI_INSTALL=1
  while [ $# -gt 0 ]; do
    case "$1" in
      --without-trino) WITH_TRINO=0 ;;
      --floci) FLOCI_MODE=1 ;;
      --no-install) FLOCI_INSTALL="" ;;
      --core-image) CORE_IMAGE="${2:?}"; shift ;;
      --core-checkout) CORE_CHECKOUT="$(cd "${2:?}" && pwd)"; shift ;;
      *) die "up: unknown option $1" ;;
    esac
    shift
  done
  sudo -n true || die "sudo without a password is needed: the agent runs as root"
  if [ -n "$FLOCI_MODE" ]; then cmd_up_floci; return; fi
  wait_alone
  if [ -f "$STATE" ] && docker container inspect "$CN-api" >/dev/null 2>&1; then
    say "starting the platform made before (down --purge to make it again)"
    check_memory "${QD_DEV_MIN_FREE_MB:-$([ "$(sed -n 's/^WITH_TRINO=//p' "$STATE")" = 1 ] && echo 6000 || echo 2500)}"
    start_all
    renew_stand_ins --auto # no qd-node renews them (lib/renew.sh)
  else
    check_memory "${QD_DEV_MIN_FREE_MB:-$([ "$WITH_TRINO" = 1 ] && echo 6000 || echo 2500)}"
    check_ports "${WEB_PORTS[@]}" "$IPORT" "$LAKE_PORT"
    fresh_up
  fi
  summary
}

summary() {
  local url="https://$DOMAIN"
  [ "$PORT" = 443 ] || url="$url:$PORT"
  say ""
  say "The platform is up: $url  (certificate of the installation's CA: trust $DEV/traefik/machines-ca.crt)"
  say "The first administrator: run this yourself, it prints a one-time link (nothing here keeps it):"
  say "  docker exec $CN-api /usr/local/bin/server admin-access --email you@example.com"
  say "Then: tools/dev/platform.sh status | reload MODULE | logs MODULE | down"
}

# --- reload -----------------------------------------------------------------------
# reload MODULE: that module alone, by module_offline's `reload` (the
# agent's `add`, resumed over the installed module): its package and images
# put, its containers recreated, its volumes kept; no backup, no drain, no
# other module restarted. --full: a whole-platform update by the update
# engine instead (every module backed up and restarted, minutes), e.g. for
# a module whose roles run on another machine.
cmd_reload() {
  local m=${1:?reload MODULE} build=--build full="" pkg imgs=() start a
  shift
  for a in "$@"; do
    case "$a" in
      --no-build) build="" ;;
      --full) full=1 ;;
      *) die "reload: unknown option $a" ;;
    esac
  done
  [ -f "$STATE" ] || die "no platform: up first"
  installed_modules | grep -qx "$m" || die "$m is not installed (installed: $(installed_modules | tr '\n' ' '))"
  start=$SECONDS
  renew_stand_ins --auto
  wait_for_builds
  docker_socket_link
  pkg="$(package "$m")" || die "the package of $m"
  images "$m" $build >/dev/null || die "the images of $m"
  mapfile -t imgs <"$DEV/images/$m"
  if [ -n "$full" ]; then
    reload_full "$m" "$pkg" "${imgs[@]}"
  else
    reload_one "$m" "$pkg" "${imgs[@]}"
  fi
  if [ "$m" = lake-rustfs ]; then # the lake machine runs the new package too
    cp -r "$DEV/packages/lake-rustfs"/. "$DEV/lake/" && lake_compose up --detach --wait >>"$DEV/logs/lake-up" 2>&1
    lake_fwd
  fi
  loopbacks
  say "$m reloaded in $((SECONDS - start)) s: $(tail -1 "$DEV/logs/agent")"
}

reload_one() { # MODULE PACKAGE IMAGE=REF...
  local m=$1 pkg=$2 ex
  shift 2
  ex="${QD_DEV_EXAMPLES:-${CARGO_TARGET_DIR:-$SDK/target}/debug/examples}/module_offline"
  [ "$ex" -nt "$BIN/module_offline" ] && cp "$ex" "$BIN/module_offline"
  # The agent extracts a version's folder again only when its file list
  # changed: removed first, so a file changed at the same version is taken.
  sudo -n rm -rf -- "$R/opt/government-data/$m/$(basename "$pkg" .tar.gz)"
  say "reloading $m alone (module_offline reload)"
  agent reload "$m" "$pkg" "$@" ||
    die "the reload failed: $(tail -3 "$DEV/logs/agent") (an older module_offline? cargo build -j 2 -p agent --example module_offline)"
}

reload_full() { # MODULE PACKAGE IMAGE=REF...
  local m=$1 pkg=$2 next pid rc
  shift 2
  next="$(sudo -n jq -r .version "$R/var/lib/government-data/updater/installed.json" | awk -F. '{ printf "%d.%d.%d", $1, $2, $3 + 1 }')"
  say "updating $m (platform $next) by the agent's update engine"
  # shellcheck disable=SC2024 # the log is this user's
  sudo -n "$BIN/update_offline" --root "$R" --api "$API_URL" --connect "127.0.0.1:$IPORT" --helper "$PIN_BUSYBOX" \
    "$next" "$pkg" "$@" >>"$DEV/logs/agent" 2>&1 &
  pid=$!
  while kill -0 "$pid" 2>/dev/null; do lake_role_backups; sleep 3; done # the lake machine's part
  wait "$pid"
  rc=$?
  [ "$rc" = 0 ] || die "the update failed: $(tail -3 "$DEV/logs/agent")"
}

# --- an entity's configuration release (sdk decision 0024) -------------------------
cmd_config() { # init|apply|status|round ...: `qd config`, by the agent's own code
  local ex
  [ -f "$STATE" ] || die "no platform: up first"
  ex="${QD_DEV_EXAMPLES:-${CARGO_TARGET_DIR:-$SDK/target}/debug/examples}/module_offline"
  [ "$ex" -nt "$BIN/module_offline" ] && cp "$ex" "$BIN/module_offline"
  case "${1:-}" in
    apply) # the archive and its sums read by root: absolute paths
      local a out=()
      for a in "${@:2}"; do
        if [ -f "$a" ]; then a="$(realpath "$a")"; fi
        out+=("$a")
      done
      set -- apply "${out[@]}"
      ;;
    init | status | round) ;;
    *) die "config: init OWNER/REPO, apply ARCHIVE --sums SHA256SUMS [--dry-run], status or round" ;;
  esac
  # As `qd config`, confirmed without asking; the service's round does not
  # run here: `config round` takes an approved release on (its dashboards).
  sudo -n "$BIN/module_offline" --root "$R" --api "$API_URL" --connect "127.0.0.1:$IPORT" config "$@"
}

# --- status, logs, web-dev, down -----------------------------------------------------
memory_mib() { # the platform's containers' memory, in MiB
  local names
  names="$(docker ps --format '{{.Names}}' | grep -E '^qd-dev-' ; for m in $(installed_modules); do
    docker ps --filter "label=com.docker.compose.project=$m" --format '{{.Names}}'; done)"
  [ -n "$names" ] || { echo 0; return; }
  # shellcheck disable=SC2086
  docker stats --no-stream --format '{{.Name}} {{.MemUsage}}' $names | awk '{
    v = $2; u = v; sub(/[0-9.]+/, "", u); sub(/[A-Za-z]+$/, "", v)
    m = (u == "GiB") ? v * 1024 : (u == "KiB" || u == "kB") ? v / 1024 : (u == "B") ? 0 : v
    printf "  %-44s %7.0f MiB\n", $1, m > "/dev/stderr"; t += m } END { printf "%.0f\n", t }'
}

cmd_status() {
  [ -f "$STATE" ] || { say "no platform (up to make one)"; return; }
  local m
  say "core: $(sed -n 's/^QD_API_IMAGE=//p' "$STATE"), web $(sed -n 's/^CORE_WEB_IMAGE=//p' "$STATE")"
  docker ps -a --filter name=^qd-dev- --format '  {{.Names}}: {{.Status}}'
  say "platform $(sudo -n jq -r .version "$R/var/lib/government-data/updater/installed.json")"
  for m in $(installed_modules); do
    say "  $m $(sudo -n jq -r ".modules[\"$m\"].version" "$R/var/lib/government-data/updater/installed.json"):" \
      "$(docker compose -p "$m" ps -a --format '{{.Service}}={{.State}}' 2>/dev/null | tr '\n' ' ')"
  done
  renew_warn
  say "memory of its containers: $(memory_mib) MiB in all"
}

cmd_logs() {
  local m=${1:?logs MODULE|core|lake}
  shift
  case "$m" in
    core) for c in api web traefik postgres; do say "== $CN-$c"; docker logs --tail "${TAIL:-50}" "$CN-$c" 2>&1; done ;;
    lake) lake_compose logs --tail "${TAIL:-100}" "$@" ;;
    agent) tail -n "${TAIL:-100}" "$DEV/logs/agent" ;;
    *) docker compose -p "$m" logs --tail "${TAIL:-100}" "$@" ;;
  esac
}

cmd_web_dev() {
  local f="$CORE/internal/core.yml" gw
  gw="$(docker network inspect bridge -f '{{(index .IPAM.Config 0).Gateway}}')"
  case "${1:-}" in
    on) sed -i "s#url: \"http://web:8080\"#url: \"http://host.docker.internal:$VITE_PORT\"#" "$f"
      say "/ now goes to Vite on this machine's $gw:$VITE_PORT. Run, in a core checkout (your own, or a worktree):"
      say "  cd apps/web && DEV_HMR_CLIENT_PORT=$PORT pnpm dev --host $gw --port $VITE_PORT --strictPort"
      say "and open https://$DOMAIN$([ "$PORT" = 443 ] || echo ":$PORT")/ (web-dev off goes back to the web image)" ;;
    off) sed -i "s#url: \"http://host.docker.internal:$VITE_PORT\"#url: \"http://web:8080\"#" "$f"
      say "/ goes to the core's web image again" ;;
    *) die "web-dev on|off" ;;
  esac
}

remove_project() { # PROJECT: its containers, volumes and networks
  docker ps -aq --filter "label=com.docker.compose.project=$1" | xargs -r docker rm -f -v >/dev/null 2>&1
  docker volume ls -q --filter "label=com.docker.compose.project=$1" | xargs -r docker volume rm >/dev/null 2>&1
  docker network ls -q --filter "label=com.docker.compose.project=$1" | xargs -r docker network rm >/dev/null 2>&1
}

cmd_down() {
  local m mods
  mods="$(installed_modules)"
  if [ "${1:-}" != --purge ]; then
    for m in $mods; do docker compose -p "$m" stop >/dev/null 2>&1; done
    lake_compose stop >/dev/null 2>&1
    docker ps -aq --filter name=^qd-dev-loop- | xargs -r docker rm -f >/dev/null 2>&1
    docker compose -p "$WORKER" stop >/dev/null 2>&1
    docker stop "$LAKE_FWD" "$CN-traefik" "$CN-web" "$CN-api" "$CN-dolt" "$CN-postgres" >/dev/null 2>&1
    docker stop "$FLOCI" >/dev/null 2>&1
    say "stopped; volumes and state kept in $DEV (up starts it again, down --purge removes it)"
    return
  fi
  docker ps -aq --filter name=^qd-dev-loop- | xargs -r docker rm -f >/dev/null 2>&1
  docker rm -f -v "$LAKE_FWD" >/dev/null 2>&1
  for m in $mods $(modules_of 1) qd-dev-sql "$LAKEP" "$WORKER"; do remove_project "$m"; done
  [ -f "$CORE/current/compose.yml" ] && core_down
  docker rm -f -v "$CN-postgres" "$CN-api" "$CN-web" "$CN-traefik" "$CN-dolt" >/dev/null 2>&1
  floci_down purge
  cmd_https_origin_down --purge >/dev/null
  docker network rm "$DBNET" "$CATNET" "$EDGE" "$CN-net" >/dev/null 2>&1
  # The build caches (qd-dev-cargo, qd-dev-target-*) stay: docker volume rm them to free the disk.
  docker volume ls -q | grep -E '^qd-dev-' | grep -v -E '^qd-dev-(cargo|target-)' |
    xargs -r docker volume rm >/dev/null 2>&1
  docker images --format '{{.Repository}}:{{.Tag}}' | grep '^qd-dev/' | xargs -r docker rmi >/dev/null 2>&1
  [ -d "$DEV" ] && sudo -n rm -rf -- "${DEV:?}"
  say "removed: containers, networks, volumes, images qd-dev/* and $DEV"
}

case "${1:-}" in
  up) shift; cmd_up "$@" ;;
  reload) shift; cmd_reload "$@" ;;
  core-update) shift; cmd_core_update "$@" ;;
  config) shift; cmd_config "$@" ;;
  floci-release) shift; cmd_floci_release "$@" ;;
  floci-publish) shift; cmd_floci_publish "$@" ;;
  floci-withdraw) shift; cmd_floci_withdraw "$@" ;;
  floci-support) shift; cmd_floci_support "$@" ;;
  floci-publish-second) shift; cmd_floci_publish_second "$@" ;;
  floci-move) shift; cmd_floci_move "$@" ;;
  https-origin-up) cmd_https_origin_up ;;
  https-origin-publish) shift; cmd_https_origin_publish "$@" ;;
  https-origin-move) shift; cmd_https_origin_move "$@" ;;
  https-origin-down) shift; cmd_https_origin_down "$@" ;;
  status) cmd_status ;;
  renew) shift; [ -f "$STATE" ] || die "no platform: up first"; renew_stand_ins "$@" ;;
  logs) shift; cmd_logs "$@" ;;
  web-dev) shift; cmd_web_dev "$@" ;;
  refresh) lake_fwd; loopbacks "${2:-}"; say "forwarders made again" ;; # after a module's containers were made again by hand
  down) shift; cmd_down "$@" ;;
  *) sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
