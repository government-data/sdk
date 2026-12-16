#!/usr/bin/env bash
# Installs Government Data on this server (decision 0004 point 1, amended by
# decision 0006): run as root, idempotent (run again, it does only what is
# missing, and resumes an install cut halfway).
#
#   sudo packaging/install.sh --token-file FILE --index-key index-key.pem \
#     --machine-name NAME --agent ./government-data-agent [--enrol-url URL] \
#     [install.sh's other options]
#
#   sudo packaging/install.sh --code CODE \
#     --index-key index-key.pem --machine-name NAME --agent ./government-data-agent \
#     [install.sh's other options]
#
#   sudo packaging/install.sh --installation ID --bucket NAME \
#     --trust-anchor-arn ARN --profile-arn ARN --role-arn ARN \
#     --index-key index-key.pem --domain APP_DOMAIN --machine-name NAME \
#     --agent ./government-data-agent \
#     [--certificate signed.pem] [--channel stable] [--region us-east-1] \
#     [--signing-helper FILE] [--version V] [--updater-name NAME] \
#     [--tls-mode file|acme] [--tls-cert FILE --tls-key FILE] [--acme-email ADDRESS] \
#     [--install-docker] [--admin-email ADDRESS [--admin-link]] [--timezone ZONE] [--root DIR] \
#     [--address IP] [--helper-image REPO@sha256:DIGEST]
#
#   sudo packaging/install.sh --installation ID \
#     --origin-url https://releases.example.org/qd --origin-auth none|mtls \
#     --registry registry.example.org:5000/qd [--registry-auth basic|mtls|none \
#     --registry-username NAME --registry-password-file FILE] \
#     --index-key index-key.pem --domain APP_DOMAIN --machine-name NAME \
#     --agent ./government-data-agent [--certificate signed.pem] [...]
#
# The release origin (decision 0033): --bucket and the three ARNs name an S3
# bucket at AWS read with Roles Anywhere, and its account's ECR (agent.toml
# [aws], as before). --origin-url names any origin, written as [origin]:
# s3://bucket[/prefix] (--origin-auth roles-anywhere with the three ARNs
# and --region, access-key with --access-key-file, none; --origin-endpoint
# for an S3-compatible service) or https://host[:port]/path (--origin-auth
# mtls, the enrolment certificate presented, or none); --registry
# host[:port][/path] any OCI registry (optional with roles-anywhere: the
# account's ECR), --registry-auth basic|mtls|none (default none, ecr for
# the account's ECR); --origin-ca-file a private CA both are checked with.
# Secrets go only to 0600 files under /etc/government-data/origin/ (an access
# key file holds TOML access_key_id and secret_access_key; a registry
# password file its one line), never in agent.toml. aws_signing_helper is
# installed only for roles-anywhere. The trust is the same whatever the
# transport: the signed index, the packages' SHA-256, digest-pinned images.
#
# --helper-image REPO@sha256:DIGEST names, in agent.toml, the image the agent
# runs to empty a module's volume before a restore and to write the other
# machines' names into running containers (and that prepare pulls), when the
# installation's registry does not hold it at the default
# <account>.dkr.ecr.<region>.amazonaws.com/<project>/tools/busybox, <project>
# the installation role's name without -installation (government-data when it
# is named otherwise: a release path of another project prefix follows it).
# Without it, a helper_image already in agent.toml is kept.
#
# --token-file FILE (or --token TOKEN), the installation's one-time
# enrolment token (decision 0035: install-government-data.sh registers the
# installation with the enrolment service and gets it from the e-mailed
# code; or the publisher's `qsdk new-installation`): the agent asks the
# service (--enrol-url, default this installer's ENROL_URL below) for the
# installation code (/v1/redeem) and, at step 4, the server's certificate
# (/v1/certificate): no request to sign by hand, no exit 10. The code is
# kept in /etc/government-data/enrolment/code, so a run again needs neither
# --code nor the token (spent once the certificate is there).
#
# --code CODE, the installation code `qsdk new-installation` printed
# (decision 0018), gives --installation, --region, --bucket, the three ARNs,
# --channel and --domain; the agent (--agent, or the one installed) reads
# it. One of those options given too must equal the code's, or it is
# refused. The pinned index key must be the one the code names (its DER's
# SHA-256). The code is not a secret.
#
# 1. Docker and the system-wide Compose plugin, at least Docker Engine
#    29.4.1 and Compose 5.1.3, or it refuses. With --install-docker and no
#    Docker, on Ubuntu 24.04 or 22.04 or Debian 12, it installs Docker from
#    Docker's own apt repository (its key checked by fingerprint) at the
#    versions pinned in docker-apt.sh; a Docker already there is never
#    changed (decision 0007 point 1).
# 2. /etc/government-data, /opt/government-data, /var/lib/government-data; and a cap
#    of 200 MB on the systemd journal, /etc/systemd/journald.conf.d/qd.conf
#    (decision 0027): the agent and the qd-* units log to journald, which is
#    only a buffer until the observability module's Alloy ships the lines to
#    the lake's Loki. Written, and journald restarted, only when it differs.
#    The server's own operating-system updates are not the platform's
#    (decision 0031, amended 2026-12-10): its IT keeps them with its own
#    process; install.sh changes nothing in apt beyond installing Docker with
#    --install-docker. `qd doctor` reports, as warnings for IT, a reboot or
#    security updates pending and a Docker engine below the supported one.
#    --security-updates (from before) is accepted and ignored.
# 3. The binaries: the agent in /var/lib/government-data/agent (where it
#    replaces itself with the agent a platform version ships, its unit's
#    guard in /usr/local/lib/government-data putting the previous one back when
#    a new one does not start), linked from /usr/local/bin; aws_signing_helper
#    in /usr/local/bin checked by SHA-256;
#    qd, the short name a person types, a link to government-data-agent. Any
#    other qd already there is refused (exit 2) before anything changes.
# 4. The enrolment: the agent (`qd enrol`) makes the key and the request;
#    with a token, the enrolment service signs it at once;
#    with no signed certificate yet it prints the request and exits 10:
#    have it signed on the operator's machine (`qsdk sign-enrolment`),
#    then run it again with --certificate. Only the agent goes on the
#    server: --sdk is refused (exit 2), and a qsdk or quality-sdk left in
#    /usr/local/bin by an earlier install is noticed, not removed.
# 5. agent.toml (no secret).
# 5c. This server's names: when the machine name (--machine-name) or the
#    domain does not resolve here, a line of /etc/hosts gives it the
#    server's address (QD_CORE_ADDRESS below), marked
#    `# government-data install`: `qd doctor` and the core reach them so
#    with no DNS; the join commands carry the address for the joining
#    machines (core's join.sh --master-address).
# 6. The core's files beside its versions, in /opt/government-data/core
#    (core decisions 0080, 0081, 0082): .env (0600), secrets/ (the database
#    URL for the API's user, uid 65532; PostgreSQL's password for its user,
#    uid 70; the secrets of the core's module.yaml, uid 65532: the
#    lake's STS issuer's keys and the OIDC
#    provider's signing keys), certs/ (Traefik's default certificate,
#    self-signed), ca/,
#    internal/ and machine/. The web's certificate (core decision 0087),
#    QD_TLS_MODE: `file` (the default) serves certs/local.crt, the
#    certificate of --tls-cert and --tls-key (their public keys must match)
#    or, without them, one the installation's CA signs once it has one
#    (self-signed before), which the joining machines and the modules'
#    OIDC clients trust through that CA; `acme` is Let's Encrypt by
#    HTTP-01 (public DNS for --domain, port 80 open), and needs
#    --acme-email, its contact. Its default certificate (certs/local.crt) then
#    names no domain of the installation (default.invalid): Traefik asks
#    Let's Encrypt only for a domain none of its certificates names. A run with other values changes only those
#    lines of an existing .env. QD_CORE_ADDRESS is this server's address
#    on the network the joined machines reach it by (--address, IPv4 or
#    IPv6); without --address an existing .env's is kept, and with none
#    it is the source address of this server's default route (`ip -4
#    route get`), printed; with no such route it is refused. On an
#    installed server, a changed .env line has Compose recreate the core's
#    services that read it (traefik, api, web) and the agent is restarted,
#    so it hands the new API the clusters' registry token at once; a new
#    certificate recreates Traefik.
# 7. `government-data-agent install`, three runs (decision 0006), with the
#    core's first-start commands between them (core decision 0082): after
#    prepare (exit 4) `ca-init`, `up -d postgres` without waiting and
#    `app-machine`; after the start (exit 3) `updater-certificate` and
#    internal.yml and machines-ca.crt into internal/; the third provisions
#    and starts the modules that need the core (OIDC clients, a database),
#    then verifies.
#    The agent's runs show short progress lines here ("images 3/24",
#    "waiting for a lake machine…"; QD_INSTALL_OUTPUT=human) and keep their
#    JSON log in /var/lib/government-data/updater/install.log. The core's
#    one-shots run with Compose's progress off and orphan containers of the
#    core's project left alone and unremarked (COMPOSE_IGNORE_ORPHANS).
#    The third run waits up to 60 minutes for a lake machine to be joined
#    and approved, with a line every two minutes; none by then, it pauses
#    (exit 13), which is no failure and sends no failure report: run this
#    again once the lake machine is approved (Ctrl-C during the wait is
#    safe too: a run again resumes).
#    A run cut between them is resumed: before the agent's next run, once
#    the agent's install.json says the version is prepared, every one-shot
#    whose output is missing (ca/ca.crt, machine/machine.pem, internal/'s
#    two files once the updater's certificate is there) runs, in order.
# 8. The agent's systemd unit, enabled; restarted when it or the agent
#    given with --agent changed.
# 9. With --admin-email: the core's `server admin-access` (core decision
#    0086) creates that first administrator, pending, and its one-time link
#    to choose the password is printed here, to this terminal only: no
#    password exists, the link is written to no file. It is printed as soon
#    as the core runs, before the agent's run that provisions the modules
#    and waits for a lake machine (up to 60 minutes), with what to do next,
#    in order, while no lake machine is approved (`government-data-agent
#    lake-ready`): open the link, choose the password, Settings → Machines,
#    add a lake machine, run its join command there, approve it; the
#    install goes on by itself. With a web certificate the installation's
#    CA signs (no --tls-cert, not acme), it says where that CA is, its
#    SHA-256 and how to trust it, here and at the end. A run that resumes
#    an unfinished install (after that wait ran out) prints a fresh one
#    while the password is not chosen (the core gives none once it is). At
#    the end of a run that printed it, it is not printed again. Once
#    installed, a run that printed none prints it only once: a run after
#    the link was printed (`$VAR/updater/admin-link-printed`, which holds
#    no link) prints none, so running this again (another option changed)
#    does not replace the link already handed out (load test 2026-12-09,
#    finding 12); `qd admin-link ADDRESS` asks for a new one, as
#    --admin-link here does.
# 10. With --timezone, once installed: the platform's time zone (an IANA
#    name, America/Bogota or UTC) set with the core's `server timezone set`
#    (core decision 0079); the core checks the name. Without it the platform
#    stays on UTC, or on what was set before (decision 0007 point 5).
#
# --restore-from KIT [--restore-name NAME] (decision 0034): a new server
# made the installation of the recovery kit KIT (`qd backup kit` of the lost
# master) from its newest copy in the lake (or NAME), at the copy's version,
# with the lost master's machine name, domain and address (step 5b).
#
# A server whose agent.toml names another installation is refused (exit 2)
# before anything changes: it is reinstalled, not taken over.
#
# It names only the core, the hub every installation has (sdk decision
# 0026: every module requires it). A core .env from before the core's new database names or without
# QD_TLS_MODE is refused (exit 2) before anything changes: that
# installation is moved by reinstall and restore (core decision 0088).
#
# --root DIR lays everything out under DIR, never calls systemctl and, when
# not run as root, says which owner each file would get (tests).
#
# Exit status: 0 installed; 2 usage or refusal; 10 waiting for the signed
# enrolment certificate; 12 a restore waiting for its commands; 13 paused,
# waiting for a lake machine to be joined and approved (run it again then);
# 130 interrupted (run it again to resume); 1 a step failed (run it again
# to resume).
set -euo pipefail
umask 077

