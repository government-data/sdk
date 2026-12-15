# shellcheck shell=bash
# The dev platform's lake machine (tools/dev/platform.sh), as
# tools/verify/module.sh makes it: joined through the core's API (a join
# token, the join with its own key, the approval), then lake-rustfs's role
# (RustFS, its gate, the admin adapter) run from the same package the
# master gets, as its node agent would run it. Sourced after module-core.sh.
#
# Stand-ins (no node agent runs on it): the machine's name resolves to its
# gate on the core's network; Loki and Mimir reach `<lake>:443` through
# LAKE_FWD, a TCP passthrough joined to observability's network under the
# lake's name (Docker's DNS reads no /etc/hosts); and lake_role_backups
# answers the core's role backups (decision 0020) as qd-node would: each
# volume asked is dumped (tar) under $DEV/lake-dumps, read back, and
# reported with its size and SHA-256. The machine's address in the core is
# LAKE_FWD's (lake_address), so its console route (via its gate, 443)
# reaches the gate.
#

LAKE=qd-dev-lake
LAKEP=qd-dev-lake
LAKE_FWD=qd-dev-lake-dns

lake_compose() { docker compose --project-name "$LAKEP" --project-directory "$DEV/lake" --env-file "$DEV/lake/.env" "$@"; }

lake_join() { # the machine joined and approved (lib/node.sh), its copy in $DEV/lakem for uid 10001
  machine_join "$LAKE" lake || return 1
  mkdir -p "$DEV/lakem"
  cp "$DEV/machines/$LAKE/machine.pem" "$DEV/machines/$LAKE/ca.crt" "$DEV/lakem/"
  cp "$DEV/machines/$LAKE/machine.pem" "$DEV/lakem.pem"
  as_root "chown -R 10001:10001 '$DEV/lakem' && chmod 0500 '$DEV/lakem' && chmod 0400 '$DEV/lakem/machine.pem'"
}

