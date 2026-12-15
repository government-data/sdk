#!/usr/bin/env bash
# Checks the agent's off-host copies (decision 0029) end to end on this
# machine, with the real binary: local only, throwaway containers, no
# account.
#
#   1. A scratch installation under a temporary root (`qd --root`): the
#      core's Compose project with only its PostgreSQL (two databases with
#      rows, a role with a password), a manifest naming two keys, and a
#      RustFS 1.0.5 container as the S3-compatible target with its bucket.
#   2. `qd backup remote set` (the secret on standard input) makes the
#      backup key and checks the target (list, probe written, read,
#      deleted); `qd backup` takes a backup and copies it; nothing in the
#      bucket holds a dump's or the key's clear bytes, nor a file's name;
#      `qd backup verify` reads it back; `qd doctor`'s lines pass.
#   3. Retention: four more backups with `keep 2`: two whole copies stay.
#   4. A new server: the root wiped (backups, key, target), PostgreSQL made
#      again empty with other passwords in a new .env; the target set
#      again; with another key `qd restore --from-remote` is refused naming
#      the copy's key and touches nothing; with the key imported it reads
#      the copy back, checked, and restores the roles (the old password
#      works again), the databases (rows of the backup, a table made after
#      it gone) and the keys (the old .env). The modules' start after it
#      needs a real installation (the core's API): here it must fail only
#      there, after the data.
#   5. A part altered in the bucket: `qd backup verify` refuses it.
#
# Containers, network, volumes and the root are removed on exit, also on
# failure. Refuses to run when a Compose project `core` already exists.
#
#   cargo build --bin government-data-agent && tools/verify/offsite-backup.sh
#
# Environment:
#   QD_AGENT_BIN       the agent (default target/debug/government-data-agent)
#   QD_POSTGRES_IMAGE  default postgres:16-alpine (the core's)
#   QD_S3_IMAGE        default rustfs/rustfs:1.0.7 (the lake's)
#
# Needs: docker with Compose, curl 7.75 or later (--aws-sigv4).

set -euo pipefail

HERE="$(cd "$(dirname "$0")/../.." && pwd)"
QD_BIN="${QD_AGENT_BIN:-$HERE/target/debug/government-data-agent}"
PG_IMAGE="${QD_POSTGRES_IMAGE:-postgres:16-alpine}"
S3_IMAGE="${QD_S3_IMAGE:-docker.io/rustfs/rustfs:1.0.7@sha256:69bd3c4d8d79b74723bfd68c9fbd9085155d4d4b44a5a136d87502f3075cc68c}"
P="qs-verify-offsite-$$"
WORK="$(mktemp -d)"
chmod 700 "$WORK"
R="$WORK/root"
MOD="$R/opt/government-data/core"
BUCKET=qd-offsite-verify
FAILED=0

ok() { printf 'PASS  %s\n' "$*"; }
ko() {
  printf 'FAIL  %s\n' "$*"
  FAILED=1
}
die() {
  echo "ERROR: $*" >&2
  exit 1
}
qd() { "$QD_BIN" --root "$R" "$@"; }
core() {
  docker compose --project-name core --project-directory "$MOD/current" \
    --file "$MOD/current/compose.yml" --env-file "$MOD/.env" "$@"
}

# shellcheck disable=SC2329 # invoked by the EXIT trap below
cleanup() {
  local rc=$?
  set +e
  [[ -f "$MOD/current/compose.yml" ]] && core down -v >/dev/null 2>&1
  docker rm -f -v "$P-s3" >/dev/null 2>&1
  docker volume rm "$P-s3data" >/dev/null 2>&1
  rm -rf "$WORK"
  exit "$rc"
}

[[ -x "$QD_BIN" ]] || die "$QD_BIN: build it first (cargo build --bin government-data-agent)"
if [[ -n "$(docker ps -aq --filter label=com.docker.compose.project=core)" ]]; then
  die "a Compose project named core exists on this machine: not touching it"
fi
trap cleanup EXIT

# --- 1. The scratch installation and the target -----------------------------

S3_ACCESS="verify$RANDOM"
S3_SECRET="$(openssl rand -hex 16)"
docker run -d --name "$P-s3" -p 127.0.0.1::9000 -e RUSTFS_VOLUMES=/data \
  -e RUSTFS_ACCESS_KEY="$S3_ACCESS" -e RUSTFS_SECRET_KEY="$S3_SECRET" \
  -v "$P-s3data:/data" "$S3_IMAGE" server --address :9000 >/dev/null
