#!/usr/bin/env bash
# The release path on the three guests against Floci (decision 0023): a
# version made from the checkouts and published in Floci on this computer
# (platform.sh floci-publish, Floci reached by the guests at the network's
# .1), the master installed by the real install.sh, then the lake and the
# worker joined. The agent runs in the development mode (QD_DEV_AWS_ENDPOINT,
# no Roles Anywhere), also as its service (a drop-in). Needs `terraform
# apply` with floci_registry set, and this computer's firewall letting the
# guests reach Floci's port.
#
#   infra/dev-vm/release.sh publish [VERSION]   # make and publish a version in Floci
#   infra/dev-vm/release.sh withdraw VERSION [REASON] [--purge]   # withdraw it from Floci's index
#   infra/dev-vm/release.sh support VERSION YYYY-MM-DD|none       # its last supported day
#   infra/dev-vm/release.sh publish-second [--same-key] [VERSION] # a published version at a second
#                                               # Floci origin (bucket qd-dev-releases-2, its own key)
#   infra/dev-vm/release.sh move [--same-key] [--cancel]          # the move to it announced in the
#                                               # first origin's index (decision 0032), or taken back
#   infra/dev-vm/release.sh agent               # sync the sdk to the master, build the agent there
#                                               # (QD_DEV_AGENT_BUILD=TAG names the build); the next
#                                               # publish ships it, the agents update themselves
#   infra/dev-vm/release.sh master [--https|--mtls] [VERSION]   # install.sh on the master (the
#                                               # enrolment signed here); --https/--mtls: from the
#                                               # https origin below instead of Floci (decision 0033)
#                                               # QD_DEV_MASTER_ARGS: more install.sh options
#                                               # (--restore-from qd-install/kit.toml, copied there first)
#   infra/dev-vm/release.sh https-up            # an origin over HTTPS (nginx) and a TLS registry
#                                               # (registry:2) on the gateway, beside Floci; their
#                                               # CA trusted by the guests' Docker (certs.d)
#   infra/dev-vm/release.sh https-publish [VERSION]   # a version Floci has, published there too
#   infra/dev-vm/release.sh https-move [--mtls] [--cancel]   # the move from Floci to it announced
#   infra/dev-vm/release.sh status
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SDK="$(cd "$HERE/../.." && pwd)"
SSH=(ssh -F "$HERE/.ssh/config")
DEV="${QD_DEV_HOME:-$HOME/.local/state/qd-dev}"
FD="$DEV/floci"
MASTER=qd-master
DOMAIN="$(cd "$HERE" && terraform output -raw app_domain 2>/dev/null || echo qd.test)"
GATEWAY=10.80.0.1
# Floci on port 80: its registry is then named without a port, as the core
# requires of a registry host.
export QD_DEV_FLOCI_PORT="${QD_DEV_FLOCI_PORT:-80}"
ENDPOINT="http://$GATEWAY$([ "$QD_DEV_FLOCI_PORT" = 80 ] || echo ":$QD_DEV_FLOCI_PORT")"
QSDK="${QD_DEV_QSDK:-$SDK/target/debug/qsdk}"

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }
on() { local h=$1; shift; "${SSH[@]}" "$h" "$@"; }
floci_env() {
  export QD_DEV_AWS_ENDPOINT="http://127.0.0.1:$QD_DEV_FLOCI_PORT" AWS_ACCESS_KEY_ID=test \
    AWS_SECRET_ACCESS_KEY=test AWS_DEFAULT_REGION=us-east-1 AWS_PAGER="" \
    AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null
}
newest() { aws --endpoint-url "http://127.0.0.1:$QD_DEV_FLOCI_PORT" s3 cp s3://qd-dev-releases/index/stable.json - 2>/dev/null |
  jq -r '.versions[]? | select(.withdrawn == null) | .version' | sort -V | tail -1; }

cmd_publish() {
  QD_DEV_FLOCI_BIND="$GATEWAY" "$SDK/tools/dev/platform.sh" floci-publish "$@"
}

