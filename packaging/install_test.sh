#!/usr/bin/env bash
# Tests packaging/install.sh under --root directories, with fakes of docker,
# government-data-agent on PATH: no Docker, no AWS, no root.
# Its arguments and refusals, Docker checked and installed with
# --install-docker (fakes of apt-get, curl, gpg and dpkg), a whole install (the agent's three runs and
# the core's commands between them, in core decision 0082's order), the
# files and their modes and owners, the journal's cap (decision 0027), the
# host's apt left alone (decision 0031 as amended: OS updates are IT's), a
# second run doing nothing, runs
# cut between the agent's runs then resumed, qd linked to the agent (another
# qd refused), the agent enrolling (--sdk refused), and an .env from before the
# core's new names or QD_TLS_MODE refused, and --code (decision 0018): the
# code's fields, an option that differs, an index key that is not the
# code's, a code the agent refuses, another installation's agent.toml;
# the server's address (--address, or the default route's source address)
# and a run that changes the .env recreating the core's services; the
# generic release origin (decision 0033): its options and refusals, agent.toml's
# [origin] (read by the agent built here when there is one), the secrets'
# files, and a moved origin kept; the first administrator's link printed
# before the agent's run that waits for the lake, once a run, anew on a
# run that resumes the install.
#
#   packaging/install_test.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
FAILED=0

check() { # check NAME COMMAND...
  if "${@:2}" >/dev/null 2>&1; then echo "PASS  $1"; else
    echo "FAIL  $1"; FAILED=1
    if [[ -n "${QD_TEST_DEBUG:-}" ]]; then sed 's/^/    | /' "$WORK/out"; fi
  fi
}
mode() { stat -c %a "$1"; }

# --- the fakes --------------------------------------------------------------------

FAKES="$WORK/fakes"
mkdir -p "$FAKES"
# Docker: each one-shot writes its output; QD_TEST_FAIL fails the
# command lines that hold it.
cat >"$FAKES/docker" <<'EOF'
#!/usr/bin/env bash
echo "docker $*" >>"$QD_TEST_LOG"
[[ -z "${COMPOSE_IGNORE_ORPHANS:-}" ]] || echo "orphans ignored: $*" >>"$QD_TEST_LOG.env"
[[ -z "${QD_TEST_FAIL:-}" || "$*" != *"$QD_TEST_FAIL"* ]] || exit 1
case "$*" in
"version --format "*) echo "${QD_TEST_ENGINE:-29.10.0}" ;;
"compose version --short") echo "${QD_TEST_COMPOSE:-5.8.0}" ;;
*" ca-init "*) echo ca >"$QD_TEST_MOD/ca/ca.crt" ;;
*"--no-deps app-machine "*) echo pem >"$QD_TEST_MOD/machine/machine.pem" ;;
*"--no-deps updater-certificate "*) echo pem >"$QD_TEST_ROOT/etc/government-data/internal/certificate.pem" ;;
*" exec -T api /usr/local/bin/server timezone set Not/AZone") echo "timezone: not a time zone" >&2; exit 1 ;;
*" exec -T api /usr/local/bin/server timezone set "*) echo "${*##* }" ;;
*" ps --status running --quiet api") [[ -n "${QD_TEST_API_DOWN:-}" ]] || echo 0123abcd ;;
*" exec -T api /usr/local/bin/server admin-access "*)
  echo '{"level":"WARN","message":"admin access link issued from the server","emailed":false}' >&2
  if [[ -n "${QD_TEST_CHOSEN:-}" ]]; then echo "the account already chose its password: --force issues a link to choose another"
  else printf 'choose the password at\nhttps://quality.example/activate#TOKEN\n'; fi ;;
esac
exit 0
EOF
# The agent, from its install.json as decision 0006 says: it prepares and
# exits 4; it starts (PostgreSQL is healthy only with its machine
# certificate) and exits 3 without the internal certificate; it provisions
# (QD_TEST_PROVISION_FAIL: no lake machine approved in time, exit 5, the
# step kept) and verifies. lake-ready answers QD_TEST_LAKE_READY (1: none).
cat >"$FAKES/government-data-agent" <<'EOF'
#!/usr/bin/env bash
echo "agent $*" >>"$QD_TEST_LOG"
if [[ "$*" == *" lake-ready" ]]; then exit "${QD_TEST_LAKE_READY:-1}"; fi
if [[ "$*" == *" install"* ]]; then echo "install output=${QD_INSTALL_OUTPUT:-}" >>"$QD_TEST_LOG.env"; fi
if [[ "$1" == token ]]; then # token check TEXT: QDT-GOOD… only
  [[ "$2 $3" == "check QDT-GOOD"* ]] && { echo "$3"; exit 0; }
  echo "error: the enrolment token does not check" >&2; exit 2
fi
if [[ "$1 $2" == "code redeem" ]]; then # the service gives qdc1-good for QDT-GOOD…
  [[ "$*" == *" --enrol-url https://"* ]] || { echo "error: no enrolment service" >&2; exit 2; }
  all="$*"; f="${all#*--token-file }"; f="${f%% *}"
  grep -q '^QDT-GOOD' "$f" && { echo qdc1-good; exit 0; }
  echo "error: the enrolment service refused the token" >&2; exit 1
fi
if [[ "$1" == code ]]; then # code show CODE: QD_TEST_CODE's lines for qdc1-good
  [[ "$2 $3" == "show qdc1-good" ]] && exec cat "$QD_TEST_CODE"
  echo "error: not an installation code" >&2; exit 2
fi
if [[ "$*" == *config ]]; then # config: the real agent reads agent.toml when there is one
  if [[ -n "${QD_TEST_REAL_AGENT:-}" ]]; then exec "$QD_TEST_REAL_AGENT" --root "$QD_TEST_ROOT" config; fi
  exit "${QD_TEST_CONFIG_RC:-0}"
fi
if [[ "$*" == *" enrol --installation "*" --token-file "* ]]; then
  d="$QD_TEST_ROOT/etc/government-data/enrolment"
  [[ -z "${QD_TEST_ENROL_FAIL:-}" ]] || { echo "error: the enrolment service refused" >&2; exit 1; }
  echo key >"$d/private-key.pem"; echo CERT >"$d/certificate.pem"
  exit 0
fi
if [[ "$*" == *" enrol --installation "* ]]; then
  d="$QD_TEST_ROOT/etc/government-data/enrolment"
  echo key >"$d/private-key.pem"; echo "REQUEST" >"$d/request.csr"
  exit 0
fi
# A recovery kit (decision 0034): import writes who it is of; the restore's
# steps lay out the copy's core .env (its passwords) and its version.
off="$QD_TEST_ROOT/var/lib/government-data/offsite"
if [[ "$*" == *" backup kit import "* ]]; then
  mkdir -p "$off"
  printf '{"installation":"inst-0001","machine_name":"%s","domain":"quality.example","platform":"1.0.0"}\n' \
    "${QD_TEST_KIT_MACHINE:-app.internal}" >"$off/kit.json"
  exit 0
fi
if [[ "$*" == *" restore --from-remote "* ]]; then
  case "$*" in
  *--stage*)
    mkdir -p "$QD_TEST_MOD"
    printf 'POSTGRES_DB=government_data\nAPP_DB_USER=government_data_app\nQD_TLS_MODE=internal\nAPP_DB_PASSWORD=restored\nQD_CORE_ADDRESS=10.0.0.7\n' >"$QD_TEST_MOD/.env"
    printf '{"name":"20261210T010000000Z","platform":"1.0.0","step":"staged"}\n' >"$off/restoring.json" ;;
  *--databases*) sed -i 's/staged/databases/' "$off/restoring.json" ;;
  *--finish*) rm -f "$off/restoring.json" ;;
  esac
  exit 0
fi
upd="$QD_TEST_ROOT/var/lib/government-data/updater"
mkdir -p "$upd"
at() { printf '{\n  "version": "1.0.0",\n  "step": "%s"\n}\n' "$1" >"$upd/install.json"; }
case "$(sed -n 's/.*"step": "\(.*\)".*/\1/p' "$upd/install.json" 2>/dev/null)" in
"")
  mkdir -p "$QD_TEST_MOD/1.0.0/infra/traefik"
  echo "internal" >"$QD_TEST_MOD/1.0.0/infra/traefik/internal.yml"
  ln -sfn 1.0.0 "$QD_TEST_MOD/current"
  echo "IMAGE_API=api@sha256:1" >>"$QD_TEST_MOD/.env"
  at prepared; echo '{}' >"$upd/installed.json"; exit 4 ;;
prepared | start)
  at start
  [[ -s "$QD_TEST_MOD/machine/machine.pem" ]] || { echo "postgres is unhealthy" >&2; exit 1; }
  at provision ;;