lake_up() { # PACKAGE_DIR IMAGES_FILE: lake-rustfs's role on the lake machine
  local pkg=$1 images=$2 core_ip
  core_ip="$(docker inspect -f "{{(index .NetworkSettings.Networks \"$CN-net\").IPAddress}}" "$CN-traefik")"
  mkdir -p "$DEV/lake/secrets"
  cp -r "$pkg"/. "$DEV/lake/"
  openssl rand -hex 16 >"$DEV/lake/secrets/oidc-people-secret"
  chmod -R a+rX "$DEV/lake"
  {
    sed -n 's/^rustfs=/IMAGE_RUSTFS=/p; s/^gate=/IMAGE_GATE=/p' "$images"
    echo "IMAGE_ADMIN=lake-rustfs-admin:$(git -C "$SRC/rustfs" rev-parse HEAD)"
    echo "RUSTFS_ACCESS_KEY=$(openssl rand -hex 10)"
    echo "RUSTFS_SECRET_KEY=$(openssl rand -hex 20)"
    echo "QD_MACHINE_NAME=$LAKE"
    echo "QD_MACHINE_DIR=$DEV/lakem"
    echo "QD_LAKE_CHECK_URL=https://lakegate.$INTERNAL_DOMAIN:9446/api/internal/machines/lake/check"
    echo "QD_CORE_NAME=$INTERNAL_DOMAIN"
    echo "QD_CORE_ADDR=$core_ip"
    echo "QD_SECRETS_DIR=$DEV/lake/secrets"
    echo "RUSTFS_BIND=127.0.0.1"
    echo "RUSTFS_PORT=$LAKE_PORT"
  } >"$DEV/lake/.env"
  chmod 0600 "$DEV/lake/.env"
  lake_compose up --detach --wait --wait-timeout 180 >"$DEV/logs/lake-up" 2>&1 ||
    { echo "the lake's role: $(tail -3 "$DEV/logs/lake-up")"; return 1; }
  docker network connect --alias "$LAKE" --alias "admin.$LAKE" "$CN-net" "$(lake_compose ps -q gate)"
  lake_fwd
  docker run -d --name "$LAKE_FWD" --restart unless-stopped --network "$CN-net" \
    -v "$DEV/fwd:/etc/fwd:ro" "$PIN_TRAEFIK" --entrypoints.s3.address=:443 \
    --providers.file.directory=/etc/fwd --providers.file.watch=true >/dev/null
}

lake_fwd() { # LAKE_FWD's route to the gate's address now (a restart may change it)
  local ip
  ip="$(docker inspect -f "{{(index .NetworkSettings.Networks \"$CN-net\").IPAddress}}" "$(lake_compose ps -q gate)")"
  mkdir -p "$DEV/fwd" && chmod 0755 "$DEV/fwd"
  cat >"$DEV/fwd/fwd.yml" <<EOF
tcp:
  routers: { s3: { entryPoints: [s3], rule: "HostSNI(\`*\`)", service: s3, tls: { passthrough: true } } }
  services: { s3: { loadBalancer: { servers: [{ address: "$ip:9000" }] } } }
EOF
  chmod 0644 "$DEV/fwd/fwd.yml"
}

lake_address() { # the machine's address in the core: LAKE_FWD's, which takes 443 to the gate as the lake
  # machine's own 443 does (the core keeps the join's source, this host's gateway)
  local ip
  ip="$(docker inspect -f "{{(index .NetworkSettings.Networks \"$CN-net\").IPAddress}}" "$LAKE_FWD" 2>/dev/null)"
  [ -n "$ip" ] && core_sql "update machines set address = '$ip' where name = '$LAKE'" >/dev/null
}

lake_oidc() { # the console's sign-in with Government Data, as the lake machine gets it on an installation:
  # the role's secret oidc-people-secret is the master's (the core's client lake-rustfs holds the
  # same), the issuer the core's own, and RustFS trusts the web's CA (an installation's web
  # certificate is ACME's or the person's; here the installation's CA signed it). RustFS reaches
  # the issuer's host, localhost, through its forwarder (loopbacks). Never printed.
  local src="$R/opt/government-data/lake-rustfs/secrets/oidc-people-secret" dst="$DEV/lake/secrets/oidc-people-secret"
  local issuer host changed=""
  sudo -n test -s "$src" && [ -f "$DEV/lake/.env" ] || return 0
  issuer="$(core_web /api/.well-known/openid-configuration | jq -r '.issuer // empty')"
  [ -n "$issuer" ] || { say "the core's OIDC issuer did not answer: the lake console's sign-in stays as it was"; return 0; }
  host="${issuer#https://}" host="${host%%/*}" host="${host%:*}"
  if ! sudo -n cmp -s "$src" "$dst"; then
    sudo -n cat "$src" >"$dst.new" && chmod 0644 "$dst.new" && mv -f "$dst.new" "$dst" && changed=1
  fi
  if ! grep -qxF "QD_OIDC_ISSUER=$issuer" "$DEV/lake/.env"; then
    sed -i '/^QD_OIDC_ISSUER=/d; /^QD_OIDC_HOST=/d' "$DEV/lake/.env"
    printf 'QD_OIDC_ISSUER=%s\nQD_OIDC_HOST=%s\n' "$issuer" "$host" >>"$DEV/lake/.env"
    changed=1
  fi
  if [ ! -s "$DEV/lake/compose.override.yml" ]; then
    cat /etc/ssl/certs/ca-certificates.crt "$DEV/traefik/machines-ca.crt" >"$DEV/lake/dev-ca.pem"
    chmod 0644 "$DEV/lake/dev-ca.pem"
    cat >"$DEV/lake/compose.override.yml" <<'EOF'
# The dev platform's: RustFS trusts the web's certificate (signed by the installation's CA).
services:
  rustfs:
    environment:
      SSL_CERT_FILE: /etc/qd/dev-ca.pem
    volumes:
      - ./dev-ca.pem:/etc/qd/dev-ca.pem:ro
EOF
    changed=1
  fi
  [ -z "$changed" ] && return 0
  lake_compose up --detach --wait --wait-timeout 180 rustfs >>"$DEV/logs/lake-up" 2>&1 ||
    say "the lake's RustFS did not start again: $(tail -2 "$DEV/logs/lake-up")"
}

lake_call() { # METHOD PATH [curl args]: as the lake machine, on the internal entry point
  local method=$1 path=$2
  shift 2
  curl -s -X "$method" --max-time 20 --cacert "$DEV/traefik/machines-ca.crt" --cert "$DEV/lakem.pem" \
    --resolve "$INTERNAL_DOMAIN:$IPORT:127.0.0.1" "$@" "https://$INTERNAL_DOMAIN:$IPORT/api$path"
}

lake_role_backups() { # once: dump and report what the core asks of the lake machine
  local pending n i module id
  pending="$(lake_call GET /internal/machines/role-backups)" || return 0
  n="$(jq -r '.role_backups | length' <<<"$pending" 2>/dev/null)" || return 0
  for ((i = 0; i < ${n:-0}; i++)); do
    module="$(jq -r ".role_backups[$i].module" <<<"$pending")"
    id="$(jq -r ".role_backups[$i].id" <<<"$pending")"
    local dir="$DEV/lake-dumps/$id" report='[]' v vol bytes sum
    mkdir -p "$dir"
    for v in $(jq -r ".role_backups[$i].volumes[].volume" <<<"$pending"); do
      vol="$(docker volume ls -q --filter "label=com.docker.compose.project=$LAKEP" |
        grep -x -E "(${LAKEP}_)?$v" | head -1)"
      if [ -z "$vol" ] || ! docker run --rm -v "$vol:/v:ro" "$PIN_BUSYBOX" tar -C /v -cf - . >"$dir/$v.tar"; then
        lake_call PUT "/internal/machines/role-backups/$module/$id" -o /dev/null -H 'content-type: application/json' \
          -d "$(jq -n --arg e "the volume $v could not be dumped" '{state: "failed", error: $e}')"
        continue 2
      fi
      tar -tf "$dir/$v.tar" >/dev/null || continue 2 # read back
      bytes="$(stat -c %s "$dir/$v.tar")" sum="$(sha256sum "$dir/$v.tar" | cut -d' ' -f1)"
      report="$(jq --arg v "$v" --argjson b "$bytes" --arg s "$sum" '. + [{volume: $v, bytes: $b, sha256: $s}]' <<<"$report")"
    done
    lake_call PUT "/internal/machines/role-backups/$module/$id" -o /dev/null -H 'content-type: application/json' \
      -d "$(jq -n --argjson v "$report" '{state: "checked", volumes: $v}')"
    echo "the lake machine dumped $module's role volumes for backup $id"
    # Only the last dump is kept: this is a development machine.
    find "$DEV/lake-dumps" -mindepth 1 -maxdepth 1 ! -name "$id" -exec rm -rf {} +
  done
}