# The enrolment service (decision 0035): tools/release-installer.sh writes
# the release side's URL here; GD_ENROL_URL or --enrol-url give another.
ENROL_URL="${GD_ENROL_URL:-}"

HELPER_URL="https://rolesanywhere.amazonaws.com/releases/1.8.6/X86_64/Linux/Amzn2023/aws_signing_helper"
HELPER_SHA256="${QD_SIGNING_HELPER_SHA256:-3553fdc515e5682541a9ebdd37031ec7f461169aa13ccbb6fbd5b7259644113d}"
HERE="$(cd "$(dirname "$0")" && pwd)"
PG_UID=70  # PostgreSQL's image user
APP_UID=65532 # the API's and its one-shots' user

die() { echo "error: $*" >&2; exit 2; }
fail() { echo "error: $*" >&2; exit 1; }
say() { echo "install: $*"; }

declare -A A=([channel]=stable [region]=us-east-1 [updater-name]=updater)
declare -A GIVEN=()
while (($#)); do
  case "$1" in
  -h | --help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
  --install-docker) A[install-docker]=yes; shift ;;
  --admin-link) A[admin-link]=yes; shift ;;
  --*) [[ $# -ge 2 ]] || die "$1 needs a value"; A[${1#--}]="$2"; GIVEN[${1#--}]=yes; shift 2 ;;
  *) die "unexpected argument $1" ;;
  esac
done
[[ -z "${A[sdk]:-}" ]] ||
  die "--sdk is no longer used: the agent enrols the server (qd enrol); run this again without --sdk"
for k in "${!A[@]}"; do
  case "$k" in
  code | token | token-file | enrol-url | installation | channel | region | bucket | trust-anchor-arn | profile-arn | role-arn | index-key | \
    certificate | domain | machine-name | tls-mode | tls-cert | tls-key | acme-email | agent | signing-helper | \
    version | updater-name | address | helper-image | security-updates | \
    install-docker | admin-email | admin-link | timezone | root | \
    origin-url | origin-auth | origin-endpoint | origin-ca-file | access-key-file | \
    registry | registry-auth | registry-username | registry-password-file | \
    restore-from | restore-name) ;;
  *) die "unknown option --$k" ;;
  esac
done
[[ -z "${A[security-updates]+x}" ]] ||
  say "--security-updates is no longer used and is ignored: the server's OS updates are its IT's (qd doctor warns when some are pending)"
[[ -z "${A[restore-from]:-}" || -f "${A[restore-from]}" ]] || die "--restore-from ${A[restore-from]} does not exist"
[[ -z "${A[restore-name]:-}" || -n "${A[restore-from]:-}" ]] || die "--restore-name goes with --restore-from"
[[ -z "${A[helper-image]:-}" || "${A[helper-image]}" =~ ^[A-Za-z0-9][A-Za-z0-9._/:-]*@sha256:[0-9a-f]{64}$ ]] ||
  die "--helper-image must be REPO@sha256:<64 hex>"
# The agent that reads a code and asks the enrolment service: --agent, or
# the one installed.
decoder() {
  local d="${A[agent]:-${A[root]:-}/usr/local/bin/government-data-agent}"
  if [[ -n "${A[agent]:-}" ]]; then
    [[ -e "$d" ]] || die "--agent $d does not exist"
    [[ -f "$d" ]] || die "--agent $d is not a file"
    [[ -x "$d" ]] || die "--agent $d is not executable: run chmod +x $d, then run this again"
  fi
  [[ -x "$d" ]] || die "$1 needs the agent: give --agent"
  printf '%s' "$d"
}
# The enrolment token (decision 0035): the code from the service, unless
# kept from an earlier run. A token given inline goes to a 0600 file.
SAVED_CODE="${A[root]:-}/etc/government-data/enrolment/code"
TOKEN_FILE="" ENROL_AT=""
if [[ -n "${A[token]:-}${A[token-file]:-}" ]]; then
  [[ -z "${A[code]:-}" ]] || die "--token and --code are two ways to enrol: give one"
  [[ -z "${A[token]:-}" || -z "${A[token-file]:-}" ]] || die "--token and --token-file: give one"
  ENROL_AT="${A[enrol-url]:-$ENROL_URL}"
  [[ -n "$ENROL_AT" ]] || die "--token needs the enrolment service: give --enrol-url URL (this installer names none)"
  if [[ -n "${A[token-file]:-}" ]]; then
    [[ -f "${A[token-file]}" ]] || die "--token-file ${A[token-file]} does not exist"
    TOKEN_FILE="${A[token-file]}"
  else
    TOKEN_FILE="$(mktemp)"
    trap 'rm -f "$TOKEN_FILE"' EXIT
    printf '%s\n' "${A[token]}" >"$TOKEN_FILE"
  fi
  token_agent="$(decoder --token)"
  "$token_agent" token check "$(<"$TOKEN_FILE")" >/dev/null || die "the enrolment token is not one (see above): copy it again"
  if [[ -s "$SAVED_CODE" ]]; then
    A[code]="$(<"$SAVED_CODE")"
  else
    A[code]="$("$token_agent" code redeem --token-file "$TOKEN_FILE" --enrol-url "$ENROL_AT")" ||
      die "the enrolment service gave no installation code for the token (see above)"
  fi
elif [[ -z "${A[code]:-}" && -z "${A[installation]:-}" && -s "$SAVED_CODE" ]]; then
  # A run again after enrolling with a token: the code kept then.
  A[code]="$(<"$SAVED_CODE")"
fi
# The installation code: the agent decodes it (one parser, in Rust), and
# its key=value lines fill the options it carries.
declare -A CODE=()
if [[ -n "${A[code]:-}" ]]; then
  decoder="$(decoder --code)"
  lines="$("$decoder" code show "${A[code]}")" || die "--code is not an installation code (see above)"
  while IFS='=' read -r key value; do
    case "$key" in
    installation | region | bucket | channel | domain) opt=$key ;;
    trust_anchor_arn | profile_arn | role_arn) opt=${key//_/-} ;;
    index_key_sha256) CODE[$key]=$value; continue ;;
    *) die "the agent read an unknown field $key from --code" ;;
    esac
    if [[ -n "${GIVEN[$opt]:-}" && "${A[$opt]}" != "$value" ]]; then
      die "--$opt ${A[$opt]} differs from the code's $value"
    fi
    A[$opt]=$value
  done <<<"$lines"
  [[ -n "${CODE[index_key_sha256]:-}" ]] || die "the agent read no index key from --code"