esac
[[ -s "$QD_TEST_ROOT/etc/government-data/internal/certificate.pem" ]] || exit 3
[[ -z "${QD_TEST_PROVISION_FAIL:-}" ]] || { echo "install: paused: platform 1.0.0 waits for a lake machine" >&2; exit 5; }
rm -f "$upd/install.json"
EOF
# The default route: QD_TEST_ROUTE=none has none.
cat >"$FAKES/ip" <<'EOF'
#!/usr/bin/env bash
[[ "$*" == "-4 route get 1.1.1.1" ]] || exit 2
[[ "${QD_TEST_ROUTE:-}" != none ]] || { echo "RTNETLINK answers: Network is unreachable" >&2; exit 2; }
echo "1.1.1.1 via 10.0.0.1 dev eth0 src ${QD_TEST_ROUTE:-10.0.0.9} uid 0"
echo "    cache"
EOF
# No waiting between app-machine's tries.
printf '#!/bin/sh\n' >"$FAKES/sleep"
# Docker's apt repository: installing docker-ce makes QD_DOCKER_BIN.
cat >"$FAKES/apt-get" <<'EOF'
#!/usr/bin/env bash
echo "apt-get $*" >>"$QD_TEST_LOG"
if [[ "$*" == *" docker-ce=5:"* ]]; then install -D -m 0755 /dev/null "$QD_DOCKER_BIN"; fi
EOF
cat >"$FAKES/curl" <<'EOF'
#!/usr/bin/env bash
echo "curl $*" >>"$QD_TEST_LOG"
while (($#)); do [[ "$1" != -o ]] || echo KEY >"$2"; shift; done
EOF
cat >"$FAKES/gpg" <<'EOF'
#!/usr/bin/env bash
case "$*" in
*--show-keys*) echo "pub:-:4096:1:8D81803C0EBFCD88:"; echo "fpr:::::::::${QD_TEST_FINGERPRINT:-9DC858229FC7DD38854AE2D88D81803C0EBFCD88}:" ;;
*--dearmor*) cat ;;
esac
EOF
printf '#!/bin/sh\necho amd64\n' >"$FAKES/dpkg"
cat >"$FAKES/apt-mark" <<'EOF'
#!/bin/sh
echo "apt-mark $*" >>"$QD_TEST_LOG"
EOF
echo helper >"$FAKES/aws_signing_helper"
chmod +x "$FAKES"/*

echo "-----BEGIN PUBLIC KEY-----" >"$WORK/index-key.pem"
echo "signed" >"$WORK/certificate.pem"
# The customer's web certificate, and a key that is not its.
for n in web other; do
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1 -subj /CN=quality.example \
    -addext subjectAltName=DNS:quality.example -keyout "$WORK/$n.key" -out "$WORK/$n.crt" 2>/dev/null
done
QD_SIGNING_HELPER_SHA256="$(sha256sum "$FAKES/aws_signing_helper" | cut -d' ' -f1)"
export PATH="$FAKES:$PATH" QD_TEST_LOG="$WORK/log" QD_SIGNING_HELPER_SHA256

new_root() { # new_root NAME: a server of its own, and the arguments for it
  ROOT="$WORK/$1"
  MOD="$ROOT/opt/government-data/core"
  export QD_TEST_ROOT="$ROOT" QD_TEST_MOD="$MOD"
  mkdir -p "$ROOT/usr/libexec/docker/cli-plugins"
  install -m 0755 /dev/null "$ROOT/usr/libexec/docker/cli-plugins/docker-compose"
  ARGS=(--installation inst-0001 --bucket releases --region us-east-1
    --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:1:trust-anchor/a
    --profile-arn arn:aws:rolesanywhere:us-east-1:1:profile/p --role-arn arn:aws:iam::1:role/r
    --index-key "$WORK/index-key.pem" --domain quality.example --machine-name app.internal
    --agent "$FAKES/government-data-agent"
    --signing-helper "$FAKES/aws_signing_helper" --root "$ROOT")
}
new_root root
run() { rc=0; "$HERE/install.sh" "$@" >"$WORK/out" 2>&1 || rc=$?; }
# The core's commands and the agent's runs, in the order they ran.
ORDER='agent( --root [^ ]+)? install|ca-init|up --detach --no-build postgres|run --rm --no-deps (app-machine|updater-certificate)'
order() { grep -oE "$ORDER" "$WORK/log" | uniq | tr '\n' ';'; }

# --- arguments and refusals ----------------------------------------------------------

run
check "no arguments: usage (2)" test "$rc" = 2
run "${ARGS[@]}" --colour blue
check "an unknown option is refused (2)" test "$rc" = 2
run "${ARGS[@]}" --channel nightly
check "a channel other than stable or patch is refused" test "$rc" = 2
run "${ARGS[@]}" --address app.example
check "an --address that is not an IP address is refused" bash -c "test $rc = 2 && grep -q -- '--address' '$WORK/out'"
run "${ARGS[@]}" --address 10.80.0.300
check "an --address with an octet above 255 is refused" bash -c "test $rc = 2 && grep -q 'not an IP address' '$WORK/out'"
QD_TEST_ROUTE=none run "${ARGS[@]}"
check "no --address and no default route: refused (2), naming --address, nothing laid out" bash -c \
  "test $rc = 2 && grep -q -- '--address IP' '$WORK/out' && ! test -e '$ROOT/etc/government-data'"
refused() { # refused NAME TEXT ARGS...: exit 2, saying TEXT
  run "${ARGS[@]}" "${@:3}"
  check "$1" bash -c "test $rc = 2 && grep -q -- '$2' '$WORK/out'"
}
refused "a --machine-name equal to --domain (any case) is refused" "is the app domain" \
  --machine-name QUALITY.example
check "  ... before anything is laid out" bash -c "! test -e '$ROOT/etc/government-data'"
refused "a --tls-mode other than file or acme is refused" "file or acme" --tls-mode both
refused "--tls-mode acme without --acme-email: refused" "needs --acme-email" --tls-mode acme
refused "an --acme-email that is not an address is refused" "not an e-mail" --tls-mode acme --acme-email admin
refused "--acme-email without --tls-mode acme: refused" "acme only" --acme-email admin@example.com
refused "--tls-cert without --tls-key: refused" "go together" --tls-cert "$WORK/web.crt"
refused "--tls-cert with --tls-mode acme: refused" "file only" --tls-mode acme \
  --acme-email admin@example.com --tls-cert "$WORK/web.crt" --tls-key "$WORK/web.key"
refused "a --tls-key that is not the certificate's: refused" "not the key of" \
  --tls-cert "$WORK/web.crt" --tls-key "$WORK/other.key"
QD_SIGNING_HELPER_SHA256=0 run "${ARGS[@]}"
check "an aws_signing_helper with another SHA-256 is refused" grep -q "pinned SHA-256" "$WORK/out"
mv "$ROOT/usr/libexec/docker/cli-plugins/docker-compose" "$WORK/plugin"
run "${ARGS[@]}"
check "no system-wide Compose plugin: refused" grep -q "system-wide" "$WORK/out"
mv "$WORK/plugin" "$ROOT/usr/libexec/docker/cli-plugins/docker-compose"
QD_TEST_ENGINE=29.3.0 run "${ARGS[@]}"
check "a Docker Engine older than the floor is refused" bash -c "test $rc = 2 && grep -q 'too old' '$WORK/out'"
QD_TEST_COMPOSE=v5.0.2 run "${ARGS[@]}"
check "a Compose plugin older than the floor is refused" bash -c "test $rc = 2 && grep -q 'too old' '$WORK/out'"
new_root other-qd
mkdir -p "$ROOT/usr/local/bin" && echo mine >"$ROOT/usr/local/bin/qd"
run "${ARGS[@]}"
check "a qd that is not the agent's link is refused (2), kept, nothing laid out" bash -c \
  "test $rc = 2 && grep -q 'not the link to government-data-agent' '$WORK/out' && grep -qx mine '$ROOT/usr/local/bin/qd' && ! test -e '$ROOT/etc/government-data'"
rm "$ROOT/usr/local/bin/qd" && ln -s /usr/bin/true "$ROOT/usr/local/bin/qd"
run "${ARGS[@]}"
check "a qd linked elsewhere is refused (2) and kept" bash -c \
  "test $rc = 2 && test \"\$(readlink '$ROOT/usr/local/bin/qd')\" = /usr/bin/true"
new_root with-sdk
run "${ARGS[@]}" --sdk "$WORK/qsdk"
check "--sdk is refused (2), saying the agent enrols, nothing laid out" bash -c \
  "test $rc = 2 && grep -q 'qd enrol' '$WORK/out' && ! test -e '$ROOT/etc/government-data'"
new_root old-sdk
mkdir -p "$ROOT/usr/local/bin" && echo old >"$ROOT/usr/local/bin/qsdk"
run "${ARGS[@]}"
check "a qsdk left by an earlier install is noticed and kept" bash -c \
  "test $rc = 10 && grep -q 'qsdk is no longer used' '$WORK/out' && grep -qx old '$ROOT/usr/local/bin/qsdk'"
new_root root

# --- Docker installed with --install-docker -------------------------------------------

os_release() { # os_release ID VERSION CODENAME
  mkdir -p "$ROOT/etc"
  printf 'ID=%s\nVERSION_ID="%s"\nVERSION_CODENAME=%s\n' "$@" >"$ROOT/etc/os-release"
}
new_root no-docker
export QD_DOCKER_BIN="$ROOT/usr/bin/docker"
: >"$WORK/log"
run "${ARGS[@]}"
check "no Docker and no --install-docker: refused, naming the flag" \
  bash -c "test $rc = 2 && grep -q -- '--install-docker' '$WORK/out'"
os_release ubuntu 20.04 focal
run "${ARGS[@]}" --install-docker
check "--install-docker on Ubuntu 20.04 is refused" bash -c "test $rc = 2 && grep -q 'supports' '$WORK/out'"
os_release ubuntu 24.04 noble
QD_TEST_FINGERPRINT=0000 run "${ARGS[@]}" --install-docker
check "a Docker key with another fingerprint: nothing installed" bash -c \
  "test $rc = 1 && grep -q 'not the pinned one' '$WORK/out' && ! grep -q 'docker-ce=' '$WORK/log'"
run "${ARGS[@]}" --install-docker
check "--install-docker on Ubuntu 24.04 installs the pinned packages" grep -qx \
  "apt-get install -y -qq --no-install-recommends docker-ce=5:29.10.0-1~ubuntu.24.04~noble docker-ce-cli=5:29.10.0-1~ubuntu.24.04~noble containerd.io=2.4.2-4~ubuntu.24.04~noble docker-compose-plugin=5.8.0-1~ubuntu.24.04~noble" \
  "$WORK/log"
check "the pinned packages are not held: the host's upgrades are its IT's" bash -c \
  "! grep -q '^apt-mark' '$WORK/log'"
check "from Docker's repository, its keyring readable by apt (0644)" bash -c \
  "grep -q 'signed-by=/etc/apt/keyrings/docker.gpg] https://download.docker.com/linux/ubuntu noble stable' '$ROOT/etc/apt/sources.list.d/docker.list' && test $(mode "$ROOT/etc/apt/keyrings/docker.gpg" 2>/dev/null || echo 0) = 644"
check "then the install goes on (the enrolment, exit 10)" test "$rc" = 10
: >"$WORK/log"
run "${ARGS[@]}" --install-docker
check "Docker already there is not changed" bash -c \
  "grep -q 'not changed' '$WORK/out' && ! grep -q '^apt-get' '$WORK/log'"
unset QD_DOCKER_BIN
new_root root

# --- the enrolment waits for its certificate ------------------------------------------

run "${ARGS[@]}"
check "without a signed certificate it prints the request and exits 10" \
  bash -c "test $rc = 10 && grep -q REQUEST '$WORK/out'"
check "the agent enrols the server, with no qsdk" bash -c \
  "grep -qx 'agent --root $ROOT enrol --installation inst-0001' '$WORK/log' && ! test -e '$ROOT/usr/local/bin/qsdk'"
check "the agent's install is not run before the enrolment" bash -c "! grep -Eq '^agent( --root [^ ]+)? install' '$WORK/log'"

# --- a whole install --------------------------------------------------------------------

run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --address 10.0.0.5
check "the install finishes (0)" test "$rc" = 0
check "the agent's three runs with the core's commands between them, in order" test "$(order)" = \
  "agent --root $ROOT install;ca-init;up --detach --no-build postgres;run --rm --no-deps app-machine;agent --root $ROOT install;run --rm --no-deps updater-certificate;agent --root $ROOT install;"
check "the .env's certificate source is file, with no ACME contact" bash -c \
  "grep -qx 'QD_TLS_MODE=file' '$MOD/.env' && grep -qx 'ACME_EMAIL=' '$MOD/.env'"
check "the .env carries the server's --address" grep -qx 'QD_CORE_ADDRESS=10.0.0.5' "$MOD/.env"
check "agent.toml names the installation and the internal entry point" \
  grep -qx 'url = "https://app.internal/api"' "$ROOT/etc/government-data/agent.toml"
check "the .env is 0600 and names the module's folder" \
  bash -c "test $(mode "$MOD/.env") = 600 && grep -qx 'QD_MODULE_DIR=$MOD' '$MOD/.env'"
pw="$(sed -n 's/^APP_DB_PASSWORD=//p' "$MOD/.env")"
check "the database URL carries the .env's password, verify-full by the machine's name" \
  grep -q "government_data_app:$pw@app.internal:5432/government_data?sslmode=verify-full" "$MOD/secrets/database_url"
check "PostgreSQL's password file is its user's (uid 70)" \
  grep -q "owner 70: $MOD/secrets/postgres_superuser_password" "$WORK/out"
check "the database URL is the API's user's (uid 65532)" \
  grep -q "owner 65532: $MOD/secrets/database_url" "$WORK/out"
check "no Dolt password in the core: it is the quality module's (core decision 0107)" \
  bash -c "! ls '$MOD/secrets' | grep -q dolt"
check "the lake's STS issuer's keys: 16 and 32 bytes base64url, 0400, the API's user's" bash -c \
  "grep -Eqx '[A-Za-z0-9_-]{22}' '$MOD/secrets/rustfs-sts-issuer-access-key' &&
   grep -Eqx '[A-Za-z0-9_-]{43}' '$MOD/secrets/rustfs-sts-issuer-secret-key' &&
   test $(mode "$MOD/secrets/rustfs-sts-issuer-access-key") = 400 &&
   test $(mode "$MOD/secrets/rustfs-sts-issuer-secret-key") = 400 &&
   grep -q 'owner 65532: .*/rustfs-sts-issuer-access-key$' '$WORK/out' &&
   grep -q 'owner 65532: .*/rustfs-sts-issuer-secret-key$' '$WORK/out'"
