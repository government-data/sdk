#!/usr/bin/env bash
# join.sh [MACHINE:ROLE ...]: the administrator's password set by `qd admin-link` (once),
# then each machine joined with the core's join command and approved, over the core's API.
# Default: lake-1:lake trino-worker:trino-worker. Never prints the password.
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
for pair in "${pairs[@]}"; do
  m=${pair%%:*} role=${pair#*:}
  if qget /api/machines | jq -e --arg n "$m" '.machines[]|select(.name==$n and .state=="approved")' >/dev/null; then echo "$m already approved"; continue; fi
  cmd=$(qsend POST /api/machines/join-tokens "{\"role\":\"$role\"}" | jq -r '.install.command // empty')
  [ -n "$cmd" ] || { echo "no join command for $role"; exit 1; }
  echo "joining $m as $role"
  printf '%s\n' "$cmd" | s "$m" 'sudo bash -s' >$S/logs/join-$m.log 2>&1 &
  id=""
  for i in $(seq 120); do
    id=$(qget /api/machines | jq -r --arg n "$m" '.machines[]|select(.name==$n and .state=="pending")|.id' | head -1)
    [ -n "$id" ] && break; sleep 5
  done
  [ -n "$id" ] || { echo "$m never pending (see $S/logs/join-$m.log)"; exit 1; }
  echo "approve $m: $(qsend POST /api/machines/$id/approve -o /dev/null -w '%{http_code}')"
  wait || { echo "join on $m exited non-zero"; tail -5 $S/logs/join-$m.log; }
done
qget /api/machines | jq -r '.machines[]|"\(.name) \(.role) \(.state)"'