fi
# The origin: [aws] (--bucket and the ARNs) or [origin] (--origin-url).
if [[ -n "${A[origin-url]:-}" ]]; then
  [[ -z "${A[bucket]:-}" ]] || die "--bucket and --origin-url name the origin twice: give one (s3://BUCKET[/prefix])"
  [[ -n "${A[origin-auth]:-}" ]] || die "--origin-url needs --origin-auth (--help)"
  case "${A[origin-url]}" in
  s3://*) [[ "${A[origin-auth]}" =~ ^(roles-anywhere|access-key|none)$ ]] ||
    die "--origin-auth of an s3:// origin is roles-anywhere, access-key or none" ;;
  https://*) [[ "${A[origin-auth]}" =~ ^(mtls|none)$ ]] ||
    die "--origin-auth of an https:// origin is mtls or none" ;;
  *) die "--origin-url is s3://BUCKET[/prefix] or https://HOST[:PORT]/PATH" ;;
  esac
  if [[ "${A[origin-auth]}" == roles-anywhere ]]; then
    ORIGIN_REQUIRED=(trust-anchor-arn profile-arn role-arn)
  else
    for k in trust-anchor-arn profile-arn role-arn; do
      [[ -z "${A[$k]:-}" ]] || die "--$k is for --origin-auth roles-anywhere only"
    done
    ORIGIN_REQUIRED=(registry)
  fi
  [[ "${A[origin-auth]}" == roles-anywhere || -z "${A[signing-helper]:-}" ]] ||
    die "--signing-helper is for --origin-auth roles-anywhere only"
  [[ "${A[origin-auth]}" != access-key || -n "${A[access-key-file]:-}" ]] ||
    die "--origin-auth access-key needs --access-key-file"
  if [[ "${A[registry-auth]:-}" == basic ]]; then
    [[ -n "${A[registry-username]:-}" && -n "${A[registry-password-file]:-}" ]] ||
      die "--registry-auth basic needs --registry-username and --registry-password-file"
  fi
  for k in access-key-file registry-password-file origin-ca-file; do
    [[ -z "${A[$k]:-}" || -f "${A[$k]}" ]] || die "--$k ${A[$k]} does not exist"
  done
  for k in origin-url origin-endpoint registry registry-auth registry-username region; do
    [[ "${A[$k]:-}" != *[\"\\]* ]] || die "--$k holds a quote or a backslash"
  done
else
  for k in origin-auth origin-endpoint origin-ca-file access-key-file registry registry-auth registry-username registry-password-file; do
    [[ -z "${A[$k]:-}" ]] || die "--$k goes with --origin-url (--help)"
  done
  ORIGIN_REQUIRED=(bucket trust-anchor-arn profile-arn role-arn)
fi
for k in installation "${ORIGIN_REQUIRED[@]}" domain machine-name; do
  [[ -n "${A[$k]:-}" ]] || die "--$k is required (--help)"
done
[[ "${A[channel]}" =~ ^(stable|patch)$ ]] || die "--channel is stable or patch"
# The app domain and the machine name are different names: the modules map
# both to the host (two extra_hosts entries of one name are refused), and
# the public and internal routers would share one Host.
[[ "${A[domain],,}" != "${A[machine-name],,}" ]] ||
  die "--machine-name ${A[machine-name]} is the app domain (--domain or the code's): give this server's own machine name"
# An --address given is checked here, before anything changes; without
# it, the address is found once the .env's place is known (below).
OCTET='(25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])'
is_address() { [[ "$1" =~ ^$OCTET(\.$OCTET){3}$ || "$1" =~ ^[0-9A-Fa-f]*:[0-9A-Fa-f:]+$ ]]; }
[[ -z "${A[address]:-}" ]] || is_address "${A[address]}" ||
  die "--address ${A[address]} is not an IP address: give this server's address on the network the joined machines reach it by"
TLS_MODE="${A[tls-mode]:-file}"
case "$TLS_MODE" in
file)
  [[ -z "${A[acme-email]:-}" ]] || die "--acme-email is for --tls-mode acme only"
  if [[ -n "${A[tls-cert]:-}${A[tls-key]:-}" ]]; then
    [[ -n "${A[tls-cert]:-}" && -n "${A[tls-key]:-}" ]] || die "--tls-cert and --tls-key go together"
  fi
  ;;
acme)
  [[ -z "${A[tls-cert]:-}${A[tls-key]:-}" ]] || die "--tls-cert and --tls-key are for --tls-mode file only"
  [[ -n "${A[acme-email]:-}" ]] || die "--tls-mode acme needs --acme-email (Let's Encrypt's contact)"
  email_re='^[^@[:space:]="\|&]+@[^@[:space:]="\|&]+\.[^@[:space:]="\|&]+$'
  [[ "${A[acme-email]}" =~ $email_re ]] || die "--acme-email is not an e-mail address (Let's Encrypt's contact)"
  ;;
*) die "--tls-mode is file or acme" ;;
esac
if [[ -n "${A[tls-cert]:-}" ]]; then
  [[ -f "${A[tls-cert]}" && -f "${A[tls-key]}" ]] || die "--tls-cert or --tls-key does not exist"
  cert_pub="$(openssl x509 -in "${A[tls-cert]}" -noout -pubkey 2>/dev/null)" ||
    die "--tls-cert is not a PEM certificate"
  # A key with a passphrase is refused too: Traefik could not read it.
  key_pub="$(openssl pkey -in "${A[tls-key]}" -passin pass: -pubout 2>/dev/null)" ||
    die "--tls-key is not a PEM private key without a passphrase"
  [[ "$cert_pub" == "$key_pub" ]] || die "--tls-key is not the key of --tls-cert"
  openssl x509 -in "${A[tls-cert]}" -noout -checkhost "${A[domain]}" 2>/dev/null | grep -q 'does match' ||
    echo "warning: --tls-cert does not name --domain ${A[domain]}" >&2
