#!/usr/bin/env bash
# Checks the generic release origin (decision 0033) end to end on this
# machine: local throwaway containers only, no account, no emulator.
#
#   1. The services: RustFS 1.0.5 as an S3-compatible store (a bucket, a
#      static key); a static HTTPS server (nginx, unprivileged) serving a
#      directory tree on two ports, one plain TLS and one that requires a
#      client certificate of a test CA (mTLS); registry:2 with a basic
#      login. A test CA, the server's and an installation's certificates,
#      and an index signing key are made here.
#   2. qsdk: `push-images` puts a local image in the registry and answers
#      it pinned by digest; `publish` (its library, signed by the test key
#      instead of KMS) writes a release into the bucket under a prefix and
#      into the served tree, once the registry has every image by digest
#      (crates/sdk-cli/tests/origin_stores_it.rs, ignored elsewhere).
#   3. The agent, the real binary under --root directories: `config` and
#      `check --download` (signed index verified, package's SHA-256, the
#      registry's credential, a report or "read-only") for an s3 origin
#      with an access key, an https origin with no credentials and one
#      over mTLS (refused without the certificate); an [aws] file still
#      read as before.
#   4. Trust does not depend on the transport: a byte changed in the
#      served index, or in the package, is refused; another pinned key is
#      refused.
#   5. A move by hand and back: `qd origin check|set` from the bucket to
#      the HTTPS origin, `check` there, `qd origin revert`, `check` in the
#      bucket again; no secret in any output.
#
# Containers, network and files are removed on exit, also on failure.
#
#   cargo build --bin government-data-agent --bin qsdk && tools/verify/generic-origin.sh
#
# Environment:
#   QD_AGENT_BIN, QD_QSDK_BIN  the binaries (default target/debug/…)
#   QD_S3_IMAGE        default the lake's RustFS, pinned (tools/dev/lib/modules.sh)
#   QD_WEB_IMAGE       default nginxinc/nginx-unprivileged 1.30.6, by digest
#   QD_REGISTRY_IMAGE  default registry:2, by digest
#   QD_PUSH_IMAGE      the local image pushed (default busybox:1.37)
#
# Needs: docker, curl 7.75 or later (--aws-sigv4), openssl, mkpasswd
# (bcrypt), cargo.

set -euo pipefail

SDK="$(cd "$(dirname "$0")/../.." && pwd)"
AGENT_BIN="${QD_AGENT_BIN:-$SDK/target/debug/government-data-agent}"
QSDK_BIN="${QD_QSDK_BIN:-$SDK/target/debug/qsdk}"
PIN_RUSTFS="$(sed -n 's/^PIN_RUSTFS=\([^ ]*\).*/\1/p' "$SDK/tools/dev/lib/modules.sh")"
S3_IMAGE="${QD_S3_IMAGE:-$PIN_RUSTFS}"
WEB_IMAGE="${QD_WEB_IMAGE:-docker.io/nginxinc/nginx-unprivileged@sha256:f5116ed4606f3eb015dd4a8e28cb9b351476dc0ad4bc6e9f93b19cec130cdf03}" # 1.30.6
REGISTRY_IMAGE="${QD_REGISTRY_IMAGE:-docker.io/library/registry@sha256:a3d8aaa63ed8681a604f1dea0aa03f100d5895b6a58ace528858a7b332415373}" # 2.8
PUSH_IMAGE="${QD_PUSH_IMAGE:-busybox:1.37}"
P="qd-verify-origin-$$"
W="$(mktemp -d)"
FAILED=0
OUT="$W/out"

ok() { echo "PASS  $*"; }
ko() { echo "FAIL  $*"; FAILED=1; }
die() { echo "error: $*" >&2; exit 2; }
run() { "$@" >"$OUT" 2>&1; local rc=$?; cat "$OUT" >>"$W/all.log"; return $rc; }
check() { # check NAME COMMAND...: PASS when it succeeds
  if run "${@:2}"; then ok "$1"; else ko "$1"; sed 's/^/    | /' "$OUT"; fi
}
refused() { # refused NAME TEXT COMMAND...: FAIL when it succeeds or does not say TEXT
  if run "${@:3}"; then ko "$1 (it succeeded)"; sed 's/^/    | /' "$OUT"
  elif grep -qi -- "$2" "$OUT"; then ok "$1"
  else ko "$1 (no \"$2\")"; sed 's/^/    | /' "$OUT"; fi
}
says() { # says NAME TEXT...: the last output holds every TEXT
  local t
  for t in "${@:2}"; do grep -qF -- "$t" "$OUT" || { ko "$1 (no \"$t\")"; sed 's/^/    | /' "$OUT"; return; }; done
  ok "$1"
}

