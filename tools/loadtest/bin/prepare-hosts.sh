#!/usr/bin/env bash
# prepare-hosts.sh: after `terraform apply` in terraform/install. Writes ssh/config and
# public_ips.json from the outputs, waits for cloud-init, makes sure the lake machines can format
# their one data disk (xfsprogs; the disk is left blank) and installs Docker on every machine with
# sdk's packaging/docker-apt.sh.
set -euo pipefail
. "$(dirname "$0")/env.sh"
(cd $S/tf/install && terraform output -json public_ips) > $S/public_ips.json
{ echo "Host *"; echo "  User ubuntu"; echo "  IdentityFile $S/ssh/id_ed25519"; echo "  IdentitiesOnly yes"
  echo "  StrictHostKeyChecking accept-new"; echo "  UserKnownHostsFile $S/ssh/known_hosts"; echo "  ServerAliveInterval 30"
  jq -r 'to_entries[]|"Host \(.key)\n  HostName \(.value)"' $S/public_ips.json; } > $S/ssh/config
hosts=$(jq -r 'keys[]' $S/public_ips.json)
for h in $hosts; do s -o ConnectTimeout=20 $h 'cloud-init status --wait >/dev/null; echo "$(hostname) $(nproc) vCPU"'; done
# A lake machine's one data disk stays blank: on the lake and its replica the join names it and
# qd-node puts it under DRBD (core decision 0109: DRBD 9 from the installation's kit, XFS on the
# device); a pool machine's join (QD_JOIN_LAKE_DRIVES=xfs) formats it as the pool's drive (core
# decision 0110). Never partition, RAID or mount it here. Only xfsprogs.
for h in $hosts; do
  case $h in lake-*) s $h 'set -e; command -v mkfs.xfs >/dev/null && exit 0; sudo apt-get -qq update >/dev/null
    sudo DEBIAN_FRONTEND=noninteractive apt-get -qq install -y xfsprogs >/dev/null' ;; esac
done
for h in $hosts; do scpq "$G/sdk/packaging/docker-apt.sh" $h:/tmp/docker-apt.sh; done
for h in $hosts; do s $h 'sudo bash -c ". /tmp/docker-apt.sh; read -r id version codename < <(docker_apt_distro /etc/os-release); docker_apt_repository \$id \$codename; read -ra p < <(docker_apt_packages \$id \$version \$codename); docker_apt_install \${p[@]}; systemctl enable --now docker; usermod -aG docker ubuntu" >/tmp/docker-install.log 2>&1; echo "$(hostname) $(docker --version 2>/dev/null)"' & done; wait
# Test mail: Mailpit on the master (SMTP on the private address, UI on the master's loopback).
s qd-master "docker run -d --name loadtest-mailpit --restart unless-stopped -p $MASTER_IP:1025:1025 -p 127.0.0.1:8025:8025 axllent/mailpit:v1.27 >/dev/null 2>&1 || true"
