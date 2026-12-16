#!/usr/bin/env bash
# Tests packaging/install-government-data.sh under QD_GD_PREFIX, with fakes
# of curl (GitHub's releases and the enrolment service), gpg, docker,
# hostname and timedatectl, answers from a file instead of a terminal
# (QD_GD_TTY), and tarballs whose install.sh only logs its arguments: no
# network, no root. The release checked (key fingerprint, signature,
# tarball's sum) before anything of it runs; the registration asked on a
# terminal (wrong answers asked again, defaults, Docker offered, a summary),
# a wrong e-mailed code then the right one, a code sent again, the service's
# refusals in words, the token handed in a 0600 file, never shown, gone once
# the server is enrolled; the same without a terminal (exit 11, then
# --verification-code); the code path of an installer with no enrolment
# service: the code cleaned of pasted terminal codes, the enrolment stop
# (exit 10) and the certificate picked up; a second run asking nothing and
# reusing the checked installer; the lake wait's stop; install.sh's options
# after --.
#
#   packaging/install-government-data_test.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
FAILED=0
FPR=1F0A443D76164E2930C726423B90295CCA40E3FF
TOKEN_VALUE=QDT-J8T7-H6KT-Y7G2-8T7H-6KT9

check() { # check NAME COMMAND...
  if "${@:2}" >/dev/null 2>&1; then echo "PASS  $1"; else
    echo "FAIL  $1"; FAILED=1
    if [[ -n "${QD_TEST_DEBUG:-}" ]]; then sed 's/^/    | /' "$WORK/out"; fi
  fi
}

# --- the fakes --------------------------------------------------------------------

FAKES="$WORK/fakes"
mkdir -p "$FAKES"
# curl: GitHub's latest answers $QD_TEST_LATEST's tag; download/vV/F is
# $QD_TEST_SITE/vV/F; the enrolment service answers by path, its codes:
# 222222 right, else invalid_code; QD_TEST_REFUSE refuses /v1/register.
cat >"$FAKES/curl" <<'EOF'
#!/usr/bin/env bash
url="${*: -1}" out=""
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do [[ "${args[i]}" != -o ]] || out=${args[i + 1]}; done
case "$url" in
*/latest) echo "curl latest" >>"$QD_TEST_LOG"; printf 'https://github.example/releases/tag/v%s' "$QD_TEST_LATEST" ;;
*/download/*) echo "curl $url" >>"$QD_TEST_LOG"; f="$QD_TEST_SITE/${url#*/download/}"; [[ -f "$f" ]] || exit 22; cp "$f" "$out" ;;
https://enrol.test/v1/*)
  body=$(cat); path=${url#https://enrol.test}
  echo "enrol $path $body" >>"$QD_TEST_LOG"
  case "$path" in
  /v1/register)
    case "${QD_TEST_REFUSE:-}" in
    blocked) printf '{"error":"registration_blocked","message":"blocked"}\n403' ;;
    mail) printf '{"error":"mail_unavailable","message":"no mail"}\n503' ;;
    *) printf '{"registration":"reg-1","email":"t***@entity.org","expires_in":600}\n202' ;;
    esac ;;
  /v1/verify)
    if [[ "$body" == *'"code":"222222"'* ]]; then
      printf '{"installation":"qd-1","token":"%s","expires_in":86400}\n200' "$QD_TEST_TOKEN"
    else printf '{"error":"invalid_code","message":"wrong","tries_left":4}\n400'; fi ;;
  *) printf '{"error":"not_found"}\n404' ;;
  esac ;;