fi
[[ "${A[installation]}" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] || die "--installation is not an id"
[[ -z "${A[admin-email]:-}" || "${A[admin-email]}" =~ ^[^@[:space:]=]+@[^@[:space:]=]+\.[^@[:space:]=]+$ ]] ||
  die "--admin-email is not an e-mail address"
[[ -z "${A[timezone]:-}" || "${A[timezone]}" =~ ^[A-Za-z][A-Za-z0-9_+/-]*$ ]] ||
  die "--timezone is not a time zone name (America/Bogota, UTC)"

ROOT="${A[root]:-}"
if [[ -z "$ROOT" && $EUID -ne 0 ]]; then die "run it as root"; fi
ETC="$ROOT/etc/government-data" OPT="$ROOT/opt/government-data" VAR="$ROOT/var/lib/government-data"
BIN="$ROOT/usr/local/bin" MOD="$OPT/core"
AGENT=("$BIN/government-data-agent")
if [[ -n "$ROOT" ]]; then AGENT+=(--root "$ROOT"); fi

# qd is the agent's short name, a link install.sh makes: another qd at that
# path (a file, or a link elsewhere) is not replaced.
if [[ -e "$BIN/qd" || -L "$BIN/qd" ]] && [[ "$(readlink "$BIN/qd")" != government-data-agent ]]; then
  die "$BIN/qd exists and is not the link to government-data-agent: move it away, then run this again"
fi

# An installation made before the core's new names (government_data,
# government_data_app) or before QD_TLS_MODE is not installed over: it is
# moved by reinstall and restore (core decision 0088). Refused before
# anything changes.
if [[ -f "$MOD/.env" ]]; then
  old_env() { sed -n "s/^$1=//p" "$MOD/.env" | tail -1; }
  if [[ "$(old_env POSTGRES_DB)" != government_data || "$(old_env APP_DB_USER)" != government_data_app ]] ||
    ! grep -q '^QD_TLS_MODE=' "$MOD/.env"; then
    die "$MOD/.env predates the database names government_data and government_data_app or QD_TLS_MODE: \
this installation is not installed over or updated in place; move it by reinstall and restore"
  fi
fi

# This server's address, which the joined machines resolve its names to
# (core ruling 106). Without --address: the .env's, or the source address
# of the default route, said so; never left empty (the core would hand the
# joined machines no QD_CORE_ADDR).
kept_address=""
given_address="${A[address]:-}"
[[ ! -f "$MOD/.env" ]] || kept_address="$(sed -n 's/^QD_CORE_ADDRESS=//p' "$MOD/.env" | tail -1)"
# With --restore-from the copy's .env names it (step 5b).
if [[ -z "${A[address]:-}" && -z "$kept_address" && -z "${A[restore-from]:-}" ]]; then
  A[address]="$(ip -4 route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p' | head -1)" || true
  is_address "${A[address]}" ||
    die "no --address and no default route to take this server's address from: give --address IP, its address on the network the joined machines reach it by"
  say "no --address: using ${A[address]}, the source address of this server's default route, as the address the joined machines reach it by (--address IP chooses another)"
fi

# Another installation's agent.toml: this server is reinstalled, not taken
# over (decision 0018; no transition from an earlier installation).
if [[ -f "$ETC/agent.toml" ]]; then
  here="$(sed -n 's/^installation = "\(.*\)"$/\1/p' "$ETC/agent.toml" | head -1)"
  [[ "$here" == "${A[installation]}" ]] ||
    die "$ETC/agent.toml is installation $here, not ${A[installation]}: reinstall this server instead"
fi
# The index key to pin (given, or pinned before) is the code's: its DER's
# SHA-256. A key that is not PEM hashes as nothing and is refused too.
if [[ -n "${CODE[index_key_sha256]:-}" ]]; then
  key_file="${A[index-key]:-$ETC/index-key.pem}"
  [[ -f "$key_file" ]] || die "the index's public key is not pinned: give --index-key"
  key_sha="$({ openssl pkey -pubin -in "$key_file" -outform DER 2>/dev/null || true; } | sha256sum | cut -d' ' -f1)"
  [[ "$key_sha" == "${CODE[index_key_sha256]}" ]] || die "$key_file is not the index key the code names"
fi

own() { # own UID PATH...
  local uid=$1; shift
  if ((EUID == 0)); then chown "$uid:$uid" "$@"; else say "owner $uid: $*"; fi
}

# --- 1. Docker and the system-wide Compose plugin -------------------------------

# shellcheck source=packaging/docker-apt.sh
. "$HERE/docker-apt.sh"
DOCKER_APT_ROOT="$ROOT"
SUPPORTED="Ubuntu 24.04 or 22.04, or Debian 12"
NEEDED="Docker Engine $DOCKER_FLOOR_ENGINE or newer with the Compose plugin $DOCKER_FLOOR_COMPOSE or newer"
# QD_DOCKER_BIN: the docker command looked for (the tests name an absent one).
if ! command -v "${QD_DOCKER_BIN:-docker}" >/dev/null; then
  [[ -n "${A[install-docker]:-}" ]] ||
    die "Docker is not installed: give --install-docker ($SUPPORTED), or install $NEEDED"
  distro="$(docker_apt_distro "$ROOT/etc/os-release")" ||
    die "--install-docker supports $SUPPORTED only: install $NEEDED yourself"
  read -r d_id d_version d_codename <<<"$distro"
  say "Docker $DOCKER_ENGINE_VERSION from Docker's apt repository"
  docker_apt_repository "$d_id" "$d_codename" || fail "could not add Docker's apt repository"
  read -ra packages < <(docker_apt_packages "$d_id" "$d_version" "$d_codename")
  docker_apt_install "${packages[@]}" || fail "could not install Docker"
  [[ -n "$ROOT" ]] || systemctl enable --now docker
elif [[ -n "${A[install-docker]:-}" ]]; then
  say "Docker is already installed: not changed"
fi
engine="$(docker version --format '{{.Server.Version}}' 2>/dev/null)" || die "Docker does not answer (docker version): is it running?"
docker_version_at_least "$engine" "$DOCKER_FLOOR_ENGINE" || die "Docker Engine $engine is too old: $NEEDED"
compose="$(docker compose version --short 2>/dev/null)" || die "the Docker Compose plugin is not installed"
docker_version_at_least "$compose" "$DOCKER_FLOOR_COMPOSE" || die "the Compose plugin $compose is too old: $NEEDED"
plugin=""
for d in /usr/libexec/docker/cli-plugins /usr/lib/docker/cli-plugins /usr/local/lib/docker/cli-plugins \
  /usr/local/libexec/docker/cli-plugins; do
  [[ -x "$ROOT$d/docker-compose" ]] && plugin="$ROOT$d/docker-compose"
done
[[ -n "$plugin" ]] || die "the Compose plugin must be installed system-wide (the agent's unit hides /root/.docker)"

# --- 2. The directories ----------------------------------------------------------

mkdir -p "$ETC/enrolment" "$ETC/internal" "$MOD" "$VAR" "$BIN" "$ROOT/etc/systemd/system"
chmod 0700 "$ETC" "$ETC/enrolment" "$VAR"
# The module's folder is read by its containers' users (PostgreSQL's,
# uid 70, core#42): /opt/government-data is only crossed.
chmod 0711 "$OPT"
chmod 0755 "$MOD"

# The journal's cap (decision 0027): only a buffer, as the containers'
# logs are (the `local` driver, 2 files of 10 MB each).
JOURNALD_CONF="$ROOT/etc/systemd/journald.conf.d/qd.conf"
journald_text='# Government Data (sdk decision 0027): the journal is only a buffer until the
# observability module'"'"'s Alloy ships its lines to the lake'"'"'s Loki.
[Journal]
SystemMaxUse=200M'
if [[ ! -f "$JOURNALD_CONF" || "$(<"$JOURNALD_CONF")" != "$journald_text" ]]; then
  # 0755 as systemd ships it (the script runs under umask 077).
  install -d -m 0755 "${JOURNALD_CONF%/*}"
  printf '%s\n' "$journald_text" >"$JOURNALD_CONF.new"
  chmod 0644 "$JOURNALD_CONF.new"
  mv -f "$JOURNALD_CONF.new" "$JOURNALD_CONF"
  if [[ -n "$ROOT" ]]; then
    say "under --root: journald not restarted for its new cap"
  else
    systemctl restart systemd-journald
    say "the journal is capped at 200 MB ($JOURNALD_CONF)"
  fi
fi

# --- 3. The binaries ---------------------------------------------------------------

put_bin() { # put_bin SOURCE NAME
  if [[ -n "$1" ]]; then
    [[ -f "$1" ]] || die "$1 does not exist"
    install -m 0755 "$1" "$BIN/$2.new" && mv -f "$BIN/$2.new" "$BIN/$2"
  fi
  [[ -x "$BIN/$2" ]] || die "$2 is not installed: give --${3:-$2}"
}
# The agent runs from /var/lib/government-data/agent, where it can replace
# itself with the agent a platform version ships (gap 6);
# /usr/local/bin/government-data-agent is a link to it. An agent installed
# before (a file in /usr/local/bin) is moved there. Its unit's guard puts
# the previous agent back when a new one does not start.
put_agent() {
  local home="$VAR/agent" link="$BIN/government-data-agent" src="${A[agent]:-}"
  mkdir -p "$home" && chmod 0755 "$home"
  if [[ -z "$src" && -f "$link" && ! -L "$link" ]]; then src="$link"; fi
  if [[ -n "$src" ]]; then
    [[ -f "$src" ]] || die "$src does not exist"
    if ! cmp -s "$src" "$home/government-data-agent"; then
      # Another agent where one ran (here or, before, in /usr/local/bin):
      # the running service is restarted into it.
      if [[ -n "${A[agent]:-}" ]] && [[ -e "$home/government-data-agent" || -f "$link" && ! -L "$link" ]]; then
        AGENT_CHANGED=yes
      fi
      install -m 0755 "$src" "$home/government-data-agent.new" && mv -f "$home/government-data-agent.new" "$home/government-data-agent"
    fi
    # Put by hand: a release agent's trial in course is over.
    rm -f "$home/pending"
  fi
  [[ -x "$home/government-data-agent" ]] || die "government-data-agent is not installed: give --agent"
  if [[ "$(readlink "$link" 2>/dev/null)" != ../../../var/lib/government-data/agent/government-data-agent ]]; then
    ln -sfn ../../../var/lib/government-data/agent/government-data-agent "$link.new" && mv -Tf "$link.new" "$link"
  fi
  install -D -m 0755 "$HERE/systemd/government-data-agent-guard" "$ROOT/usr/local/lib/government-data/government-data-agent-guard"
}
put_agent
for old in qsdk quality-sdk; do
  [[ ! -e "$BIN/$old" ]] || say "$BIN/$old is no longer used on a server (the agent enrols it): it may be deleted"
done
[[ -L "$BIN/qd" ]] || ln -s government-data-agent "$BIN/qd"
helper="${A[signing-helper]:-}"
# Roles Anywhere's helper: for an origin read with it only (an [aws] one, or
# --origin-auth roles-anywhere; one already installed is kept).
ROLES_ANYWHERE=yes
[[ -z "${A[origin-url]:-}" || "${A[origin-auth]}" == roles-anywhere ]] || ROLES_ANYWHERE=
if [[ -z "$ROLES_ANYWHERE" ]]; then
  [[ -z "$helper" ]] || die "--signing-helper is for --origin-auth roles-anywhere only"
elif [[ -z "$helper" && ! -x "$BIN/aws_signing_helper" ]]; then
  helper="$(mktemp)"
  curl -fsSL --proto '=https' "$HELPER_URL" -o "$helper" || fail "could not download aws_signing_helper"
fi
if [[ -n "$helper" ]]; then
  [[ "$(sha256sum "$helper" | cut -d' ' -f1)" == "$HELPER_SHA256" ]] ||
    die "aws_signing_helper does not match its pinned SHA-256"
  install -m 0755 "$helper" "$BIN/aws_signing_helper"
fi

# --- 4. The enrolment ---------------------------------------------------------------

# The release origin moved since the install (decision 0032: the agent
# followed a signed move, or `qd origin set`): agent.toml's origin ([aws],
# or [origin] and its subtables), its secrets' files and the pinned key are
# the agent's now, kept over what this run was given.
ORIGIN_MOVED=
if [[ -f "$ETC/origin/state.json" && -f "$ETC/agent.toml" ]] && grep -q '"moved": {' "$ETC/origin/state.json"; then
  ORIGIN_MOVED=yes
  echo "note: the release origin moved since the install (qd origin show): agent.toml's origin and the pinned index key are kept" >&2
fi
if [[ -n "${A[index-key]:-}" && -z "$ORIGIN_MOVED" ]]; then
  [[ -f "${A[index-key]}" ]] || die "${A[index-key]} does not exist"
  install -m 0644 "${A[index-key]}" "$ETC/index-key.pem"
fi
[[ -f "$ETC/index-key.pem" ]] || die "the index's public key is not pinned: give --index-key"
# The code kept (not a secret): a run again needs neither it nor the token.
if [[ -n "${A[code]:-}" && ! -s "$ETC/enrolment/code" ]]; then
  printf '%s\n' "${A[code]}" >"$ETC/enrolment/code"
  chmod 0644 "$ETC/enrolment/code"
fi
if [[ -n "$TOKEN_FILE" && ! -s "$ETC/enrolment/certificate.pem" ]]; then
  say "the enrolment: this server's certificate from the enrolment service"
  "${AGENT[@]}" enrol --installation "${A[installation]}" --token-file "$TOKEN_FILE" --enrol-url "$ENROL_AT" ||
    die "the enrolment service gave no certificate (see above)"
fi
if [[ ! -f "$ETC/enrolment/private-key.pem" ]]; then
  "${AGENT[@]}" enrol --installation "${A[installation]}" >/dev/null
fi
if [[ -n "${A[certificate]:-}" ]]; then
  [[ -f "${A[certificate]}" ]] || die "${A[certificate]} does not exist"
  install -m 0644 "${A[certificate]}" "$ETC/enrolment/certificate.pem"
fi
if [[ ! -s "$ETC/enrolment/certificate.pem" ]]; then
  echo "The enrolment request, to sign on the operator's machine with \`qsdk sign-enrolment\`:"
  cat "$ETC/enrolment/request.csr"
  echo "Then run this again with --certificate <the signed certificate>."
  exit 10
fi

# --- 5. agent.toml ---------------------------------------------------------------

# The origin's tables: [aws] as decision 0003 wrote it, or [origin].
origin_tables() {
  if [[ -z "${A[origin-url]:-}" ]]; then
    printf '[aws]\nregion = "%s"\nbucket = "%s"\ntrust_anchor_arn = "%s"\nprofile_arn = "%s"\nrole_arn = "%s"\n' \
      "${A[region]}" "${A[bucket]}" "${A[trust-anchor-arn]}" "${A[profile-arn]}" "${A[role-arn]}"
    return
  fi
  printf '[origin]\nurl = "%s"\nauth = "%s"\n' "${A[origin-url]}" "${A[origin-auth]}"
  [[ -z "${A[registry]:-}" ]] || printf 'registry = "%s"\n' "${A[registry]}"
  [[ -z "${A[registry-auth]:-}" ]] || printf 'registry_auth = "%s"\n' "${A[registry-auth]}"
  [[ -z "${A[registry-username]:-}" ]] || printf 'registry_username = "%s"\n' "${A[registry-username]}"
  if [[ "${A[origin-url]}" == s3://* ]]; then
    printf 'region = "%s"\n' "${A[region]}"
    [[ -z "${A[origin-endpoint]:-}" ]] || printf 'endpoint = "%s"\n' "${A[origin-endpoint]}"
  fi
  [[ -z "${A[origin-ca-file]:-}" ]] || printf 'ca_file = "%s"\n' "$ETC/origin/ca.pem"
  if [[ "${A[origin-auth]}" == roles-anywhere ]]; then
    printf '\n[origin.roles_anywhere]\ntrust_anchor_arn = "%s"\nprofile_arn = "%s"\nrole_arn = "%s"\n' \
      "${A[trust-anchor-arn]}" "${A[profile-arn]}" "${A[role-arn]}"
  fi
}
if [[ -n "$ORIGIN_MOVED" ]]; then
  # The origin the agent wrote: every line of [aws], [origin], [origin.*].
  origin_text="$(awk '/^\[/ { keep = ($0 ~ /^\[(aws|origin)\]/ || $0 ~ /^\[origin\./) } keep' "$ETC/agent.toml")"
  grep -Eq '^\[(aws|origin)\]' <<<"$origin_text" || die "agent.toml names no origin: check it (qd origin show)"
else
  origin_text="$(origin_tables)"
  # The secrets, 0600 root's, beside agent.toml; the CA the origin is
  # checked with.
  mkdir -p "$ETC/origin" && chmod 0700 "$ETC/origin"
  [[ -z "${A[access-key-file]:-}" ]] || install -m 0600 "${A[access-key-file]}" "$ETC/origin/access-key"
  [[ -z "${A[registry-password-file]:-}" ]] || install -m 0600 "${A[registry-password-file]}" "$ETC/origin/registry-password"
  [[ -z "${A[origin-ca-file]:-}" ]] || install -m 0644 "${A[origin-ca-file]}" "$ETC/origin/ca.pem"
fi
cat >"$ETC/agent.toml.new" <<EOF
installation = "${A[installation]}"
channel = "${A[channel]}"

$origin_text

[api]
url = "https://${A[machine-name]}/api"
connect = "127.0.0.1:443"
EOF
# The helper image: --helper-image, else the one an earlier run wrote. A TOML
# root key, so it goes before the first table.
helper_image="${A[helper-image]:-}"
if [[ -z "$helper_image" && -f "$ETC/agent.toml" ]]; then
  helper_image="$(sed -n 's/^helper_image = "\(.*\)"$/\1/p' "$ETC/agent.toml" | head -1)"
fi
if [[ -n "$helper_image" ]]; then
  sed -i "/^channel = /a helper_image = \"$helper_image\"" "$ETC/agent.toml.new"
fi
chmod 0644 "$ETC/agent.toml.new"
# The agent reads it before it stays (one parser, in Rust).
[[ ! -f "$ETC/agent.toml" ]] || cp -p "$ETC/agent.toml" "$ETC/agent.toml.before"
mv -f "$ETC/agent.toml.new" "$ETC/agent.toml"
if ! "${AGENT[@]}" config >/dev/null; then
  if [[ -f "$ETC/agent.toml.before" ]]; then mv -f "$ETC/agent.toml.before" "$ETC/agent.toml"; fi
  die "the agent refuses the agent.toml these options make (see above)"
fi
rm -f "$ETC/agent.toml.before"

# --- 5b. A new server restored from a recovery kit (decision 0034) ----------------

# With --restore-from KIT (`qd backup kit` of the lost master), this server
# becomes that installation again instead of a new one: the kit's key, lake
# target and certificate are taken (`qd backup kit import`), the newest
# copy in the lake (or --restore-name NAME) is read back and checked, and
# the installation's files are put in place before anything else is made
# (`qd restore --from-remote … --stage`): every module's .env and secrets,
# the core's CA and the web's certificate. The version installed is the
# copy's. After prepare, once PostgreSQL is started, the modules' volumes,
# the roles and the databases are restored (`--databases`) before the core
# first starts; once installed, `--finish`. The joined machines (the lake,
# the workers) then reach a core with the CA and the records they know: this
# server must have the lost one's machine name and domain. Its address is
# the copy's unless --address gives another: once the core runs and before
# the modules are provisioned, `--moved` prints, for each joined machine,
# the `qd-node repoint ADDRESS` to run there, and the install stops (exit
# 12) until it is run again. The
# agent's certificate is signed again by the restored CA; the kit's (the
# lost master's) is revoked (`updater-certificate --revoke`), and the
# backups' lake secret made anew: the kit must be exported again.
RESTORING="$VAR/offsite/restoring.json"
RESTORED=""
kit_value() { sed -n "s/.*\"$1\" *: *\"\([^\"]*\)\".*/\1/p" "$VAR/offsite/kit.json" 2>/dev/null | head -1; }
if [[ -n "${A[restore-from]:-}" && ! -f "$RESTORING" ]]; then
  [[ ! -f "$VAR/updater/installed.json" ]] ||
    die "--restore-from is for a new server: this one is installed (qd restore --from-remote NAME restores it)"
  say "the recovery kit: the backup key, the lake's target and the certificate it is reached with"
  "${AGENT[@]}" backup kit import "${A[restore-from]}" || die "the recovery kit was refused (see above)"
  [[ "$(kit_value machine_name)" == "${A[machine-name]}" ]] ||
    die "the kit is of the machine $(kit_value machine_name), not --machine-name ${A[machine-name]}: the joined machines know the master by that name"
  [[ "$(kit_value domain)" == "${A[domain]}" ]] ||
    die "the kit is of the domain $(kit_value domain), not --domain ${A[domain]}"
  say "the copy read back from the lake and checked; the installation's files put in place"
  "${AGENT[@]}" restore --from-remote "${A[restore-name]:-latest}" --stage ||
    fail "the copy could not be read back (see above); run this again to try again"
fi
if [[ -f "$RESTORING" ]]; then
  RESTORED=yes
  # The copy's .env names the lost master's address, the one its joined
  # machines reach: kept unless --address was given.
  if [[ -z "$given_address" && -f "$MOD/.env" ]]; then
    restored_address="$(sed -n 's/^QD_CORE_ADDRESS=//p' "$MOD/.env" | tail -1)"
    [[ -z "$restored_address" ]] || A[address]="$restored_address"
  fi
  rv="$(sed -n 's/.*"platform" *: *"\([^"]*\)".*/\1/p' "$RESTORING" | head -1)"
  [[ -n "$rv" ]] || fail "$RESTORING names no version"
  [[ -z "${A[version]:-}" || "${A[version]}" == "$rv" ]] ||
    die "--version ${A[version]}: the copy is of $rv (drop --version)"
  A[version]=$rv
  say "restoring a copy of platform $rv"
fi

# --- 6. The core's files beside its versions --------------------------------------

# The core's .env (its package's env.example, core decision 0080 point 5):
# the agent fills the IMAGE_* lines; the passwords are new.
core_env() {
  cat <<EOF
QD_MODULE_DIR=$MOD
QD_MACHINE_DIR=$MOD/machine
QD_CA_DIR=$MOD/ca
QD_UPDATER_DIR=$ETC/internal
IMAGE_API=
IMAGE_WEB=
IMAGE_TRAEFIK=
IMAGE_POSTGRES=
APP_DOMAIN=${A[domain]}
INTERNAL_DOMAIN=${A[machine-name]}
QD_CORE_ADDRESS=${A[address]:-}
QD_TLS_MODE=$TLS_MODE
ACME_EMAIL=${A[acme-email]:-}
OBS_VM=${A[machine-name]}
POSTGRES_SERVER_NAME=${A[machine-name]}
POSTGRES_PORT=5432
POSTGRES_DB=government_data
APP_DB_USER=government_data_app
POSTGRES_SUPERUSER_PASSWORD=$(openssl rand -hex 24)
APP_DB_PASSWORD=$(openssl rand -hex 24)
EOF
}

mkdir -p "$MOD/secrets" "$MOD/certs" "$MOD/ca" "$MOD/internal" "$MOD/machine"
chmod 0755 "$MOD/secrets" "$MOD/certs" "$MOD/internal"
chmod 0700 "$MOD/ca" "$MOD/machine"
own "$APP_UID" "$MOD/ca" "$MOD/machine"
chmod 0700 "$ETC/internal"
own "$APP_UID" "$ETC/internal"
if [[ ! -f "$MOD/.env" ]]; then
  say "writing $MOD/.env and the secrets"
  core_env >"$MOD/.env.new"
  chmod 0600 "$MOD/.env.new" && mv -f "$MOD/.env.new" "$MOD/.env"
fi
env_value() { sed -n "s/^$1=//p" "$MOD/.env" | tail -1; }
ENV_CHANGED="" CERT_CHANGED=""
set_env() { # set_env KEY VALUE: that line of an existing .env
  [[ "$(env_value "$1")" != "$2" || "$(grep -c "^$1=" "$MOD/.env")" != 1 ]] || return 0
  say "setting $1 in $MOD/.env"
  { grep -v "^$1=" "$MOD/.env"; echo "$1=$2"; } >"$MOD/.env.new"
  chmod 0600 "$MOD/.env.new" && mv -f "$MOD/.env.new" "$MOD/.env"
  ENV_CHANGED=yes
}
set_env QD_TLS_MODE "$TLS_MODE"
set_env ACME_EMAIL "${A[acme-email]:-}"
[[ -z "${A[address]:-}" ]] || set_env QD_CORE_ADDRESS "${A[address]}"

# --- 5c. This server's names ---------------------------------------------------------

# A name with no DNS entry (a machine name such as `core`) gets the
# server's address in /etc/hosts: `qd doctor`, the core and the agent reach
# it so (manual install of 2026-12-15). Under --root, the hosts file there
# is the only source.
HOSTS="$ROOT/etc/hosts"
HOSTS_MARK="# government-data install"
resolves() {
  if [[ -n "$ROOT" ]]; then
    [[ -f "$HOSTS" ]] && awk -v n="${1,,}" '{ sub(/#.*/, ""); for (i = 2; i <= NF; i++) if (tolower($i) == n) f = 1 } END { exit !f }' "$HOSTS"
  else
    getent hosts "$1" >/dev/null 2>&1
  fi
}
host_names() {
  local address names=() n
  address="$(env_value QD_CORE_ADDRESS)"
  [[ -n "$address" ]] || return 0
  for n in "${A[machine-name]}" "${A[domain]}"; do
    resolves "$n" || names+=("${n,,}")
  done
  ((${#names[@]})) || return 0
  mkdir -p "$(dirname "$HOSTS")"
  [[ -e "$HOSTS" ]] || install -m 0644 /dev/null "$HOSTS"
  printf '%s %s %s\n' "$address" "${names[*]}" "$HOSTS_MARK" >>"$HOSTS"
  say "${names[*]} did not resolve here: /etc/hosts gives it $address (${HOSTS_MARK#\# }); the join commands carry the address for the other machines"
}
host_names
if [[ ! -f "$MOD/secrets/postgres_superuser_password" ]]; then
  env_value POSTGRES_SUPERUSER_PASSWORD >"$MOD/secrets/postgres_superuser_password"
fi
if [[ ! -f "$MOD/secrets/database_url" ]]; then
  printf 'postgres://%s:%s@%s:5432/%s?sslmode=verify-full&sslrootcert=/run/qd-ca/ca.crt\n' \
    "$(env_value APP_DB_USER)" "$(env_value APP_DB_PASSWORD)" "${A[machine-name]}" \
    "$(env_value POSTGRES_DB)" >"$MOD/secrets/database_url"
fi
# The secrets the core's module.yaml declares (`secrets.generate`), made
# as the agent makes them when missing (decisions 0009 and 0012) since the
# agent generates them only once the core answers, and the core's compose
# names them from its first start: the lake's STS issuer's access key (16 bytes) and
# secret key (core decision 0091, point 4), and the OIDC provider's signing
# keys (decision 0012, ruling 7). No newline, 0400, the API's user's (the
# core's secrets.uid); a file that exists is kept, here and by the agent.
core_secret() { # core_secret KIND: random:<bytes> | ed25519 | p256, on stdout
  case "$1" in
    random:*) openssl rand -base64 "${1#random:}" | tr '+/' '-_' | tr -d '=\n' ;;
    # PKCS#8 DER in standard base64, as `server oidc-keygen` prints them.
    ed25519) openssl genpkey -algorithm ed25519 -outform DER | base64 | tr -d '\n' ;;
    # genpkey's DER for EC is SEC1 (not PKCS#8) with the curve repeated
    # inside, which the core's ring refuses: `pkcs8 -topk8` gives PKCS#8
    # with the curve in the algorithm only, as ring makes it.
    p256) openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 \
      -pkeyopt ec_param_enc:named_curve | openssl pkcs8 -topk8 -nocrypt -outform DER |
      base64 | tr -d '\n' ;;
  esac
}
CORE_SECRETS=(
  rustfs-sts-issuer-access-key=random:16
  rustfs-sts-issuer-secret-key=random:32
  oidc-signing-key=ed25519
  oidc-signing-key-es256=p256
)
for entry in "${CORE_SECRETS[@]}"; do
  f=${entry%%=*}
  if [[ ! -f "$MOD/secrets/$f" ]]; then
    core_secret "${entry#*=}" >"$MOD/secrets/.$f.new"
    [[ -s "$MOD/secrets/.$f.new" ]] || die "could not make the secret $f"
    mv -f "$MOD/secrets/.$f.new" "$MOD/secrets/$f"
  fi
  chmod 0400 "$MOD/secrets/$f"
  own "$APP_UID" "$MOD/secrets/$f"
done
chmod 0400 "$MOD/secrets/postgres_superuser_password" "$MOD/secrets/database_url"
own "$PG_UID" "$MOD/secrets/postgres_superuser_password"
own "$APP_UID" "$MOD/secrets/database_url"
if [[ -n "${A[tls-cert]:-}" ]]; then
  # The customer's certificate (checked above), aside then renamed.
  if ! cmp -s "${A[tls-cert]}" "$MOD/certs/local.crt" || ! cmp -s "${A[tls-key]}" "$MOD/certs/local.key"; then
    say "installing the certificate of --tls-cert as Traefik's"
    install -m 0600 "${A[tls-key]}" "$MOD/certs/.local.key.new"
    install -m 0644 "${A[tls-cert]}" "$MOD/certs/.local.crt.new"
    mv -f "$MOD/certs/.local.key.new" "$MOD/certs/local.key"
    mv -f "$MOD/certs/.local.crt.new" "$MOD/certs/local.crt"
    CERT_CHANGED=yes
  fi
elif [[ "$TLS_MODE" == acme ]]; then
  # Let's Encrypt: Traefik's resolver asks for a domain's certificate only
  # when no certificate Traefik holds names it, its default certificate
  # included ("No ACME certificate generation required"). So in this mode the
  # default certificate (what a request without SNI gets) names no domain of
  # the installation: one naming the app domain, from an earlier file mode or
  # the first run, is replaced.
  if [[ ! -f "$MOD/certs/local.crt" ]] ||
    openssl x509 -in "$MOD/certs/local.crt" -noout -ext subjectAltName 2>/dev/null | grep -qF "DNS:${A[domain]}"; then
    [[ ! -f "$MOD/certs/local.crt" ]] || CERT_CHANGED=yes
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 825 \
      -subj "/CN=default.invalid" -addext "subjectAltName=DNS:default.invalid" \
      -keyout "$MOD/certs/.local.key.new" -out "$MOD/certs/.local.crt.new" 2>/dev/null
    chmod 0644 "$MOD/certs/.local.crt.new"
    chmod 0600 "$MOD/certs/.local.key.new"
    mv -f "$MOD/certs/.local.key.new" "$MOD/certs/local.key"
    mv -f "$MOD/certs/.local.crt.new" "$MOD/certs/local.crt"
  fi
elif [[ ! -f "$MOD/certs/local.crt" ]]; then
  # Traefik's default certificate, self-signed, until the customer's.
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 825 \
    -subj "/CN=${A[domain]}" -addext "subjectAltName=DNS:${A[domain]}" \
    -keyout "$MOD/certs/local.key" -out "$MOD/certs/local.crt" 2>/dev/null
  chmod 0644 "$MOD/certs/local.crt"
  chmod 0600 "$MOD/certs/local.key"
fi

# --- 7. The agent's install, and the core's first-start commands --------------------

pkg() { # the agent's own command line for the module, Compose's progress off
  docker compose --progress quiet --project-name core --project-directory "$MOD/current" \
    --file "$MOD/current/compose.yml" --env-file "$MOD/.env" "$@"
}
oneshot() { # oneshot NAME ARGS...: an overlay of the package's PostgreSQL
  # The core's own services (api, traefik, web, node) are not in the
  # overlay: Compose calls them orphans; they are the project's, kept.
  local name=$1; shift
  COMPOSE_IGNORE_ORPHANS=true docker compose --progress quiet --project-name core --env-file "$MOD/.env" \
    --file "$MOD/current/infra/postgres/docker-compose.yml" --file "$MOD/current/infra/postgres/tls.yml" \
    --file "$MOD/current/infra/postgres/$name.yml" --profile "$name" run --rm --no-deps "$name" "$@"
}
first_start() {
  local image
  image="$(env_value IMAGE_API)"
  [[ -n "$image" ]] || fail "$MOD/.env has no IMAGE_API after prepare"
  if [[ ! -s "$MOD/ca/ca.crt" ]]; then
    say "ca-init"
    docker run --rm --user "$APP_UID:$APP_UID" --network none -v "$MOD/ca:/run/qd-ca" \
      --entrypoint /usr/local/bin/server "$image" \
      ca-init --name "${A[installation]}" --cert /run/qd-ca/ca.crt --key /run/qd-ca/ca.key >/dev/null
  fi
  web_certificate
  # Done once PostgreSQL's machine certificate is there.
  [[ ! -s "$MOD/machine/machine.pem" ]] || return 0
  say "up -d postgres, without waiting"
  pkg up --detach --no-build postgres
  if [[ -f "$RESTORING" ]]; then
    say "the copy's volumes, roles and databases (before the core first starts)"
    "${AGENT[@]}" restore --from-remote --databases ||
      fail "the copy's databases were not restored (see above); run this again to resume"
  fi
  say "app-machine"
  local try
  for try in $(seq 30); do
    oneshot app-machine --name "${A[machine-name]}" --dir /run/qd-node && return 0
    say "PostgreSQL is not ready yet ($try)"
    sleep 2
  done
  fail "app-machine did not succeed"
}
# Traefik's certificate when the customer gives none (no --tls-cert, not
# acme): once the installation has its CA, a certificate for the domain
# that CA signs replaces the self-signed one, so what trusts that CA alone
# (the node agent of a joining machine, the modules' OIDC clients, given
# it by the agent) reaches the web entry point. Made once, kept after.
web_certificate() {
  [[ -z "${A[tls-cert]:-}" && "$TLS_MODE" == file && -s "$MOD/ca/ca.key" ]] || return 0
  local issuer subject
  issuer="$(openssl x509 -in "$MOD/certs/local.crt" -noout -issuer 2>/dev/null)"
  subject="$(openssl x509 -in "$MOD/certs/local.crt" -noout -subject 2>/dev/null)"
  [[ "${issuer#issuer=}" == "${subject#subject=}" ]] || return 0
  say "the web's certificate from the installation's CA (no --tls-cert)"
  local tmp
  tmp="$(mktemp -d)"
  openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -subj "/CN=${A[domain]}" -keyout "$tmp/local.key" -out "$tmp/local.csr" 2>/dev/null
  printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:%s\n' \
    "${A[domain]}" >"$tmp/ext"
  openssl x509 -req -in "$tmp/local.csr" -CA "$MOD/ca/ca.crt" -CAkey "$MOD/ca/ca.key" \
    -CAcreateserial -CAserial "$tmp/serial" -days 397 -extfile "$tmp/ext" -out "$tmp/local.crt" 2>/dev/null ||
    { rm -rf "$tmp"; fail "the web's certificate could not be made from the installation's CA"; }
  install -m 0600 "$tmp/local.key" "$MOD/certs/.local.key.new"
  install -m 0644 "$tmp/local.crt" "$MOD/certs/.local.crt.new"
  mv -f "$MOD/certs/.local.key.new" "$MOD/certs/local.key"
  mv -f "$MOD/certs/.local.crt.new" "$MOD/certs/local.crt"
  rm -rf "$tmp"
}
certificates() {
  say "updater-certificate"
  local revoke=()
  # A restore: the lost master's agent certificate (the kit's) revoked.
  if [[ -n "$RESTORED" ]]; then
    local old
    old="$(kit_value certificate_serial)"
    [[ -z "$old" ]] || revoke=(--revoke "$old")
  fi
  oneshot updater-certificate --name "${A[updater-name]}" --dir /run/qd-updater "${revoke[@]}"
  internal_files
  ask_repoint
}
# A restore on another address: the joined machines pointed at it before
# the modules are provisioned (the lake's services reach the core by the
# master's names). Asked once, when the agent's certificate is there (right
# after it is issued, or on a run that resumes); the next run goes on.
ask_repoint() {
  [[ -n "$RESTORED" && -s "$ETC/internal/certificate.pem" ]] || return 0
  local moved
  moved="$("${AGENT[@]}" restore --from-remote --moved)" ||
    fail "the joined machines could not be listed (see above); run this again to resume"
  [[ -n "$moved" ]] || return 0
  printf '%s\n' "$moved"
  say "run that on each joined machine, then run this install again: it resumes where it stopped"
  exit 12
}
internal_files() {
  local f
  for f in internal.yml machines-ca.crt; do
    local src="$MOD/current/infra/traefik/internal.yml"
    [[ "$f" == internal.yml ]] || src="$MOD/ca/ca.crt"
    # Aside then renamed into Traefik's watched folder (core decision 0081).
    install -m 0644 "$src" "$MOD/internal/.$f.new" && mv -f "$MOD/internal/.$f.new" "$MOD/internal/$f"
  done
}

# The agent's next step (install.json), empty when there is none.
install_step() { sed -n 's/.*"step" *: *"\([a-z_]*\)".*/\1/p' "$VAR/updater/install.json" 2>/dev/null | head -1; }
# A run cut between the agent's runs: the one-shots whose output is missing.
catch_up() {
  case "$(install_step)" in
  prepared | start | verify) ;;
  *) return 0 ;;
  esac
  first_start
  if [[ -s "$ETC/internal/certificate.pem" ]] &&
    ! [[ -f "$MOD/internal/internal.yml" && -f "$MOD/internal/machines-ca.crt" ]]; then
    internal_files
  fi
}

# The first administrator's link (step 9), before the agent's run that
# provisions the modules: that run waits for a lake machine, which the
# administrator joins and approves in Settings → Machines, so the link is
# needed before it, not at the end. Only when the core runs, once a run; a
# failure here is not the install's: the end of the run asks again. The
# internal certificate issued and the next step provision or verify, the
# core runs. A run resumed at prepared or start with the certificate already
# issued (one cut during the start) goes through start, provision and the
# lake wait in one agent run: the link is asked first when the core's API
# already runs; when it does not, the agent's run starts it and step 9 at
# the end of this run deals with the link. A fresh install reaches those steps before
# the certificate, so its order is unchanged.
# ADMIN_LINK_NOW: "printed" (a link shown above) or "chosen" (the
# administrator had chosen the password: no link made).
ADMIN_PRINTED="$VAR/updater/admin-link-printed"
ADMIN_LINK_NOW=""
early_admin_link() {
  [[ -n "${A[admin-email]:-}" && -z "$RESTORED" && -z "$ADMIN_LINK_NOW" ]] || return 0
  [[ -s "$ETC/internal/certificate.pem" ]] || return 0
  case "$(install_step)" in
  provision | verify) ;;
  prepared | start) [[ -n "$(pkg ps --status running --quiet api 2>/dev/null)" ]] || return 0 ;;
  *) return 0 ;;
  esac
  local out
  # Held in this shell only, printed to this terminal: written to no file.
  if ! out="$(admin_access)"; then
    say "the administrator's link could not be made yet (see above): this run asks again once installed (or: sudo qd admin-link ${A[admin-email]})"
    return 0
  fi
  : >"$ADMIN_PRINTED"
  show_admin "$out"
  if [[ "$out" == *://* ]]; then ADMIN_LINK_NOW=printed; else ADMIN_LINK_NOW=chosen; fi
  ca_info short
  lake_approved || next_steps
}
# The core's `server admin-access`: the link on stdout; its own log lines
# (an older core logs one as JSON) shown only when it fails.
admin_access() {
  local err rc=0 out
  err="$(mktemp)"
  out="$(pkg exec -T api /usr/local/bin/server admin-access --email "${A[admin-email]}" 2>"$err")" || rc=$?
  ((rc == 0)) || cat "$err" >&2
  rm -f "$err"
  printf '%s' "$out"
  return "$rc"
}
show_admin() { # show_admin OUT: the core's sentence and the link, plainly
  say "the first administrator, ${A[admin-email]}:"
  printf '%s\n' "$1" | sed 's/^/    /'
}
# Whether a lake machine is approved: the agent asks the core.
lake_approved() { "${AGENT[@]}" lake-ready >/dev/null 2>&1; }
# What to do next while no lake machine is approved, in order.
next_steps() {
  local n=1
  say "next, in this order:"
  if [[ "$ADMIN_LINK_NOW" == printed ]]; then
    say "  $n. open the link above and choose the password"; n=$((n + 1))
  fi
  say "  $n. sign in at https://${A[domain]} and open Settings → Machines"; n=$((n + 1))
  say "  $n. add a machine with the role lake: it shows a join command"; n=$((n + 1))
  say "  $n. run that join command as root on the lake machine"; n=$((n + 1))
  say "  $n. back in Settings → Machines, approve that machine"
  say "the install waits for it (up to 60 minutes) and then goes on by itself"
}
# Where the installation's CA is, when the web's certificate is one it
# signs (no --tls-cert, not acme): browsers trust the web once they trust
# that CA. `short` before the lake wait; the whole how-to at the end.
ca_info() {
  local ca="$MOD/ca/ca.crt" fp
  [[ -s "$ca" && -s "$MOD/certs/local.crt" ]] || return 0
  [[ "$(openssl x509 -in "$MOD/certs/local.crt" -noout -issuer 2>/dev/null | sed 's/^issuer=//')" == \
    "$(openssl x509 -in "$ca" -noout -subject 2>/dev/null | sed 's/^subject=//')" ]] || return 0
  fp="$(openssl x509 -in "$ca" -noout -fingerprint -sha256 2>/dev/null | sed 's/^.*=//')"
  say "https://${A[domain]} uses a certificate this installation's own CA signs: trust that CA on each computer that opens it"
  say "  the CA: ${ca#"$ROOT"} on this server, SHA-256 $fp"
  say "  get it: curl -fsSk -o government-data-ca.crt https://${A[domain]}/api/install/ca.crt && openssl x509 -in government-data-ca.crt -noout -fingerprint -sha256"
  say "  (the SHA-256 it prints must be the one above)"
  if [[ "${1:-}" == short ]]; then
    say "  how to trust it: at the end of this install, or https://${A[domain]}/docs/guide/install/#trust-the-installations-ca"
    return 0
  fi
  say "  trust it, on Ubuntu or Debian: sudo cp government-data-ca.crt /usr/local/share/ca-certificates/ && sudo update-ca-certificates"
  say "  in Chrome or Chromium on Linux: certutil -d sql:\$HOME/.pki/nssdb -A -t C,, -n government-data -i government-data-ca.crt"
  say "  on macOS: sudo security add-trusted-cert -d -r trustRoot -k /Library/Keychains/System.keychain government-data-ca.crt"
  say "  on Windows (as administrator): certutil -addstore -f Root government-data-ca.crt"
  say "  more: https://${A[domain]}/docs/guide/install/#trust-the-installations-ca"
}

if [[ -f "$VAR/updater/installed.json" && ! -f "$VAR/updater/install.json" ]]; then
  say "already installed: the agent updates it (qd update asks for one now)"
  # Compose recreates those whose configuration the .env changed; the
  # agent then hands the new API the registry token it held in memory.
  if [[ -n "$ENV_CHANGED" ]]; then
    say "recreating the core's services that read the changed .env lines"
    pkg up --detach --no-build --no-deps traefik api web || fail "could not recreate the core's services"
    RESTART_AGENT=yes
  fi
  if [[ -n "$CERT_CHANGED" ]]; then
    say "recreating Traefik for the web's new certificate"
    pkg up --detach --no-build --force-recreate traefik || fail "could not recreate Traefik"
  fi
else
  catch_up
  ask_repoint
  args=(install)
  [[ -z "${A[version]:-}" ]] || args+=(--version "${A[version]}")
  say "the agent's detailed log: ${VAR#"$ROOT"}/updater/install.log"
  # Ctrl-C (the lake wait above all): the install is resumable.
  trap 'echo; say "interrupted: nothing is lost; run this install again to resume where it stopped"; exit 130' INT
  for _ in 1 2 3 4; do
    early_admin_link
    rc=0
    QD_INSTALL_OUTPUT=human "${AGENT[@]}" "${args[@]}" || rc=$?
    case $rc in
    0) break ;;
    4) first_start ;;
    3) certificates ;;
    5)
      # No lake machine approved in time: a step of the install, not a
      # failure (nothing is reported as one).
      say "paused: waiting for a lake machine (nothing failed)"
      next_steps
      say "once it is approved, run this install again: it resumes where it stopped"
      exit 13
      ;;
    *) fail "government-data-agent install failed (exit $rc); run this again to resume" ;;
    esac
  done
  trap - INT
  ((rc == 0)) || fail "government-data-agent install did not finish"