cleanup() {
  docker rm -f -v "$P-s3" "$P-web" "$P-registry" >/dev/null 2>&1 || true
  docker image rm "${PUSHED:-none}" >/dev/null 2>&1 || true
  rm -rf "$W"
}
trap cleanup EXIT

[[ -x "$AGENT_BIN" && -x "$QSDK_BIN" ]] || die "build first: cargo build --bin government-data-agent --bin qsdk"
for c in docker curl openssl mkpasswd; do command -v "$c" >/dev/null || die "needs $c"; done
docker image inspect "$PUSH_IMAGE" >/dev/null 2>&1 || docker pull -q "$PUSH_IMAGE" >/dev/null

# --- 1. the test CA, the certificates, the index key ----------------------------------

chmod 755 "$W"
mkdir -p "$W/pki" "$W/web" "$W/tree/qd" "$W/auth"
chmod 755 "$W/web" "$W/tree" "$W/tree/qd" "$W/auth"
ec() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1" 2>/dev/null; }
ec "$W/pki/ca.key"
openssl req -x509 -new -key "$W/pki/ca.key" -days 1 -subj "/CN=qd verify origin CA" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" \
  -out "$W/pki/ca.pem" 2>/dev/null
sign() { # sign NAME SUBJECT EXT: NAME.key and NAME.pem signed by the CA
  ec "$W/pki/$1.key"
  openssl req -new -key "$W/pki/$1.key" -subj "$2" -out "$W/pki/$1.csr" 2>/dev/null
  printf '%s\n' "$3" >"$W/pki/$1.ext"
  openssl x509 -req -in "$W/pki/$1.csr" -CA "$W/pki/ca.pem" -CAkey "$W/pki/ca.key" -CAcreateserial \
    -days 1 -extfile "$W/pki/$1.ext" -out "$W/pki/$1.pem" 2>/dev/null
}
sign server "/CN=localhost" "subjectAltName=IP:127.0.0.1,DNS:localhost
extendedKeyUsage=serverAuth"
sign client "/CN=inst-verify" "extendedKeyUsage=clientAuth"
ec "$W/pki/index-signing.pem"
openssl pkey -in "$W/pki/index-signing.pem" -pubout -out "$W/pki/index-key.pem" 2>/dev/null
ec "$W/pki/other-signing.pem"
openssl pkey -in "$W/pki/other-signing.pem" -pubout -out "$W/pki/other-key.pem" 2>/dev/null
cp "$W/pki/server.pem" "$W/pki/server.key" "$W/pki/ca.pem" "$W/web/"
chmod 644 "$W/web/"*

# --- the services ---------------------------------------------------------------

S3_KEY="verify$RANDOM"
S3_SECRET="$(head -c 24 /dev/urandom | base64 | tr -d '/+=\n')"
REG_USER=puller
REG_PASSWORD="$(head -c 24 /dev/urandom | base64 | tr -d '/+=\n')"
BUCKET=releases
PREFIX=government-data/stable

docker run -d --name "$P-s3" -p 127.0.0.1::9000 -e RUSTFS_VOLUMES=/data \
  -e RUSTFS_ACCESS_KEY="$S3_KEY" -e RUSTFS_SECRET_KEY="$S3_SECRET" \
  "$S3_IMAGE" server --address :9000 >/dev/null
cat >"$W/web/default.conf" <<'NGINX'
server {
  listen 8443 ssl;
  ssl_certificate /etc/qd/server.pem;
  ssl_certificate_key /etc/qd/server.key;
  root /srv;
}
server {
  listen 8444 ssl;
  ssl_certificate /etc/qd/server.pem;
  ssl_certificate_key /etc/qd/server.key;
  ssl_client_certificate /etc/qd/ca.pem;
  ssl_verify_client on;
  root /srv;
}
NGINX
chmod 644 "$W/web/default.conf"
docker run -d --name "$P-web" -p 127.0.0.1::8443 -p 127.0.0.1::8444 \
  -v "$W/web:/etc/qd:ro" -v "$W/web/default.conf:/etc/nginx/conf.d/default.conf:ro" \
  -v "$W/tree:/srv:ro" "$WEB_IMAGE" >/dev/null
