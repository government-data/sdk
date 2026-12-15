#!/usr/bin/env bash
# The observability module (government-data/grafana) added, updated and
# removed by the agent on a local stack (decision 0019, Implementation step
# 6, V3). Local only: no account, no AWS, invented values.
#
# What is real: the agent's `qd module add|remove` (module_offline) and its
# update engine (update_offline: drain, backup, package, provision, start,
# check), run as root as the service runs, with `--api`; the core of
# module-core.sh (QD_API_IMAGE, 1.3.8 or later: lake-stores and lake-values)
# with the master's machine of `server app-machine` and the lake adapter at
# LAKE_ADMIN_URL; a lake machine joined through the core's API (token, join,
# approval) running lake-rustfs's compose (RustFS 1.0.5, its gate, the
# adapter image QD_LAKE_ADMIN_IMAGE) as its node agent would, with
# QD_LAKE_CHECK_URL on a `lakegate` entry point of the core's Traefik; the
# packages of lake-rustfs and observability from their repositories' refs.
#
# Stand-ins: the lake machine's name resolves to its gate on the core's
# network; Loki and Mimir reach `<lake>:443` (QD_LAKE_GATE) through
# qs-verify-lake-dns, a TCP passthrough joined to the module's network
# under the lake's name, since Docker's DNS reads no /etc/hosts. The edge
# network is QS_VERIFY_EDGE in the package's copy (a development stack may
# hold data-quality-edge). The adapter's image, loaded from CI with no
# registry digest, is told to the core by its image id (the master runs
# none of lake-rustfs's services); the registry's token is invented. Not run: a
# joined node running `every_machine` (qd-node; the core's registry answer is
# read instead), Alloy's pushes (the host's 443 may be another stack's),
# OIDC sign-in (V1 and module-oidc.sh).
#
#   add      lake-rustfs, then observability: the stores made in the lake
#            (buckets qd-store-observability-*), their keys in Loki's and
#            Mimir's configuration by `prepare`, a log line and a sample
#            written through them to the lake; the TCP routers of `mimir.`
#            and `loki.` routed to the module's gate (push for any machine,
#            Mimir reads for `app` alone); Grafana at /grafana; the core's
#            registry hands the lake machine its role and `alloy`;
#   update   a package 0.1.1 applied by the engine: the version recorded,
#            Grafana's volume kept, the stores and keys unchanged;
#   remove   the services stopped, the volumes, the stores and the keys
#            kept, the routes gone;
#   and no store key in any log.
#
# Needs: docker, sudo without a password (the agent runs as root, so the
# module's files are uid 10001's), gh, curl, jq, openssl, git, the images
# of the module and of lake-rustfs local by digest, QD_API_IMAGE and
# QD_LAKE_ADMIN_IMAGE loaded (gh run download -n image-api /
# image-lake-rustfs-admin), and the examples built first, one build at a
# time:
#
#   capped cargo build -j 2 -p agent --example module_offline --example update_offline
#
# Runs alone: it waits while a compiler or another qs-verify-/qd-verify-
# container runs. Everything is named qs-verify-… (or is the module's own
# project, `observability`) and removed on exit, also on failure. With
# QS_VERIFY_LOGS=<dir> the logs and the last audit events are kept there
# (they hold this run's invented keys).
#
#   QD_API_IMAGE=qd-api:<sha> QD_LAKE_ADMIN_IMAGE=lake-rustfs-admin:<sha> \
#     QS_GRAFANA_REF=origin/main tools/verify/module.sh

set -uo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
HERE="$ROOT_DIR/tools/verify"
EXAMPLES="${QS_EXAMPLES:-${CARGO_TARGET_DIR:-$ROOT_DIR/target}/debug/examples}"
GRAFANA_REPO="${QS_GRAFANA_REPO:-$ROOT_DIR/../grafana}"
GRAFANA_REF="${QS_GRAFANA_REF:-origin/main}"
RUSTFS_REPO="${QS_RUSTFS_REPO:-$ROOT_DIR/../lake-rustfs}"
RUSTFS_REF="${QS_RUSTFS_REF:-origin/main}"
HELPER="docker.io/library/busybox@sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec"
CURL=curlimages/curl:8.11.1
LAKE=qsv-lake
LAKEP=qs-verify-lake
FWD=qs-verify-lake-dns
OBS=observability
WORK="$(mktemp -d)"
LOGS="$WORK/logs"
FAILED=0
RESULTS=()
export QS_VERIFY_EDGE=qs-verify-edge QS_VERIFY_INTERNAL_DOMAIN=qs-verify-master CORE_APP_MACHINE=1