fi
if [[ -f "$RESTORING" ]]; then
  "${AGENT[@]}" restore --from-remote --finish || fail "the restore's last step failed (see above)"
fi

# --- 8. The agent's unit -------------------------------------------------------------

UNIT="$ROOT/etc/systemd/system/government-data-agent.service"
# A new unit or a new agent binary given here: the running agent is
# restarted into them.
if [[ -f "$UNIT" ]] && ! cmp -s "$HERE/systemd/government-data-agent.service" "$UNIT"; then AGENT_CHANGED=yes; fi
install -m 0644 "$HERE/systemd/government-data-agent.service" "$UNIT"
[[ -z "${AGENT_CHANGED:-}" ]] || RESTART_AGENT="${RESTART_AGENT:-yes}"
if [[ -n "$ROOT" ]]; then
  say "under --root: systemctl enable --now government-data-agent not run"
  [[ -z "${RESTART_AGENT:-}" ]] || say "under --root: systemctl restart government-data-agent not run"
else
  systemctl daemon-reload
  systemctl enable --now government-data-agent
  if [[ -n "${RESTART_AGENT:-}" ]]; then
    say "restarting the agent: it hands the new API the registry token at its start"
    systemctl restart government-data-agent
  fi
fi

# The master's part of the lake's DRBD (core decision 0109): the agent leaves
# what to do in /var/lib/government-data/lake-drbd, these run it as root.
for u in qd-lake-tiebreaker.service qd-lake-tiebreaker.path qd-lake-tiebreaker.timer; do
  install -m 0644 "$HERE/systemd/$u" "$ROOT/etc/systemd/system/$u"
