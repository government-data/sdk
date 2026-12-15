# shellcheck shell=bash
# The dev platform's other machines (tools/dev/platform.sh): joined through
# the core's API as a person joins one (a join token, the join with the
# machine's own key, the approval), and, for a module's role, placed as the
# core's node agent (qd-node) places it: the registry's answer read with
# the machine's certificate (the role's files, its values, its secrets and
# their uid) written under $DEV/nodes/<machine>/<module>, then Compose run
# on this host. Sourced after module-core.sh.
#
# Stand-ins, as on the lake machine: no qd-node runs; the machine's name
# resolves on the module's networks by an alias (Docker's DNS reads no
# /etc/hosts); a role's published ports are left out (this host's 443 is
# the core's); the registry's token is invented (no registry is pulled
# from: the images are local).

admin_login() { # JAR: a person's session in JAR (ADMIN_EMAIL, ADMIN_PASSWORD, never on a command line); its CSRF token
  local csrf
  QD_E="$ADMIN_EMAIL" QD_P="$ADMIN_PASSWORD" jq -n '{email: env.QD_E, password: env.QD_P}' |
    core_web /api/auth/login -o /dev/null -c "$1" -H 'content-type: application/json' -d @-
  csrf="$(awk '$6 == "csrf" { print $7 }' "$1" 2>/dev/null)"
  [ -n "$csrf" ] || return 1
  printf '%b' "${csrf//%/\\x}"
}

admin_call() { # JAR CSRF PATH [curl args]: as that person
  core_web "$3" -b "$1" -H "x-csrf-token: $2" -H 'content-type: application/json' "${@:4}"
}

machine_store() { # NAME CRT KEY: its machine.pem (the certificate, then the key) and machine.crt, written aside and renamed
  local d="$DEV/machines/$1"
  install -m 0600 /dev/null "$d/.machine.pem.new" && cat "$2" "$3" >"$d/.machine.pem.new" &&
    mv -f "$d/.machine.pem.new" "$d/machine.pem" && install -m 0640 "$2" "$d/machine.crt"
}

machine_join() { # NAME ROLE: joined and approved, its machine.pem in $DEV/machines/NAME
  local name=$1 role=$2 jar="$DEV/setup.jar" csrf token id d="$DEV/machines/$1"
  csrf="$(admin_login "$jar")" || { rm -f "$jar"; echo "the administrator's sign-in was refused"; return 1; }
  token="$(admin_call "$jar" "$csrf" /api/machines/join-tokens -d "{\"role\":\"$role\",\"pool\":\"default\"}" | jq -r '.token // empty')"
  [ -n "$token" ] || { rm -f "$jar"; echo "no join token for a $role machine"; return 1; }
  mkdir -p "$d"
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj "/CN=$name" \
    -keyout "$d/machine.key" -out "$d/req.csr" 2>/dev/null
  jq -n --arg t "$token" --arg n "$name" --rawfile c "$d/req.csr" '{token: $t, name: $n, csr: $c}' |
    core_web /api/install/join -H 'content-type: application/json' -d @- | jq -r .certificate >"$d/req.crt"
  # A machine joined again under its name: the one not retired.
  id="$(admin_call "$jar" "$csrf" /api/machines |
    jq -r --arg n "$name" '.machines[]? | select(.name == $n and .state == "pending") | .id' | head -1)"
  admin_call "$jar" "$csrf" "/api/machines/$id/approve" -X POST -o /dev/null
  rm -f "$jar" "$d/req.csr"
  [ "$(core_sql "select state from machines where name = '$name' and state <> 'retired'")" = approved ] ||
    { rm -f "$d/machine.key" "$d/req.crt"; echo "the $role machine $name is not approved"; return 1; }
  machine_store "$name" "$d/req.crt" "$d/machine.key"
  rm -f "$d/machine.key" "$d/req.crt"
  cp "$DEV/traefik/machines-ca.crt" "$d/ca.crt"
}

machine_call() { # NAME METHOD PATH [curl args]: as that machine, on the internal entry point
  local name=$1 method=$2 path=$3
  shift 3
  curl -s -X "$method" --max-time 20 --cacert "$DEV/traefik/machines-ca.crt" --cert "$DEV/machines/$name/machine.pem" \
    --resolve "$INTERNAL_DOMAIN:$IPORT:127.0.0.1" "$@" "https://$INTERNAL_DOMAIN:$IPORT/api$path"
}

registry_token() { # an invented registry token: the core answers the registry only while it holds one
  core_agent_call PUT /updater/v1/registry -o /dev/null -H 'content-type: application/json' \
    -d "{\"host\":\"qd-dev.invalid\",\"username\":\"AWS\",\"password\":\"invented\",\"expires_at\":\"$(date -u -d '+11 hours' +%Y-%m-%dT%H:%M:%SZ)\"}"
}

node_compose() { # NAME MODULE ARGS: the role's project on this host
  local d="$DEV/nodes/$1/$2"
  docker compose --project-name "$1" --project-directory "$d" --file "$d/compose.yml" --env-file "$d/.env" "${@:3}"
}