printf '%s' "$REG_PASSWORD" | mkpasswd -m bcrypt -s | sed "s/^/$REG_USER:/" >"$W/auth/htpasswd"
chmod 644 "$W/auth/htpasswd"
docker run -d --name "$P-registry" -p 127.0.0.1::5000 -v "$W/auth:/auth:ro" \
  -e REGISTRY_AUTH=htpasswd -e REGISTRY_AUTH_HTPASSWD_REALM=qd-verify \
  -e REGISTRY_AUTH_HTPASSWD_PATH=/auth/htpasswd "$REGISTRY_IMAGE" >/dev/null

port() { docker port "$1" "$2/tcp" | head -1 | sed 's/.*://'; }
S3_URL="http://127.0.0.1:$(port "$P-s3" 9000)"
WEB="https://127.0.0.1:$(port "$P-web" 8443)"
MTLS="https://127.0.0.1:$(port "$P-web" 8444)"
REGISTRY="127.0.0.1:$(port "$P-registry" 5000)/qd"
printf 'user = "%s:%s"\naws-sigv4 = "aws:amz:us-east-1:s3"\n' "$S3_KEY" "$S3_SECRET" >"$W/s3.cfg"
for _ in $(seq 60); do
  curl -s -o /dev/null "$S3_URL/health" && curl -sk -o /dev/null "$WEB/" &&
    curl -s -o /dev/null "http://${REGISTRY%%/*}/v2/" && break
  sleep 1
done
curl -sf -o /dev/null -K "$W/s3.cfg" -X PUT "$S3_URL/$BUCKET" || die "the bucket was not made"
ok "services: RustFS at $S3_URL, nginx at $WEB and $MTLS (mTLS), registry $REGISTRY"

# --- 2. qsdk ---------------------------------------------------------------------

PINNED="$(QSDK_REGISTRY_USER=$REG_USER QSDK_REGISTRY_PASSWORD=$REG_PASSWORD \
  "$QSDK_BIN" push-images --registry "$REGISTRY" "$PUSH_IMAGE" 2>"$OUT")" || { cat "$OUT"; die "push-images failed"; }