record() { # record PASS|FAIL|INFO name [detail]
  local line="$1  $2${3:+ ($3)}"
  echo "$line"
  RESULTS+=("$line")
  if [[ "$1" == FAIL ]]; then FAILED=1; fi
}
expect() { # expect name want got
  if [ "$2" = "$3" ]; then record PASS "$1" "$3"; else record FAIL "$1" "want $2, got $3"; fi
}
digest() { # IMAGE: its reference by digest, with its registry's host, as the index names them
  local d
  d="$(docker image inspect "$1" --format '{{index .RepoDigests 0}}' 2>/dev/null)" || return 0
  case "${d%%/*}" in
    *.* | *:*) [[ "$d" == */* ]] && echo "$d" && return ;;
  esac
  [[ "$d" == */* ]] && echo "docker.io/$d" || echo "docker.io/library/$d"
}

# shellcheck source=tools/verify/module-core.sh
. "$HERE/module-core.sh"

lake_compose() { docker compose --project-name "$LAKEP" --project-directory "$WORK/lake" --env-file "$WORK/lake/.env" "$@"; }
obs_compose() {
  local m="$R/opt/government-data/$OBS"
  sudo -n docker compose --project-name "$OBS" --project-directory "$m/current" \
    --file "$m/current/compose.yml" --env-file "$m/.env" "$@"
}
# shellcheck disable=SC2329 # invoked by the EXIT trap below
cleanup() {
  local rc=$?
  if [ -n "${QS_VERIFY_LOGS:-}" ]; then # the logs kept for a person, keys and all: a throwaway run's
    mkdir -p "$QS_VERIFY_LOGS" && cp -r "$LOGS"/. "$QS_VERIFY_LOGS"/ 2>/dev/null
    for c in $(docker ps -aq --filter "label=com.docker.compose.project=$OBS"; docker ps -aq --filter "label=com.docker.compose.project=$LAKEP"); do
      docker logs "$c" >"$QS_VERIFY_LOGS/$(docker inspect -f '{{.Name}}' "$c" | tr -d /)" 2>&1
    done
    docker logs "$CN-api" >"$QS_VERIFY_LOGS/api" 2>&1
    core_sql "select * from admin_audit_events order by occurred_at desc limit 20" >"$QS_VERIFY_LOGS/audit" 2>&1
  fi
  docker rm -f -v "$FWD" >/dev/null 2>&1 # first: it holds the module's network
  for p in "$OBS" "$LAKEP" lake-rustfs; do
    docker ps -aq --filter "label=com.docker.compose.project=$p" | xargs -r docker rm -f -v >/dev/null 2>&1
    docker volume ls -q --filter "label=com.docker.compose.project=$p" | xargs -r docker volume rm >/dev/null 2>&1
    docker network ls -q --filter "label=com.docker.compose.project=$p" | xargs -r docker network rm >/dev/null 2>&1
  done
  docker volume ls -q --filter "name=^${OBS}_" | xargs -r docker volume rm >/dev/null 2>&1
  docker rm -f -v "$CN-postgres" >/dev/null 2>&1
  [ -n "${CORE:-}" ] && core_down
  as_root "rm -rf -- '${WORK:?}'/*" >/dev/null 2>&1
  rm -rf -- "${WORK:?}"
  exit "$rc"
}
trap cleanup EXIT

# --- preflight: alone on the machine ---------------------------------------
while :; do
  why=""
  pgrep -x rustc >/dev/null && why="rustc runs"
  pgrep -x cc1plus >/dev/null && why="cc1plus runs"
  others="$(docker ps --format '{{.Names}}' | grep -cE '^(qs|qd)-verify-')"
  [ "$others" -gt 0 ] && why="$others other verify containers"
  [ -z "$why" ] && break
  echo "waiting: $why"
  sleep 60
