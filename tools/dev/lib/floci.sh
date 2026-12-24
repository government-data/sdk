# shellcheck shell=bash
# The release path against Floci (decision 0023), sourced by platform.sh:
# `up --floci` starts the emulator, makes the bucket and the index's KMS
# key, publishes a platform version with the real `qsdk publish` and
# installs the master with the real install.sh and the agent of this
# checkout, both in the development mode (QD_DEV_AWS_ENDPOINT).
#
# Floci runs as qd-dev-floci on its own network (on Docker's default bridge
# its ECR proxy cannot reach the registry container it starts); the
# registry is floci-aws-qd-dev-floci-ecr-registry. State: $DEV/floci.

FLOCI_IMAGE=floci/floci:2.3.0
FLOCI=qd-dev-floci
FLOCI_PORT="${QD_DEV_FLOCI_PORT:-4566}"
FLOCI_URL="http://127.0.0.1:$FLOCI_PORT"
FLOCI_ACCOUNT=000000000000
FLOCI_REGION=us-east-1
FLOCI_BUCKET=qd-dev-releases
FLOCI_KEY=alias/qd-dev-index
# Its registry's name, as the images are named: on port 80 without a port
# (the agent drops http's default port from ECR's endpoint, and the core
# takes a registry host without one).
FLOCI_REGISTRY="$FLOCI_ACCOUNT.dkr.ecr.$FLOCI_REGION.localhost$([ "$FLOCI_PORT" = 80 ] || echo ":$FLOCI_PORT")"
FD="$DEV/floci"
# Copies a registry's image by digest, as it is (the same digest), to
# Floci's registry over plain HTTP: buildx's imagetools only speaks HTTPS.
SKOPEO=quay.io/skopeo/stable:v1.16.1@sha256:94f5c5e26997e2e78c234ec9abf19a391c234b39eb22e6d1210d0b527c97dcc8
# The pilot's version, read only: the platform works on a copy.
FLOCI_RELEASE="${QD_DEV_FLOCI_RELEASE:-$HOME/qd-first-install/release/1.4.0.toml}"
TARGET_BIN="${CARGO_TARGET_DIR:-$SDK/target}/debug"
QSDK="${QD_DEV_QSDK:-$TARGET_BIN/qsdk}"
QD_AGENT="${QD_DEV_AGENT:-$TARGET_BIN/government-data-agent}"

# The images built only in the modules' release runs: their digests are in
# the real ECR alone, so a local equivalent is pushed and the copy's digest
# rewritten. MODULE/NAME=LOCAL_IMAGE, or MODULE/NAME=copy:REPOSITORY for a
# mirror whose upstream holds the very digest (copied as it is); a file of
# such lines in QD_DEV_FLOCI_IMAGES overrides them.
PIN_BUSYBOX_DIGEST="sha256:$(sed -n 's/^    "sha256:\([0-9a-f]\{64\}\)";$/\1/p' "$SDK/crates/agent/src/config.rs" | head -1)"
FLOCI_STAND_INS=(
  "core/api=qd-api:1c32797b71e71cee95fbca5b17a5462df7a2c32e"
  "core/web=qd-web:1c32797b71e71cee95fbca5b17a5462df7a2c32e"
  "core/postgres=copy:docker.io/library/postgres"
  "lake-rustfs/admin=lake-rustfs-admin:e0db4a6f763aa42d1a46d86afa888c5964f506c2"
)

floci_env() { # the development mode, for qsdk and the agent
  export QD_DEV_AWS_ENDPOINT="$FLOCI_URL" AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test \
    AWS_DEFAULT_REGION="$FLOCI_REGION" AWS_PAGER="" AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null
}
floci_aws() { # never the person's AWS configuration or credentials
  AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test \
    AWS_DEFAULT_REGION="$FLOCI_REGION" AWS_PAGER="" AWS_CONFIG_FILE=/dev/null \
    AWS_SHARED_CREDENTIALS_FILE=/dev/null aws --endpoint-url "$FLOCI_URL" "$@"
}