S3_URL="http://$(docker port "$P-s3" 9000/tcp | head -1)"
printf 'user = "%s:%s"\naws-sigv4 = "aws:amz:us-east-1:s3"\n' "$S3_ACCESS" "$S3_SECRET" >"$WORK/s3.cfg"
for _ in $(seq 60); do
  curl -sf -o /dev/null -K "$WORK/s3.cfg" "$S3_URL/" && break
  sleep 1
done
curl -sf -o /dev/null -K "$WORK/s3.cfg" -X PUT "$S3_URL/$BUCKET" || die "the bucket was not made"
ok "target: RustFS at $S3_URL, bucket $BUCKET"

mkdir -p "$MOD/current/infra/postgres" "$MOD/ca" "$MOD/machine" "$MOD/internal" \
  "$R/etc/government-data" "$R/var/lib/government-data/updater"
cat >"$R/etc/government-data/agent.toml" <<EOF
installation = "inst-verify"
channel = "stable"
helper_image = "$(docker image inspect busybox:1.37 -f '{{index .RepoDigests 0}}')"

[aws]
region = "us-east-1"
bucket = "not-used"
trust_anchor_arn = "arn:aws:rolesanywhere:us-east-1:000000000000:trust-anchor/x"
profile_arn = "arn:aws:rolesanywhere:us-east-1:000000000000:profile/x"
role_arn = "arn:aws:iam::000000000000:role/x"
EOF
cat >"$R/var/lib/government-data/updater/installed.json" <<'EOF'
{"version":"1.4.0","modules":{"core":{"version":"1.4.0","images":{}}},"order":["core"]}
EOF
cat >"$MOD/current/module.yaml" <<'EOF'
name: core
version: 1.4.0
data:
  databases:
    - { name: government_data }
  keys:
    - { path: .env }
    - { path: ca/ca.crt }
EOF
cat >"$MOD/current/infra/postgres/docker-compose.yml" <<EOF
services:
  postgres:
    image: $PG_IMAGE
    environment:
      POSTGRES_USER: qd
      POSTGRES_PASSWORD: \${POSTGRES_PASSWORD:?}
      POSTGRES_DB: government_data
    healthcheck:
      test: ["CMD", "pg_isready", "-U", "qd", "-d", "government_data"]
      interval: 1s
      retries: 60
EOF
printf 'services: {}\n' >"$MOD/current/infra/postgres/tls.yml"
# The core's first-start commands, as stand-ins that say what they got.
for c in app-machine updater-certificate; do
  cat >"$MOD/current/infra/postgres/$c.yml" <<EOF
services:
  $c:
    image: busybox:1.37
    profiles: ["$c"]
    entrypoint: ["echo", "$c ran with"]
EOF
done
printf 'include:\n  - infra/postgres/docker-compose.yml\n' >"$MOD/current/compose.yml"
new_env() { # new_env: a new server's .env, new passwords
  cat >"$MOD/.env" <<EOF
POSTGRES_PASSWORD=$(openssl rand -hex 12)
APP_PASSWORD=$(openssl rand -hex 12)
INTERNAL_DOMAIN=qd-master.verify
QD_MACHINE_DIR=$MOD/machine
EOF
  chmod 600 "$MOD/.env"
}
envv() { sed -n "s/^$1=//p" "$MOD/.env"; }
new_env
printf 'old CA\n' >"$MOD/ca/ca.crt"
core up -d --wait postgres >/dev/null 2>&1 || die "PostgreSQL did not start"
psql_() { core exec -T postgres psql -v ON_ERROR_STOP=1 -U qd -Atq "$@"; }
OLD_APP="$(envv APP_PASSWORD)"
psql_ -d government_data -c "create role app login password '$OLD_APP';
  create table items (id int primary key, name text);
  insert into items select g, 'item ' || g from generate_series(1, 5000) g;
  alter table items owner to app;"
psql_ -d postgres -c "create database orchestrator owner app"
psql_ -d orchestrator -c "create table runs (id int); insert into runs values (1), (2), (3)"
fingerprint() {
  echo "$(psql_ -d government_data -c 'select count(*), sum(id) from items')/$(psql_ -d orchestrator -c 'select count(*) from runs')"
}
BEFORE="$(fingerprint)"
ok "scratch installation: government_data and orchestrator ($BEFORE)"

# --- 2. Target, backup, copy -------------------------------------------------