done
for b in module_offline update_offline; do [ -x "$EXAMPLES/$b" ] || { echo "build $EXAMPLES/$b first"; exit 2; }; done
sudo -n true || { echo "sudo without a password is needed: the agent runs as root"; exit 2; }
: "${QD_LAKE_ADMIN_IMAGE:?set QD_LAKE_ADMIN_IMAGE to the lake adapter image of the CI of rustfs main}"
for p in "$OBS" lake-rustfs "$LAKEP"; do
  [ -z "$(docker ps -aq --filter "label=com.docker.compose.project=$p")" ] || { echo "a project $p exists"; exit 2; }
done
[ -z "$(docker volume ls -q --filter "name=^${OBS}_")" ] || { echo "volumes ${OBS}_* exist"; exit 2; }
docker image inspect "$HELPER" >/dev/null 2>&1 || docker pull -q "$HELPER" >/dev/null
I_RUSTFS="$(digest rustfs/rustfs:1.0.7)" I_TRAEFIK="$(digest traefik:v3.7.13)"
I_GRAFANA="$(digest grafana/grafana:13.2.5)" I_LOKI="$(digest grafana/loki:3.7.9)"
I_MIMIR="$(digest grafana/mimir:3.2.4)" I_ALLOY="$(digest grafana/alloy:v1.21.3)"
for i in I_RUSTFS I_TRAEFIK I_GRAFANA I_LOKI I_MIMIR I_ALLOY; do [ -n "${!i}" ] || { echo "$i: pull it first"; exit 2; }; done

# --- the core, its master machine and the lake adapter's address -----------
CORE_API_ARGS=(-e "LAKE_ADMIN_URL=https://admin.$LAKE:9000" -e "LAKE_ENDPOINT=https://$LAKE:9000" -e LAKE_CLIENT_CERT_FILE=/run/qd-app/machine.pem
  -v "$WORK/app:/run/qd-app:ro")
