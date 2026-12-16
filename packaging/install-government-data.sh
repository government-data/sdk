#!/usr/bin/env bash
# Installs Government Data on this server with one short command:
#
#   curl -fsSLO https://github.com/government-data/sdk/releases/latest/download/install-government-data.sh && sudo bash install-government-data.sh
#
# It downloads the signed installer release and checks it, then, on a
# terminal, asks for what it needs (checking each answer and asking again
# when one is wrong), shows a summary and asks to go on. It registers the
# installation with the publisher's enrolment service (the entity, a
# contact e-mail that gets a 6-digit code, the platform's domain) and runs
# the installer's packaging/install.sh with the right options; that gets
# the server's certificate by itself. The one stop left is the lake
# machine. Running it again resumes without asking again (the answers are
# kept, root only, in /opt/government-data-installer). With no terminal, or
# --yes, it asks nothing and takes everything from the options:
#
#   --entity NAME             the entity installing it (registration)
#   --email ADDRESS           the contact e-mail the 6-digit code goes to
#   --domain NAME             the address people type (data.entity.org)
#   --verification-code N     the 6-digit code that e-mail carried
#                             (r: a new code is sent, then it stops: exit 11)
#   --admin-email ADDRESS     the first administrator (default: --email)
#   --machine-name NAME       this server's machine name (default: hostname -f)
#   --timezone ZONE           the platform's time zone (default: this server's)
#   --install-docker yes|no   install Docker when missing (default yes, on
#                             Ubuntu 24.04 or 22.04 and Debian 12)
#   --platform-version V      install platform version V even when its rollout
#                             does not reach this installation yet
#   --installer-version V     the installer release (default: this script's
#                             own, else GitHub's latest)
#   --enrol-url URL           another enrolment service than the installer's
#   --code-file FILE, --code CODE   an installation code the publisher made,
#                             instead of registering here (also the path
#                             while the installer has no enrolment service)
#   --certificate FILE        a signed enrolment certificate (code path)
#   --token-file FILE         a one-time enrolment token the publisher made
#                             (qsdk new-installation), instead of registering
#   --yes                     ask nothing
#   -- OPTIONS...             passed to install.sh as is (-- --address 10.0.0.5)
#
# The installer is checked before anything of it runs: the signing key's
# fingerprint must be the one pinned below, SHA256SUMS must carry that
# key's good signature and the tarball must match its sum.
#
# Exit status: install.sh's (0 installed; 1 a step failed: run it again; 2
# a refusal; 10 waiting for a signed certificate; 12 a restore waiting for
# its commands; 13 paused, waiting for a lake machine to be joined and
# approved: run it again then; 130 interrupted: run it again); 11 waiting
# for the e-mailed code.
# shellcheck disable=SC2329 # the is_* checkers are called by name, through ask and value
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
TOKEN="$BASE/enrolment.token" # 0600, only until install.sh enrolled the server
if [[ -f "$0" ]]; then SELF="sudo bash $(basename "$0")"; else SELF="sudo bash install-government-data.sh"; fi

