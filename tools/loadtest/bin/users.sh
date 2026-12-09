#!/usr/bin/env bash
# users.sh N: N test people lt-NNN@pilot.test, created over the core's API (activation mail to
# the master's Mailpit), activated with a password each (secrets/users.json, 0600), and put
# in the group "loadtest" with quality:Viewer and observability:Viewers. Never prints a password.
set -euo pipefail
. "$(dirname "$0")/session.sh"
N=${1:-300}
U=$S/secrets/users.json
login >/dev/null
[ -s $U ] || (umask 077; echo '[]' > $U)
for i in $(seq -f '%03g' 1 $N); do
  e="lt-$i@pilot.test"
  jq -e --arg e "$e" 'any(.[]; .email==$e)' $U >/dev/null && continue
  code=$(qsend POST /api/users "{\"email\":\"$e\",\"role\":\"user\",\"display_name\":\"Load test $i\"}" -o /dev/null -w '%{http_code}')
  [ "$code" = 201 ] || [ "$code" = 200 ] || [ "$code" = 409 ] || { echo "$e: create $code"; continue; }
  tok=""
  for t in 1 2 3 4 5 6 7 8 9 10; do
    tok=$(s -n qd-master "curl -s 'http://127.0.0.1:8025/api/v1/search?query=to:$e&limit=1'" | jq -r '.messages[0].ID // empty' |
      { read -r id; [ -n "$id" ] && s -n qd-master "curl -s http://127.0.0.1:8025/api/v1/message/$id" | jq -r '.Text' | grep -o 'https://[^ ]*#[A-Za-z0-9_.~-]*' | head -1 | sed 's/.*#//'; } || true)
    [ -n "$tok" ] && break; sleep 1
  done
  [ -n "$tok" ] || { echo "$e: no activation link"; continue; }
  pw="Lt-$(openssl rand -hex 10)-9a!"
  code=$(jq -n --arg t "$tok" --arg p "$pw" '{token:$t, password:$p}' |
    qcurl -o /dev/null -w '%{http_code}' -H 'content-type: application/json' -d @- $BASE/api/auth/password-reset/confirm)
  [ "$code" = 200 ] || [ "$code" = 204 ] || { echo "$e: activate $code"; continue; }
  (umask 077; jq --arg e "$e" --arg p "$pw" '. + [{email:$e, password:$p}]' $U > $U.new && mv $U.new $U)
  [ $((10#$i % 50)) = 0 ] && echo "$i done"
done
ids=$(qget /api/users | jq -c '[(if type=="array" then . else .users end)[] | select(.email|test("^lt-[0-9]+@pilot.test$")) | .id]')
gid=$(qget /api/iam/groups | jq -r '(if type=="array" then . else .groups end)[] | select(.name=="loadtest") | .id' | head -1)
body=$(jq -n --argjson m "$ids" '{name:"loadtest", description:"Load test people", members:$m, policies:["quality:Viewer","observability:Viewers"]}')
if [ -n "$gid" ]; then qsend PUT /api/iam/groups/$gid "$body" -o /dev/null -w 'group: %{http_code}\n'
else qsend POST /api/iam/groups "$body" -o /dev/null -w 'group: %{http_code}\n'; fi
echo "people: $(jq length $U), in the group: $(echo "$ids" | jq length)"
