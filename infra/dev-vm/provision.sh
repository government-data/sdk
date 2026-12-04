#!/usr/bin/env bash
# Run once by cloud-init, as root, on each guest's first boot: Docker from
# Docker's own repository at the versions packaging/docker-apt.sh pins (the
# same functions install.sh --install-docker runs), the ubuntu user in the
# docker group, and Rust (rustup, stable) for it. Ends with a marker that
# dev.sh waits for.
set -euo pipefail

# shellcheck source=../../packaging/docker-apt.sh
. /opt/qd-dev/docker-apt.sh
read -r id version codename < <(docker_apt_distro /etc/os-release)
docker_apt_repository "$id" "$codename"
read -ra packages < <(docker_apt_packages "$id" "$version" "$codename")
docker_apt_install "${packages[@]}"
# BuildKit for the dev platform's image builds (RUN --mount): not in the
# installer's pinned set, which only runs images.
docker_apt_install docker-buildx-plugin
systemctl enable --now docker
usermod -aG docker ubuntu

# Node.js (the newest 22.x, its checksum checked) and pnpm through corepack:
# the platform builds orchestrator's web on the machine (Ubuntu's own Node
# is 18, too old).
node_dist=https://nodejs.org/dist/latest-v22.x
node_tar="$(curl -fsSL "$node_dist/SHASUMS256.txt" | awk '/linux-x64\.tar\.xz$/ { print $2 }')"
curl -fsSL -o "/tmp/$node_tar" "$node_dist/$node_tar"
(cd /tmp && curl -fsSL "$node_dist/SHASUMS256.txt" | grep " $node_tar\$" | sha256sum -c -)
tar -xJf "/tmp/$node_tar" -C /usr/local --strip-components=1 --exclude CHANGELOG.md --exclude README.md --exclude LICENSE
rm -f "/tmp/$node_tar"
corepack enable --install-directory /usr/local/bin
COREPACK_ENABLE_DOWNLOAD_PROMPT=0 sudo -u ubuntu -H corepack install -g pnpm@10.33.2

sudo -u ubuntu -H sh -c 'curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable'

install -d -m 0755 /var/lib/qd-dev
date -u +%FT%TZ >/var/lib/qd-dev/provisioned