PUSHED="${PINNED%@*}:1.37"
if [[ "$PINNED" =~ ^${REGISTRY//./\\.}/(library/)?busybox@sha256:[0-9a-f]{64}$ ]]; then
  ok "qsdk push-images: pinned by the registry's digest ($PINNED)"
else
  ko "qsdk push-images answered $PINNED"
fi
check "qsdk publish into the bucket under a prefix, the served tree, the registry checked by digest" \
  env QD_VERIFY_SIGNING_KEY="$W/pki/index-signing.pem" QD_VERIFY_INDEX_KEY="$W/pki/index-key.pem" \
  QD_VERIFY_REGISTRY="$REGISTRY" QD_VERIFY_REGISTRY_USER="$REG_USER" QD_VERIFY_REGISTRY_PASSWORD="$REG_PASSWORD" \
  QD_VERIFY_IMAGE="$PINNED" QD_VERIFY_S3_ENDPOINT="$S3_URL" QD_VERIFY_S3_KEY="$S3_KEY" \
  QD_VERIFY_S3_SECRET="$S3_SECRET" QD_VERIFY_S3_BUCKET="$BUCKET" QD_VERIFY_S3_PREFIX="$PREFIX" \
  QD_VERIFY_TREE="$W/tree/qd" \
  cargo test -q --manifest-path "$SDK/Cargo.toml" -p sdk-cli --test origin_stores_it -- --ignored --test-threads 1
if curl -sf -o /dev/null -K "$W/s3.cfg" "$S3_URL/$BUCKET/$PREFIX/index/stable.json.sig" &&
  ! curl -sf -o /dev/null -K "$W/s3.cfg" "$S3_URL/$BUCKET/index/stable.json"; then
  ok "  the bucket holds the index under $PREFIX/ only"
else
  ko "  the bucket's index is not under $PREFIX/ alone"
fi
chmod -R a+rX "$W/tree"
if curl -sf --cacert "$W/pki/ca.pem" -o /dev/null "$WEB/qd/index/stable.json.sig"; then
  ok "  nginx serves the tree as it is"
else
  ko "  nginx does not serve $WEB/qd/index/stable.json.sig"
fi

# --- 3. the agent --------------------------------------------------------------------

root() { # root NAME ORIGIN_TABLES: an installation's files under $W/NAME
  local r="$W/$1"
  mkdir -p "$r/etc/government-data/enrolment" "$r/etc/government-data/origin" "$r/var/lib/government-data"
  cp "$W/pki/client.pem" "$r/etc/government-data/enrolment/certificate.pem"
  cp "$W/pki/client.key" "$r/etc/government-data/enrolment/private-key.pem"
  cp "$W/pki/index-key.pem" "$r/etc/government-data/index-key.pem"
  printf 'installation = "inst-verify"\nchannel = "stable"\n\n%s\n' "$2" >"$r/etc/government-data/agent.toml"
  echo "$r"
}
qd() { # qd ROOT ARGS...: the agent under ROOT; check asks an offer from 1.3.0
  local r=$1; shift
  if [[ "${1:-}" == check ]]; then set -- "$@" --installed 1.3.0; fi
  "$AGENT_BIN" --root "$r" "$@"
}

S3R="$(root s3 "[origin]
url = \"s3://$BUCKET/$PREFIX\"
auth = \"access-key\"
endpoint = \"$S3_URL\"
registry = \"$REGISTRY\"
registry_auth = \"basic\"
registry_username = \"$REG_USER\"")"
printf 'access_key_id = "%s"\nsecret_access_key = "%s"\n' "$S3_KEY" "$S3_SECRET" >"$S3R/etc/government-data/origin/access-key"
printf '%s\n' "$REG_PASSWORD" >"$S3R/etc/government-data/origin/registry-password"
chmod 600 "$S3R/etc/government-data/origin/"*
check "agent config: an s3 origin under a prefix, an access key, a registry with a login" qd "$S3R" config
says "  config names it without a secret" "s3://$BUCKET/$PREFIX" "access-key"
check "agent check --download from the S3-compatible bucket" qd "$S3R" check --download
says "  index verified, package checked, the registry's login, a report written" \
  "signature verified with the pinned key" "SHA-256 verified" "user and password" "report          reports/inst-verify/"

HR="$(root https "[origin]
url = \"$WEB/qd\"
auth = \"none\"
registry = \"$REGISTRY\"
ca_file = \"$W/pki/ca.pem\"")"
check "agent check --download from the HTTPS origin, no credentials, anonymous registry" qd "$HR" check --download
says "  index verified, package checked, no report (read-only)" \
  "signature verified with the pinned key" "SHA-256 verified" "anonymous" "the origin is read-only"
sed -i '/^ca_file/d' "$HR/etc/government-data/agent.toml"
refused "  without the private CA its certificate is refused" "certificate" qd "$HR" check
echo "ca_file = \"$W/pki/ca.pem\"" >>"$HR/etc/government-data/agent.toml"

MR="$(root mtls "[origin]
url = \"$MTLS/qd\"
auth = \"mtls\"
registry = \"$REGISTRY\"
ca_file = \"$W/pki/ca.pem\"")"
check "agent check --download over mTLS, the enrolment certificate presented" qd "$MR" check --download
says "  index verified over mTLS" "signature verified with the pinned key" "SHA-256 verified"
sed -i 's/^auth = "mtls"/auth = "none"/' "$MR/etc/government-data/agent.toml"
refused "  the mTLS server without the certificate: refused" "index/stable.json" qd "$MR" check

AR="$(root aws '[aws]
region = "eu-west-1"
bucket = "gd-releases-210987654321"
trust_anchor_arn = "arn:aws:rolesanywhere:eu-west-1:210987654321:trust-anchor/t"
profile_arn = "arn:aws:rolesanywhere:eu-west-1:210987654321:profile/p"
role_arn = "arn:aws:iam::210987654321:role/gd-installation"')"
check "an agent.toml with [aws] alone is read as before" qd "$AR" config
says "  as s3://bucket with Roles Anywhere and the account's ECR" "s3://gd-releases-210987654321" "roles-anywhere" \
  "210987654321.dkr.ecr.eu-west-1.amazonaws.com"
