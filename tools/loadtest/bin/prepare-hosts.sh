#!/usr/bin/env bash
# prepare-hosts.sh: after `terraform apply` in terraform/install. Writes ssh/config and
# public_ips.json from the outputs, waits for cloud-init, puts lake-1's data disks in a RAID 0
# under /var/lib/docker (the lake does not use them otherwise, finding #8 of 2026-12-09) and
# installs Docker on every machine with sdk's packaging/docker-apt.sh.
set -euo pipefail
. "$(dirname "$0")/env.sh"
(cd $S/tf/install && terraform output -json public_ips) > $S/public_ips.json
{ echo "Host *"; echo "  User ubuntu"; echo "  IdentityFile $S/ssh/id_ed25519"; echo "  IdentitiesOnly yes"
  echo "  StrictHostKeyChecking accept-new"; echo "  UserKnownHostsFile $S/ssh/known_hosts"; echo "  ServerAliveInterval 30"
  jq -r 'to_entries[]|"Host \(.key)\n  HostName \(.value)"' $S/public_ips.json; } > $S/ssh/config
hosts=$(jq -r 'keys[]' $S/public_ips.json)
for h in $hosts; do s -o ConnectTimeout=20 $h 'cloud-init status --wait >/dev/null; echo "$(hostname) $(nproc) vCPU"'; done
for h in $hosts; do
  case $h in lake-*) s $h 'set -e; [ -e /dev/md0 ] && exit 0; sudo apt-get -qq update >/dev/null
    sudo DEBIAN_FRONTEND=noninteractive apt-get -qq install -y mdadm >/dev/null
    d=$(lsblk -dn -o NAME,TYPE,MOUNTPOINT | awk '"'"'$2=="disk" && $3=="" {print "/dev/"$1}'"'"' | grep -v "$(findmnt -no SOURCE / | sed "s/p[0-9]*$//")")
    sudo mdadm --create /dev/md0 --level=0 --raid-devices=$(echo $d | wc -w) $d --run >/dev/null 2>&1
    sudo mkfs.ext4 -q -L lakedata /dev/md0; sudo mkdir -p /var/lib/docker
    echo "LABEL=lakedata /var/lib/docker ext4 defaults,nofail 0 2" | sudo tee -a /etc/fstab >/dev/null
    sudo mdadm --detail --scan | sudo tee -a /etc/mdadm/mdadm.conf >/dev/null; sudo update-initramfs -u >/dev/null 2>&1
    sudo mount /var/lib/docker; df -h /var/lib/docker | tail -1' ;; esac
done
for h in $hosts; do scpq "$G/sdk/packaging/docker-apt.sh" $h:/tmp/docker-apt.sh; done
for h in $hosts; do s $h 'sudo bash -c ". /tmp/docker-apt.sh; read -r id version codename < <(docker_apt_distro /etc/os-release); docker_apt_repository \$id \$codename; read -ra p < <(docker_apt_packages \$id \$version \$codename); docker_apt_install \${p[@]}; systemctl enable --now docker; usermod -aG docker ubuntu" >/tmp/docker-install.log 2>&1; echo "$(hostname) $(docker --version 2>/dev/null)"' & done; wait
# Test mail: Mailpit on the master (SMTP on the private address, UI on the master's loopback).
s qd-master "docker run -d --name loadtest-mailpit --restart unless-stopped -p $MASTER_IP:1025:1025 -p 127.0.0.1:8025:8025 axllent/mailpit:v1.27 >/dev/null 2>&1 || true"