floci_start() {
  if [ -z "$(docker ps -q --filter "name=^$FLOCI\$")" ]; then
    docker rm -f "$FLOCI" >/dev/null 2>&1
    docker network inspect "$FLOCI" >/dev/null 2>&1 || docker network create "$FLOCI" >/dev/null
    # Its state kept on a volume (by default it lives in memory and a stop
    # loses the bucket, the key and the index); reached on 127.0.0.1 and on
    # each address of QD_DEV_FLOCI_BIND (the guests' network, infra/dev-vm).
    local binds=(-p "127.0.0.1:$FLOCI_PORT:4566") ip
    # On the guests' address also on 443, where Docker tries an insecure
    # registry first: a plain HTTP answer fails its TLS at once and it goes
    # on to port 80 (a dropped 443 waits until its login times out).
    for ip in ${QD_DEV_FLOCI_BIND:-}; do binds+=(-p "$ip:$FLOCI_PORT:4566" -p "$ip:443:4566"); done
    docker run -d --name "$FLOCI" --network "$FLOCI" --restart unless-stopped \
      "${binds[@]}" -e FLOCI_DOCKER_RESOURCE_NAMESPACE="$FLOCI" \
      -e FLOCI_STORAGE_MODE=persistent -v "$FLOCI-data:/app/data" \
      -e FLOCI_SERVICES_ECR_REGISTRY_BASE_PORT=5180 \
      -v /var/run/docker.sock:/var/run/docker.sock "$FLOCI_IMAGE" >/dev/null || die "Floci did not start"
  fi
  local _
  for _ in $(seq 60); do floci_aws sts get-caller-identity >/dev/null 2>&1 && break; sleep 1; done
  floci_aws s3api head-bucket --bucket "$FLOCI_BUCKET" >/dev/null 2>&1 ||
    floci_aws s3api create-bucket --bucket "$FLOCI_BUCKET" >/dev/null || die "no bucket in Floci"
  if ! floci_aws kms describe-key --key-id "$FLOCI_KEY" >/dev/null 2>&1; then
    local key
    key="$(floci_aws kms create-key --key-spec ECC_NIST_P256 --key-usage SIGN_VERIFY \
      --query KeyMetadata.KeyId --output text)" || die "no KMS key in Floci"
    floci_aws kms create-alias --alias-name "$FLOCI_KEY" --target-key-id "$key" || die "no KMS alias"
  fi
  mkdir -p "$FD"
  floci_aws kms get-public-key --key-id "$FLOCI_KEY" --query PublicKey --output text | base64 -d |
    openssl pkey -pubin -inform DER -out "$FD/index-key.pem" || die "no index key"
  say "floci: $FLOCI_URL, bucket $FLOCI_BUCKET, key $FLOCI_KEY, registry $FLOCI_REGISTRY"
}

floci_login() { # FLOCI_TOKEN, and docker logged in, in a configuration of its own (never the person's)
  FLOCI_TOKEN="$(floci_aws ecr get-authorization-token --query 'authorizationData[0].authorizationToken' --output text | base64 -d)"
  mkdir -p "$FD/docker" && chmod 700 "$FD/docker"
  printf '%s' "${FLOCI_TOKEN#*:}" | DOCKER_CONFIG="$FD/docker" docker login -u "${FLOCI_TOKEN%%:*}" \
    --password-stdin "$FLOCI_REGISTRY" >/dev/null 2>&1 || die "docker login to $FLOCI_REGISTRY failed"
}

floci_repo() { # REPO: made in Floci's ECR when missing
  floci_aws ecr describe-repositories --repository-names "$1" >/dev/null 2>&1 ||
    floci_aws ecr create-repository --repository-name "$1" >/dev/null
}