# A withdrawn version is never offered again nor published again (decision
# 0029); the agents on the VMs see it at their next index check (hourly, or
# `qd update` / `qd check`).
cmd_withdraw() {
  "$SDK/tools/dev/platform.sh" floci-withdraw "$@"
}

cmd_support() {
  "$SDK/tools/dev/platform.sh" floci-support "$@"
}

# A second release origin and the move to it (decision 0032): the agents
# probe it and switch at their next index check (hourly, or `qd check` /
# `qd update` on the master); `qd origin show|revert` there.
cmd_publish_second() {
  "$SDK/tools/dev/platform.sh" floci-publish-second "$@"
}

cmd_move() {
  "$SDK/tools/dev/platform.sh" floci-move "$@"
}

# The https origin (decision 0033) on the gateway, where the guests reach it.
https_env() { export QD_DEV_FLOCI_BIND="$GATEWAY" QD_DEV_HTTPS_HOST="$GATEWAY"; }

cmd_https_up() {
  https_env
  "$SDK/tools/dev/platform.sh" https-origin-up
  # Every guest's Docker trusts the registry's CA (joined machines pull the
  # images their roles run through qd-node, which writes no certs.d).
  local reg="$GATEWAY:${QD_DEV_HTTPS_REGISTRY_PORT:-5443}" h
  for h in qd-master lake-1 trino-worker; do
    on "$h" "sudo mkdir -p /etc/docker/certs.d/$reg && sudo tee /etc/docker/certs.d/$reg/ca.crt >/dev/null" \
      <"$FD/https/ca.pem" || say "warning: $h: the registry's CA not written"
  done
}

cmd_https_publish() {
  https_env
  "$SDK/tools/dev/platform.sh" https-origin-publish "$@"
}

cmd_https_move() {
  https_env
  "$SDK/tools/dev/platform.sh" https-origin-move "$@"
}

cmd_agent() {
  on "$MASTER" mkdir -p src
  # By content, without the files' times: a changed file gets a new time
  # there, so cargo builds it again (with the times kept, an older checkout
  # would look built).
  rsync -rlpz --checksum --delete -e "${SSH[*]}" --exclude /target/ --exclude node_modules/ --exclude .terraform/ \
    --exclude '*.tfstate*' --exclude /infra/dev-vm/.ssh/ --exclude .claude/ "$SDK/" "$MASTER:src/sdk/"
  # QD_BUILD names the build in its version line (`qd version`), so two
  # builds of one version are told apart.
  on "$MASTER" ". ~/.cargo/env && cd src/sdk && \
QD_BUILD='${QD_DEV_AGENT_BUILD:-}' nice cargo build -q -j \"\$(nproc)\" -p agent --bin government-data-agent && \
mkdir -p target/qd-agent && strip -o target/qd-agent/government-data-agent target/debug/government-data-agent && \
target/qd-agent/government-data-agent version"
  # The agent a published version ships (floci_release.sh's [agent]).
  mkdir -p "$FD/agent/x86_64"
  scp -q -F "$HERE/.ssh/config" "$MASTER:src/sdk/target/qd-agent/government-data-agent" "$FD/agent/x86_64/government-data-agent"
  say "agent built on $MASTER: $FD/agent/x86_64/government-data-agent ships with the next publish"
}