check "the OIDC signing keys: PKCS#8 in base64, Ed25519 and P-256, no newline, 0400" bash -c \
  "base64 -d '$MOD/secrets/oidc-signing-key' | openssl pkey -inform DER -noout -text | grep -q ED25519 &&
   base64 -d '$MOD/secrets/oidc-signing-key-es256' | openssl pkey -inform DER -noout -text | grep -q prime256v1 &&
   base64 -d '$MOD/secrets/oidc-signing-key' | openssl pkcs8 -nocrypt -inform DER >/dev/null &&
   base64 -d '$MOD/secrets/oidc-signing-key-es256' | openssl pkcs8 -nocrypt -inform DER >/dev/null &&
   test \$(wc -l <'$MOD/secrets/oidc-signing-key') = 0 &&
   test \$(wc -l <'$MOD/secrets/oidc-signing-key-es256') = 0 &&
   test $(mode "$MOD/secrets/oidc-signing-key") = 400 &&
   grep -q 'owner 65532: .*/oidc-signing-key-es256$' '$WORK/out'"
check "the secrets are 0400 in a folder the containers can read (0755)" bash -c \
  "test $(mode "$MOD/secrets/database_url") = 400 && test $(mode "$MOD/secrets") = 755 && test $(mode "$MOD") = 755"
check "/opt/government-data is only crossed (0711); /etc/government-data is 0700" bash -c \
  "test $(mode "$ROOT/opt/government-data") = 711 && test $(mode "$ROOT/etc/government-data") = 700"
check "internal.yml and machines-ca.crt are in Traefik's watched folder" \
  test -f "$MOD/internal/internal.yml" -a -f "$MOD/internal/machines-ca.crt"
check "a self-signed default certificate for Traefik" test -s "$MOD/certs/local.crt"
check "the unit is installed, not enabled under --root" bash -c \
  "test -f '$ROOT/etc/systemd/system/government-data-agent.service' && grep -q 'not run' '$WORK/out'"
check "qd is a link to government-data-agent beside it" \
  test "$(readlink "$ROOT/usr/local/bin/qd")" = government-data-agent
check "the agent runs from /var/lib/government-data/agent, linked from /usr/local/bin, its guard beside the unit" bash -c \
  "cmp -s '$FAKES/government-data-agent' '$ROOT/var/lib/government-data/agent/government-data-agent' &&
   test \$(readlink '$ROOT/usr/local/bin/government-data-agent') = ../../../var/lib/government-data/agent/government-data-agent &&
   test -x '$ROOT/usr/local/lib/government-data/government-data-agent-guard' &&
   grep -q '^ExecStart=/var/lib/government-data/agent/government-data-agent run' '$ROOT/etc/systemd/system/government-data-agent.service' &&
   grep -q '^ExecStartPre=-/usr/local/lib/government-data/government-data-agent-guard start' '$ROOT/etc/systemd/system/government-data-agent.service'"
JOURNALD="$ROOT/etc/systemd/journald.conf.d/qd.conf"
check "the journal is capped at 200 MB (0644, its folder 0755)" bash -c \
  "grep -qx '\[Journal\]' '$JOURNALD' && grep -qx 'SystemMaxUse=200M' '$JOURNALD' &&
   test \$(stat -c %a '$JOURNALD') = 644 && test \$(stat -c %a '${JOURNALD%/*}') = 755"

