#!/usr/bin/env bash
# Drives the dev platform on the master guest from this computer. The code
# stays here: every command that needs it syncs the checkouts first (rsync,
# one way, to ~/src on the guest), then runs tools/dev/platform.sh there.
#
#   infra/dev-vm/dev.sh up                   # wait for the guest, sync, build the agent's examples, platform up
#   infra/dev-vm/dev.sh reload MODULE [ARGS] # sync, then platform reload (after a change here)
#   infra/dev-vm/dev.sh sync                 # the checkouts to the guest only
#   infra/dev-vm/dev.sh tunnel               # https://localhost here -> the guest's Traefik (keep it open)
#   infra/dev-vm/dev.sh admin EMAIL          # the first administrator: prints a one-time link
#   infra/dev-vm/dev.sh status | logs MODULE|core|lake [ARGS] | down [--purge]
#   infra/dev-vm/dev.sh ssh [COMMAND]
#
# QD_DEV_CORE_IMAGE: the core commit whose CI images to run (default: the
# newest commit of core's main whose two images CI still keeps, a week).
# The sdk checkout is the agent the platform runs: keep it on the branch
# the modules' checkouts are written against (local-dev).
# QD_DEV_PORT: the web's port, the same on the guest and on the tunnel
# (443, and 80 beside it). Binding them here as a user needs
# net.ipv4.ip_unprivileged_port_start=80 on this computer; another port
# (not 8443: observability's gate holds it) needs nothing.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="${QD_DEV_SOURCES:-$(cd "$HERE/../../.." && pwd)}"
PORT="${QD_DEV_PORT:-443}"
URL="https://localhost$([ "$PORT" = 443 ] || echo ":$PORT")"
HOST=qd-master
SSH=(ssh -F "$HERE/.ssh/config")
# The checkouts platform.sh reads beside the sdk.
REPOS=(sdk docs grafana orchestrator rustfs trino superset)

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }
remote() { "${SSH[@]}" "$HOST" "export QD_DEV_PORT=$PORT; . ~/.cargo/env 2>/dev/null; $*"; }

[ -f "$HERE/.ssh/config" ] || die "no .ssh/config: terraform apply in $HERE first"

wait_ready() {
  local i
  for i in $(seq 60); do
    "${SSH[@]}" -o ConnectTimeout=5 "$HOST" true 2>/dev/null && break
    [ "$i" = 60 ] && die "$HOST does not answer on SSH"
    sleep 5
  done
  say "waiting for cloud-init on $HOST"
  "${SSH[@]}" "$HOST" 'cloud-init status --wait >/dev/null; test -f /var/lib/qd-dev/provisioned' ||
    die "provisioning failed on $HOST: dev.sh ssh sudo tail -50 /var/log/cloud-init-output.log"
}

sync() {
  local repo
  "${SSH[@]}" "$HOST" mkdir -p src
  for repo in "${REPOS[@]}"; do
    [ -d "$SRC/$repo/.git" ] || die "no checkout $SRC/$repo"
    rsync -az --delete -e "${SSH[*]}" \
      --exclude /target/ --exclude node_modules/ --exclude .terraform/ --exclude '*.tfstate*' \
      --exclude /infra/dev-vm/.ssh/ \
      "$SRC/$repo/" "$HOST:src/$repo/"
  done
  say "synced: ${REPOS[*]}"
}

core_image() {
  [ -n "${QD_DEV_CORE_IMAGE:-}" ] && { echo "$QD_DEV_CORE_IMAGE"; return; }
  # A commit with both images: CI builds only the ones its change touches.
  gh api 'repos/government-data/core/actions/artifacts?per_page=100' --jq '
    [.artifacts[] | select(.expired == false and (.name == "image-api" or .name == "image-web")
      and (.workflow_run.head_branch | test("^(main$|gh-readonly-queue/main/)")))]
    | group_by(.workflow_run.head_sha) | map(select(length == 2)) | sort_by(.[0].created_at)
    | last | .[0].workflow_run.head_sha // empty'
}

cmd_up() {
  local core
  wait_ready
  sync
  say "building the agent's examples on $HOST"
  remote 'cd ~/src/sdk && nice -n 10 cargo build -q -j "$(nproc)" -p agent --example module_offline --example update_offline'
  core="$(core_image)"
  [ -n "$core" ] || die "no core CI images kept: set QD_DEV_CORE_IMAGE"
  say "core images of $core"
  # The token goes on stdin, never on a command line.
  gh auth token | remote "read -r GH_TOKEN; export GH_TOKEN; cd ~/src/sdk && tools/dev/platform.sh up --core-image $core"
  say "web: dev.sh tunnel, then $URL"
}

case "${1:-}" in
  up) cmd_up ;;
  sync) sync ;;
  reload) shift; sync; remote "cd ~/src/sdk && tools/dev/platform.sh reload $(printf '%q ' "$@")" ;;
  status | logs | down) remote "cd ~/src/sdk && tools/dev/platform.sh $(printf '%q ' "$@")" ;;
  admin) [ -n "${2:-}" ] || die "dev.sh admin EMAIL"
    remote "docker exec qd-dev-core-api /usr/local/bin/server admin-access --email $(printf '%q' "$2")" ;;
  tunnel)
    fwd=(-L "$PORT:127.0.0.1:$PORT")
    [ "$PORT" = 443 ] && fwd+=(-L 80:127.0.0.1:80)
    say "$URL (Ctrl-C closes it)"
    exec "${SSH[@]}" -N -o ExitOnForwardFailure=yes "${fwd[@]}" "$HOST" ;;
  ssh) shift; exec "${SSH[@]}" "$HOST" "$@" ;;
  *) sed -n '2,17p' "$0"; exit 2 ;;
esac