if grep -q "arn:aws" "$OUT"; then ko "  config printed an ARN"; else ok "  no ARN printed"; fi

# --- 4. trust, whatever the transport ------------------------------------------------

cp "$W/tree/qd/index/stable.json" "$W/index.json"
sed -i 's/"sequence": \([0-9]*\)/"sequence": 9\1/' "$W/tree/qd/index/stable.json"
refused "a changed index served over HTTPS: refused" "signature" qd "$HR" check
cp "$W/index.json" "$W/tree/qd/index/stable.json"
cp "$W/tree/qd/packages/core/1.4.0.tar.gz" "$W/package"
printf 'x' >>"$W/tree/qd/packages/core/1.4.0.tar.gz"
rm -rf "$HR/var/lib/government-data/updater/packages"
refused "a changed package served over HTTPS: refused" "sha" qd "$HR" check --download
cp "$W/package" "$W/tree/qd/packages/core/1.4.0.tar.gz"
cp "$W/pki/other-key.pem" "$HR/etc/government-data/index-key.pem"
refused "another pinned index key: refused" "signature" qd "$HR" check
cp "$W/pki/index-key.pem" "$HR/etc/government-data/index-key.pem"
# The same in the bucket: a changed index there is refused too.
curl -sf -K "$W/s3.cfg" "$S3_URL/$BUCKET/$PREFIX/index/stable.json" -o "$W/s3-index.json"
sed 's/"sequence": \([0-9]*\)/"sequence": 9\1/' "$W/s3-index.json" >"$W/s3-index.bad"
curl -sf -K "$W/s3.cfg" -X PUT --data-binary "@$W/s3-index.bad" "$S3_URL/$BUCKET/$PREFIX/index/stable.json" -o /dev/null
refused "a changed index in the bucket: refused" "signature" qd "$S3R" check
curl -sf -K "$W/s3.cfg" -X PUT --data-binary "@$W/s3-index.json" "$S3_URL/$BUCKET/$PREFIX/index/stable.json" -o /dev/null

# --- 5. a move by hand: the bucket to HTTPS, and back -----------------------------------

TO=(--url "$WEB/qd" --auth none --registry "$REGISTRY" --registry-auth none --ca-file "$W/pki/ca.pem")
check "qd origin check: the HTTPS origin probed from the bucket's installation" qd "$S3R" origin check "${TO[@]}"
cp "$S3R/etc/government-data/agent.toml" "$W/s3-agent.toml"
check "qd origin set: switched to it" qd "$S3R" origin set "${TO[@]}"
if grep -q "^url = \"$WEB/qd\"" "$S3R/etc/government-data/agent.toml" && ! grep -q '^\[aws\]' "$S3R/etc/government-data/agent.toml"; then
  ok "  agent.toml's [origin] names the HTTPS origin"
else
  ko "  agent.toml after the switch"; sed 's/^/    | /' "$S3R/etc/government-data/agent.toml"
fi
check "  agent check from there" qd "$S3R" check
says "  read-only there" "the origin is read-only"
check "  qd origin show" qd "$S3R" origin show
says "  it names where it was" "$WEB/qd" "s3://$BUCKET/$PREFIX"
check "qd origin revert: back to the bucket" qd "$S3R" origin revert
if cmp -s "$W/s3-agent.toml" "$S3R/etc/government-data/agent.toml"; then
  ok "  agent.toml as it was"
else
  ko "  agent.toml differs after revert"; diff "$W/s3-agent.toml" "$S3R/etc/government-data/agent.toml" | sed 's/^/    | /'
fi
check "  agent check in the bucket again (its access key back)" qd "$S3R" check
says "  a report written again" "report          reports/inst-verify/"

# No secret in any output or agent.toml.
if grep -qF -e "$S3_SECRET" -e "$REG_PASSWORD" "$W"/*/etc/government-data/agent.toml "$W/all.log"; then
  ko "a secret in agent.toml or an output"
else
  ok "no secret in any agent.toml or any output ($(grep -c . "$W/all.log") lines)"
fi

echo "docker $(docker version --format '{{.Server.Version}}'), $S3_IMAGE, $WEB_IMAGE, $REGISTRY_IMAGE"
exit "$FAILED"
