# shellcheck shell=bash
# A release origin over HTTPS for development (decision 0033), beside
# Floci, which stays the default: a static server (nginx, unprivileged,
# pinned) serving a directory tree that `qsdk publish --to dir:` writes,
# on one port with TLS and one that also asks for a client certificate of
# the enrolment CA ($FD/ca, mTLS), and an OCI registry (registry:2, pinned)
# over TLS, anonymous. Both on 127.0.0.1 and on HTTPS_ORIGIN_HOST (the
# guests' gateway when infra/dev-vm/release.sh runs them), their
# certificate from a CA of their own ($FD/https/ca.pem: what agent.toml's
# ca_file and qsdk's --registry-ca name). A version is published there
# from the one Floci has (its images copied as they are, same digests, its
# index signed by Floci's KMS key, so the same pinned key verifies both).
# Sourced by platform.sh after floci.sh and floci_release.sh.

HTTPS_ORIGIN_WEB_IMAGE="docker.io/nginxinc/nginx-unprivileged@sha256:f5116ed4606f3eb015dd4a8e28cb9b351476dc0ad4bc6e9f93b19cec130cdf03" # 1.30.6
HTTPS_ORIGIN_REGISTRY_IMAGE="docker.io/library/registry@sha256:a3d8aaa63ed8681a604f1dea0aa03f100d5895b6a58ace528858a7b332415373" # 2.8
HTTPS_ORIGIN_WEB=qd-dev-origin-web
HTTPS_ORIGIN_REGISTRY=qd-dev-origin-registry
HTTPS_ORIGIN_HOST="${QD_DEV_HTTPS_HOST:-127.0.0.1}"
HTTPS_ORIGIN_PORT="${QD_DEV_HTTPS_PORT:-8543}"
HTTPS_ORIGIN_MTLS_PORT="${QD_DEV_HTTPS_MTLS_PORT:-8544}"
HTTPS_ORIGIN_REGISTRY_PORT="${QD_DEV_HTTPS_REGISTRY_PORT:-5443}"
HD="$FD/https"

https_origin_url() { # [--mtls]: the origin's URL as the guests name it
  local port=$HTTPS_ORIGIN_PORT
  [ "${1:-}" = --mtls ] && port=$HTTPS_ORIGIN_MTLS_PORT
  echo "https://$HTTPS_ORIGIN_HOST:$port/qd"
}
https_origin_registry() { echo "$HTTPS_ORIGIN_HOST:$HTTPS_ORIGIN_REGISTRY_PORT"; }

https_origin_certs() { # the servers' CA and certificate (never the enrolment CA)
  [ -s "$HD/pki/server.pem" ] && return
  mkdir -p "$HD/pki" && chmod 700 "$HD/pki"
  openssl req -x509 -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
    -subj "/CN=qd-dev https origin CA" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" -keyout "$HD/pki/ca.key" -out "$HD/ca.pem" 2>/dev/null ||
    die "no CA for the https origin"
  local san="IP:127.0.0.1,DNS:localhost" ip
  for ip in $HTTPS_ORIGIN_HOST ${QD_DEV_FLOCI_BIND:-}; do
    [[ "$san" == *"IP:$ip"* ]] || san+=",IP:$ip"
  done
  openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=qd-dev https origin" \
    -keyout "$HD/pki/server.key" -out "$HD/pki/server.csr" 2>/dev/null
  printf 'subjectAltName=%s\nextendedKeyUsage=serverAuth\n' "$san" >"$HD/pki/server.ext"
  openssl x509 -req -in "$HD/pki/server.csr" -CA "$HD/ca.pem" -CAkey "$HD/pki/ca.key" -CAcreateserial \
    -days 825 -extfile "$HD/pki/server.ext" -out "$HD/pki/server.pem" 2>/dev/null || die "no server certificate"
}