check "the host's OS updates are left to its IT: no unattended-upgrades, no apt or needrestart file" bash -c \
  "! grep -q 'unattended-upgrades' '$WORK/log' && ! test -e '$ROOT/etc/apt/apt.conf.d/52government-data-security-updates' &&
   ! test -e '$ROOT/etc/needrestart/conf.d/90-government-data.conf'"

# --- a new server restored from a recovery kit (decision 0034) -------------------------

new_root restored
echo "kit" >"$WORK/kit.toml"
refused "--restore-from a file that does not exist: refused" "does not exist" --restore-from "$WORK/none.toml"
refused "--restore-name without --restore-from: refused" "goes with --restore-from" --restore-name latest
QD_TEST_KIT_MACHINE=other.internal run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --restore-from "$WORK/kit.toml"
check "a kit of another machine name: refused (2) before the copy is read" bash -c \
  "test $rc = 2 && grep -q 'the kit is of the machine other.internal' '$WORK/out' && ! grep -q -- '--stage' '$WORK/log'"
new_root restored2
: >"$WORK/log"
run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --restore-from "$WORK/kit.toml" --admin-email a@quality.example
check "restored from a kit: installed (0)" test "$rc" = 0
RORDER='backup kit import|restore --from-remote latest --stage|install --version 1.0.0|ca-init|up --detach --no-build postgres|restore --from-remote --databases|run --rm --no-deps app-machine|restore --from-remote --finish'
check "  the kit, the copy staged, the copy's version, its databases after PostgreSQL and before app-machine, then finish" \
  test "$(grep -oE "$RORDER" "$WORK/log" | uniq | tr '\n' ';')" = \
  "backup kit import;restore --from-remote latest --stage;install --version 1.0.0;ca-init;up --detach --no-build postgres;restore --from-remote --databases;run --rm --no-deps app-machine;install --version 1.0.0;restore --from-remote --finish;"
check "  the copy's .env is kept (its passwords and address), not a new one" bash -c \
  "grep -qx 'APP_DB_PASSWORD=restored' '$MOD/.env' && grep -qx 'QD_CORE_ADDRESS=10.0.0.7' '$MOD/.env'"
check "  no administrator's link: the copy's administrators" bash -c \
  "grep -q 'restored: the administrators are the copy' '$WORK/out' && ! grep -q admin-access '$WORK/log'"
run "${ARGS[@]}" --restore-from "$WORK/kit.toml"
check "  --restore-from on the installed server: refused (2)" bash -c "test $rc = 2 && grep -q 'for a new server' '$WORK/out'"

new_root old-flag
run "${ARGS[@]}" --security-updates on
check "--security-updates (from before) is accepted, ignored and said so" bash -c \
  "test $rc = 10 && grep -q 'security-updates is no longer used' '$WORK/out' &&
   ! test -e '$ROOT/etc/apt/apt.conf.d/52government-data-security-updates'"
new_root root

# --- run again: nothing more ---------------------------------------------------------

cp "$MOD/.env" "$WORK/env.before"
cp "$MOD/secrets/oidc-signing-key" "$WORK/oidc.before"
: >"$WORK/log"
run "${ARGS[@]}"
check "run again it finishes (0)" test "$rc" = 0
check "run again it neither installs nor runs a command (the agent reads agent.toml only)" \
  bash -c "! grep -v ' config\$' '$WORK/log' | grep -Eq '^agent|ca-init|up --detach|run --rm'"
check "run again the .env and its passwords are kept" cmp -s "$WORK/env.before" "$MOD/.env"
check "run again the OIDC signing key is kept" cmp -s "$WORK/oidc.before" "$MOD/secrets/oidc-signing-key"
check "run again qd is still the link to government-data-agent" \
  test "$(readlink "$ROOT/usr/local/bin/qd")" = government-data-agent
check "run again the journal's cap is kept and journald not restarted" bash -c \
  "grep -qx 'SystemMaxUse=200M' '$JOURNALD' && ! grep -q 'journald' '$WORK/out'"
check "without --admin-email it says how to get the administrator's link" grep -q -- '--admin-email' "$WORK/out"
printf '[Journal]\nSystemMaxUse=4G\n' >"$JOURNALD"
run "${ARGS[@]}"
check "a changed journal cap is written back, journald's restart asked again" bash -c \
  "test $rc = 0 && grep -qx 'SystemMaxUse=200M' '$JOURNALD' && ! grep -q '4G' '$JOURNALD' &&
   grep -q 'journald not restarted for its new cap' '$WORK/out'"

# --- the first administrator -----------------------------------------------------------

run "${ARGS[@]}" --admin-email admin
check "an --admin-email that is not an address is refused (2)" test "$rc" = 2
: >"$WORK/log"
run "${ARGS[@]}" --admin-email admin@example.com
check "--admin-email asks the core's server admin-access, once installed" grep -qx \
  "docker compose --progress quiet --project-name core --project-directory $MOD/current --file $MOD/current/compose.yml --env-file $MOD/.env exec -T api /usr/local/bin/server admin-access --email admin@example.com" \
  "$WORK/log"
check "the link is printed to the terminal and written to no file" bash -c \
  "test $rc = 0 && grep -q 'activate#TOKEN' '$WORK/out' && ! grep -rq 'TOKEN' '$ROOT'"
check "  with the core's sentence, and none of its log lines" bash -c \
  "grep -q 'first administrator, admin@example.com' '$WORK/out' && grep -q '    choose the password at' '$WORK/out' &&
   ! grep -q 'admin access link issued' '$WORK/out'"
: >"$WORK/log"
run "${ARGS[@]}" --admin-email admin@example.com
check "run again with --admin-email it prints no new link and says how to ask one" bash -c \
  "test $rc = 0 && ! grep -q 'admin-access' '$WORK/log' && ! grep -q 'activate#TOKEN' '$WORK/out' &&
   grep -q 'qd admin-link admin@example.com' '$WORK/out'"
check "what says it was printed holds no link" bash -c \
  "test -f '$ROOT/var/lib/government-data/updater/admin-link-printed' &&
   ! test -s '$ROOT/var/lib/government-data/updater/admin-link-printed'"
run "${ARGS[@]}" --admin-email admin@example.com --admin-link
check "--admin-link asks for a new link" bash -c "test $rc = 0 && grep -q 'activate#TOKEN' '$WORK/out'"
QD_TEST_FAIL="admin-access" run "${ARGS[@]}" --admin-email admin@example.com --admin-link
check "a failing server admin-access fails the run (1)" test "$rc" = 1

# --- the first administrator's link before the lake wait ----------------------------

# The core's commands, the agent's runs and the link asked, in order.
with_link() { grep -oE "$ORDER|server admin-access" "$WORK/log" | uniq | tr '\n' ';'; }
new_root admin-early
: >"$WORK/log"
run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --admin-email admin@example.com
check "an install with --admin-email finishes (0)" test "$rc" = 0
check "the link is asked once the core runs, before the agent's run that waits for the lake" \
  test "$(with_link)" = \
  "agent --root $ROOT install;ca-init;up --detach --no-build postgres;run --rm --no-deps app-machine;agent --root $ROOT install;run --rm --no-deps updater-certificate;server admin-access;agent --root $ROOT install;"
check "the link is asked and printed once in the run, written to no file" bash -c \
  "test \$(grep -c 'admin-access' '$WORK/log') = 1 && test \$(grep -c 'activate#TOKEN' '$WORK/out') = 1 &&
   ! grep -rq 'TOKEN' '$ROOT'"
check "after the link it says what to do next, in order: the password, Settings → Machines, the join, approve" bash -c \
  "grep -A2 'activate#TOKEN' '$WORK/out' | grep -q 'next, in this order:' &&
   grep -q '1. open the link above and choose the password' '$WORK/out' &&
   grep -q '2. sign in at https://quality.example and open Settings → Machines' '$WORK/out' &&
   grep -q '3. add a machine with the role lake' '$WORK/out' &&
   grep -q '4. run that join command as root on the lake machine' '$WORK/out' &&
   grep -q '5. back in Settings → Machines, approve that machine' '$WORK/out' &&
   grep -q 'goes on by itself' '$WORK/out'"
check "the agent's runs show short lines (QD_INSTALL_OUTPUT=human), the log's place said" bash -c \
  "! grep -q 'install output=\$' '$WORK/log.env' && grep -q 'install output=human' '$WORK/log.env' &&
   grep -q 'detailed log: /var/lib/government-data/updater/install.log' '$WORK/out'"
check "the core's one-shots run with orphans ignored and Compose's progress off" bash -c \
  "grep -q 'orphans ignored: compose --progress quiet --project-name core .*app-machine' '$WORK/log.env' &&
   grep -q 'orphans ignored: compose --progress quiet --project-name core .*updater-certificate' '$WORK/log.env' &&
   grep -q 'compose --progress quiet --project-name core .* up --detach --no-build postgres' '$WORK/log'"
check "at the end it says the link was printed above and how to make a new one" \
  grep -q 'printed above, before the lake wait.*sudo qd admin-link admin@example.com --force' "$WORK/out"