cmd_master() {
  local https=""
  case "${1:-}" in --https | --mtls) https=$1; shift ;; esac
  if [ -n "$https" ]; then cmd_master_https "$https" "$@"; return; fi
  local version="${1:-}" out="$FD/vm" code rc
  floci_env
  [ -n "$version" ] || version="$(newest)"
  [ -n "$version" ] || die "no version in Floci's index: release.sh publish first"
  [ -x "$QSDK" ] || die "no qsdk at $QSDK"
  mkdir -p "$out"
  jq -n --rawfile k "$FD/index-key.pem" '{
    releases_bucket: {value: "qd-dev-releases"},
    trust_anchor_arn: {value: "arn:aws:rolesanywhere:us-east-1:000000000000:trust-anchor/qd-dev"},
    profile_arn: {value: "arn:aws:rolesanywhere:us-east-1:000000000000:profile/qd-dev"},
    installation_role_arn: {value: "arn:aws:iam::000000000000:role/government-data-installation"},
    index_public_key_pem: {value: $k}}' >"$out/outputs.json"
  [ -s "$out/code" ] || "$QSDK" new-installation --domain "$DOMAIN" --entity "${QD_DEV_ENTITY:-qd-dev}" --outputs "$out/outputs.json" >"$out/code" ||
    die "qsdk new-installation failed"
  code="$(cat "$out/code")"
  # Never run in the development mode (no Roles Anywhere): a stub, pinned by its own hash.
  printf '#!/bin/sh\necho "development mode: no Roles Anywhere" >&2\nexit 1\n' >"$out/aws_signing_helper"
  on "$MASTER" mkdir -p qd-install
  scp -q -F "$HERE/.ssh/config" "$FD/index-key.pem" "$out/aws_signing_helper" "$MASTER:qd-install/"
  # The agent's service in the development mode too: every AWS call to Floci.
  on "$MASTER" "sudo mkdir -p /etc/systemd/system/government-data-agent.service.d && sudo tee /etc/systemd/system/government-data-agent.service.d/floci.conf >/dev/null" <<EOF
[Service]
Environment=QD_DEV_AWS_ENDPOINT=$ENDPOINT AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test AWS_DEFAULT_REGION=us-east-1
EOF
  local run="chmod 755 qd-install/aws_signing_helper && sudo env QD_DEV_AWS_ENDPOINT=$ENDPOINT \
AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test AWS_DEFAULT_REGION=us-east-1 \
QD_SIGNING_HELPER_SHA256=\$(sha256sum qd-install/aws_signing_helper | cut -d' ' -f1) \
src/sdk/packaging/install.sh --code '$code' --index-key qd-install/index-key.pem --machine-name $MASTER \
--agent src/sdk/target/qd-agent/government-data-agent --signing-helper qd-install/aws_signing_helper \
--version $version --address ${QD_DEV_MASTER_ADDRESS:-10.80.0.10}${QD_DEV_MASTER_ARGS:+ $QD_DEV_MASTER_ARGS}"
  rc=0; on "$MASTER" "$run" >"$out/install.log" 2>&1 || rc=$?
  tail -15 "$out/install.log"
  if [ "$rc" = 10 ]; then
    on "$MASTER" sudo cat /etc/government-data/enrolment/request.csr >"$out/request.csr"
    if [ ! -s "$FD/ca/ca.pem" ]; then
      mkdir -p "$FD/ca" && chmod 700 "$FD/ca"
      openssl req -x509 -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
        -subj "/CN=qd-dev floci CA" -addext "basicConstraints=critical,CA:TRUE" \
        -addext "keyUsage=critical,keyCertSign,cRLSign" -keyout "$FD/ca/ca.key" -out "$FD/ca/ca.pem" 2>/dev/null
    fi
    # --outputs: this version's (no enrolment table), never ~/.config/qsdk/aws.json's.
    "$QSDK" sign-enrolment --outputs "$out/outputs.json" --ca-cert "$FD/ca/ca.pem" --ca-key "$FD/ca/ca.key" --days 30 \
      --out "$out/certificate.pem" "$out/request.csr" || die "sign-enrolment failed"
    scp -q -F "$HERE/.ssh/config" "$out/certificate.pem" "$MASTER:qd-install/"
    rc=0; on "$MASTER" "$run --certificate qd-install/certificate.pem" >>"$out/install.log" 2>&1 || rc=$?
    tail -25 "$out/install.log"
  fi
  [ "$rc" = 0 ] || die "install.sh on $MASTER failed (exit $rc): $out/install.log"
  say "the master installed $version from Floci's signed index: https://$DOMAIN"
}