CORE_ENTRYPOINTS="  lakegate: { address: \":9446\", forwardedHeaders: { insecure: true } } # as the core's"
core_preflight || exit 2
core_up || { record FAIL "the core stand-in"; exit 1; }
API_VERSION="$(core_agent_call GET /updater/v1/version | jq -r .version)"
record PASS "the core stand-in answers updater/v1" "$API_VERSION"
CORE_IP="$(docker inspect -f "{{(index .NetworkSettings.Networks \"$CN-net\").IPAddress}}" "$CN-traefik")"
# What the installer writes for the agent: the master's name and machine
# folder; government-data at the version its API answers.
printf 'INTERNAL_DOMAIN=%s\nQD_MACHINE_DIR=%s\n' "$INTERNAL_DOMAIN" "$WORK/app" >>"$CORE/.env"
cat >"$R/var/lib/government-data/updater/installed.json" <<EOF
{"version": "1.4.0", "modules": {"government-data": {"version": "$API_VERSION", "images": {}}}, "order": ["government-data"]}
EOF
mkdir -p "$LOGS"
agent() { # ARGS: module_offline as root, its output kept for the log search
  # shellcheck disable=SC2024 # the log is this user's, written by this shell
  sudo -n "$EXAMPLES/module_offline" --root "$R" --api "$API_URL" --connect "127.0.0.1:$IPORT" "$@" >>"$LOGS/agent" 2>&1
}

# --- the lake machine: joined, approved, lake-rustfs's role up --------------
login() {
  core_web /api/auth/login -o /dev/null -c "$WORK/jar" -H 'content-type: application/json' \
    -d "{\"email\":\"$ADMIN_EMAIL\",\"password\":\"$ADMIN_PASSWORD\"}"
  CSRF="$(awk '$6 == "csrf" { print $7 }' "$WORK/jar")"
  CSRF="$(printf '%b' "${CSRF//%/\\x}")" # URL-decoded
}
admin() { core_web "$1" -b "$WORK/jar" -H "x-csrf-token: $CSRF" -H 'content-type: application/json' "${@:2}"; }
login
admin /api/machines/join-tokens -d '{"role":"lake","pool":"default"}' >"$WORK/token.json"
TOKEN="$(jq -r '.token // empty' "$WORK/token.json")"
[ -n "$TOKEN" ] || { record FAIL "a lake join token" "$(jq -c 'del(.token)' "$WORK/token.json" 2>/dev/null)"; exit 1; }
mkdir -p "$WORK/lakem"
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj "/CN=$LAKE" \
  -keyout "$WORK/lakem/machine.key" -out "$WORK/lakem/req.csr" 2>/dev/null
jq -n --arg t "$TOKEN" --arg n "$LAKE" --rawfile c "$WORK/lakem/req.csr" '{token: $t, name: $n, csr: $c}' >"$WORK/join.json"
core_web /api/install/join -H 'content-type: application/json' -d @"$WORK/join.json" >"$WORK/joined.json"
jq -r .certificate "$WORK/joined.json" >"$WORK/lakem/machine.crt"
id="$(admin /api/machines | jq -r --arg n "$LAKE" '.. | objects | select(.name? == $n) | .id' | head -1)"
admin "/api/machines/$id/approve" -X POST -o /dev/null
expect "the lake machine joined and approved" "$LAKE|lake|approved" \
  "$(core_sql "select name || '|' || role || '|' || state from machines where name = '$LAKE'")"
cat "$WORK/lakem/machine.crt" "$WORK/lakem/machine.key" >"$WORK/lakem/machine.pem"
cp "$WORK/traefik/machines-ca.crt" "$WORK/lakem/ca.crt"
rm -f "$WORK/lakem/req.csr" "$WORK/lakem/machine.key"
as_root "chown -R 10001:10001 '$WORK/lakem' && chmod 0500 '$WORK/lakem' && chmod 0400 '$WORK/lakem/machine.pem'"

mkdir -p "$WORK/lake/secrets"
git -C "$RUSTFS_REPO" archive "$RUSTFS_REF" -- module.yaml compose.yml compose | tar -x -C "$WORK/lake"
openssl rand -hex 16 >"$WORK/lake/secrets/oidc-people-secret"
chmod -R a+rX "$WORK/lake" # read by uid 10001 (a throwaway secret)
cat >"$WORK/lake/.env" <<EOF
IMAGE_RUSTFS=$I_RUSTFS
IMAGE_GATE=$I_TRAEFIK
IMAGE_ADMIN=$QD_LAKE_ADMIN_IMAGE
RUSTFS_ACCESS_KEY=$(openssl rand -hex 10)
RUSTFS_SECRET_KEY=$(openssl rand -hex 20)
QD_MACHINE_NAME=$LAKE
QD_MACHINE_DIR=$WORK/lakem
QD_LAKE_CHECK_URL=https://lakegate.$INTERNAL_DOMAIN:9446/api/internal/machines/lake/check
QD_CORE_NAME=$INTERNAL_DOMAIN
QD_CORE_ADDR=$CORE_IP
QD_SECRETS_DIR=$WORK/lake/secrets
RUSTFS_BIND=127.0.0.1
RUSTFS_PORT=${QS_VERIFY_LAKE_PORT:-18446}
EOF
lake_compose up --detach --wait --wait-timeout 120 >"$LOGS/lake-up" 2>&1 ||
  { record FAIL "the lake machine's role up" "$(tail -3 "$LOGS/lake-up")"; exit 1; }
GATE_C="$(lake_compose ps -q gate)"
docker network connect --alias "$LAKE" --alias "admin.$LAKE" "$CN-net" "$GATE_C"
LAKE_IP="$(docker inspect -f "{{(index .NetworkSettings.Networks \"$CN-net\").IPAddress}}" "$GATE_C")"
record PASS "the lake machine's rustfs, gate and adapter up" "lake-rustfs $(sed -n 's/^version: //p' "$WORK/lake/module.yaml")"
cat >"$WORK/fwd.yml" <<EOF
tcp:
  routers: { s3: { entryPoints: [s3], rule: "HostSNI(\`*\`)", service: s3, tls: { passthrough: true } } }
  services: { s3: { loadBalancer: { servers: [{ address: "$LAKE_IP:9000" }] } } }
EOF
chmod 0644 "$WORK/fwd.yml"
docker run -d --name "$FWD" --network "$CN-net" -v "$WORK/fwd.yml:/etc/fwd.yml:ro" "$I_TRAEFIK" \
  --entrypoints.s3.address=:443 --providers.file.filename=/etc/fwd.yml >/dev/null

# --- add ---------------------------------------------------------------------
package() { # REPO REF NAME FILES...: a package as tools/package.sh makes one
  local repo=$1 ref=$2 name=$3 d="$WORK/pkg-$3"
  shift 3
  mkdir -p "$d"
  git -C "$repo" archive "$ref" -- "$@" | tar -x -C "$d"
  # The edge network by this run's name (module-core.sh, QS_VERIFY_EDGE).
  sed -i "s/name: data-quality-edge$/name: $EDGE/" "$d/compose.yml"
  chmod -R u=rwX,go=rX "$d"
  tar -C "$d" --owner=0 --group=0 -czf "$WORK/$name.tar.gz" .
  echo "$WORK/$name.tar.gz"
}
P_LAKE="$(package "$RUSTFS_REPO" "$RUSTFS_REF" lake-rustfs module.yaml compose.yml compose)"
P_OBS="$(package "$GRAFANA_REPO" "$GRAFANA_REF" observability module.yaml compose.yml config locales)"
OBS_IMAGES=("grafana=$I_GRAFANA" "loki=$I_LOKI" "mimir=$I_MIMIR" "alloy=$I_ALLOY" "gate=$I_TRAEFIK")
# The adapter's image, loaded from CI, has no registry digest: the master
# runs none of lake-rustfs's services, so it is told by its image id.
I_ADMIN="qs-verify.invalid/lake-rustfs-admin@$(docker image inspect "$QD_LAKE_ADMIN_IMAGE" --format '{{.Id}}')"
agent add lake-rustfs "$P_LAKE" "rustfs=$I_RUSTFS" "gate=$I_TRAEFIK" "admin=$I_ADMIN" &&
  record PASS "add lake-rustfs (no service on the master)" || record FAIL "add lake-rustfs" "$(tail -2 "$LOGS/agent")"
agent add "$OBS" "$P_OBS" "${OBS_IMAGES[@]}" &
ADD=$!
for _ in $(seq 600); do
  docker network inspect "${OBS}_$OBS" >/dev/null 2>&1 && { docker network connect --alias "$LAKE" "${OBS}_$OBS" "$FWD"; break; }
  kill -0 "$ADD" 2>/dev/null || break
  sleep 0.2
done
wait "$ADD" && record PASS "add observability ($GRAFANA_REF)" ||
  { record FAIL "add observability" "$(tail -3 "$LOGS/agent")"; exit 1; }
MOD="$R/opt/government-data/$OBS"
env_of() { sudo -n sed -n "s/^$1=//p" "$MOD/.env" | tail -1; }
expect "the stores' buckets in .env" "qd-store-observability-logs qd-store-observability-metrics" \
  "$(env_of QD_LAKE_STORE_LOGS) $(env_of QD_LAKE_STORE_METRICS)"
expect "QD_LAKE_GATE, the core's answer" "$LAKE:443" "$(env_of QD_LAKE_GATE)"
expect "the buckets made in the lake" "qd-store-observability-logs qd-store-observability-metrics" \
  "$(lake_compose exec -T rustfs ls /data 2>/dev/null | grep '^qd-store-' | sort | tr '\n' ' ' | sed 's/ $//')"
secret() { sudo -n cat "$MOD/secrets/$1"; }
LOGS_AK="$(secret lake-store-logs-access-key)" METRICS_AK="$(secret lake-store-metrics-access-key)"
LOGS_SK="$(secret lake-store-logs-secret-key)" METRICS_SK="$(secret lake-store-metrics-secret-key)"
expect "the store keys 0400, uid 10001" "400 10001 400 10001 400 10001 400 10001 " \
  "$(sudo -n sh -c "cd '$MOD/secrets' && stat -c '%a %u' lake-store-*" | tr '\n' ' ')"
rendered() { # FILE KEY: whether prepare's FILE holds KEY, 0400 for 10001
  docker run --rm -v "${OBS}_store-config:/s:ro" -e "K=$2" "$ALPINE" \
    sh -c "test \"\$(stat -c '%a %u' /s/$1)\" = '400 10001' && grep -qF \"\$K\" /s/$1 && ! grep -q '@[A-Z_]*@' /s/$1" && echo yes || echo no
}
expect "prepare wrote Loki's keys" yes "$(rendered loki.yml "$LOGS_AK")"
expect "prepare wrote Mimir's keys" yes "$(rendered mimir.yml "$METRICS_SK")"
expect "every service healthy or running" "alloy gate grafana loki mimir " \
  "$(obs_compose ps --format '{{.Service}} {{.State}}' | awk '$2 == "running" { printf "%s ", $1 }')"
expect "Grafana at /grafana through the core's Traefik" 200 "$(core_web /grafana/api/health -o /dev/null -w '%{http_code}')"
expect "the TCP routers of mimir. and loki. to the gate" "module-$OBS-loki: module-$OBS-mimir: " \
  "$(sudo -n sh -c "cat '$CORE/internal/module-$OBS'*.yml" 2>/dev/null | grep -oE "^    module-$OBS-(mimir|loki):" | sort -u | tr -d ' ' | tr '\n' ' ')"
sni() { # PREFIX CERT PATH [curl args]: through the core's websecure, as a machine
  local host="$1.$INTERNAL_DOMAIN" cert=$2 path=$3
  shift 3
  sudo -n curl -s -o /dev/null -w '%{http_code}' --max-time 20 --cacert "$WORK/traefik/machines-ca.crt" \
    --cert "$cert" --resolve "$host:$PORT:127.0.0.1" "$@" "https://$host:$PORT$path"
}
NOW="$(date +%s)000000000"
LINE="{\"streams\":[{\"stream\":{\"job\":\"qs-verify\"},\"values\":[[\"$NOW\",\"an invented line\"]]}]}"
expect "a Loki push through loki. with the lake's certificate" 204 \
  "$(sni loki "$WORK/lakem/machine.pem" /loki/api/v1/push -H 'content-type: application/json' -d "$LINE")"
expect "a Mimir read through mimir. with the master's (app)" 200 "$(sni mimir "$WORK/app/machine.pem" '/prometheus/api/v1/query?query=up')"
expect "a Mimir read with the lake's: refused" 403 "$(sni mimir "$WORK/lakem/machine.pem" '/prometheus/api/v1/query?query=up')"
inside() { docker run --rm --network "${OBS}_$OBS" "$CURL" -s -o /dev/null -w '%{http_code}' --max-time 60 "$@"; }
SAMPLE="{\"resourceMetrics\":[{\"scopeMetrics\":[{\"metrics\":[{\"name\":\"qs_verify\",\"gauge\":{\"dataPoints\":[{\"asDouble\":1,\"timeUnixNano\":\"$NOW\"}]}}]}]}]}"
expect "a sample into Mimir" 200 "$(inside -H 'content-type: application/json' -d "$SAMPLE" http://mimir:9009/otlp/v1/metrics)"
inside -X POST http://loki:3100/flush >/dev/null
inside -X POST 'http://mimir:9009/ingester/flush?wait=true' >/dev/null
sleep 15
objects() { lake_compose exec -T rustfs sh -c "find /data/$1 -name xl.meta | wc -l" 2>/dev/null | tr -d ' '; }
n="$(objects qd-store-observability-logs)"
[ "${n:-0}" -gt 0 ] && record PASS "Loki wrote to its store" "$n objects" || record FAIL "Loki wrote to its store" "${n:-none}"
n="$(objects qd-store-observability-metrics)"
[ "${n:-0}" -gt 0 ] && record PASS "Mimir wrote to its store" "$n objects" || record FAIL "Mimir wrote to its store" "${n:-none}"
lakem() { curl -s --max-time 10 --cacert "$WORK/traefik/machines-ca.crt" --cert "$WORK/lakem.pem" \
  --resolve "$INTERNAL_DOMAIN:$IPORT:127.0.0.1" "https://$INTERNAL_DOMAIN:$IPORT$1"; }
as_root "cat '$WORK/lakem/machine.pem'" >"$WORK/lakem.pem"
# An invented registry token, as the agent hands ECR's (the core answers
# the registry only while it holds one).
core_agent_call PUT /updater/v1/registry -o /dev/null -H 'content-type: application/json' \
  -d "{\"host\":\"qs-verify.invalid\",\"username\":\"AWS\",\"password\":\"invented\",\"expires_at\":\"$(date -u -d '+6 hours' +%Y-%m-%dT%H:%M:%SZ)\"}"
lakem /api/internal/machines/registry >"$WORK/registry.json"
roles="$(jq -r '[.modules[] | "\(.name):\(.services | join(","))"] | join(" ")' "$WORK/registry.json" 2>/dev/null)"
expect "the core's registry hands the lake machine its role and alloy (every_machine)" \
  "lake-rustfs:rustfs,gate,admin observability:alloy" "${roles:-$(head -c 200 "$WORK/registry.json")}"
docker run --rm -v "${OBS}_grafana-data:/g" "$ALPINE" sh -c 'echo invented >/g/qs-verify-marker'

# --- update ------------------------------------------------------------------
NEW="$WORK/pkg-$OBS"
sed -i 's/^version: .*/version: 0.1.1/' "$NEW/module.yaml"
tar -C "$NEW" --owner=0 --group=0 -czf "$WORK/$OBS-0.1.1.tar.gz" .
sudo -n "$EXAMPLES/update_offline" --root "$R" --api "$API_URL" --connect "127.0.0.1:$IPORT" --helper "$HELPER" \
  1.4.1 "$WORK/$OBS-0.1.1.tar.gz" "${OBS_IMAGES[@]}" >>"$LOGS/agent" 2>&1 &&
  record PASS "update to 1.4.1, observability 0.1.1" "$(tail -1 "$LOGS/agent")" ||
  record FAIL "update to 1.4.1, observability 0.1.1" "$(tail -3 "$LOGS/agent")"
expect "installed.json" "1.4.1 0.1.1" \
  "$(sudo -n jq -r '"\(.version) \(.modules.observability.version)"' "$R/var/lib/government-data/updater/installed.json")"
expect "Grafana after the update attempt" 200 "$(core_web /grafana/api/health -o /dev/null -w '%{http_code}')"
expect "Grafana's volume kept after the update attempt" invented "$(docker run --rm -v "${OBS}_grafana-data:/g:ro" "$ALPINE" cat /g/qs-verify-marker)"
[ "$(secret lake-store-logs-access-key)" = "$LOGS_AK" ] && [ "$(env_of QD_LAKE_STORE_LOGS)" = qd-store-observability-logs ] &&
  record PASS "the stores' keys and buckets unchanged after it" || record FAIL "the stores' keys and buckets unchanged after it"
expect "prepare's keys the same after it" yes "$(rendered loki.yml "$LOGS_AK")"

# --- remove ------------------------------------------------------------------
agent remove "$OBS" && record PASS "remove observability" || record FAIL "remove observability" "$(tail -2 "$LOGS/agent")"
expect "no container left" 0 "$(docker ps -aq --filter "label=com.docker.compose.project=$OBS" | wc -l)"
expect "its volumes kept" "alloy-data grafana-data loki-data mimir-data store-config " \
  "$(docker volume ls -q --filter "label=com.docker.compose.project=$OBS" | sed "s/^${OBS}_//" | sort | tr '\n' ' ')"
expect "the buckets kept" 2 "$(lake_compose exec -T rustfs ls /data 2>/dev/null | grep -c '^qd-store-observability-')"
[ "$(secret lake-store-metrics-secret-key)" = "$METRICS_SK" ] && record PASS "the store keys kept" || record FAIL "the store keys kept"
expect "the route file gone" no "$([ -e "$CORE/internal/module-$OBS.yml" ] && echo yes || echo no)"

# --- no store key in any log --------------------------------------------------
docker logs "$CN-api" >"$LOGS/api" 2>&1
docker logs "$CN-traefik" >"$LOGS/traefik" 2>&1
for s in rustfs gate admin; do lake_compose logs --no-color "$s" >"$LOGS/lake-$s" 2>&1; done
found=""
for v in "$LOGS_AK" "$LOGS_SK" "$METRICS_AK" "$METRICS_SK"; do
  for f in "$LOGS"/*; do grep -qF "$v" "$f" && found="$found ${f##*/}"; done
done
expect "no store key in the logs of the agent, the API, Traefik and the lake" "" "$found"

echo
echo "$QD_API_IMAGE, $QD_LAKE_ADMIN_IMAGE, grafana $GRAFANA_REF $(git -C "$GRAFANA_REPO" rev-parse --short "$GRAFANA_REF")," \
  "rustfs $RUSTFS_REF $(git -C "$RUSTFS_REPO" rev-parse --short "$RUSTFS_REF"), $(docker compose version --short)"
printf '%s\n' "${RESULTS[@]}" | grep -c '^PASS' | xargs printf 'passed: %s\n'
exit "$FAILED"
