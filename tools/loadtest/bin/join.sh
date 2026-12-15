#!/usr/bin/env bash
# join.sh [MACHINE:ROLE[:POOL] ...]: the administrator's password set by `qd admin-link` (once),
# then each machine joined with the core's join command and approved, over the core's API.
# Default: lake-1:lake trino-worker:trino-worker. Never prints the password.
#   lake-2:lake-replica      the lake's DRBD replica (terraform's lake_replica, core decision 0109):
#                            its one blank disk syncs the whole lake device; the master becomes the
#                            diskless tiebreaker.
#   lake-p{1..4}:lake:pool-1 a pool of four (terraform's lake_pool_nodes, core decision 0110), all
#                            four on one command line. While the lake was never moved, the move
#                            into that pool is asked first (POST /api/lake/move {pool, nodes});
#                            after it, a new pool is planned by its first token (`nodes`). Each
#                            token names its node; the core's command carries
#                            QD_JOIN_LAKE_DRIVES=xfs (the disk becomes the pool's drive).
# Each join's log: $S/logs/join-MACHINE.log.
set -euo pipefail
. "$(dirname "$0")/session.sh"
PW=$S/secrets/admin-password
if [ "$(login)" != 200 ]; then
  link=$(s qd-master sudo qd admin-link $ADMIN_EMAIL --force 2>/dev/null | grep -o 'https://[^ ]*#[^ ]*' | tail -1)
  [ -n "$link" ] || { echo "no admin link"; exit 1; }
  tok=${link#*#}
  code=$(jq -n --arg t "$tok" --rawfile p "$PW" '{token: $t, password: ($p|rtrimstr("\n"))}' |
    qcurl -o /dev/null -w '%{http_code}' -H 'content-type: application/json' -d @- $BASE/api/auth/password-reset/confirm)
  echo "password set: $code"
  echo "login: $(login)"
fi
pairs=("$@"); [ ${#pairs[@]} -gt 0 ] || pairs=(lake-1:lake trino-worker:trino-worker)

# A pool's nodes, in the order given (four, consecutive numbers: lake-p1 … lake-p4).
pool_nodes() {
  local p=$1 pair m q
  for pair in "${pairs[@]}"; do
    IFS=: read -r m _ q <<<"$pair"
    if [ "$q" = "$p" ]; then printf '%s\n' "$m"; fi
  done
}
declare -A planned=()
# Plans POOL once: the move into it while the lake has not moved (or the last move was aborted),
# else nothing here (a later pool is planned by its first token's `nodes`). Echoes "move" or "add".
plan_pool() {
  local p=$1 mv state target nodes
  mv=$(qget /api/lake/move)
  state=$(jq -r '.move.state // "none"' <<<"$mv"); target=$(jq -r '.move.pool // ""' <<<"$mv")
  if [ "$target" = "$p" ] && [ "$state" != aborted ]; then echo move; return; fi
  if [ "$state" = none ] || [ "$state" = aborted ]; then
    nodes=$(pool_nodes "$p" | jq -R . | jq -cs .)
    [ "$(jq length <<<"$nodes")" = 4 ] || { echo "pool $p: the move needs its four machines on the command line" >&2; exit 1; }
    code=$(qsend POST /api/lake/move "$(jq -cn --arg p "$p" --argjson n "$nodes" '{pool: $p, nodes: $n}')" -o $S/logs/lake-move-$p.json -w '%{http_code}')
    [ "$code" = 201 ] || { echo "move into $p refused ($code): $(cat $S/logs/lake-move-$p.json)" >&2; exit 1; }
    echo "move into $p asked: it waits for its four machines" >&2
    echo move; return
  fi
  [ "$state" = "done" ] || { echo "a move into $target is under way ($state): pool $p waits for it" >&2; exit 1; }
  echo add
}

for pair in "${pairs[@]}"; do
  IFS=: read -r m role pool <<<"$pair"
  if qget /api/machines | jq -e --arg n "$m" '.machines[]|select(.name==$n and .state=="approved")' >/dev/null; then echo "$m already approved"; continue; fi
  if [ -n "$pool" ]; then
    [ -n "${planned[$pool]:-}" ] || planned[$pool]=$(plan_pool "$pool")
    if [ "${planned[$pool]}" = add ]; then
      # A pool added after the move: its first token plans it with its four nodes.
      nodes=$(pool_nodes "$pool" | jq -R . | jq -cs .)
      body=$(jq -cn --arg r "$role" --arg p "$pool" --arg n "$m" --argjson ns "$nodes" '{role: $r, pool: $p, nodes: $ns, node: $n}')
      planned[$pool]=move
    else
      body=$(jq -cn --arg r "$role" --arg p "$pool" --arg n "$m" '{role: $r, pool: $p, node: $n}')
    fi
  else
    body=$(jq -cn --arg r "$role" '{role: $r}')
  fi
  cmd=$(qsend POST /api/machines/join-tokens "$body" | jq -r '.install.command // empty')
  [ -n "$cmd" ] || { echo "no join command for $m ($role${pool:+, pool $pool})"; exit 1; }
  echo "joining $m as $role${pool:+ (pool $pool)}"
  printf '%s\n' "$cmd" | s "$m" 'sudo bash -s' >$S/logs/join-$m.log 2>&1 &
  id=""
  for _ in $(seq 120); do
    id=$(qget /api/machines | jq -r --arg n "$m" '.machines[]|select(.name==$n and .state=="pending")|.id' | head -1)
    [ -n "$id" ] && break; sleep 5
  done
  [ -n "$id" ] || { echo "$m never pending (see $S/logs/join-$m.log)"; exit 1; }
  echo "approve $m: $(qsend POST /api/machines/$id/approve -o /dev/null -w '%{http_code}')"
  wait || { echo "join on $m exited non-zero"; tail -5 $S/logs/join-$m.log; }
done
qget /api/machines | jq -r '.machines[]|"\(.name) \(.role) \(.state)\(if .drives then " drives=\(.drives)" else "" end)\(if .pool then " pool=\(.pool)" else "" end)"'
qget /api/lake/move | jq -r 'if .move then "lake move into \(.move.pool): \(.move.state)\(if .move.error then " (\(.move.error))" else "" end)" else empty end'