floci_copy() { # SOURCE@DIGEST REPO TAG: copied as it is, every platform, the digest kept; Docker
  # Hub's images from Google's mirror first (the same digests, without Hub's pull limit)
  local src
  floci_repo "$2"
  for src in ${1/#docker.io\//mirror.gcr.io/} "$1"; do
    docker run --rm --network host --add-host "${FLOCI_REGISTRY%:*}:127.0.0.1" "$SKOPEO" copy -q --all \
      --dest-tls-verify=false --dest-creds "$FLOCI_TOKEN" "docker://$src" "docker://$FLOCI_REGISTRY/$2:$3" \
      >>"$DEV/logs/floci" 2>&1 && return 0
  done
  return 1
}

floci_upstream() { # LOCAL_REPO: the registry reference of an image pulled by digest (docker.io's short names)
  case "$1" in
    */*.*/* | *.*/* | localhost*/*) echo "$1" ;;
    */*) echo "docker.io/$1" ;;
    *) echo "docker.io/library/$1" ;;
  esac
}

floci_source() { # MODULE/NAME DIGEST: the local image to push
  local key=$1 digest=$2 local_ref line
  local_ref="$(docker image ls --digests --format '{{.Repository}}@{{.Digest}}' | grep -m1 "@$digest\$")"
  if [ -n "$local_ref" ]; then echo "$local_ref"; return; fi
  for line in "${FLOCI_STAND_INS[@]}" $([ -f "${QD_DEV_FLOCI_IMAGES:-}" ] && cat "$QD_DEV_FLOCI_IMAGES"); do
    [ "${line%%=*}" = "$key" ] && local_ref="${line#*=}"
  done
  # The dev platform's own builds of a module: its newest qd-dev/<module>-<name>.
  [ -n "$local_ref" ] || local_ref="$(docker image ls --format '{{.Repository}}:{{.Tag}}' "qd-dev/${key/\//-}" | sort -r | head -1)"
  [[ "$local_ref" == copy:* ]] && { echo "$local_ref"; return; }
  [ -n "$local_ref" ] && docker image inspect "$local_ref" >/dev/null 2>&1 && echo "$local_ref"
}

floci_images() { # TOML: every image pushed to Floci's ECR, the copy rewritten to what was pushed
  local toml=$1 module="" line name ref repo digest src pushed how missing=()
  floci_login
  while IFS= read -r line; do
    if [[ "$line" =~ ^\[modules\.([a-z0-9-]+)\.images\]$ ]]; then module="${BASH_REMATCH[1]}"; continue; fi
    [[ "$line" =~ ^\[ ]] && module=""
    [[ -n "$module" && "$line" =~ ^([a-z0-9-]+)\ =\ \"([^\"]+)\"$ ]] || continue
    name="${BASH_REMATCH[1]}" ref="${BASH_REMATCH[2]}"
    repo="${ref#*/}" repo="${repo%@*}" digest="${ref##*@}"
    src="$(floci_source "$module/$name" "$digest")"
    if [ -z "$src" ]; then missing+=("$module/$name"); continue; fi
    if [[ "$src" == copy:* ]]; then
      floci_copy "${src#copy:}@$digest" "$repo" dev || die "could not copy ${src#copy:}@$digest"
      pushed=$digest how="same digest, from ${src#copy:}"
    elif [ "${src##*@}" = "$digest" ] && floci_copy "$(floci_upstream "${src%@*}")@$digest" "$repo" dev; then
      pushed=$digest how="same digest" # pulled by that digest: copied from its registry as it is
    else
      floci_repo "$repo"
      # From Docker's store by skopeo over plain HTTP: Docker itself pushes
      # only to an https registry unless its daemon is told otherwise.
      docker run --rm --network host --add-host "${FLOCI_REGISTRY%:*}:127.0.0.1" \
        -v /var/run/docker.sock:/var/run/docker.sock "$SKOPEO" copy -q \
        --dest-tls-verify=false --dest-creds "$FLOCI_TOKEN" \
        "docker-daemon:$src" "docker://$FLOCI_REGISTRY/$repo:dev" >>"$DEV/logs/floci" 2>&1 ||
        die "could not push $src to $FLOCI_REGISTRY/$repo (see $DEV/logs/floci)"
      pushed="$(floci_aws ecr describe-images --repository-name "$repo" --image-ids imageTag=dev \
        --query 'imageDetails[0].imageDigest' --output text)"
      how="$src, digest rewritten"
    fi
    sed -i "s|\"$ref\"|\"$FLOCI_REGISTRY/$repo@$pushed\"|" "$toml"
    say "  $module/$name: $how"
  done <"$toml"
  [ ${#missing[@]} -eq 0 ] || die "no local image for: ${missing[*]} (QD_DEV_FLOCI_IMAGES names MODULE/NAME=IMAGE)"
  # The agent's helper image, at the digest it pins (crates/agent/src/config.rs).
  floci_copy "docker.io/library/busybox@$PIN_BUSYBOX_DIGEST" government-data/tools/busybox 1.37.0 ||
    die "the helper image was not copied to Floci"
}

floci_publish() { # copy the version, rewrite it to Floci, publish it with qsdk
  local rel="$FD/release" toml
  [ -f "$FLOCI_RELEASE" ] || die "no platform version at $FLOCI_RELEASE"
  [ -x "$QSDK" ] || die "no qsdk at $QSDK: cargo build -j 2 -p sdk-cli"
  local version
  version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$FLOCI_RELEASE" | head -1)"
  local listed
  listed="$(floci_aws s3 cp "s3://$FLOCI_BUCKET/index/stable.json" - 2>/dev/null |
    jq -r --arg v "$version" 'first(.versions[]? | select(.version == $v) |
      if .withdrawn then "withdrawn" else "listed" end) // ""' 2>/dev/null)"
  case "$listed" in
    withdrawn) die "$version was withdrawn from Floci's index: its number is never published again" ;;
    listed) say "floci: $version is already in the signed index"; return ;;
  esac
  mkdir -p "$rel"
  toml="$rel/$(basename "$FLOCI_RELEASE")"
  cp "$FLOCI_RELEASE" "$toml"
  # The scan's exceptions beside the version (qsdk publish's default): the
  # made version's own, else the sdk's (packaging/scan-allowlist.yaml).
  if [ -f "$(dirname "$FLOCI_RELEASE")/scan-allowlist.yaml" ]; then
    cp "$(dirname "$FLOCI_RELEASE")/scan-allowlist.yaml" "$rel/scan-allowlist.yaml"
  else
    cp "$SDK/packaging/scan-allowlist.yaml" "$rel/scan-allowlist.yaml"
  fi
  # Packages stay where they are: their paths made absolute.
  sed -i -E "s|^package = \"([^/\"][^\"]*)\"|package = \"$(dirname "$FLOCI_RELEASE")/\\1\"|" "$toml"
  # The agent's binaries too ([agent.binaries]: an architecture's file).
  sed -i -E "s|^(x86_64\|aarch64) = \"([^/\"][^\"]*)\"|\\1 = \"$(dirname "$FLOCI_RELEASE")/\\2\"|" "$toml"
  say "floci: pushing the version's images"
  floci_images "$toml"
  floci_env
  # The images' vulnerability scan (decision 0031) warns here and never
  # stops a development version (QD_DEV_SCAN=enforce to see a release's
  # refusal); its report is kept beside the version.
  # qsdk's own status decides (a signed index already there from an
  # earlier version said nothing of this one: a refused publish was
  # reported "published", 2026-12-24), then the index must list it.
  local out rc
  out="$(mktemp)"
  QSDK_TRIVY_ADD_HOST="${FLOCI_REGISTRY%:*}:127.0.0.1" \
    "$QSDK" publish --channel stable --bucket "$FLOCI_BUCKET" --region "$FLOCI_REGION" \
    --kms-key "$FLOCI_KEY" --index-key "$FD/index-key.pem" \
    --scan "${QD_DEV_SCAN:-warn}" --scan-report "$rel/image-scan.json" "$toml" >"$out" 2>&1
  rc=$?
  tee -a "$DEV/logs/floci" <"$out" | grep -E '^(index|warning|error|scan .*BLOCKS)' || true
  if [ "$rc" -ne 0 ]; then
    tail -n 20 "$out" >&2
    rm -f "$out"
    die "qsdk publish refused $version (exit $rc; see $DEV/logs/floci)"
  fi
  rm -f "$out"
  floci_aws s3 cp "s3://$FLOCI_BUCKET/index/stable.json" - 2>/dev/null |
    jq -e --arg v "$version" 'any(.versions[]?; .version == $v and .withdrawn == null)' >/dev/null 2>&1 ||
    die "$version is not in Floci's signed index after qsdk publish (see $DEV/logs/floci)"
  floci_aws s3api head-object --bucket "$FLOCI_BUCKET" --key index/stable.json.sig >/dev/null 2>&1 ||
    die "qsdk publish did not write the signed index (see $DEV/logs/floci)"
}