# cmd_https_origin_up: the static server and the registry, started when not running.
cmd_https_origin_up() {
  floci_ca
  https_origin_certs
  mkdir -p "$HD/tree/qd" "$HD/conf"
  # The containers' users read them (nginx 101, the registry root).
  cp "$HD/pki/server.pem" "$HD/pki/server.key" "$HD/conf/"
  cp "$FD/ca/ca.pem" "$HD/conf/clients-ca.pem"
  cat >"$HD/conf/default.conf" <<NGINX
server {
  listen $HTTPS_ORIGIN_PORT ssl;
  ssl_certificate /etc/qd/server.pem;
  ssl_certificate_key /etc/qd/server.key;
  root /srv;
}
server {
  listen $HTTPS_ORIGIN_MTLS_PORT ssl;
  ssl_certificate /etc/qd/server.pem;
  ssl_certificate_key /etc/qd/server.key;
  ssl_client_certificate /etc/qd/clients-ca.pem;
  ssl_verify_client on;
  root /srv;
}
NGINX
  chmod 755 "$HD" "$HD/conf" "$HD/tree" && chmod 644 "$HD/conf/"*
  local binds=() ip
  for ip in 127.0.0.1 ${QD_DEV_FLOCI_BIND:-}; do
    binds+=(-p "$ip:$HTTPS_ORIGIN_PORT:$HTTPS_ORIGIN_PORT" -p "$ip:$HTTPS_ORIGIN_MTLS_PORT:$HTTPS_ORIGIN_MTLS_PORT")
  done
  if [ -z "$(docker ps -q --filter "name=^$HTTPS_ORIGIN_WEB\$")" ]; then
    docker rm -f "$HTTPS_ORIGIN_WEB" >/dev/null 2>&1
    docker run -d --name "$HTTPS_ORIGIN_WEB" --restart unless-stopped "${binds[@]}" \
      -v "$HD/conf:/etc/qd:ro" -v "$HD/conf/default.conf:/etc/nginx/conf.d/default.conf:ro" \
      -v "$HD/tree:/srv:ro" "$HTTPS_ORIGIN_WEB_IMAGE" >/dev/null || die "the https origin's server did not start"
  fi
  binds=()
  for ip in 127.0.0.1 ${QD_DEV_FLOCI_BIND:-}; do binds+=(-p "$ip:$HTTPS_ORIGIN_REGISTRY_PORT:5000"); done
  if [ -z "$(docker ps -q --filter "name=^$HTTPS_ORIGIN_REGISTRY\$")" ]; then
    docker rm -f "$HTTPS_ORIGIN_REGISTRY" >/dev/null 2>&1
    docker run -d --name "$HTTPS_ORIGIN_REGISTRY" --restart unless-stopped "${binds[@]}" \
      -v "$HD/conf:/etc/qd:ro" -v "$HTTPS_ORIGIN_REGISTRY-data:/var/lib/registry" \
      -e REGISTRY_HTTP_TLS_CERTIFICATE=/etc/qd/server.pem -e REGISTRY_HTTP_TLS_KEY=/etc/qd/server.key \
      "$HTTPS_ORIGIN_REGISTRY_IMAGE" >/dev/null || die "the https origin's registry did not start"
  fi
  say "https origin: $(https_origin_url) ($(https_origin_url --mtls) with mTLS), registry $(https_origin_registry), CA $HD/ca.pem"
}