# The master installed from the https origin: [origin] with its URL, auth
# none or mtls (the enrolment certificate presented), the TLS registry,
# the servers' CA as ca_file. No Roles Anywhere, no Floci.
cmd_master_https() {
  local how=$1 version="${2:-}" out="$FD/vm-https" url auth=none rc
  https_env
  url="https://$GATEWAY:${QD_DEV_HTTPS_PORT:-8543}/qd"
  if [ "$how" = --mtls ]; then url="https://$GATEWAY:${QD_DEV_HTTPS_MTLS_PORT:-8544}/qd" auth=mtls; fi
  [ -n "$version" ] || version="$(curl -sf --cacert "$FD/https/ca.pem" "https://127.0.0.1:${QD_DEV_HTTPS_PORT:-8543}/qd/index/stable.json" |
    jq -r '.versions[]? | select(.withdrawn == null) | .version' | sort -V | tail -1)"
  [ -n "$version" ] || die "nothing published at the https origin: release.sh https-publish first"
  [ -x "$QSDK" ] || die "no qsdk at $QSDK"
  mkdir -p "$out"
  echo '{}' >"$out/outputs.json"
  on "$MASTER" mkdir -p qd-install
  scp -q -F "$HERE/.ssh/config" "$FD/index-key.pem" "$MASTER:qd-install/"
  scp -q -F "$HERE/.ssh/config" "$FD/https/ca.pem" "$MASTER:qd-install/https-ca.pem"
  local run="sudo src/sdk/packaging/install.sh --installation qd-dev-https --origin-url $url --origin-auth $auth \
--registry $GATEWAY:${QD_DEV_HTTPS_REGISTRY_PORT:-5443} --origin-ca-file qd-install/https-ca.pem \
--index-key qd-install/index-key.pem --domain $DOMAIN --machine-name $MASTER \
--agent src/sdk/target/qd-agent/government-data-agent --version $version --address ${QD_DEV_MASTER_ADDRESS:-10.80.0.10}"
  rc=0; on "$MASTER" "$run" >"$out/install.log" 2>&1 || rc=$?
  tail -15 "$out/install.log"
  if [ "$rc" = 10 ]; then
    on "$MASTER" sudo cat /etc/government-data/enrolment/request.csr >"$out/request.csr"
    [ -s "$FD/ca/ca.pem" ] || die "no enrolment CA at $FD/ca: release.sh https-up makes it"
    # --outputs: this version's (no enrolment table), never ~/.config/qsdk/aws.json's.
    "$QSDK" sign-enrolment --outputs "$out/outputs.json" --ca-cert "$FD/ca/ca.pem" --ca-key "$FD/ca/ca.key" --days 30 \
      --out "$out/certificate.pem" "$out/request.csr" || die "sign-enrolment failed"
    scp -q -F "$HERE/.ssh/config" "$out/certificate.pem" "$MASTER:qd-install/"
    rc=0; on "$MASTER" "$run --certificate qd-install/certificate.pem" >>"$out/install.log" 2>&1 || rc=$?
    tail -25 "$out/install.log"
  fi
  [ "$rc" = 0 ] || die "install.sh on $MASTER failed (exit $rc): $out/install.log"
  say "the master installed $version from the https origin $url: https://$DOMAIN"
}

cmd_status() {
  on "$MASTER" 'sudo qd status 2>/dev/null || sudo docker ps --format "{{.Names}} {{.Status}}"'
}

case "${1:-}" in
  publish) shift; cmd_publish "$@" ;;
  withdraw) shift; cmd_withdraw "$@" ;;
  support) shift; cmd_support "$@" ;;
  publish-second) shift; cmd_publish_second "$@" ;;
  move) shift; cmd_move "$@" ;;
  https-up) cmd_https_up ;;
  https-publish) shift; cmd_https_publish "$@" ;;
  https-move) shift; cmd_https_move "$@" ;;
  agent) cmd_agent ;;
  master) shift; cmd_master "$@" ;;
  status) cmd_status ;;
  *) sed -n '2,29p' "$0"; exit 2 ;;
esac