set_target() {
  printf '%s\n' "$S3_SECRET" | qd backup remote set --bucket "$BUCKET" --endpoint "$S3_URL" \
    --prefix verify/inst --access-key-id "$S3_ACCESS" "$@" >"$WORK/out" 2>&1
}
if set_target && grep -q "probe written, read back and deleted" "$WORK/out"; then
  ok "remote set: target written and checked; $(grep -c 'new backup key' "$WORK/out") new key"
else
  ko "remote set: $(cat "$WORK/out")"
fi
mode="$(stat -c %a "$R/etc/government-data/offsite/target.toml") $(stat -c %a "$R/etc/government-data/offsite/backup.key")"
[[ "$mode" == "600 600" ]] && ok "target and key are 0600" || ko "modes: $mode"
grep -q "$S3_SECRET" "$WORK/out" && ko "the secret was printed" || ok "the secret is not printed"

if qd backup >"$WORK/out" 2>&1 && grep -q "^copied " "$WORK/out"; then
  ok "backup taken and copied: $(grep '^copied' "$WORK/out" | head -1)"
else
  ko "backup: $(cat "$WORK/out")"
fi
NAME="$(ls "$R/var/lib/government-data/backups" | sort | tail -1)"
# Every object as the target serves it: no clear byte, no file name.
keys() { # keys PREFIX: the bucket's keys under it
  curl -sf -K "$WORK/s3.cfg" "$S3_URL/$BUCKET?list-type=2&prefix=$1" |
    grep -o '<Key>[^<]*</Key>' | sed 's/<[^>]*>//g'
}
clear=0 n=0
while read -r k; do
  n=$((n + 1))
  curl -sf -K "$WORK/s3.cfg" "$S3_URL/$BUCKET/$k" -o "$WORK/obj"
  if grep -qa -e PGDMP -e "old CA" -e "item 1" -e POSTGRES_PASSWORD "$WORK/obj" ||
    [[ "$k" == *dump* || "$k" == *globals* || "$k" == *.env* ]]; then clear=1; fi
done < <(keys "verify/inst/$NAME/")
[[ $n -gt 0 && $clear -eq 0 ]] && ok "$n objects, none with a dump's or a key's bytes or a file's name" ||
  ko "clear bytes or names in the bucket ($n objects)"
qd backup verify "$NAME" >"$WORK/out" 2>&1 && ok "verify: $(cat "$WORK/out")" || ko "verify: $(cat "$WORK/out")"
qd backup key show >"$WORK/key" 2>/dev/null
chmod 600 "$WORK/key"
qd doctor >"$WORK/out" 2>&1 || true
if grep -q "^PASS  off-host backups" "$WORK/out" && grep -q "^PASS  backups" "$WORK/out" &&
  ! grep -q "backup key" "$WORK/out"; then
  ok "doctor: $(grep 'off-host' "$WORK/out")"
else
  ko "doctor: $(grep -E 'backup' "$WORK/out")"
fi

# --- 3. Retention ------------------------------------------------------------

set_target --keep 2 --keep-days 0 || ko "remote set --keep 2: $(cat "$WORK/out")"
for _ in 1 2 3 4; do qd backup >/dev/null 2>&1 || ko "backup for retention"; done
whole="$(qd backup list 2>/dev/null | grep -c ' whole ' || true)"
[[ "$whole" == 2 ]] && ok "retention: 2 whole copies kept after 5 backups" || ko "retention: $whole whole copies"
# The newest is the one restored below.
NAME="$(qd backup list 2>/dev/null | awk '/ whole /{n=$1} END{print n}')"

# A table made after the backup, to be gone after the restore.
psql_ -d government_data -c "create table after_backup (x int)"

# --- 4. A new server ---------------------------------------------------------

core down -v >/dev/null 2>&1
rm -rf "$R/var/lib/government-data/backups" "$R/var/lib/government-data/offsite" "$R/etc/government-data/offsite"
new_env
printf 'new CA\n' >"$MOD/ca/ca.crt"
core up -d --wait postgres >/dev/null 2>&1 || die "the new PostgreSQL did not start"
psql_ -d government_data -c "create role app login password '$(envv APP_PASSWORD)';
  create table after_backup (x int)"
[[ "$(envv APP_PASSWORD)" != "$OLD_APP" ]] || die "the new .env kept the old password"

set_target || ko "remote set on the new server: $(cat "$WORK/out")"
WRONG_ID="$(qd backup status 2>/dev/null | sed -n 's/^key: *\([0-9a-f]*\).*/\1/p')"
if qd restore --from-remote "$NAME" >"$WORK/out" 2>&1; then
  ko "restore with another key went through"