say() { echo "government-data: $*"; }
die() { echo "government-data: error: $*" >&2; exit 2; }
# A value pasted into a terminal may carry bracketed paste's markers
# (ESC[200~ … ESC[201~, or shown as ^[[200~), a CR or surrounding spaces.
clean() {
  local v=$1 esc=$'\e'
  v=${v//"${esc}[200~"/} v=${v//"${esc}[201~"/} v=${v//'^[[200~'/} v=${v//'^[[201~'/}
  v=${v//$'\r'/}
  v=${v#"${v%%[![:space:]]*}"} v=${v%"${v##*[![:space:]]}"}
  printf '%s' "$v"
}

# --- what an answer must be: say why not (exit 1) -------------------------------------

DOMAIN_RE='^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]*[a-z0-9]$'
is_email() {
  [[ ${#1} -le 254 && "$1" =~ ^[^@[:space:][:cntrl:]=\"\\]+@[^@[:space:][:cntrl:]=\"\\]+\.[^@[:space:][:cntrl:]=\"\\]+$ ]] ||
    { echo "not an e-mail address"; return 1; }
  [[ "${1,,}" != *@example.* ]] || { echo "that is the guide's example: give a real address"; return 1; }
}
is_entity() {
  [[ ${#1} -ge 2 && ${#1} -le 120 && "$1" != *[[:cntrl:]\"\\]* ]] ||
    { echo "give the entity's name (2 to 120 characters, no quotes)"; return 1; }
}
is_domain() {
  [[ "${1,,}" =~ $DOMAIN_RE ]] || { echo "not a domain name (data.entity.org)"; return 1; }
  [[ "${1,,}" != *example.* ]] || { echo "that is the guide's example: give the real domain"; return 1; }
}
is_machine() {
  [[ "${1,,}" =~ $DOMAIN_RE || "$1" =~ ^[a-z0-9][a-z0-9-]*$ ]] || { echo "not a machine name"; return 1; }
  [[ -z "${O[domain]:-}" || "${1,,}" != "${O[domain],,}" ]] || { echo "it must differ from the domain people type"; return 1; }
}
is_zone() {
  [[ "$1" =~ ^[A-Za-z][A-Za-z0-9_+/-]*$ ]] || { echo "not a time zone name (America/Bogota, UTC)"; return 1; }
  [[ ! -d /usr/share/zoneinfo || -f "/usr/share/zoneinfo/$1" ]] || { echo "no such time zone"; return 1; }
}
is_yesno() { [[ "${1,,}" =~ ^(y|yes|s|si|sí|n|no)$ ]] || { echo "answer yes or no"; return 1; }; }
is_code6() { [[ "${1,,}" == r || "${1//[ -]/}" =~ ^[0-9]{6}$ ]] || { echo "the code is 6 digits (r: send it again)"; return 1; }; }
is_yes() { [[ "${1,,}" =~ ^(y|yes|s|si|sí)$ ]]; }
code_of() { # code_of ANSWER: the code it is, or the one the file it names holds
  local c=$1
  [[ ! -f "$c" ]] || c=$(<"$c")
  c=$(clean "$c")
  printf '%s' "${c//[[:space:]]/}"
}
is_code() {
  [[ "$(code_of "$1")" == qdc1-* ]] ||
    { echo "an installation code starts with qdc1- (the one the publisher sent, not the guide's placeholder)"; return 1; }
}

case "${1:-}" in -h | --help) sed -n '2,/^set -euo/p' "$0" | sed '$d; /^# shellcheck/d; s/^# \{0,1\}//'; exit 0 ;; esac
[[ -n "$P" || $EUID -eq 0 ]] || die "run it as root: $SELF"

# --- the options: remembered, then this run's ---------------------------------------

mkdir -p "$BASE" && chmod 0700 "$BASE"
declare -A O=()
if [[ -f "$BASE/options" ]]; then
  while IFS='=' read -r k v; do [[ -z "$k" ]] || O[$k]=$v; done <"$BASE/options"
fi
EXTRA=()
[[ ! -f "$BASE/extra" ]] || mapfile -d '' -t EXTRA <"$BASE/extra"
code="" verification="" assume_yes="" token_given=""
while (($#)); do
  case "$1" in
  --yes) assume_yes=yes; shift ;;
  --) shift; EXTRA=("$@"); rm -f "$BASE/extra"; ((!$#)) || printf '%s\0' "$@" >"$BASE/extra"; break ;;
  --code | --code-file | --certificate | --token-file | --verification-code | --entity | --email | --domain | --admin-email | \
    --machine-name | --timezone | --install-docker | --platform-version | --installer-version | --enrol-url)
    [[ $# -ge 2 ]] || die "$1 needs a value"
    v=$(clean "$2")
    [[ "$v" != *$'\n'* ]] || die "$1 holds a line break"
    case "$1" in
    --code) code=$v ;;
    --code-file) [[ -f "$v" ]] || die "--code-file $v does not exist"; code=$(<"$v") ;;
    --certificate) [[ -f "$v" ]] || die "--certificate $v does not exist"
      grep -q -- '-----BEGIN CERTIFICATE-----' "$v" || die "--certificate $v is not a PEM certificate"
      install -m 0600 "$v" "$BASE/certificate.pem" ;;
    --token-file) [[ -f "$v" ]] || die "--token-file $v does not exist"
      t=$(tr -d '[:space:]' <"$v")
      [[ "${t^^}" =~ ^(QDT-?)?[0-9A-Z_-]{19,40}$ ]] || die "--token-file $v does not hold an enrolment token (QDT-…)"
      (umask 077 && printf '%s\n' "${t^^}" >"$TOKEN") && unset t && token_given=yes ;;
    --verification-code) verification=$v ;;
    --domain) O[domain]=${v,,} ;;
    *) O[${1#--}]=$v ;;
    esac
    shift 2 ;;
  *) die "unknown option $1 (--help; install.sh's own options go after --)" ;;
  esac
done

# Answers come from the terminal even when the script itself came down a
# pipe (curl … | sudo bash); QD_GD_TTY is a file of answers in the tests
# (none: no terminal).
TTY="${QD_GD_TTY:-/dev/tty}" interactive=""
if [[ -z "$assume_yes" && "$TTY" != none ]] && { exec 3<"$TTY"; } 2>/dev/null; then
  if [[ -n "${QD_GD_TTY:-}" || -t 3 ]]; then interactive=yes; fi
fi
asked=""
ask() { # ask PROMPT DEFAULT CHECK: the answer, asked again until CHECK takes it
  local a why
  while :; do
    printf '%s%s: ' "$1" "${2:+ [$2]}" >&2
    IFS= read -r a <&3 || die "no answer to \"$1\""
    a=$(clean "$a")
    [[ -n "$a" ]] || a=$2
    if why=$("$3" "$a"); then printf '%s' "$a"; return; fi
    echo "  $why" >&2
  done
}
# value KEY PROMPT DEFAULT CHECK: the option, remembered or given (checked),
# else asked on a terminal, else the default.
value() {
  local k=$1 why
  if [[ -n "${O[$k]:-}" ]]; then
    why=$("$4" "${O[$k]}") || die "--$k ${O[$k]}: $why"
  elif [[ -n "$interactive" ]]; then
    O[$k]=$(ask "$2" "$3" "$4") asked=yes
  elif [[ -n "$3" ]]; then
    O[$k]=$3
  else
    die "--$k is needed ($2)"
  fi
}
started=""
[[ ! -f "$INSTALL_JSON" && ! -f "$UPDATER/installed.json" ]] || started=yes
enrolled=""
[[ ! -s "$ENROLMENT/certificate.pem" ]] || enrolled=yes

# --- the installer release ----------------------------------------------------------

version=${O[installer-version]:-$INSTALLER_RELEASE}
if [[ -z "$version" ]]; then
  url=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$RELEASES/latest") ||
    die "could not ask GitHub for the latest installer release ($RELEASES/latest)"
  version=${url##*/v}
fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "the installer version '$version' is not X.Y.Z"
O[installer-version]=$version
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

# --- the enrolment service (one place: its calls, sdk docs/enrolment-api.md) -----------
#
# The installer registers here only when its install.sh takes --token-file
# and names a service (ENROL_URL, or --enrol-url); else the code path.

ENROL_URL=${O[enrol-url]:-${GD_ENROL_URL:-}}
[[ -n "$ENROL_URL" ]] || ENROL_URL=$(sed -n 's/^ENROL_URL="\{0,1\}\${[A-Z_]*:-\([^}"]*\)}.*/\1/p; s/^ENROL_URL="\([^"$]*\)".*/\1/p' "$dir/packaging/install.sh" | head -n 1)
registering=""
if [[ -n "$ENROL_URL" ]] && grep -q -- '--token-file' "$dir/packaging/install.sh"; then registering=yes; fi

jfield() { # jfield KEY: that string or number of the JSON answer on stdin
  sed -n "s/.*\"$1\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p; s/.*\"$1\"[[:space:]]*:[[:space:]]*\\([0-9][0-9]*\\).*/\\1/p" | head -n 1
}
post() { # post PATH JSON: sets $answer (body) and $status (HTTP, 000 unreachable)
  local out
  out=$(curl -sS --proto '=https' --max-time 60 -H 'Content-Type: application/json' --data-binary @- \
    -w '\n%{http_code}' "$ENROL_URL$1" <<<"$2" 2>/dev/null) || out=$'\n000'
  status=${out##*$'\n'} answer=${out%$'\n'*}
}
# A refusal in words; RETRY says the caller registers again on it.
refusal() {
  local e m
  e=$(jfield error <<<"$answer") m=$(jfield message <<<"$answer")
  case "$status:$e" in
  *:invalid_entity) echo "the service does not take the entity's name${m:+: $m}" ;;
  *:invalid_email) echo "the service does not take the contact e-mail${m:+: $m}" ;;
  *:invalid_domain) echo "the service does not take the domain${m:+: $m}" ;;
  *:registration_blocked) echo "the publisher blocks registrations from this e-mail address, its domain or this server's IP address: ask the publisher" ;;
  *:too_many_registrations) echo "too many registrations today from this e-mail address or this server's IP address: try again tomorrow, or ask the publisher" ;;
  *:mail_unavailable) echo "the service could not send the code: try again later" ;;
  *:invalid_code) echo "wrong code ($(jfield tries_left <<<"$answer") tries left)" ;;
  *:registration_unknown | *:registration_used | *:registration_expired) echo "RETRY the code expired or was used: a new one is sent" ;;
  *:too_many_tries) echo "RETRY too many wrong codes: a new one is sent" ;;
  429:*) echo "the service is busy: wait a minute and try again" ;;
  000:*) echo "the enrolment service ($ENROL_URL) does not answer: check this server's access to it, then try again" ;;
  5??:*) echo "the enrolment service is unavailable: try again later" ;;
  *) echo "the enrolment service refused (HTTP $status${e:+ $e})${m:+: $m}" ;;
  esac
}
enrol_register() {
  post /v1/register "$(printf '{"entity":"%s","email":"%s","domain":"%s"}' "${O[entity]}" "${O[email]}" "${O[domain]}")"
  [[ "$status" == 2?? ]] || die "$(refusal)"
  jfield registration <<<"$answer" >"$BASE/registration"
  [[ -s "$BASE/registration" ]] || die "the enrolment service answered no registration"
  say "a 6-digit code was sent to $(jfield email <<<"$answer") (valid 10 minutes)"
}
enrol_verify() { # enrol_verify CODE: the token kept, or the refusal on stderr (exit 1)
  local why token
  post /v1/verify "$(printf '{"registration":"%s","code":"%s"}' "$(<"$BASE/registration")" "${1//[ -]/}")"
  if [[ "$status" != 2?? ]]; then
    why=$(refusal)
    if [[ "$why" == RETRY* ]]; then rm -f "$BASE/registration"; why=${why#RETRY }; fi
    echo "  $why" >&2
    return 1
  fi
  token=$(jfield token <<<"$answer")
  [[ "$token" =~ ^QDT(-[0-9A-Z]{4}){5}$ ]] || die "the enrolment service answered no token"
  printf '%s\n' "$token" >"$TOKEN" && chmod 0600 "$TOKEN"
  rm -f "$BASE/registration"
  say "verified: installation $(jfield installation <<<"$answer")"
}
enrol() { # the token for install.sh, from a registration and its e-mailed code
  while [[ ! -f "$TOKEN" ]]; do
    [[ -f "$BASE/registration" ]] || enrol_register
    if [[ -z "$verification" ]]; then
      [[ -n "$interactive" ]] || { say "run again with --verification-code NNNNNN (the code sent to ${O[email]})"; exit 11; }
      verification=$(ask "The 6-digit code sent to ${O[email]} (r: send it again)" "" is_code6)
    fi
    if [[ "${verification,,}" == r ]]; then rm -f "$BASE/registration"; verification=""; continue; fi
    is_code6 "$verification" >/dev/null || die "--verification-code: the code is 6 digits"
    if ! enrol_verify "$verification"; then
      [[ -n "$interactive" ]] || {
        say "run again with --verification-code NNNNNN, or --verification-code r for a new code"
        exit 11
      }
      verification=""
    fi
  done
}

# --- the answers ----------------------------------------------------------------------

code=$(clean "$code") && code=${code//[[:space:]]/}
[[ -n "$code" || ! -f "$BASE/code" ]] || code=$(<"$BASE/code")
[[ -z "$token_given" || -z "$code" ]] || die "--token-file and an installation code are two ways to enrol: give one"
[[ ! -f "$TOKEN" || -n "$registering" || -n "$enrolled" ]] ||
  die "--token-file needs the enrolment service, and this installer names none: give --enrol-url URL (the publisher's)"
if [[ -z "$code" && -z "$registering" && -z "$enrolled" ]]; then
  # The installer has no enrolment service: an installation code the publisher made.
  [[ -n "$interactive" ]] || die "no installation code: give --code-file FILE (the code the publisher sent, in a file)"
  a=$(ask "The installation code from the publisher (paste it, or the path of the file holding it)" "" is_code)
  code=$(code_of "$a") asked=yes
fi
[[ -z "$code" || "$code" == qdc1-* ]] ||
  die "the installation code starts with qdc1-; this starts with '${code:0:12}': give the code the publisher sent, not the guide's placeholder"
if [[ -z "$code" && -z "$enrolled" && ! -f "$TOKEN" ]]; then # registering here
  value entity "The entity's name" "" is_entity
  value email "Contact e-mail (a 6-digit code is sent there)" "" is_email
  value domain "The platform's domain, the address people will type" "" is_domain
  O[domain]=${O[domain],,}
fi
docker_now=""
if [[ -z "$started" ]]; then
  value admin-email "The first administrator's e-mail" "${O[email]:-}" is_email
  [[ -n "${O[machine-name]:-}" || -z "$interactive" ]] ||
    echo "  This server's machine name: the name the other machines reach it by. With no DNS entry for it, the installer gives it this server's address in /etc/hosts here, and the join commands carry the address to the other machines." >&2
  value machine-name "This server's machine name" "$(hostname -f 2>/dev/null || hostname)" is_machine
  tz=$(timedatectl show -p Timezone --value 2>/dev/null || true)
  [[ -n "$tz" ]] || tz=$(readlink /etc/localtime 2>/dev/null | sed -n 's|.*/zoneinfo/||p')
  value timezone "The platform's time zone" "${tz:-UTC}" is_zone
  docker_now=$(docker version --format '{{.Server.Version}}' 2>/dev/null || true)
  if [[ -z "$docker_now" ]]; then
    # shellcheck disable=SC1091
    . "$P/etc/os-release" 2>/dev/null || true
    [[ "${ID:-}-${VERSION_ID:-}" =~ ^(ubuntu-24\.04|ubuntu-22\.04|debian-12)$ ]] ||
      die "Docker is not installed and this system (${PRETTY_NAME:-unknown}) is not one this installs Docker on (Ubuntu 24.04 or 22.04, Debian 12): install Docker Engine 29.4.1 and Compose 5.1.3 or later, then run this again"
    value install-docker "Docker is not installed: install it now, from Docker's own packages" yes is_yesno
    is_yes "${O[install-docker]}" || die "install Docker Engine 29.4.1 and Compose 5.1.3 or later, then run this again"
  fi
fi
[[ -z "${O[platform-version]:-}" || "${O[platform-version]}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
  die "--platform-version ${O[platform-version]}: a version is X.Y.Z"

if [[ -n "$asked" ]]; then
  {
    echo
    echo "  Installing Government Data $version with:"
    if [[ -n "$code" ]]; then echo "    installation code    …${code: -4}"; fi
    if [[ -n "${O[entity]:-}" && -z "$code" ]]; then
      echo "    entity               ${O[entity]}"
      echo "    contact e-mail       ${O[email]}"
      echo "    domain               ${O[domain]}"
    fi
    echo "    administrator        ${O[admin-email]:-}"
    echo "    machine name         ${O[machine-name]:-}"
    echo "    time zone            ${O[timezone]:-}"
    if [[ -n "$docker_now" ]]; then echo "    Docker               $docker_now (found)"; else echo "    Docker               installed now"; fi
    [[ -z "${O[platform-version]:-}" ]] || echo "    platform version     ${O[platform-version]}"
  } >&2
  a=$(ask "Continue? (yes/no)" yes is_yesno)
  is_yes "$a" || { say "nothing was done; run it again to change the answers"; exit 2; }
fi
for k in "${!O[@]}"; do printf '%s=%s\n' "$k" "${O[$k]}"; done | sort >"$BASE/options"
[[ -z "$code" ]] || printf '%s\n' "$code" >"$BASE/code"

if [[ -z "$code" && -z "$enrolled" ]]; then enrol; fi

# --- the code path's stop (a publisher signs by hand) ---------------------------------

enrolment_stop() { # install.sh stopped for the signed certificate (exit 10)
  echo
  say "waiting for the enrolment certificate."
  say "1. Send the certificate request printed above (also in ${ENROLMENT#"$P"}/request.csr) to the publisher."
  say "   It is not a secret. The publisher signs it and sends back certificate.pem."
  say "2. Put it at ${BASE#"$P"}/certificate.pem (or give --certificate FILE)."
  say "3. Run again: $SELF"
}

# --- install.sh ---------------------------------------------------------------------

args=(--index-key "$dir/index-key.pem" --agent "$dir/$AGENT")
if [[ -n "$code" ]]; then
  args+=(--code "$code")
  [[ ! -f "$BASE/certificate.pem" ]] || args+=(--certificate "$BASE/certificate.pem")
elif [[ -f "$TOKEN" ]]; then
  args+=(--token-file "$TOKEN")
  [[ -z "${O[enrol-url]:-}" ]] || args+=(--enrol-url "${O[enrol-url]}")
fi
[[ -z "${O[machine-name]:-}" ]] || args+=(--machine-name "${O[machine-name]}")
[[ -z "${O[timezone]:-}" ]] || args+=(--timezone "${O[timezone]}")
[[ -z "${O[admin-email]:-}" ]] || args+=(--admin-email "${O[admin-email]}")
[[ -n "$docker_now" ]] || ! is_yes "${O[install-docker]:-yes}" || args+=(--install-docker)
if [[ -n "${O[platform-version]:-}" ]]; then
  args+=(--version "${O[platform-version]}")
  say "platform version ${O[platform-version]}: installed even if its rollout does not reach this installation yet (the publisher's pilots first)"
fi
say "running $dir/packaging/install.sh"
rc=0
"$dir/packaging/install.sh" "${args[@]}" "${EXTRA[@]}" || rc=$?
# The token is single-use: gone once the server holds its certificate.
[[ ! -s "$ENROLMENT/certificate.pem" ]] || rm -f "$TOKEN"
case $rc in
0) say "Government Data is installed. Next time, the same command does only what is missing." ;;
10) enrolment_stop ;;
12) say "run the commands printed above, then run again: $SELF" ;;
13) say "once the lake machine is approved, run again: $SELF" ;;
130) say "interrupted; run again to resume: $SELF" ;;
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