check "what says it was printed holds no link" bash -c \
  "test -f '$ROOT/var/lib/government-data/updater/admin-link-printed' &&
   ! test -s '$ROOT/var/lib/government-data/updater/admin-link-printed'"

new_root admin-resume
: >"$WORK/log"
QD_TEST_PROVISION_FAIL=1 run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --admin-email admin@example.com
check "the lake wait running out pauses the install (13, no error), the link and steps before it" bash -c \
  "test $rc = 13 && grep -q 'activate#TOKEN' '$WORK/out' && grep -q '1. open the link above' '$WORK/out' &&
   grep -q 'paused: waiting for a lake machine (nothing failed)' '$WORK/out' &&
   grep -q 'once it is approved, run this install again' '$WORK/out' &&
   ! grep -q 'error' '$WORK/out' && ! grep -q 'printed above' '$WORK/out'"
: >"$WORK/log"
run "${ARGS[@]}" --admin-email admin@example.com
check "a run that resumes the install prints a fresh link before the agent's run, once" bash -c \
  "test $rc = 0 && test '$(with_link)' = 'server admin-access;agent --root $ROOT install;' &&
   test \$(grep -c 'activate#TOKEN' '$WORK/out') = 1 && grep -q 'printed above' '$WORK/out'"
new_root admin-lake-there
QD_TEST_PROVISION_FAIL=1 run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --admin-email admin@example.com
QD_TEST_LAKE_READY=0 run "${ARGS[@]}" --admin-email admin@example.com
check "resumed with a lake machine approved already: the link, no steps to add one" bash -c \
  "test $rc = 0 && grep -q 'activate#TOKEN' '$WORK/out' && ! grep -q 'next, in this order' '$WORK/out' &&
   ! grep -q 'add a machine with the role lake' '$WORK/out'"

new_root admin-chosen
QD_TEST_PROVISION_FAIL=1 run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --admin-email admin@example.com
QD_TEST_CHOSEN=1 run "${ARGS[@]}" --admin-email admin@example.com
check "resumed after the password was chosen: no link, the next steps without it" bash -c \
  "test $rc = 0 && grep -q 'already chose its password' '$WORK/out' && ! grep -q 'activate#TOKEN' '$WORK/out' &&
   grep -q '1. sign in at https://quality.example and open Settings → Machines' '$WORK/out' &&
   ! grep -q 'open the link above' '$WORK/out'"
check "  and the end says the password was chosen, not that a link was printed" bash -c \
  "grep -q 'already chose the password: no link now.*sudo qd admin-link admin@example.com --force' '$WORK/out' &&
   ! grep -q 'printed above' '$WORK/out'"

# A run cut during the start, the internal certificate already issued: the
# next agent run goes through start, provision and the lake wait at once.
for at in start prepared; do
  new_root "admin-cut-$at"
  QD_TEST_PROVISION_FAIL=1 run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --admin-email admin@example.com
  sed -i "s/\"provision\"/\"$at\"/" "$ROOT/var/lib/government-data/updater/install.json"
  : >"$WORK/log"
  run "${ARGS[@]}" --admin-email admin@example.com
  check "resumed at $at with the certificate and the core's API up: the link before the agent's run, once" bash -c \
    "test $rc = 0 && test '$(with_link)' = 'server admin-access;agent --root $ROOT install;' &&
     test \$(grep -c 'activate#TOKEN' '$WORK/out') = 1 && grep -q 'printed above' '$WORK/out'"
done
new_root admin-cut-down
QD_TEST_PROVISION_FAIL=1 run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --admin-email admin@example.com
sed -i 's/"provision"/"start"/' "$ROOT/var/lib/government-data/updater/install.json"
: >"$WORK/log"
QD_TEST_API_DOWN=1 run "${ARGS[@]}" --admin-email admin@example.com
check "resumed at start with the core's API down: no link asked, the end names the earlier run's" bash -c \
  "test $rc = 0 && test '$(with_link)' = 'agent --root $ROOT install;' &&
   ! grep -q 'activate#TOKEN' '$WORK/out' && ! grep -q 'printed above' '$WORK/out' &&
   ! grep -q 'could not be made yet' '$WORK/out' && grep -q 'printed by an earlier run' '$WORK/out'"

new_root admin-not-yet
: >"$WORK/log"
QD_TEST_FAIL="admin-access" run "${ARGS[@]}" --certificate "$WORK/certificate.pem" --admin-email admin@example.com
check "a link that cannot be made before the wait does not stop the install; the end asks again" bash -c \
  "grep -q 'could not be made yet' '$WORK/out' && test \$(grep -c 'admin-access' '$WORK/log') = 2 &&
   test $rc = 1 && grep -q 'server admin-access failed' '$WORK/out' &&
   test \$(grep -c 'agent --root .* install' '$WORK/log') = 3"
# --- this server's names and the installation's CA ------------------------------------

new_root names
run "${ARGS[@]}" --certificate "$WORK/certificate.pem"
check "names that do not resolve get this server's address in /etc/hosts, marked" bash -c \
  "test $rc = 0 && grep -qx '10.0.0.9 app.internal quality.example # government-data install' '$ROOT/etc/hosts' &&
   test \$(stat -c %a '$ROOT/etc/hosts') = 644 && grep -q 'did not resolve here' '$WORK/out'"
run "${ARGS[@]}"
check "  run again: no second line" bash -c \
  "test $rc = 0 && test \$(grep -c 'government-data install' '$ROOT/etc/hosts') = 1"
new_root names-dns
mkdir -p "$ROOT/etc" && printf '10.0.0.50 quality.example\n10.0.0.9 app.internal\n' >"$ROOT/etc/hosts"
run "${ARGS[@]}" --certificate "$WORK/certificate.pem"
check "names that resolve already: /etc/hosts left as it was" bash -c \
  "test $rc = 0 && ! grep -q 'government-data install' '$ROOT/etc/hosts'"
# The web's certificate the installation's CA signs: where the CA is, its
# SHA-256 and how to trust it, at the end; nothing for a certificate of
# the customer's.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1 -subj /CN=inst-0001 \
  -keyout "$MOD/ca/ca.key" -out "$MOD/ca/ca.crt" 2>/dev/null
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj /CN=quality.example \
  -keyout "$MOD/certs/local.key" -out "$WORK/local.csr" 2>/dev/null
openssl x509 -req -in "$WORK/local.csr" -CA "$MOD/ca/ca.crt" -CAkey "$MOD/ca/ca.key" -CAcreateserial \
  -CAserial "$WORK/serial" -days 1 -out "$MOD/certs/local.crt" 2>/dev/null
fp="$(openssl x509 -in "$MOD/ca/ca.crt" -noout -fingerprint -sha256 | sed 's/^.*=//')"
run "${ARGS[@]}"
check "a web certificate of the installation's CA: the CA's place, SHA-256, download and trust, at the end" bash -c \
  "test $rc = 0 && grep -q 'the CA: /opt/government-data/core/ca/ca.crt on this server, SHA-256 $fp' '$WORK/out' &&
   grep -q 'curl -fsSk -o government-data-ca.crt https://quality.example/api/install/ca.crt' '$WORK/out' &&
   grep -q 'update-ca-certificates' '$WORK/out' && grep -q 'certutil -addstore -f Root' '$WORK/out' &&
   grep -q 'trust-the-installations-ca' '$WORK/out'"
run "${ARGS[@]}" --tls-cert "$WORK/web.crt" --tls-key "$WORK/web.key"
check "  the customer's certificate (--tls-cert): nothing about the CA" bash -c \
  "test $rc = 0 && ! grep -q 'own CA signs' '$WORK/out'"

new_root root # back to the installed server

# --- the platform's time zone ----------------------------------------------------------

run "${ARGS[@]}" --timezone 'Bogota; rm'
check "a --timezone that is not a zone name is refused (2)" test "$rc" = 2
: >"$WORK/log"
run "${ARGS[@]}" --timezone America/Bogota
check "--timezone sets it with the core's server timezone set, once installed" bash -c \
  "test $rc = 0 && grep -q 'exec -T api /usr/local/bin/server timezone set America/Bogota\$' '$WORK/log'"
run "${ARGS[@]}" --timezone Not/AZone
check "a zone the core refuses fails the run (1), with the core's reason" \
  bash -c "test $rc = 1 && grep -q 'not a time zone' '$WORK/out'"

# --- the customer's certificate, then ACME, on the installed server ---------------------

: >"$WORK/log"
run "${ARGS[@]}" --tls-cert "$WORK/web.crt" --tls-key "$WORK/web.key"
check "with --tls-cert and --tls-key it finishes (0)" test "$rc" = 0
check "the customer's certificate is Traefik's (0644), its key 0600" bash -c \
  "cmp -s '$WORK/web.crt' '$MOD/certs/local.crt' && cmp -s '$WORK/web.key' '$MOD/certs/local.key' &&
   test $(mode "$MOD/certs/local.crt") = 644 && test $(mode "$MOD/certs/local.key") = 600"