# node_place NAME MODULE: the module's role on machine NAME from the
# registry's answer, then up. Its containers join each network of
# ATTACH_TO (the master module's) under the machine's name. The role's
# secrets taken from another module (`from:` a capability) are sent to the
# core by the agent's service round, which module_offline does not run:
# with none in the answer they are read from SECRETS_FROM's (the providing
# module's) secrets on the master, as that round would send them.
node_place() {
  local name=$1 module=$2 answer m d uid i n f
  registry_token
  answer="$(machine_call "$name" GET /internal/machines/registry)"
  m="$(jq -c --arg m "$module" '.modules[]? | select(.name == $m)' <<<"$answer")"
  [ -n "$m" ] || { echo "the registry hands $name no $module: $(jq -c 'del(.password) | .modules[]?.name' <<<"$answer" 2>/dev/null | head -c 200)"; return 1; }
  uid="$(jq -r '.uid' <<<"$m")"
  [ "$uid" != 0 ] || uid=1000 # an agent that told none: the images' user
  d="$DEV/nodes/$name/$module"
  as_root "rm -rf '$d'"
  mkdir -p "$d/secrets" "$d/machine"
  n="$(jq '.files | length' <<<"$m")"
  for ((i = 0; i < n; i++)); do
    f="$d/$(jq -r ".files[$i].path" <<<"$m")"
    mkdir -p "$(dirname "$f")"
    jq -r ".files[$i].content_base64" <<<"$m" | base64 -d >"$f"
    if [ "$(jq -r ".files[$i].executable" <<<"$m")" = true ]; then chmod 0755 "$f"; else chmod 0644 "$f"; fi
  done
  for f in $(jq -r '.secrets | keys[]' <<<"$m"); do
    jq -j --arg k "$f" '.secrets[$k]' <<<"$m" >"$d/secrets/$f"
  done
  if [ "$(jq '.secrets | length' <<<"$m")" = 0 ] && [ -n "${SECRETS_FROM:-}" ]; then
    for f in $(yq -r '.topology.roles[].secrets[]?.name' "$d/module.yaml" 2>/dev/null ||
      yq -r '.topology.roles[].secrets[]?.name' "$DEV/packages/$module/module.yaml"); do
      # shellcheck disable=SC2024 # read as root, written as this user (chowned below)
      sudo -n cat "$R/opt/government-data/$SECRETS_FROM/secrets/$f" >"$d/secrets/$f"
    done
  fi
  cp "$DEV/machines/$name/machine.pem" "$DEV/machines/$name/ca.crt" "$d/machine/"
  {
    jq -r '.env | to_entries[] | "\(.key)=\(.value)"' <<<"$m"
    printf 'QD_MACHINE_NAME=%s\nQD_MACHINE_DIR=%s\nQD_SECRETS_DIR=%s\n' "$name" "$d/machine" "$d/secrets"
    printf 'QD_DOCKER_GID=%s\n' "$(stat -c %g /var/run/docker.sock)"
    [ -n "${NODE_ENV:-}" ] && printf '%s\n' "$NODE_ENV"
  } >"$d/.env"
  chmod 0600 "$d/.env"
  # The role's published ports are this host's: left out (stand-in).
  sed -i -E '/^\s+ports: \[.*\]\s*$/d' "$d/compose.yml"
  as_root "chown -R $uid:$uid '$d/secrets' '$d/machine' && chmod 0500 '$d/secrets' '$d/machine' &&
    chmod 0400 '$d/secrets'/* '$d/machine'/*"
  # query-trino's `spill` volume is made by Docker owned by root, and Trino
  # (uid 1000) refuses a spill path it cannot write: made here for that uid
  # first (reported; a real node meets the same).
  if [ "$module" = query-trino ]; then
    docker volume create --label "com.docker.compose.project=$name" --label com.docker.compose.volume=spill \
      "${name}_spill" >/dev/null
    docker run --rm -v "${name}_spill:/s" "$PIN_BUSYBOX" chown 1000:1000 /s
  fi
  local services
  mapfile -t services < <(jq -r '.services[]' <<<"$m")
  node_compose "$name" "$module" up --detach --no-build --wait --wait-timeout 300 "${services[@]}" \
    >"$DEV/logs/node-$name" 2>&1 &
  local pid=$! net c
  for _ in $(seq 300); do # its machine's name on the master module's networks, once its containers exist
    for c in $(docker ps -aq --filter "label=com.docker.compose.project=$name"); do
      [ "$(docker inspect -f '{{.HostConfig.NetworkMode}}' "$c")" = "${name}_default" ] || continue
      for net in ${ATTACH_TO:-}; do
        docker network connect --alias "$name" "$net" "$c" >/dev/null 2>&1
      done
      docker network connect --alias "$LAKE" "${name}_default" "$LAKE_FWD" >/dev/null 2>&1
      break 2
    done
    kill -0 "$pid" 2>/dev/null || break
    sleep 1
  done
  wait "$pid" || { echo "the $module role on $name: $(tail -3 "$DEV/logs/node-$name")"; return 1; }
}
