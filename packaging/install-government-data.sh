#!/usr/bin/env bash
# Installs Government Data on this server with one short command: it
# downloads the signed installer release, checks it, and runs its
# packaging/install.sh with the options it needs, then says what to do at
# each stop (the enrolment certificate, the lake machine).
#
#   sudo bash install-government-data.sh --code-file code.txt --admin-email ADDRESS
#   sudo bash install-government-data.sh            (again: same options, resumes)
#
# Options (all remembered for the next run, root-only, in
# /opt/government-data-installer; a run with an option replaces it):
#   --code-file FILE         the installation code from the publisher, in a file
#   --code CODE              or the code itself; without either, on a terminal,
#                            it asks for it (paste it, then Enter)
#   --admin-email ADDRESS    the first administrator (required at the first run)
#   --machine-name NAME      this server's machine name (default: hostname -f)
#   --timezone ZONE          the platform's time zone (default: this server's)
#   --platform-version V     install platform version V even when its rollout
#                            does not reach this installation yet
#   --installer-version V    the installer release to use (default: this
#                            script's own, else GitHub's latest)
#   --token T, --token-file FILE  an enrolment token from the publisher, handed
#                            to install.sh --token until the server is enrolled
#   --certificate FILE       the signed enrolment certificate from the publisher
#                            (or put it at /opt/government-data-installer/certificate.pem)
#   -- OPTIONS...            anything after -- goes to install.sh as is
#                            (e.g. -- --address 10.0.0.5 --tls-mode acme ...)
#
# The installer is checked before anything of it runs: the signing key's
# fingerprint must be the one pinned below, SHA256SUMS must carry that
# key's good signature and the tarball must match its sum. A verified
# installer is kept in /opt/government-data-installer/VERSION and reused.
#
# Exit status: install.sh's: 0 installed; 10 waiting for the signed
# enrolment certificate; 1 a step failed or the lake wait ran out (run it
# again to resume); 12 a restore waiting for its commands; 2 a refusal.
set -euo pipefail
umask 077

INSTALLER_RELEASE="" # the release this script came with (tools/release-installer.sh writes it)
FINGERPRINT=1F0A443D76164E2930C726423B90295CCA40E3FF # "Government Data release signing"
RELEASES="${QD_GD_RELEASES:-https://github.com/government-data/sdk/releases}"
P="${QD_GD_PREFIX:-}" # tests only: every path under this folder
BASE="$P/opt/government-data-installer"
TARBALL=government-data-installer AGENT=government-data-agent # the release's names
UPDATER="$P/var/lib/government-data/updater" ENROLMENT="$P/etc/government-data/enrolment"
INSTALL_JSON="$UPDATER/install.json"
SELF="sudo bash $(basename "$0")"