check "Traefik is recreated for it" grep -q 'up --detach --no-build --force-recreate traefik' "$WORK/log"
: >"$WORK/log"
run "${ARGS[@]}" --tls-cert "$WORK/web.crt" --tls-key "$WORK/web.key"
check "the same certificate again: Traefik is not recreated" bash -c \
  "test $rc = 0 && ! grep -q 'force-recreate' '$WORK/log'"
: >"$WORK/log"
run "${ARGS[@]}" --tls-mode acme --acme-email ops@quality.example
check "--tls-mode acme: the .env's two lines, the rest kept, the core's services recreated" bash -c \
  "test $rc = 0 && grep -qx 'QD_TLS_MODE=acme' '$MOD/.env' && grep -qx 'ACME_EMAIL=ops@quality.example' '$MOD/.env' &&
   grep -Ev '^(QD_TLS_MODE|ACME_EMAIL)=' '$MOD/.env' | cmp -s - <(grep -Ev '^(QD_TLS_MODE|ACME_EMAIL)=' '$WORK/env.before') &&
   grep -q 'up --detach --no-build --no-deps traefik api web' '$WORK/log' && grep -q 'systemctl restart' '$WORK/out'"
check "--tls-mode acme: Traefik's default certificate names no domain (Let's Encrypt is asked), Traefik recreated" bash -c \
  "openssl x509 -in '$MOD/certs/local.crt' -noout -ext subjectAltName | grep -q 'DNS:default.invalid' &&
   grep -q 'force-recreate traefik' '$WORK/log'"
: >"$WORK/log"
run "${ARGS[@]}" --tls-mode acme --acme-email ops@quality.example
check "--tls-mode acme again: the default certificate kept, Traefik not recreated" bash -c \
  "test $rc = 0 && ! grep -q 'force-recreate' '$WORK/log'"

# --- the server's address: derived, kept, changed ----------------------------------

run "${ARGS[@]}" # back to the file certificate source
cp "$MOD/.env" "$WORK/env.file"
check "an installed .env's address is kept without --address, not derived" bash -c \
  "grep -qx 'QD_CORE_ADDRESS=10.0.0.5' '$MOD/.env' && ! grep -q 'no --address' '$WORK/out'"
: >"$WORK/log"
run "${ARGS[@]}" --address 10.80.0.10
check "a new --address on the installed server: the .env's line, the rest kept" bash -c \
  "test $rc = 0 && grep -qx 'QD_CORE_ADDRESS=10.80.0.10' '$MOD/.env' &&
   grep -v '^QD_CORE_ADDRESS=' '$MOD/.env' | cmp -s - <(grep -v '^QD_CORE_ADDRESS=' '$WORK/env.file')"
check "  ... the core's services that read it are recreated by Compose, not forced" bash -c \
  "grep -q 'env-file $MOD/.env up --detach --no-build --no-deps traefik api web\$' '$WORK/log' && ! grep -q 'force-recreate' '$WORK/log'"
check "  ... and the agent is restarted, to hand the new API the registry token" \
  grep -q 'systemctl restart government-data-agent' "$WORK/out"
: >"$WORK/log"
run "${ARGS[@]}" --address 10.80.0.10
check "the same --address again: nothing recreated, the agent not restarted" bash -c \
  "test $rc = 0 && ! grep -q 'up --detach' '$WORK/log' && ! grep -q 'restart' '$WORK/out'"
# As on the pilot: installed with no address. Run again without --address,
# the default route's source address fills it and the API is recreated.
sed -i 's/^QD_CORE_ADDRESS=.*/QD_CORE_ADDRESS=/' "$MOD/.env"
: >"$WORK/log"
run "${ARGS[@]}"
check "an installed .env with no address: the default route's, said so, the API recreated" bash -c \
  "test $rc = 0 && grep -qx 'QD_CORE_ADDRESS=10.0.0.9' '$MOD/.env' && grep -q 'no --address: using 10.0.0.9' '$WORK/out' &&
   grep -q 'no-deps traefik api web' '$WORK/log' && grep -q 'systemctl restart' '$WORK/out'"
new_root derived
: >"$WORK/log"
run "${ARGS[@]}" --certificate "$WORK/certificate.pem"
check "a new install without --address: the default route's source address, said so" bash -c \
  "test $rc = 0 && grep -qx 'QD_CORE_ADDRESS=10.0.0.9' '$MOD/.env' && grep -q 'no --address: using 10.0.0.9' '$WORK/out'"
check "  ... nothing recreated nor restarted outside the agent's install" bash -c \
  "! grep -q 'no-deps traefik' '$WORK/log' && ! grep -q 'systemctl restart' '$WORK/out'"

# --- cut after ca-init (PostgreSQL does not start), run again -----------------------

resumed() { # what a resumed run does: PostgreSQL's one-shots, then the agent's start
  echo "up --detach --no-build postgres;run --rm --no-deps app-machine;agent --root $ROOT install;run --rm --no-deps updater-certificate;agent --root $ROOT install;"
}
new_root cut-after-the-ca
: >"$WORK/log"
QD_TEST_FAIL="up --detach" run "${ARGS[@]}" --certificate "$WORK/certificate.pem"
check "a failed up -d postgres stops the install (1)" test "$rc" = 1
check "it stopped after ca-init, before app-machine" test "$(order)" = \
  "agent --root $ROOT install;ca-init;up --detach --no-build postgres;"
: >"$WORK/log"
run "${ARGS[@]}"
check "run again it finishes (0)" test "$rc" = 0
check "run again: up -d postgres and app-machine before the agent's start, not ca-init" \
  test "$(order)" = "$(resumed)"
check "internal.yml and machines-ca.crt are in place" \
  test -f "$MOD/internal/internal.yml" -a -f "$MOD/internal/machines-ca.crt"

# --- cut at app-machine, the agent's start tried, run again ----------------------------

new_root cut-at-the-machine
: >"$WORK/log"
QD_TEST_FAIL="app-machine" run "${ARGS[@]}" --certificate "$WORK/certificate.pem"
check "a failing app-machine stops the install (1)" \
  bash -c "test $rc = 1 && grep -q 'app-machine did not succeed' '$WORK/out'"
# As on the first test installation: the agent's start was tried, so its
# install.json is past the stop after prepare; and an .env of the
# installer before core decision 0087 (Let's Encrypt's contact, no
# certificate source), refused by core decision 0088.
"$FAKES/government-data-agent" install 2>/dev/null || true
check "the agent's start failed without PostgreSQL's certificate (step start)" \
  grep -q '"step": "start"' "$ROOT/var/lib/government-data/updater/install.json"
sed -i -e 's/^ACME_EMAIL=.*/ACME_EMAIL=admin@example.com/' -e '/^QD_TLS_MODE=/d' "$MOD/.env"
cp "$MOD/.env" "$WORK/env.old"
: >"$WORK/log"
run "${ARGS[@]}"
check "an .env without QD_TLS_MODE is refused (2), saying reinstall and restore" \
  bash -c "test $rc = 2 && grep -q 'reinstall and restore' '$WORK/out'"
check "refused: the .env byte for byte as it was, and nothing run" \
  bash -c "cmp -s '$WORK/env.old' '$MOD/.env' && ! test -s '$WORK/log'"
# The person states the source; the run resumes and the .env follows it.
echo "QD_TLS_MODE=acme" >>"$MOD/.env"
grep -Ev '^(QD_TLS_MODE|ACME_EMAIL)=' "$MOD/.env" >"$WORK/env.before"
: >"$WORK/log"
run "${ARGS[@]}"
check "run again it finishes (0)" test "$rc" = 0
check "run again: up -d postgres and app-machine before the agent's start" \
  test "$(order)" = "$(resumed)"
check "run again the .env's certificate source is file, its ACME contact gone, the rest kept" bash -c \
  "grep -qx 'QD_TLS_MODE=file' '$MOD/.env' && grep -qx 'ACME_EMAIL=' '$MOD/.env' &&
   grep -Ev '^(QD_TLS_MODE|ACME_EMAIL)=' '$MOD/.env' | cmp -s '$WORK/env.before' -"

# --- an .env with the legacy database names (core decision 0088) -----------------------

for legacy in 's/^POSTGRES_DB=.*/POSTGRES_DB=knime/' 's/^APP_DB_USER=.*/APP_DB_USER=knime_app/'; do
  new_root "legacy-${legacy:3:6}"
  run "${ARGS[@]}" --certificate "$WORK/certificate.pem"
  sed -i "$legacy" "$MOD/.env"
  cp "$MOD/.env" "$WORK/env.old"
  : >"$WORK/log"
  run "${ARGS[@]}" --certificate "$WORK/certificate.pem"
  check "an .env with a legacy name ($legacy) is refused (2), nothing changed or run" bash -c \
    "test $rc = 2 && grep -q 'government_data_app' '$WORK/out' && cmp -s '$WORK/env.old' '$MOD/.env' &&
     ! test -s '$WORK/log'"
