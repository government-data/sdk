#!/usr/bin/env bash
# A test Active Directory (Samba AD DC) for the core's LDAP sign-in.
#
#   directory.sh up       build if needed, start (first start provisions + seeds)
#   directory.sh status   container state and what the core needs
#   directory.sh ca       path of the directory's CA certificate (copied out)
#   directory.sh tool ... run samba-tool in the container
#   directory.sh down     stop it (keeps the domain)
#   directory.sh purge    remove the container and its volume (keeps the passwords)
#
# Listens on QD_DEV_DIRECTORY_IP (default 10.80.0.1, the VMs' host; the
# libvirt network must exist) and on 127.0.0.1, ports 389 and 636.
# Passwords in ~/.local/state/qd-dev/directory/secrets (0600), never printed.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
NAME=qd-dev-directory
IMAGE=qd-dev/directory:local
VOLUME=qd-dev-directory-data
IP=${QD_DEV_DIRECTORY_IP:-10.80.0.1}
STATE=${XDG_STATE_HOME:-$HOME/.local/state}/qd-dev/directory
SECRETS=$STATE/secrets
REALM=CONFIAR.TEST
BASE=DC=confiar,DC=test

die() { echo "directory: $*" >&2; exit 1; }

password() { # complex enough for AD's default policy
  printf 'Qd-%s-7a' "$(openssl rand -hex 12)"
}

secrets() {
  mkdir -p "$SECRETS"
  chmod 700 "$STATE" "$SECRETS"
  local f
  for f in admin-password service-password user-password; do
    if [[ ! -s $SECRETS/$f ]]; then
      (umask 077 && password >"$SECRETS/$f")
    fi
  done
}

build() {
  docker build -q -t "$IMAGE" "$HERE" >/dev/null
}

up() {
  if docker container inspect "$NAME" >/dev/null 2>&1; then
    docker start "$NAME" >/dev/null
  else
    ip -o addr show | grep -q " $IP/" ||
      die "no interface has $IP (bring the VMs' network up, or set QD_DEV_DIRECTORY_IP)"
    secrets
    docker image inspect "$IMAGE" >/dev/null 2>&1 || build
    local publish=(-p "$IP:389:389" -p "$IP:636:636")
    [[ $IP != 127.0.0.1 ]] && publish+=(-p 127.0.0.1:389:389 -p 127.0.0.1:636:636)
    docker run -d --name "$NAME" \
      --hostname dc1.confiar.test \
      --cap-add SYS_ADMIN \
      --restart unless-stopped \
      -e QD_DIRECTORY_REALM="$REALM" \
      -e QD_DIRECTORY_SANS="DNS:dc1.confiar.test,IP:$IP,IP:10.80.0.1,IP:127.0.0.1" \
      -v "$VOLUME:/var/lib/samba" \
      -v "$SECRETS:/run/qd-directory:ro" \
      "${publish[@]}" "$IMAGE" >/dev/null
  fi
  local i
  for i in $(seq 1 180); do
    if docker logs "$NAME" 2>&1 | grep -q '^directory: ready'; then
      sleep 3
      ca >/dev/null
      echo "directory: up on ldaps://$IP:636 and ldap://$IP:389 (StartTLS)"
      return 0
    fi
    [[ $(docker inspect -f '{{.State.Running}}' "$NAME") == true ]] ||
      { docker logs --tail 30 "$NAME" >&2; die "the container stopped"; }
    sleep 2
  done
  docker logs --tail 30 "$NAME" >&2
  die "not ready after 6 minutes"
}

ca() {
  docker cp -q "$NAME:/var/lib/samba/private/tls-qd/ca.crt" "$STATE/ca.crt"
  echo "$STATE/ca.crt"
}

status() {
  docker ps -a --filter "name=^$NAME\$" --format '{{.Names}}  {{.Status}}  {{.Ports}}'
  cat <<EOF
LDAP_URL=ldaps://$IP:636        (or ldap://$IP:389 with LDAP_STARTTLS=true)
LDAP_CA_CERT=$STATE/ca.crt
LDAP_BIND_DN=CN=svc-qd,OU=Servicios,OU=GovernmentData,$BASE
LDAP_BIND_PASSWORD=<$SECRETS/service-password>
LDAP_BASE_DN=OU=GovernmentData,$BASE
LDAP_ADMIN_GROUPS=CN=QD-Admins,OU=Grupos,OU=GovernmentData,$BASE
people's password: <$SECRETS/user-password>
EOF
}

case ${1:-} in
  up) up ;;
  build) build ;;
  status) status ;;
  ca) ca ;;
  tool) shift; docker exec "$NAME" samba-tool "$@" ;;
  down) docker stop "$NAME" >/dev/null ;;
  purge)
    docker rm -f "$NAME" >/dev/null 2>&1 || true
    docker volume rm "$VOLUME" >/dev/null 2>&1 || true
    rm -f "$STATE/ca.crt"
    ;;
  *) sed -n '2,13p' "$0"; exit 2 ;;
esac