https_origin_copy() { # SOURCE@DIGEST REPO: copied as it is (same digest, every platform) to the registry
  local src=$1 dest="127.0.0.1:$HTTPS_ORIGIN_REGISTRY_PORT/$2:dev" creds=()
  mkdir -p "$HD/skopeo-certs/127.0.0.1:$HTTPS_ORIGIN_REGISTRY_PORT"
  cp "$HD/ca.pem" "$HD/skopeo-certs/127.0.0.1:$HTTPS_ORIGIN_REGISTRY_PORT/ca.crt"
  chmod -R a+rX "$HD/skopeo-certs"
  [[ "$src" == "$FLOCI_REGISTRY"/* ]] && creds=(--src-tls-verify=false --src-creds "$FLOCI_TOKEN")
  docker run --rm --network host --add-host "${FLOCI_REGISTRY%:*}:127.0.0.1" \
    -v "$HD/skopeo-certs/127.0.0.1:$HTTPS_ORIGIN_REGISTRY_PORT:/certs:ro" "$SKOPEO" copy -q --all \
    "${creds[@]}" --dest-cert-dir /certs "docker://${src/#docker.io\//mirror.gcr.io/}" "docker://$dest" \
    >>"$DEV/logs/floci" 2>&1 && return 0
  docker run --rm --network host --add-host "${FLOCI_REGISTRY%:*}:127.0.0.1" \
    -v "$HD/skopeo-certs/127.0.0.1:$HTTPS_ORIGIN_REGISTRY_PORT:/certs:ro" "$SKOPEO" copy -q --all \
    "${creds[@]}" --dest-cert-dir /certs "docker://$src" "docker://$dest" >>"$DEV/logs/floci" 2>&1
}

# cmd_https_origin_publish [VERSION]: a version Floci has published
# ($FD/release/VERSION.toml, the newest by default) published at the https
# origin: every image copied to its registry by digest, the TOML rewritten
# to name them there, then the real qsdk writes the tree (--to dir:), its
# images checked in the registry, its index signed by Floci's KMS key.
cmd_https_origin_publish() {
  local version="${1:-}" toml out line module="" name ref repo registry
  floci_running
  cmd_https_origin_up >/dev/null
  [ -n "$version" ] || version="$(ls "$FD/release" 2>/dev/null | sed -n 's/\.toml$//p' | sort -V | tail -1)"
  [ -f "$FD/release/$version.toml" ] || die "no $FD/release/$version.toml: floci-publish $version first"
  mkdir -p "$HD/release" "$DEV/logs"
  toml="$HD/release/$version.toml"
  cp "$FD/release/$version.toml" "$toml"
  registry="$(https_origin_registry)"
  floci_login
  while IFS= read -r line; do
    if [[ "$line" =~ ^\[modules\.([a-z0-9-]+)\.images\]$ ]]; then module="${BASH_REMATCH[1]}"; continue; fi
    [[ "$line" =~ ^\[ ]] && module=""
    [[ -n "$module" && "$line" =~ ^([a-z0-9-]+)\ =\ \"([^\"]+)\"$ ]] || continue
    name="${BASH_REMATCH[1]}" ref="${BASH_REMATCH[2]}"
    repo="${ref#*/}" repo="${repo%@*}"
    https_origin_copy "$ref" "$repo" || die "could not copy $ref to the https origin's registry (see $DEV/logs/floci)"
    sed -i "s|\"$ref\"|\"$registry/$repo@${ref##*@}\"|" "$toml"
    say "  $module/$name: $registry/$repo"
  done <"$toml"
  # The agent's helper image where a generic registry's installations look
  # for it (<registry>/tools/busybox, crates/agent/src/config.rs).
  https_origin_copy "docker.io/library/busybox@$PIN_BUSYBOX_DIGEST" tools/busybox ||
    die "the helper image was not copied"
  floci_env
  out="$("$QSDK" publish --channel stable --to "dir:$HD/tree/qd" --region "$FLOCI_REGION" \
    --kms-key "$FLOCI_KEY" --index-key "$FD/index-key.pem" --registry "$registry" \
    --registry-ca "$HD/ca.pem" --scan off "$toml" 2>&1)" || { echo "$out" >>"$DEV/logs/floci"; echo "$out" >&2; die "qsdk publish to the https origin failed"; }
  echo "$out" >>"$DEV/logs/floci"
  chmod -R a+rX "$HD/tree"
  curl -sf --cacert "$HD/ca.pem" -o /dev/null "$(https_origin_url)/index/stable.json.sig" ||
    die "the https origin does not serve its index"
  say "https origin: $version published at $(https_origin_url) (images in $registry)"
}

# cmd_https_origin_move [--mtls] [--cancel]: the move from Floci's origin to
# the https one announced in Floci's signed index (or taken back). The new
# origin's index is probed from its tree. Agents take it at their next
# check when their agent.toml has ca_file naming $HD/ca.pem (the server's
# CA is private).
cmd_https_origin_move() {
  local mtls="" cancel="" a args auth=none
  for a in "$@"; do
    case "$a" in --mtls) mtls=--mtls auth=mtls ;; --cancel) cancel=yes ;; *) die "https-origin-move [--mtls] [--cancel]" ;; esac
  done
  floci_running
  floci_env
  mapfile -t args < <(floci_index_args)
  if [ -n "$cancel" ]; then
    "$QSDK" origin cancel "${args[@]}" 2>&1 | tee -a "$DEV/logs/floci" | grep -E '^(index|warning|error)' || true
    return
  fi
  [ -s "$HD/tree/qd/index/stable.json.sig" ] || die "nothing published at the https origin: https-origin-publish first"
  "$QSDK" origin move "${args[@]}" --to-url "$(https_origin_url $mtls)" --to-auth "$auth" \
    --to-registry "$(https_origin_registry)" --to-registry-auth none --probe-from "dir:$HD/tree/qd" \
    --note "development: the https origin" 2>&1 | tee -a "$DEV/logs/floci" | grep -E '^(index|new|warning|error)' || true
  floci_aws s3 cp "s3://$FLOCI_BUCKET/index/stable.json" - 2>/dev/null | jq -e '.moved_to_origin.url' >/dev/null ||
    die "the move is not in Floci's index (see $DEV/logs/floci)"
  say "floci: the move to $(https_origin_url $mtls) is announced"
}

# cmd_https_origin_down [--purge]: the server and the registry removed (with
# --purge their tree, registry volume and certificates too).
cmd_https_origin_down() {
  docker rm -f "$HTTPS_ORIGIN_WEB" "$HTTPS_ORIGIN_REGISTRY" >/dev/null 2>&1
  if [ "${1:-}" = --purge ]; then
    docker volume rm "$HTTPS_ORIGIN_REGISTRY-data" >/dev/null 2>&1
    rm -rf "${HD:?}"
  fi
  say "https origin: down${1:+ (purged)}"
}