done

# --- the installation code (decision 0018) ------------------------------------------

openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 2>/dev/null |
  openssl pkey -pubout -out "$WORK/real-key.pem"
REAL_SHA="$(openssl pkey -pubin -in "$WORK/real-key.pem" -outform DER | sha256sum | cut -d' ' -f1)"
export QD_TEST_CODE="$WORK/code.lines"
cat >"$QD_TEST_CODE" <<LINES
installation=qd-01jdxk5v2r8m3f9q7w4t6y0bnc
region=eu-west-1
bucket=code-releases
trust_anchor_arn=arn:aws:rolesanywhere:eu-west-1:1:trust-anchor/c
profile_arn=arn:aws:rolesanywhere:eu-west-1:1:profile/c
role_arn=arn:aws:iam::1:role/c
channel=patch
domain=code.example
index_key_sha256=$REAL_SHA
LINES
code_args() { # the code's arguments for this ROOT
  CARGS=(--code qdc1-good --index-key "$WORK/real-key.pem" --machine-name app.internal
    --agent "$FAKES/government-data-agent" --signing-helper "$FAKES/aws_signing_helper" --root "$ROOT")
}
new_root code && code_args
run "${CARGS[@]}"
check "--code alone: it enrols as the code's installation and waits (10)" bash -c \
  "test $rc = 10 && grep -q 'enrol --installation qd-01jdxk5v2r8m3f9q7w4t6y0bnc' '$WORK/log'"
run "${CARGS[@]}" --certificate "$WORK/certificate.pem" --address 10.0.0.7
check "--code: installed (0)" test "$rc" = 0
check "--code with --address: the server's address in the .env" grep -qx 'QD_CORE_ADDRESS=10.0.0.7' "$MOD/.env"
toml="$ROOT/etc/government-data/agent.toml"
check "--code: agent.toml has the code's installation, channel and AWS side" bash -c \
  "grep -qx 'installation = \"qd-01jdxk5v2r8m3f9q7w4t6y0bnc\"' '$toml' && grep -qx 'channel = \"patch\"' '$toml' &&
   grep -qx 'region = \"eu-west-1\"' '$toml' && grep -qx 'bucket = \"code-releases\"' '$toml' &&
   grep -qx 'role_arn = \"arn:aws:iam::1:role/c\"' '$toml'"
check "--code: the .env has the code's domain" grep -qx 'APP_DOMAIN=code.example' "$MOD/.env"
HELPER_IMAGE="1.dkr.ecr.eu-west-1.amazonaws.com/qd-test/tools/busybox@sha256:$(printf 'a%.0s' $(seq 64))"
run "${CARGS[@]}" --helper-image "$HELPER_IMAGE"
check "--helper-image: agent.toml names it, before the first table" bash -c \
  "test $rc = 0 && grep -qx 'helper_image = \"$HELPER_IMAGE\"' '$toml' &&
   test \$(grep -n '^helper_image' '$toml' | cut -d: -f1) -lt \$(grep -n '^\[aws\]' '$toml' | cut -d: -f1)"
run "${CARGS[@]}"
check "run again without --helper-image: the one written is kept" grep -qx "helper_image = \"$HELPER_IMAGE\"" "$toml"
run "${CARGS[@]}" --helper-image busybox:latest
check "--helper-image not pinned by digest: refused (2)" bash -c "test $rc = 2 && grep -q 'helper-image must be' '$WORK/out'"
run "${CARGS[@]}"
check "--code: run again with the same code, nothing to do (0)" test "$rc" = 0
new_root code-equal && code_args
run "${CARGS[@]}" --bucket code-releases --channel patch
check "--code with an equal option: accepted" test "$rc" = 10
code_refused() { # code_refused NAME TEXT ARGS...: exit 2 saying TEXT, nothing laid out
  run "${CARGS[@]}" "${@:3}"
  check "$1" bash -c "test $rc = 2 && grep -q -- '$2' '$WORK/out' && ! test -e '$ROOT/etc/government-data'"
}
new_root code-refused && code_args
code_refused "--code with another --bucket: refused" "differs from the code" --bucket releases
code_refused "--code with another --region: refused" "differs from the code" --region us-east-1
code_refused "--code and an index key that is not the code's: refused" "not the index key" \
  --index-key "$WORK/index-key.pem"
code_refused "--code with a --machine-name equal to the code's domain: refused" "is the app domain" \
  --machine-name code.example
# An agent downloaded loose loses its mode: install.sh says so, not "give --agent".
cp "$FAKES/government-data-agent" "$WORK/agent-not-x" && chmod 0644 "$WORK/agent-not-x"
code_refused "--code with an --agent that is not executable: refused, saying chmod +x" \
  "is not executable: run chmod +x $WORK/agent-not-x" --agent "$WORK/agent-not-x"
code_refused "--code with an --agent that does not exist: refused, naming it" \
  "agent $WORK/no-such-agent does not exist" --agent "$WORK/no-such-agent"
CARGS[1]=qdc1-bad
code_refused "a code the agent refuses: refused" "not an installation code"
new_root code-other
run "${ARGS[@]}" --certificate "$WORK/certificate.pem"
code_args
cp "$ROOT/etc/government-data/agent.toml" "$WORK/toml.old"
run "${CARGS[@]}"
check "--code on another installation's server: refused (2), agent.toml kept" bash -c \
  "test $rc = 2 && grep -q 'reinstall this server' '$WORK/out' && cmp -s '$WORK/toml.old' '$ROOT/etc/government-data/agent.toml'"

# --- the enrolment token (decision 0035) ----------------------------------------------

printf 'QDT-GOOD-0000-0000-0000-0000\n' >"$WORK/the.token"
printf 'QDT-BAD0-0000-0000-0000-0000\n' >"$WORK/bad.token"
token_args() { # the token's arguments for this ROOT
  TARGS=(--token-file "$WORK/the.token" --enrol-url https://enrol.example --index-key "$WORK/real-key.pem"
    --machine-name app.internal --agent "$FAKES/government-data-agent"
    --signing-helper "$FAKES/aws_signing_helper" --root "$ROOT")
}
new_root token && token_args
run "${TARGS[@]}"
check "--token-file: the service's code and certificate, installed with no exit 10 (0)" bash -c \
  "test $rc = 0 && grep -q 'code redeem --token-file $WORK/the.token --enrol-url https://enrol.example' '$WORK/log' &&
   grep -q 'enrol --installation qd-01jdxk5v2r8m3f9q7w4t6y0bnc --token-file $WORK/the.token --enrol-url https://enrol.example' '$WORK/log'"
check "--token-file: the code kept, 0644, not the token" bash -c \
  "test \"\$(cat '$ROOT/etc/government-data/enrolment/code')\" = qdc1-good &&
   test \$(stat -c %a '$ROOT/etc/government-data/enrolment/code') = 644 &&
   ! grep -rq QDT-GOOD '$ROOT/etc/government-data'"
check "--token-file: agent.toml has the code's installation" \
  grep -qx 'installation = "qd-01jdxk5v2r8m3f9q7w4t6y0bnc"' "$ROOT/etc/government-data/agent.toml"
: >"$WORK/log"
run --index-key "$WORK/real-key.pem" --machine-name app.internal --agent "$FAKES/government-data-agent" \
  --signing-helper "$FAKES/aws_signing_helper" --root "$ROOT"
check "run again with neither code nor token: the kept code, no service asked (0)" bash -c \
  "test $rc = 0 && grep -q 'code show qdc1-good' '$WORK/log' && ! grep -q 'redeem\\|--token-file' '$WORK/log'"
: >"$WORK/log"
run "${TARGS[@]}"
check "run again with the token: the kept code and certificate, the token not used again (0)" bash -c \
  "test $rc = 0 && ! grep -q 'redeem\\|enrol --installation' '$WORK/log'"
new_root token-inline && token_args
TARGS[0]=--token TARGS[1]=QDT-GOOD-0000-0000-0000-0000
run "${TARGS[@]}"
check "--token inline: installed (0), the token's temporary file gone" bash -c \
  "test $rc = 0 && f=\$(sed -n 's/.*code redeem --token-file \\([^ ]*\\).*/\\1/p' '$WORK/log' | head -n1) &&
   test -n \"\$f\" && ! test -e \"\$f\""
token_refused() { # token_refused NAME TEXT ARGS...: exit 2 saying TEXT, nothing laid out
  new_root token-refused && token_args
  run "${@:3}"
  check "$1" bash -c "test $rc = 2 && grep -q -- '$2' '$WORK/out' && ! test -e '$ROOT/etc/government-data'"
}
token_refused "--token-file with --code: refused" "two ways to enrol" "${TARGS[@]}" --code qdc1-good
token_refused "--token and --token-file: refused" "give one" "${TARGS[@]}" --token QDT-GOOD-0000-0000-0000-0000
token_refused "--token-file with no enrolment service: refused" "give --enrol-url" "${TARGS[@]:0:2}" "${TARGS[@]:4}"
token_refused "a token that does not check: refused before asking the service" "copy it again" \
  --token-file "$WORK/bad.token" "${TARGS[@]:2}"
