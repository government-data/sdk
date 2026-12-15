#!/usr/bin/env bash
# Tests packaging/install-government-data.sh under QD_GD_PREFIX, with fakes
# of curl (a release folder for GitHub), gpg, hostname and timedatectl, and
# a tarball whose install.sh only logs its arguments: no network, no root.
# The code cleaned of bracketed paste and refused when it is not one, the
# example address refused, the release checked (key fingerprint, signature,
# tarball's sum) before anything of it runs, the options install.sh gets,
# the enrolment stop (exit 10) and the certificate picked up, a second run
# with no option reusing the remembered options and the checked installer,
# the lake wait's stop, the latest release when the script names none, and
# install.sh's options after --.
#
#   packaging/install-government-data_test.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
FAILED=0
FPR=1F0A443D76164E2930C726423B90295CCA40E3FF

check() { # check NAME COMMAND...
  if "${@:2}" >/dev/null 2>&1; then echo "PASS  $1"; else
    echo "FAIL  $1"; FAILED=1
    if [[ -n "${QD_TEST_DEBUG:-}" ]]; then sed 's/^/    | /' "$WORK/out"; fi
  fi
}

# --- the fakes --------------------------------------------------------------------

FAKES="$WORK/fakes"
mkdir -p "$FAKES"
# curl: $RELEASES/latest answers $QD_TEST_LATEST's tag; download/vV/F is
# $QD_TEST_SITE/vV/F.
cat >"$FAKES/curl" <<'EOF'
#!/usr/bin/env bash
echo "curl $*" >>"$QD_TEST_LOG"
out="" url="${*: -1}"
while (($#)); do case "$1" in -o) out=$2; shift 2 ;; *) shift ;; esac; done
case "$url" in
*/latest) printf 'https://github.example/releases/tag/v%s' "$QD_TEST_LATEST" ;;
*/download/*) f="$QD_TEST_SITE/${url#*/download/}"; [[ -f "$f" ]] || exit 22; cp "$f" "$out" ;;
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
printf '#!/bin/sh\necho qd-master.example.org\n' >"$FAKES/hostname"
printf '#!/bin/sh\necho America/Bogota\n' >"$FAKES/timedatectl"
chmod +x "$FAKES"/*

# install.sh in the tarball: logs its arguments; exit 10 without
# --certificate; with QD_TEST_LAKE it leaves install.json at provision
# and exits 1; else installed.
release() { # release VERSION [KEY_FPR]: a signed release in the site
  local name="government-data-installer-$1" d="$WORK/site/v$1" t="$WORK/tree"
  rm -rf "$t" "$d" && mkdir -p "$t/$name/packaging" "$d"
  cat >"$t/$name/packaging/install.sh" <<'EOF'
#!/usr/bin/env bash
printf 'install.sh' >>"$QD_TEST_LOG"; printf ' [%s]' "$@" >>"$QD_TEST_LOG"; echo >>"$QD_TEST_LOG"
[[ "$*" == *--certificate* ]] || { echo "-----BEGIN CERTIFICATE REQUEST-----"; exit 10; }
u="$QD_GD_PREFIX/var/lib/government-data/updater"; mkdir -p "$u"
if [[ -n "${QD_TEST_LAKE:-}" ]]; then printf '{\n  "version": "1.4.0",\n  "step": "provision"\n}\n' >"$u/install.json"; exit 1; fi
rm -f "$u/install.json"; echo '{}' >"$u/installed.json"
EOF
  printf '#!/bin/sh\n' >"$t/$name/government-data-agent"
  chmod +x "$t/$name/packaging/install.sh" "$t/$name/government-data-agent"
  echo "index" >"$t/$name/index-key.pem"
  tar -C "$t" -czf "$d/$name.tar.gz" "$name"
  (cd "$d" && sha256sum "$name.tar.gz" >SHA256SUMS)
  echo "fpr:${2:-$FPR}" >"$d/release-signing-key.asc"
  echo "sig:${2:-$FPR}:$(sha256sum "$d/SHA256SUMS" | cut -d' ' -f1)" >"$d/SHA256SUMS.asc"
}

export PATH="$FAKES:$PATH" QD_TEST_LOG="$WORK/log" QD_TEST_SITE="$WORK/site" QD_TEST_LATEST=1.4.2
export QD_GD_RELEASES=https://github.example/releases
SCRIPT="$HERE/install-government-data.sh"
new_server() { export QD_GD_PREFIX="$WORK/server-$1"; mkdir -p "$QD_GD_PREFIX"; : >"$WORK/log"; }
run() { rc=0; bash "$SCRIPT" "$@" >"$WORK/out" 2>&1 </dev/null || rc=$?; }
# shellcheck disable=SC2329 # called through check
said() { grep -qF -- "$1" "$WORK/out"; }
# shellcheck disable=SC2329 # called through check
logged() { grep -qF -- "$1" "$WORK/log"; }
BASE() { echo "$QD_GD_PREFIX/opt/government-data-installer"; }
CODE=qdc1-AbCdEf0123456789
release 1.4.2

# --- refusals ---------------------------------------------------------------------

if ((EUID != 0)); then
  rc=0; QD_GD_PREFIX="" bash "$SCRIPT" --code "$CODE" >"$WORK/out" 2>&1 || rc=$?
  check "not root: refused" test "$rc" = 2
  check "not root: says sudo" said "run it as root"
fi
new_server refusals
run --admin-email a@entity.org
check "no code, no terminal: refused" test "$rc" = 2
check "no code: names --code-file" said "--code-file"
run --code CODE --admin-email a@entity.org
check "the guide's placeholder: refused" said "starts with qdc1-"
run --code "$CODE"
check "no administrator: refused" said "--admin-email ADDRESS is needed"
run --code "$CODE" --admin-email admin@example.org
check "the example address: refused" said "the guide's example"
run --code "$CODE" --admin-email a@entity.org --colour blue
check "an unknown option: refused" said "unknown option --colour"
check "nothing downloaded on a refusal" test ! -s "$WORK/log"

# --- the release is checked before it runs -------------------------------------------

new_server badkey
release 1.4.2 0000000000000000000000000000000000000000
run --code "$CODE" --admin-email a@entity.org
check "another signing key: refused" said "is not the release signing key"
check "another signing key: install.sh not run" test "$(grep -c install.sh "$WORK/log")" = 0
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
check "a changed tarball: install.sh not run" test "$(grep -c install.sh "$WORK/log")" = 0
release 1.4.2

# --- a whole install ----------------------------------------------------------------

new_server whole
printf '\e[200~  qdc1-AbCdEf\r\n0123456789 \e[201~\n' >"$WORK/code.txt"
run --code-file "$WORK/code.txt" --admin-email a@entity.org --platform-version 1.4.0
check "first run: exit 10" test "$rc" = 10
check "first run: the latest release asked" logged "/releases/latest"
check "first run: the code cleaned" logged "[--code] [$CODE]"
check "first run: the tarball's index key and agent" logged "[--index-key] [$(BASE)/1.4.2/index-key.pem] [--agent] [$(BASE)/1.4.2/government-data-agent]"
check "first run: machine name from hostname -f" logged "[--machine-name] [qd-master.example.org]"
check "first run: the server's time zone" logged "[--timezone] [America/Bogota]"
check "first run: Docker installed when missing" logged "[--install-docker]"
check "first run: the administrator" logged "[--admin-email] [a@entity.org]"
check "first run: the platform version" logged "[--version] [1.4.0]"
check "first run: says why the version" said "even if its rollout does not reach"
check "first run: says to send the request" said "Send the certificate request"
check "first run: names where the certificate goes" said "/opt/government-data-installer/certificate.pem"
check "first run: options kept root-only" test "$(stat -c %a "$(BASE)/options")" = 600
check "first run: folder root-only" test "$(stat -c %a "$(BASE)")" = 700
check "first run: the installer checked and kept" test -f "$(BASE)/1.4.2/.verified"
check "first run: the download's leftovers gone" test -z "$(find "$(BASE)" -maxdepth 1 -name '.download.*')"
echo "-----BEGIN CERTIFICATE-----" >"$(BASE)/certificate.pem"
: >"$WORK/log"
QD_TEST_LAKE=1 run
check "second run, no option: lake wait exit 1" test "$rc" = 1
check "second run: certificate picked up" logged "[--certificate] [$(BASE)/certificate.pem]"
check "second run: remembered options" logged "[--admin-email] [a@entity.org] [--version] [1.4.0]"
check "second run: remembered code" logged "[--code] [$CODE]"
check "second run: nothing downloaded" test "$(grep -c '^curl' "$WORK/log")" = 0
check "second run: says to join the lake" said "Settings → Machines, add a lake machine"
check "second run: says to run again" said "sudo bash install-government-data.sh"
: >"$WORK/log"
run --timezone UTC
check "third run: installed" test "$rc" = 0
check "third run: an option replaced" logged "[--timezone] [UTC]"
check "third run: others kept" logged "[--machine-name] [qd-master.example.org]"
check "third run: says installed" said "Government Data is installed"

# --- a given release, a given certificate, install.sh's options ------------------------

new_server given
release 1.4.1
echo "-----BEGIN CERTIFICATE-----" >"$WORK/certificate.pem"
run --code "$CODE" --admin-email a@entity.org --installer-version 1.4.1 --machine-name m1.entity.org \
  --certificate "$WORK/certificate.pem" -- --address 10.0.0.5
check "given release: installed" test "$rc" = 0
check "given release: latest not asked" test "$(grep -c '/releases/latest' "$WORK/log")" = 0
check "given release: its tarball" logged "/download/v1.4.1/government-data-installer-1.4.1.tar.gz"
check "given certificate: kept and handed" logged "[--certificate] [$(BASE)/certificate.pem]"
check "after --: handed to install.sh" logged "[--address] [10.0.0.5]"
: >"$WORK/log"
run
check "after --: remembered" logged "[--address] [10.0.0.5]"
: >"$WORK/log"
run --
check "a bare --: forgets them" test "$(grep -c -- '--address' "$WORK/log")" = 0
echo "not a certificate" >"$WORK/bad.pem"
run --certificate "$WORK/bad.pem"
check "a certificate that is not PEM: refused" said "is not a PEM certificate"

# --- an enrolment token -------------------------------------------------------------

new_server token
printf ' tok-123\r\n' >"$WORK/token.txt"
run --code "$CODE" --admin-email a@entity.org --token-file "$WORK/token.txt"
check "token: handed to install.sh" logged "[--token] [tok-123]"
check "token: kept root-only" test "$(stat -c %a "$(BASE)/token")" = 600
mkdir -p "$QD_GD_PREFIX/etc/government-data/enrolment"
echo cert >"$QD_GD_PREFIX/etc/government-data/enrolment/certificate.pem"
: >"$WORK/log"
run
check "token: not handed once enrolled" test "$(grep -c -- '--token' "$WORK/log")" = 0

# --- stamped release ----------------------------------------------------------------

new_server stamped
sed 's/^INSTALLER_RELEASE=""/INSTALLER_RELEASE="1.4.1"/' "$SCRIPT" >"$WORK/stamped.sh"
rc=0; bash "$WORK/stamped.sh" --code "$CODE" --admin-email a@entity.org >"$WORK/out" 2>&1 </dev/null || rc=$?
check "stamped: its own release" logged "/download/v1.4.1/"
check "stamped: latest not asked" test "$(grep -c '/releases/latest' "$WORK/log")" = 0

exit "$FAILED"