done
if [[ -z "$ROOT" ]]; then
  systemctl daemon-reload
  systemctl enable --now qd-lake-tiebreaker.path qd-lake-tiebreaker.timer
fi

# --- 9. The first administrator ------------------------------------------------------

if [[ -n "$RESTORED" ]]; then
  say "restored: the administrators are the copy's; no link made (qd admin-link ADDRESS makes one)"
elif [[ "$ADMIN_LINK_NOW" == printed ]]; then
  say "the administrator's link was printed above, before the lake wait: none now (if it was lost, sudo qd admin-link ${A[admin-email]} --force makes a new one)"
elif [[ "$ADMIN_LINK_NOW" == chosen ]]; then
  say "the administrator already chose the password: no link now (if the password is lost, sudo qd admin-link ${A[admin-email]} --force makes a new link)"
elif [[ -n "${A[admin-email]:-}" && -f "$ADMIN_PRINTED" && -z "${A[admin-link]:-}" ]]; then
  say "the administrator's link was printed by an earlier run: none now (--admin-link, or qd admin-link ${A[admin-email]}, prints a new one)"
elif [[ -n "${A[admin-email]:-}" ]]; then
  out="$(admin_access)" || fail "server admin-access failed: this core version may not have it"
  show_admin "$out"
  : >"$ADMIN_PRINTED"
else
  say "no --admin-email: run this again with --admin-email ADDRESS for the first administrator's link"
fi

# --- 10. The platform's time zone ---------------------------------------------------

if [[ -n "${A[timezone]:-}" ]]; then
  say "the platform's time zone (core's server timezone set):"
  pkg exec -T api /usr/local/bin/server timezone set "${A[timezone]}" ||
    fail "server timezone set ${A[timezone]} failed (see above)"
else
  say "no --timezone: the platform keeps its time zone (UTC unless set); --timezone ZONE sets it"
fi
[[ -n "$RESTORED" ]] || ca_info
say "done"