say() { echo "government-data: $*"; }
die() { echo "government-data: error: $*" >&2; exit 2; }
# A value pasted into a terminal may carry bracketed paste's markers
# (ESC[200~ … ESC[201~, or shown as ^[[200~), a CR or spaces.
clean() {
  local v=$1 esc=$'\e'
  v=${v//"${esc}[200~"/} v=${v//"${esc}[201~"/} v=${v//'^[[200~'/} v=${v//'^[[201~'/}
  v=${v//$'\r'/}
  v=${v#"${v%%[![:space:]]*}"} v=${v%"${v##*[![:space:]]}"}
  printf '%s' "$v"
}

case "${1:-}" in -h | --help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;; esac
[[ -n "$P" || $EUID -eq 0 ]] || die "run it as root: sudo bash $0 …"

# --- the options: remembered, then this run's ---------------------------------------

mkdir -p "$BASE" && chmod 0700 "$BASE"
declare -A O=()
if [[ -f "$BASE/options" ]]; then
  while IFS='=' read -r k v; do [[ -z "$k" ]] || O[$k]=$v; done <"$BASE/options"
fi
EXTRA=()
[[ ! -f "$BASE/extra" ]] || mapfile -d '' -t EXTRA <"$BASE/extra"
code=""
while (($#)); do
  case "$1" in
  --) shift; EXTRA=("$@"); rm -f "$BASE/extra"; ((!$#)) || printf '%s\0' "$@" >"$BASE/extra"; break ;;
  --code | --code-file | --token | --token-file | --admin-email | --machine-name | --timezone | --platform-version | --installer-version | --certificate)
    [[ $# -ge 2 ]] || die "$1 needs a value"
    v=$(clean "$2")
    [[ "$v" != *$'\n'* ]] || die "$1 holds a line break"
    case "$1" in
    --code) code=$v ;;
    --code-file) [[ -f "$v" ]] || die "--code-file $v does not exist"; code=$(clean "$(tr -d '[:space:]' <"$v")") ;;
    --token) printf '%s\n' "${v//[[:space:]]/}" >"$BASE/token" ;;
    --token-file) [[ -f "$v" ]] || die "--token-file $v does not exist"; tr -d '[:space:]' <"$v" >"$BASE/token" ;;
    --certificate) [[ -f "$v" ]] || die "--certificate $v does not exist"
      grep -q -- '-----BEGIN CERTIFICATE-----' "$v" || die "--certificate $v is not a PEM certificate"
      install -m 0600 "$v" "$BASE/certificate.pem" ;;
    *) O[${1#--}]=$v ;;
    esac
    shift 2 ;;
  *) die "unknown option $1 (--help; install.sh's own options go after --)" ;;
  esac
done

# The code: given, remembered, or asked for.
if [[ -z "$code" && -f "$BASE/code" ]]; then code=$(<"$BASE/code"); fi
if [[ -z "$code" && -t 0 ]]; then
  read -r -p "Paste the installation code from the publisher, then press Enter: " code
fi
code=$(clean "$code")
code=${code//[[:space:]]/}
[[ -n "$code" ]] || die "no installation code: give --code-file FILE (the code the publisher sent, in a file)"
[[ "$code" == qdc1-* ]] ||
  die "the installation code starts with qdc1-; this starts with '${code:0:12}': give the code the publisher sent, not the guide's placeholder"
printf '%s\n' "$code" >"$BASE/code"

started=""
[[ ! -f "$INSTALL_JSON" && ! -f "$UPDATER/installed.json" ]] || started=yes
if [[ -z "${O[admin-email]:-}" && -t 0 && -z "$started" ]]; then
  read -r -p "The first administrator's e-mail address: " v && O[admin-email]=$(clean "$v")
fi
email=${O[admin-email]:-}
[[ -n "$email" || -n "$started" ]] ||
  die "--admin-email ADDRESS is needed: the first administrator, who gets the link to choose a password"
[[ "${email,,}" != *@example.* ]] || die "--admin-email $email is the guide's example: give a real address"
if [[ -z "${O[machine-name]:-}" ]]; then
  O[machine-name]=$(hostname -f 2>/dev/null || hostname)
  say "machine name: ${O[machine-name]} (hostname -f; --machine-name NAME for another)"
fi
if [[ -z "${O[timezone]:-}" ]]; then
  tz=$(timedatectl show -p Timezone --value 2>/dev/null || true)
  [[ -n "$tz" ]] || tz=$(readlink /etc/localtime 2>/dev/null | sed -n 's|.*/zoneinfo/||p')
  O[timezone]=${tz:-UTC}
  say "time zone: ${O[timezone]} (this server's; --timezone ZONE for another)"
fi

# --- the installer release ----------------------------------------------------------

version=${O[installer-version]:-$INSTALLER_RELEASE}
if [[ -z "$version" ]]; then
  url=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$RELEASES/latest") ||
    die "could not ask GitHub for the latest installer release ($RELEASES/latest)"
  version=${url##*/v}
fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "the installer version '$version' is not X.Y.Z"
O[installer-version]=$version
for k in "${!O[@]}"; do printf '%s=%s\n' "$k" "${O[$k]}"; done | sort >"$BASE/options"
dir="$BASE/$version"

fetch() { # fetch VERSION: download, check and extract into $dir
  local name="$TARBALL-$1" status line
  command -v curl >/dev/null || die "curl is needed"
  if ! command -v gpg >/dev/null; then
    command -v apt-get >/dev/null || die "gpg is needed to check the installer's signature: install gnupg, then run this again"
    say "installing gnupg to check the installer's signature"
    { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq gnupg >/dev/null; } ||
      die "could not install gnupg"
  fi
  # A throwaway GnuPG home holding only the downloaded key (short path:
  # gpg-agent's socket lives in it), its agent stopped at the end.
  tmp=$(mktemp -d "$BASE/.download.XXXXXX") gh=$(mktemp -d)
  trap 'GNUPGHOME=$gh gpgconf --kill all >/dev/null 2>&1; rm -rf "$tmp" "$gh"' EXIT
  say "downloading the Government Data installer $1"
  for f in "$name.tar.gz" SHA256SUMS SHA256SUMS.asc release-signing-key.asc; do
    curl -fsSL --proto '=https' --retry 3 -o "$tmp/$f" "$RELEASES/download/v$1/$f" ||
      die "could not download $f of installer release $1 ($RELEASES/download/v$1/$f)"
  done
  GNUPGHOME=$gh gpg --batch --quiet --import "$tmp/release-signing-key.asc" 2>/dev/null ||
    die "release-signing-key.asc is not an OpenPGP key"
  GNUPGHOME=$gh gpg --batch --with-colons --list-keys 2>/dev/null | grep -q "^fpr:*$FINGERPRINT:" ||
    die "release-signing-key.asc is not the release signing key $FINGERPRINT: nothing was run"
  status=$(GNUPGHOME=$gh gpg --batch --status-fd 1 --verify "$tmp/SHA256SUMS.asc" "$tmp/SHA256SUMS" 2>/dev/null) || true
  grep -Eq "^\[GNUPG:\] VALIDSIG ($FINGERPRINT .*|.* $FINGERPRINT)$" <<<"$status" ||
    die "SHA256SUMS is not signed by the release signing key $FINGERPRINT: nothing was run"
  line=$(awk -v n="$name.tar.gz" '$2 == n || $2 == "*" n' "$tmp/SHA256SUMS")
  [[ -n "$line" && "$line" != *$'\n'* ]] || die "SHA256SUMS names no $name.tar.gz"
  (cd "$tmp" && sha256sum --check --quiet <<<"$line") >/dev/null 2>&1 ||
    die "$name.tar.gz does not match its signed SHA-256: nothing was run"
  say "checked: signed by $FINGERPRINT (Government Data release signing), SHA-256 matches"
  tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
  [[ -x "$tmp/$name/packaging/install.sh" && -x "$tmp/$name/$AGENT" && -f "$tmp/$name/index-key.pem" ]] ||
    die "$name.tar.gz lacks packaging/install.sh, $AGENT or index-key.pem"
  rm -rf "$dir" && mv "$tmp/$name" "$dir" && touch "$dir/.verified"
  GNUPGHOME=$gh gpgconf --kill all >/dev/null 2>&1 || true
  rm -rf "$tmp" "$gh" && trap - EXIT
}
if [[ -f "$dir/.verified" ]]; then
  say "the Government Data installer $version, checked before, in $dir"
else
  fetch "$version"
fi

# --- the enrolment certificate (replaceable: the CSR round trip) --------------------

enrolment_args() { # what to hand install.sh: a token or a signed certificate
  if [[ -f "$BASE/token" && ! -s "$ENROLMENT/certificate.pem" ]]; then
    printf '%s\0' --token "$(<"$BASE/token")"
  fi
  [[ ! -f "$BASE/certificate.pem" ]] || printf '%s\0' --certificate "$BASE/certificate.pem"
}
enrolment_stop() { # install.sh stopped for the signed certificate (exit 10)
  echo
  say "waiting for the enrolment certificate."
  say "1. Send the certificate request printed above (also in ${ENROLMENT#"$P"}/request.csr) to the publisher."
  say "   It is not a secret. The publisher signs it and sends back certificate.pem."
  say "2. Put it at ${BASE#"$P"}/certificate.pem (or give --certificate FILE)."
  say "3. Run again: $SELF"
}

# --- install.sh ---------------------------------------------------------------------

args=(--code "$code" --index-key "$dir/index-key.pem" --agent "$dir/$AGENT"
  --machine-name "${O[machine-name]}" --timezone "${O[timezone]}" --install-docker)
[[ -z "$email" ]] || args+=(--admin-email "$email")
if [[ -n "${O[platform-version]:-}" ]]; then
  args+=(--version "${O[platform-version]}")
  say "platform version ${O[platform-version]}: installed even if its rollout does not reach this installation yet (the publisher's pilots first)"
fi
mapfile -d '' -t cert < <(enrolment_args)
args+=("${cert[@]}" "${EXTRA[@]}")
say "running $dir/packaging/install.sh"
rc=0
"$dir/packaging/install.sh" "${args[@]}" || rc=$?
case $rc in
0) say "Government Data is installed. Next time, the same command does only what is missing." ;;
10) enrolment_stop ;;
12) say "run the commands printed above, then run again: $SELF" ;;
2) say "install.sh refused (see above); fix that, then run again with the option changed" ;;
*)
  if [[ -f "$INSTALL_JSON" ]] && grep -q '"step": *"provision"' "$INSTALL_JSON"; then
    say "the install waits for a lake machine: sign in, open Settings → Machines, add a lake machine, run its join command on that machine and approve it; then run again: $SELF"
  elif [[ -f "$INSTALL_JSON" || ! -f "$UPDATER/installed.json" ]]; then
    say "the install stopped (see above); run again to resume: $SELF"
    say "if it said the index has no version for this installation, the version is not rolled out to it yet: add --platform-version VERSION (the publisher tells which)"
  else
    say "install.sh failed (see above); run again: $SELF"
  fi
  ;;
esac
exit "$rc"