token_refused "--token-file that does not exist: refused" "does not exist" --token-file "$WORK/nope" "${TARGS[@]:2}"
new_root token-enrol-fails && token_args
QD_TEST_ENROL_FAIL=1 run "${TARGS[@]}"
check "the service gives no certificate: stops (1) naming it, the code kept for a run again" bash -c \
  "test $rc != 0 && test $rc != 10 && grep -q 'gave no certificate' '$WORK/out' &&
   test -s '$ROOT/etc/government-data/enrolment/code'"

# --- the generic release origin (decision 0033) ---------------------------------------

# The agent built from this tree reads agent.toml when it is there
# (cargo build --bin government-data-agent); else the fake accepts it.
REAL_AGENT="$HERE/../target/debug/government-data-agent"
[[ -x "$REAL_AGENT" ]] || REAL_AGENT=
echo "s3cret-registry-password" >"$WORK/registry-password"
printf 'access_key_id = "AKTEST"\nsecret_access_key = "s3cret-key"\n' >"$WORK/access-key"
generic_args() { # GARGS: an https origin, anonymous, a registry with a login
  GARGS=(--installation inst-0001 --origin-url https://releases.example.org/qd --origin-auth none
    --registry registry.example.org:5000/qd --registry-auth basic --registry-username puller
    --registry-password-file "$WORK/registry-password" --origin-ca-file "$WORK/web.crt"
    --index-key "$WORK/index-key.pem" --domain quality.example --machine-name app.internal
    --agent "$FAKES/government-data-agent" --root "$ROOT")
}
generic_refused() { # generic_refused NAME TEXT ARGS...: exit 2 saying TEXT, nothing laid out
  run "${GARGS[@]}" "${@:3}"
  check "$1" bash -c "test $rc = 2 && grep -q -- '$2' '$WORK/out' && ! test -e '$ROOT/etc/government-data'"
}
new_root generic-refused && generic_args
generic_refused "--origin-url with --bucket: refused" "name the origin twice" --bucket releases
generic_refused "--origin-url without --origin-auth: refused" "needs --origin-auth" \
  --origin-url https://r.example/qd --origin-auth ""
generic_refused "an https origin read with an access key: refused" "mtls or none" --origin-auth access-key
generic_refused "an origin url of another scheme: refused" "s3://BUCKET" --origin-url ftp://r.example/qd
generic_refused "an ARN with an origin not read by Roles Anywhere: refused" "roles-anywhere only" \
  --role-arn arn:aws:iam::1:role/r
generic_refused "--signing-helper with an origin not read by Roles Anywhere: refused" "roles-anywhere only" \
  --signing-helper "$FAKES/aws_signing_helper"
generic_refused "--registry-auth basic without its password file: refused" "needs --registry-username" \
  --registry-password-file ""
generic_refused "--origin-auth access-key without its file: refused" "needs --access-key-file" \
  --origin-url s3://releases/qd --origin-auth access-key
generic_refused "a registry holding a quote: refused" "quote" --registry 'r.example/"x'
run "${ARGS[@]}" --registry registry.example.org
check "--registry without --origin-url: refused (2)" bash -c "test $rc = 2 && grep -q 'goes with --origin-url' '$WORK/out'"

new_root generic && generic_args
toml="$ROOT/etc/government-data/agent.toml"
QD_TEST_REAL_AGENT="$REAL_AGENT" run "${GARGS[@]}" --certificate "$WORK/certificate.pem"
check "an https origin and a generic registry: installed (0)" test "$rc" = 0
check "  agent.toml's [origin] names them, no [aws], no secret" bash -c \
  "grep -qx 'url = \"https://releases.example.org/qd\"' '$toml' && grep -qx 'auth = \"none\"' '$toml' &&
   grep -qx 'registry = \"registry.example.org:5000/qd\"' '$toml' && grep -qx 'registry_auth = \"basic\"' '$toml' &&
   grep -qx 'registry_username = \"puller\"' '$toml' && grep -qx \"ca_file = \\\"$ROOT/etc/government-data/origin/ca.pem\\\"\" '$toml' &&
   ! grep -q '^\[aws\]' '$toml' && ! grep -q '^region' '$toml' && ! grep -q s3cret '$toml'"
check "  the registry's password 0600 in origin/, the CA beside it" bash -c \
  "test \$(stat -c %a '$ROOT/etc/government-data/origin/registry-password') = 600 &&
   grep -qx s3cret-registry-password '$ROOT/etc/government-data/origin/registry-password' &&
   test \$(stat -c %a '$ROOT/etc/government-data/origin') = 700 && cmp -s '$WORK/web.crt' '$ROOT/etc/government-data/origin/ca.pem'"
check "  no aws_signing_helper installed" bash -c "! test -e '$ROOT/usr/local/bin/aws_signing_helper'"
check "  the agent read agent.toml" grep -q "agent --root $ROOT config" "$WORK/log"
check "  no secret in install.sh's output" bash -c "! grep -q s3cret '$WORK/out'"
if [[ -n "$REAL_AGENT" ]]; then
  check "  the real agent reads that agent.toml" "$REAL_AGENT" --root "$ROOT" config
fi
cp "$toml" "$WORK/toml.generic"
QD_TEST_CONFIG_RC=1 run "${GARGS[@]}" --registry other.example.org/qd
check "agent.toml the agent refuses: refused (2), the one there kept" bash -c \
  "test $rc = 2 && grep -q 'refuses the agent.toml' '$WORK/out' && cmp -s '$WORK/toml.generic' '$toml'"

new_root generic-s3 && generic_args
toml="$ROOT/etc/government-data/agent.toml"
run "${GARGS[@]}" --origin-url s3://releases/government-data/stable --origin-auth roles-anywhere --region eu-west-1 \
  --registry "" --registry-auth "" --registry-username "" --registry-password-file "" --origin-ca-file "" \
  --trust-anchor-arn arn:aws:rolesanywhere:eu-west-1:210987654321:trust-anchor/a \
  --profile-arn arn:aws:rolesanywhere:eu-west-1:210987654321:profile/p \
  --role-arn arn:aws:iam::210987654321:role/qd-installation \
  --signing-helper "$FAKES/aws_signing_helper" --certificate "$WORK/certificate.pem"
check "an s3 origin under a prefix, Roles Anywhere, the account's ECR: installed (0)" test "$rc" = 0
check "  [origin] with its [origin.roles_anywhere], aws_signing_helper installed" bash -c \
  "grep -qx 'url = \"s3://releases/government-data/stable\"' '$toml' && grep -qx 'region = \"eu-west-1\"' '$toml' &&
   grep -qx '\[origin.roles_anywhere\]' '$toml' && grep -qx 'role_arn = \"arn:aws:iam::210987654321:role/qd-installation\"' '$toml' &&
   ! grep -q '^registry' '$toml' && test -x '$ROOT/usr/local/bin/aws_signing_helper'"
if [[ -n "$REAL_AGENT" ]]; then
  check "  the real agent reads that agent.toml" "$REAL_AGENT" --root "$ROOT" config
fi

# A server whose origin moved (decision 0032) keeps the agent's origin,
# whichever form, over the options of a run again.
new_root moved
toml="$ROOT/etc/government-data/agent.toml"
run "${ARGS[@]}" --certificate "$WORK/certificate.pem"
generic_args
moved_origin='[origin]
url = "https://moved.example.org/qd"
auth = "mtls"
registry = "registry.moved.example:5000/qd"
registry_auth = "mtls"'
awk -v o="$moved_origin" '/^\[aws\]/ { print o; skip = 1; next } /^\[/ { skip = 0 } !skip' "$toml" >"$WORK/toml.moved"
cp "$WORK/toml.moved" "$toml"
echo '{ "moved": { "to": "x" } }' >"$ROOT/etc/government-data/origin/state.json" 2>/dev/null ||
  { mkdir -p "$ROOT/etc/government-data/origin" && echo '{ "moved": { "to": "x" } }' >"$ROOT/etc/government-data/origin/state.json"; }
run "${ARGS[@]}"
check "a moved origin: run again with the [aws] options, the agent's [origin] kept (0)" bash -c \
  "test $rc = 0 && grep -q 'origin moved since the install' '$WORK/out' &&
   grep -qx 'url = \"https://moved.example.org/qd\"' '$toml' && grep -qx 'registry_auth = \"mtls\"' '$toml' &&
   ! grep -q '^\[aws\]' '$toml' && grep -qx 'url = \"https://app.internal/api\"' '$toml'"
run "${GARGS[@]}" --registry other.example.org/qd
check "  and with other --origin-url options too: kept, its secret files untouched" bash -c \
  "test $rc = 0 && grep -qx 'url = \"https://moved.example.org/qd\"' '$toml' &&
   ! grep -q other.example.org '$toml' && ! test -e '$ROOT/etc/government-data/origin/registry-password'"

exit "$FAILED"