floci_ca() { # a CA for the dev enrolment, beside the state (never the real one)
  [ -s "$FD/ca/ca.pem" ] && return
  mkdir -p "$FD/ca" && chmod 700 "$FD/ca"
  openssl req -x509 -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
    -subj "/CN=qd-dev floci CA" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" -keyout "$FD/ca/ca.key" -out "$FD/ca/ca.pem" 2>/dev/null
}

floci_install() { # the master: install.sh with --code, the agent of this checkout, under $FD/root
  local root="$FD/root" outputs="$FD/outputs.json" stub="$FD/aws_signing_helper" code rc
  [ -x "$QD_AGENT" ] || die "no agent at $QD_AGENT: cargo build -j 2 -p agent --bin government-data-agent"
  if docker ps -a --format '{{.Label "com.docker.compose.project"}} {{.Names}}' | grep -qE '^core |qd-dev-core'; then
    die "a Compose project core or the dev platform's core exists: \`platform.sh down --purge\` first (install.sh names its project core)"
  fi
  floci_env
  jq -n --arg b "$FLOCI_BUCKET" --arg a "$FLOCI_ACCOUNT" --arg r "$FLOCI_REGION" --rawfile k "$FD/index-key.pem" '{
    releases_bucket: {value: $b},
    trust_anchor_arn: {value: "arn:aws:rolesanywhere:\($r):\($a):trust-anchor/qd-dev"},
    profile_arn: {value: "arn:aws:rolesanywhere:\($r):\($a):profile/qd-dev"},
    installation_role_arn: {value: "arn:aws:iam::\($a):role/government-data-installation"},
    index_public_key_pem: {value: $k}}' >"$outputs"
  [ -s "$FD/code" ] || "$QSDK" new-installation --domain "$QS_VERIFY_DOMAIN" --entity "${QD_DEV_ENTITY:-qd-dev}" --outputs "$outputs" >"$FD/code" 2>>"$DEV/logs/floci" ||
    die "qsdk new-installation failed"
  code="$(cat "$FD/code")"
  # Never run in the development mode (no Roles Anywhere): a stub, pinned by its own hash.
  printf '#!/bin/sh\necho "development mode: no Roles Anywhere" >&2\nexit 1\n' >"$stub" && chmod 755 "$stub"
  local run=(sudo -n --preserve-env=QD_DEV_AWS_ENDPOINT,AWS_ACCESS_KEY_ID,AWS_SECRET_ACCESS_KEY,AWS_DEFAULT_REGION
    env "QD_SIGNING_HELPER_SHA256=$(sha256sum "$stub" | cut -d' ' -f1)"
    "$SDK/packaging/install.sh" --code "$code" --index-key "$FD/index-key.pem" --machine-name qd-dev-master
    --agent "$QD_AGENT" --signing-helper "$stub" --root "$root" --version "$(sed -n 's/^version = "\(.*\)"/\1/p' "$FLOCI_RELEASE" | head -1)")
  rc=0; "${run[@]}" >>"$DEV/logs/floci" 2>&1 || rc=$?
  if [ "$rc" = 10 ]; then
    floci_ca
    sudo -n cat "$root/etc/government-data/enrolment/request.csr" >"$FD/request.csr"
    "$QSDK" sign-enrolment --outputs "$outputs" --ca-cert "$FD/ca/ca.pem" --ca-key "$FD/ca/ca.key" --days 30 \
      --out "$FD/certificate.pem" "$FD/request.csr" 2>>"$DEV/logs/floci" || die "sign-enrolment failed"
    rc=0; "${run[@]}" --certificate "$FD/certificate.pem" >>"$DEV/logs/floci" 2>&1 || rc=$?
  fi
  [ "$rc" = 0 ] || die "install.sh failed (exit $rc): see $DEV/logs/floci"
  say "floci: the master installed from the signed index (install.sh, agent in the development mode)"
}

cmd_up_floci() {
  wait_alone
  mkdir -p "$DEV/logs"
  floci_start
  floci_publish
  if [ "${FLOCI_INSTALL-1}" = 1 ]; then floci_install; else say "floci: published; install skipped (--no-install)"; fi
}

floci_down() { # PURGE: Floci, its registry and network; with PURGE its state too
  docker rm -f "$FLOCI" "floci-aws-$FLOCI-ecr-registry" >/dev/null 2>&1
  docker network rm "$FLOCI" >/dev/null 2>&1
  if [ "${1:-}" = purge ]; then
    docker volume rm "floci-aws-$FLOCI-ecr-registry-data" "$FLOCI-data" >/dev/null 2>&1
    # The packages published once per version went with its bucket.
    sudo -n rm -rf "$FD"
  fi
  return 0
}
