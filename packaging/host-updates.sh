# The host's own security updates (decision 0031): unattended-upgrades on
# Debian and Ubuntu, from the distribution's security origin only, never
# rebooting by itself, and never moving Docker (the engine, containerd, the
# Compose plugin), which the agent's Compose projects run on: those stay at
# the versions docker-apt.sh pinned (held) or the operator chose. `qd
# doctor` warns when a reboot or a security update is pending. Sourced by
# install.sh; the core's join.sh writes the same files on a joined machine.
# shellcheck shell=bash disable=SC2034 # the settings are read by who sources it

# Read after the distribution's 50unattended-upgrades and 20auto-upgrades,
# so its #clear and its values win.
HOST_UPDATES_CONF=/etc/apt/apt.conf.d/52quality-data-security-updates
HOST_UPDATES_NEEDRESTART=/etc/needrestart/conf.d/90-quality-data.conf

# host_updates_text: the apt configuration.
host_updates_text() {
  cat <<'EOF'
// Quality Data (sdk decision 0031): security updates only, applied every
// day; no automatic reboot (qd doctor says when one is needed); Docker never
// moves under the agent's services.
APT::Periodic::Update-Package-Lists "1";
APT::Periodic::Unattended-Upgrade "1";
APT::Periodic::AutocleanInterval "7";
#clear Unattended-Upgrade::Allowed-Origins;
#clear Unattended-Upgrade::Origins-Pattern;
Unattended-Upgrade::Origins-Pattern {
        "origin=Debian,codename=${distro_codename}-security,label=Debian-Security";
        "origin=Ubuntu,archive=${distro_codename}-security";
        "origin=UbuntuESM,archive=${distro_codename}-infra-security";
        "origin=UbuntuESMApps,archive=${distro_codename}-apps-security";
};
Unattended-Upgrade::Package-Blacklist {
        "docker-ce";
        "docker-ce-cli";
        "docker-ce-rootless-extras";
        "docker-buildx-plugin";
        "docker-compose-plugin";
        "containerd.io";
        "docker.io";
        "docker-compose-v2";
        "containerd";
        "runc";
};
Unattended-Upgrade::Automatic-Reboot "false";
Unattended-Upgrade::Remove-Unused-Dependencies "false";
EOF
}

# host_needrestart_text: needrestart (Ubuntu runs it after an upgrade) never
# restarts Docker, containerd or the agents by itself.
host_needrestart_text() {
  cat <<'EOF'
# Quality Data (sdk decision 0031): an upgraded library never restarts
# Docker, containerd or the agents by itself (their services would stop).
$nrconf{override_rc}{qr(^docker)} = 0;
$nrconf{override_rc}{qr(^containerd)} = 0;
$nrconf{override_rc}{qr(^quality-data-agent)} = 0;
$nrconf{override_rc}{qr(^qd-node)} = 0;
EOF
}

# host_put TEXT FILE: FILE (0644) holds TEXT; true when it changed.
host_put() (
  umask 022
  [[ -f "$2" && "$(<"$2")" == "$1" ]] && return 1
  install -d -m 0755 "${2%/*}"
  printf '%s\n' "$1" >"$2.new"
  chmod 0644 "$2.new"
  mv -f "$2.new" "$2"
)

# host_updates ROOT: unattended security updates set up under ROOT (empty:
# this server). Under a ROOT (tests) nothing is installed nor started. Not
# an apt system: said, and nothing done. Never fails the install: a
# package that cannot be installed is warned about.
host_updates() {
  local root=$1 changed=""
  if ! command -v apt-get >/dev/null || ! command -v dpkg >/dev/null; then
    echo "install: not a Debian or Ubuntu server: keep its security updates yourself (qd doctor does not check them)"
    return 0
  fi
  if [[ -z "$root" ]] && ! dpkg-query -W -f='${Status}' unattended-upgrades 2>/dev/null | grep -q 'ok installed'; then
    # The package lists may be missing or stale: read them again once.
    if ! DEBIAN_FRONTEND=noninteractive apt-get install -y -qq unattended-upgrades >/dev/null 2>&1 &&
      ! { DEBIAN_FRONTEND=noninteractive apt-get update -qq &&
        DEBIAN_FRONTEND=noninteractive apt-get install -y -qq unattended-upgrades >/dev/null; }; then
      echo "warning: could not install unattended-upgrades: this server's security updates are not automatic" >&2
      return 0
    fi
  fi
  host_put "$(host_updates_text)" "$root$HOST_UPDATES_CONF" && changed=1
  if [[ -d "$root/etc/needrestart" ]]; then
    host_put "$(host_needrestart_text)" "$root$HOST_UPDATES_NEEDRESTART" && changed=1
  fi
  if [[ -n "$root" ]]; then
    [[ -z "$changed" ]] || echo "install: under --root: unattended-upgrades not installed nor started ($HOST_UPDATES_CONF written)"
    return 0
  fi
  systemctl enable --now apt-daily.timer apt-daily-upgrade.timer >/dev/null 2>&1 ||
    echo "warning: could not start apt's daily timers: security updates are not automatic" >&2
  [[ -z "$changed" ]] ||
    echo "install: security updates are automatic (unattended-upgrades, security origin only, no automatic reboot, Docker's packages left out)"
}