*) exit 22 ;;
esac
EOF
# gpg: a key file is "fpr:FINGERPRINT", a signature "sig:FINGERPRINT:SHA256".
cat >"$FAKES/gpg" <<'EOF'
#!/usr/bin/env bash
case "$*" in
*--import*) grep -q '^fpr:' "${*: -1}" && cp "${*: -1}" "$GNUPGHOME/key" ;;
*--list-keys*) echo "pub:u:255:22:X:"; echo "fpr:::::::::$(cut -d: -f2 "$GNUPGHOME/key"):" ;;
*--verify*)
  sig=$(<"${*: -2:1}") data="${*: -1}"
  [[ "$sig" == "sig:$(cut -d: -f2 "$GNUPGHOME/key"):$(sha256sum "$data" | cut -d' ' -f1)" ]] || exit 1
  f=${sig#sig:} f=${f%%:*}
  echo "[GNUPG:] VALIDSIG $f 2026-12-15 0 0 4 0 22 8 00 $f" ;;
esac
EOF
# docker: a version unless QD_TEST_NO_DOCKER.
# shellcheck disable=SC2016 # expanded by the fake
printf '#!/bin/sh\n[ -z "$QD_TEST_NO_DOCKER" ] || exit 1\necho 29.4.1\n' >"$FAKES/docker"
printf '#!/bin/sh\necho qd-master.entity.org\n' >"$FAKES/hostname"
printf '#!/bin/sh\necho UTC\n' >"$FAKES/timedatectl"
chmod +x "$FAKES"/*

# install.sh in the tarball: logs its arguments (and whether the token
# file is 0600 and holds the token); --token-file enrols; --code without
# --certificate stops with exit 10; QD_TEST_LAKE leaves install.json at
# provision and exits QD_TEST_LAKE_RC (1, an older install.sh; 13, paused
# for the lake machine); else installed. ENROLLING makes it an installer
# with an enrolment service.
release() { # release VERSION [enrolling] [KEY_FPR]: a signed release in the site
  local name="government-data-installer-$1" d="$WORK/site/v$1" t="$WORK/tree"
  rm -rf "$t" "$d" && mkdir -p "$t/$name/packaging" "$d"
  {
    echo '#!/usr/bin/env bash'
    # shellcheck disable=SC2016 # expanded by the fake
    if [[ "${2:-}" == enrolling ]]; then echo 'ENROL_URL="${QD_ENROL_URL:-https://enrol.test}" # takes --token-file'; fi
    cat <<'EOF'
printf 'install.sh' >>"$QD_TEST_LOG"; printf ' [%s]' "$@" >>"$QD_TEST_LOG"; echo >>"$QD_TEST_LOG"
e="$QD_GD_PREFIX/etc/government-data/enrolment"; u="$QD_GD_PREFIX/var/lib/government-data/updater"
while (($#)); do
  case "$1" in
  --token-file) echo "token-file $(stat -c %a "$2") $(<"$2")" >>"$QD_TEST_LOG"; mkdir -p "$e"; echo cert >"$e/certificate.pem" ;;
  --certificate) mkdir -p "$e"; cp "$2" "$e/certificate.pem" ;;
  esac
  shift
done
[[ -s "$e/certificate.pem" ]] || { echo "-----BEGIN CERTIFICATE REQUEST-----"; exit 10; }
mkdir -p "$u"
if [[ -n "${QD_TEST_LAKE:-}" ]]; then printf '{\n  "version": "1.4.0",\n  "step": "provision"\n}\n' >"$u/install.json"; exit "${QD_TEST_LAKE_RC:-1}"; fi
rm -f "$u/install.json"; echo '{}' >"$u/installed.json"
EOF
  } >"$t/$name/packaging/install.sh"
  printf '#!/bin/sh\n' >"$t/$name/government-data-agent"
  chmod +x "$t/$name/packaging/install.sh" "$t/$name/government-data-agent"
  echo "index" >"$t/$name/index-key.pem"
  tar -C "$t" -czf "$d/$name.tar.gz" "$name"
  (cd "$d" && sha256sum "$name.tar.gz" >SHA256SUMS)
  echo "fpr:${3:-$FPR}" >"$d/release-signing-key.asc"
  echo "sig:${3:-$FPR}:$(sha256sum "$d/SHA256SUMS" | cut -d' ' -f1)" >"$d/SHA256SUMS.asc"
}

export PATH="$FAKES:$PATH" QD_TEST_LOG="$WORK/log" QD_TEST_SITE="$WORK/site" QD_TEST_LATEST=1.4.2
export QD_GD_RELEASES=https://github.example/releases QD_TEST_TOKEN=$TOKEN_VALUE
unset GD_ENROL_URL QD_ENROL_URL
SCRIPT="$HERE/install-government-data.sh"
new_server() {
  export QD_GD_PREFIX="$WORK/server-$1"
  mkdir -p "$QD_GD_PREFIX/etc"
  printf 'ID=ubuntu\nVERSION_ID="24.04"\nPRETTY_NAME="Ubuntu 24.04"\n' >"$QD_GD_PREFIX/etc/os-release"
  : >"$WORK/log"
}
run() { rc=0; QD_GD_TTY=none bash "$SCRIPT" "$@" >"$WORK/out" 2>&1 </dev/null || rc=$?; }
answers() { # answers LINE...: then run_asked reads them as a terminal would
  printf '%s\n' "$@" >"$WORK/answers"
}
run_asked() { rc=0; QD_GD_TTY="$WORK/answers" bash "$SCRIPT" >"$WORK/out" 2>&1 </dev/null || rc=$?; }
# shellcheck disable=SC2329 # called through check
said() { grep -qF -- "$1" "$WORK/out"; }
# shellcheck disable=SC2329 # called through check
logged() { grep -qF -- "$1" "$WORK/log"; }
count() { grep -cF -- "$1" "$2" || true; }
BASE() { echo "$QD_GD_PREFIX/opt/government-data-installer"; }
CODE=qdc1-AbCdEf0123456789

# --- refusals ---------------------------------------------------------------------

release 1.4.2
if ((EUID != 0)); then
  rc=0; QD_GD_PREFIX="" bash "$SCRIPT" --code "$CODE" >"$WORK/out" 2>&1 || rc=$?
  check "not root: refused" test "$rc" = 2
  check "not root: says sudo" said "run it as root"
fi
new_server refusals
run --admin-email a@entity.org
check "code path, no code, no terminal: refused" test "$rc" = 2
check "code path, no code: names --code-file" said "--code-file"
run --code CODE --admin-email a@entity.org
check "the guide's placeholder: refused" said "starts with qdc1-"
run --code "$CODE"
check "no administrator, no terminal: refused" said "--admin-email is needed"
run --code "$CODE" --admin-email admin@example.org
check "the example address: refused" said "the guide's example"
run --code "$CODE" --admin-email a@entity.org --colour blue
check "an unknown option: refused" said "unknown option --colour"

# --- the release is checked before it runs -------------------------------------------

new_server badkey
release 1.4.2 "" 0000000000000000000000000000000000000000
run --code "$CODE" --admin-email a@entity.org
check "another signing key: refused" said "is not the release signing key"
check "another signing key: install.sh not run" test "$(count install.sh "$WORK/log")" = 0
check "another signing key: nothing kept" test ! -e "$(BASE)/1.4.2"
new_server badsig
release 1.4.2
echo "sig:$FPR:0000" >"$WORK/site/v1.4.2/SHA256SUMS.asc"
run --code "$CODE" --admin-email a@entity.org
check "a bad signature: refused" said "is not signed by the release signing key"
new_server badsum
release 1.4.2
echo tampered >>"$WORK/site/v1.4.2/government-data-installer-1.4.2.tar.gz"
run --code "$CODE" --admin-email a@entity.org
check "a changed tarball: refused" said "does not match its signed SHA-256"
check "a changed tarball: install.sh not run" test "$(count install.sh "$WORK/log")" = 0

# --- registration on a terminal ------------------------------------------------------

release 1.4.2 enrolling
new_server asked
# entity; a wrong e-mail then the right one; the guide's domain then the
# real one; administrator, machine name, time zone by default; Docker
# installed (none found); go on; a wrong code, then "r", then the right one.
answers "Entidad de Prueba" "not-an-address" "ti@entity.org" "data.example.org" "Data.Entity.org" "" "" "" "" "yes" "111111" "r" "222222"
QD_TEST_NO_DOCKER=1 run_asked
check "asked: installed" test "$rc" = 0
check "asked: a wrong e-mail asked again" said "not an e-mail address"
check "asked: the guide's domain asked again" said "the guide's example: give the real domain"
check "asked: a summary" said "Installing Government Data 1.4.2 with:"
check "asked: registered with the answers" logged '/v1/register {"entity":"Entidad de Prueba","email":"ti@entity.org","domain":"data.entity.org"}'
check "asked: says where the code went" said "a 6-digit code was sent to t***@entity.org"
check "asked: a wrong code in words" said "wrong code (4 tries left)"
check "asked: r sends it again" test "$(count '/v1/register' "$WORK/log")" = 2
check "asked: the token in a 0600 file" logged "token-file 600 $TOKEN_VALUE"
check "asked: the token never shown" test "$(count QDT- "$WORK/out")" = 0
check "asked: the token gone once enrolled" test ! -e "$(BASE)/enrolment.token"
check "asked: no token in the answers kept" test "$(count QDT- "$(BASE)/options")" = 0
check "asked: administrator defaults to the contact" logged "[--admin-email] [ti@entity.org]"
check "asked: machine name from hostname -f" logged "[--machine-name] [qd-master.entity.org]"
check "asked: the server's time zone" logged "[--timezone] [UTC]"
check "asked: Docker installed when missing" logged "[--install-docker]"
check "asked: no --code" test "$(count '[--code]' "$WORK/log")" = 0
check "asked: answers kept root-only" test "$(stat -c %a "$(BASE)/options")" = 600
: >"$WORK/log"; : >"$WORK/answers"
run_asked
check "asked, again: nothing asked" test "$rc" = 0
check "asked, again: not registered again" test "$(count '/v1/register' "$WORK/log")" = 0
check "asked, again: nothing downloaded" test "$(count 'curl' "$WORK/log")" = 0

new_server refused
answers "Entidad" "ti@entity.org" "data.entity.org" "" "" "" "yes"
QD_TEST_REFUSE=blocked run_asked
check "blocked registration: in words" said "blocks registrations from this e-mail address"
QD_TEST_REFUSE=mail run_asked
check "no mail: in words" said "could not send the code: try again later"

# --- registration without a terminal --------------------------------------------------

new_server flags
run --entity "Entidad" --email ti@entity.org --domain data.entity.org
check "flags: waits for the code (exit 11)" test "$rc" = 11
check "flags: says --verification-code" said "--verification-code"
run --verification-code 111111
check "flags: a wrong code (exit 11)" test "$rc" = 11
check "flags: a wrong code says how to get a new one" said "--verification-code r for a new code"
run --verification-code r
check "flags: r sends a new code (exit 11)" test "$rc" = 11
check "flags: r registers again" test "$(count '/v1/register' "$WORK/log")" = 2
run --verification-code "222 222"
check "flags: the right code installs" test "$rc" = 0
check "flags: Docker found, not installed" test "$(count '--install-docker' "$WORK/log")" = 0

# --- the code path (an installer with no enrolment service) ---------------------------

release 1.4.2
new_server code
printf '\e[200~  qdc1-AbCdEf\r\n0123456789 \e[201~\n' >"$WORK/code.txt"
run --code-file "$WORK/code.txt" --admin-email a@entity.org --platform-version 1.4.0 --timezone America/Bogota
check "code: exit 10" test "$rc" = 10
check "code: the latest release asked" logged "curl latest"
check "code: cleaned" logged "[--code] [$CODE]"
check "code: the tarball's index key and agent" logged "[--index-key] [$(BASE)/1.4.2/index-key.pem] [--agent] [$(BASE)/1.4.2/government-data-agent]"
check "code: the platform version" logged "[--version] [1.4.0]"
check "code: says why the version" said "even if its rollout does not reach"
check "code: says to send the request" said "Send the certificate request"
check "code: names where the certificate goes" said "/opt/government-data-installer/certificate.pem"
check "code: the installer checked and kept" test -f "$(BASE)/1.4.2/.verified"
check "code: no download leftovers" test -z "$(find "$(BASE)" -maxdepth 1 -name '.download.*')"
echo "-----BEGIN CERTIFICATE-----" >"$(BASE)/certificate.pem"
: >"$WORK/log"
QD_TEST_LAKE=1 run
check "code, again: the lake wait (exit 1)" test "$rc" = 1
check "code, again: certificate picked up" logged "[--certificate] [$(BASE)/certificate.pem]"
check "code, again: remembered" logged "[--timezone] [America/Bogota] [--admin-email] [a@entity.org]"
check "code, again: nothing downloaded" test "$(count curl "$WORK/log")" = 0
check "code, again: says to join the lake" said "Settings → Machines, add a lake machine"
check "code, again: says to run again" said "sudo bash install-government-data.sh"
QD_TEST_LAKE=1 QD_TEST_LAKE_RC=13 run
check "paused for the lake machine (13): passed on, says to run again once approved" bash -c \
  "test $rc = 13 && grep -q 'once the lake machine is approved, run again: sudo bash install-government-data.sh' '$WORK/out'"
: >"$WORK/log"
run --timezone UTC -- --address 10.0.0.5
check "code, third: installed" test "$rc" = 0
check "code, third: an option replaced" logged "[--timezone] [UTC]"
check "code, third: after -- to install.sh" logged "[--address] [10.0.0.5]"
: >"$WORK/log"
run
check "after --: remembered" logged "[--address] [10.0.0.5]"
: >"$WORK/log"
run --
check "a bare --: forgets them" test "$(count '--address' "$WORK/log")" = 0

new_server code-asked
answers "CODE" "$WORK/code.txt" "a@entity.org" "" "" "yes"
run_asked
check "code asked: the placeholder asked again" said "an installation code starts with qdc1-"
check "code asked: read from the file named" logged "[--code] [$CODE]"
check "code asked: the summary hides the code" test "$(count "$CODE" "$WORK/out")" = 0

# --- a token the publisher made -------------------------------------------------------

release 1.4.2 enrolling
new_server token
printf '  qdt-j8t7-h6kt-y7g2-8t7h-6kt9 \n' >"$WORK/token.txt"
run --token-file "$WORK/token.txt" --admin-email a@entity.org
check "publisher's token: installed, no registration" bash -c \
  "test $rc = 0 && test \$(grep -cF /v1/register '$WORK/log') = 0"
check "publisher's token: handed to install.sh in a 0600 file" logged "token-file 600 QDT-J8T7-H6KT-Y7G2-8T7H-6KT9"
check "publisher's token: never shown" test "$(grep -ci qdt- "$WORK/out")" = 0
new_server token-code
run --token-file "$WORK/token.txt" --code "$CODE" --admin-email a@entity.org
check "publisher's token with a code: refused" said "two ways to enrol"
release 1.4.2
new_server token-no-service
run --token-file "$WORK/token.txt" --admin-email a@entity.org
check "publisher's token, no enrolment service: refused, naming --enrol-url" said "give --enrol-url"

# --- a given release, a stamped one ------------------------------------------------------

release 1.4.1
new_server given
run --code "$CODE" --admin-email a@entity.org --installer-version 1.4.1
check "given release: latest not asked" test "$(count 'curl latest' "$WORK/log")" = 0
check "given release: its tarball" logged "/download/v1.4.1/government-data-installer-1.4.1.tar.gz"
new_server stamped
sed 's/^INSTALLER_RELEASE=""/INSTALLER_RELEASE="1.4.1"/' "$SCRIPT" >"$WORK/stamped.sh"
rc=0; QD_GD_TTY=none bash "$WORK/stamped.sh" --code "$CODE" --admin-email a@entity.org >"$WORK/out" 2>&1 </dev/null || rc=$?
check "stamped: its own release" logged "/download/v1.4.1/"
check "stamped: latest not asked" test "$(count 'curl latest' "$WORK/log")" = 0

exit "$FAILED"