elif grep -q "sealed with the backup key" "$WORK/out" && grep -q "qd backup key import" "$WORK/out" &&
  [[ ! -e "$R/var/lib/government-data/backups/$NAME" ]] &&
  psql_ -d government_data -c "select 1 from after_backup" >/dev/null 2>&1; then
  ok "another key ($WRONG_ID) refused before anything: $(grep -o 'sealed with the backup key [0-9a-f]*' "$WORK/out")"
else
  ko "wrong key: $(cat "$WORK/out")"
fi
if qd backup key import <"$WORK/key" >"$WORK/out" 2>&1; then
  ko "import over another key without --replace"
elif grep -q -- "--replace" "$WORK/out"; then
  ok "import over another key needs --replace"
else
  ko "import: $(cat "$WORK/out")"
fi
qd backup key import --replace <"$WORK/key" >"$WORK/out" 2>&1 || ko "import: $(cat "$WORK/out")"
ls "$R/etc/government-data/offsite/backup.key.$WRONG_ID" >/dev/null 2>&1 && ok "the replaced key is kept beside" ||
  ko "the replaced key is not kept"

qd restore --from-remote "$NAME" >"$WORK/out" 2>&1 && rc=0 || rc=$?
grep -q "read back .* every file checked" "$WORK/out" && ok "the copy read back and checked" ||
  ko "read back: $(cat "$WORK/out")"
grep -q "databases, volumes and keys restored" "$WORK/out" && ok "databases and keys restored" ||
  ko "restore: $(cat "$WORK/out")"
grep -q "app-machine: app-machine ran with --name qd-master.verify --dir /run/qd-node" "$WORK/out" &&
  grep -q "updater-certificate: updater-certificate ran with --name updater --dir /run/qd-updater" "$WORK/out" &&
  ok "the core's one-shots ran as install.sh runs them" || ko "one-shots: $(cat "$WORK/out")"
if [[ $rc -ne 0 ]] && grep -q "the data is restored but the modules did not start" "$WORK/out"; then
  ok "the modules' start needs a real installation: failed there only (expected here)"
else
  ko "after the data: rc $rc $(tail -c 400 "$WORK/out")"
fi
core up -d --wait postgres >/dev/null 2>&1 || ko "PostgreSQL after the restore"
AFTER="$(fingerprint)"
[[ "$AFTER" == "$BEFORE" ]] && ok "rows are the backup's ($AFTER)" || ko "rows: $AFTER, wanted $BEFORE"
psql_ -d government_data -c "select 1 from after_backup" >/dev/null 2>&1 &&
  ko "a table newer than the backup survived" || ok "the table newer than the backup is gone"
[[ "$(envv APP_PASSWORD)" == "$OLD_APP" ]] && ok "the old .env is back" || ko ".env not restored"
[[ "$(cat "$MOD/ca/ca.crt")" == "old CA" ]] && ok "the old CA file is back" || ko "CA not restored"
if core exec -T -e PGPASSWORD="$OLD_APP" postgres psql -h 127.0.0.1 -U app -d government_data -Atc \
  "select count(*) from items" >/dev/null 2>&1; then
  ok "the role's password is the backup's again (TCP, scram)"
else
  ko "the old password of app does not sign in"
fi
cmp -s "$MOD/internal/machines-ca.crt" "$MOD/ca/ca.crt" && ok "machines-ca.crt is the restored CA" ||
  ko "machines-ca.crt"

# --- 5. An altered part ------------------------------------------------------

part="$(keys "verify/inst/$NAME/data/" | head -1)"
curl -sf -K "$WORK/s3.cfg" "$S3_URL/$BUCKET/$part" -o "$WORK/part"
printf 'x' | dd of="$WORK/part" bs=1 seek=40 conv=notrunc 2>/dev/null
curl -sf -o /dev/null -K "$WORK/s3.cfg" -X PUT --data-binary @"$WORK/part" "$S3_URL/$BUCKET/$part"
if qd backup verify "$NAME" >"$WORK/out" 2>&1; then
  ko "an altered part passed verify"
elif grep -q "altered or moved" "$WORK/out"; then
  ok "an altered part is refused: $(head -c 160 "$WORK/out")"
else
  ko "altered part: $(cat "$WORK/out")"
fi

echo
if [[ $FAILED -eq 0 ]]; then echo "ALL PASS"; else echo "SOME FAILED"; fi
exit $FAILED
