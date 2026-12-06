#!/usr/bin/env bash
# Checks how Dolt merges a configuration release into a catalog that was
# edited locally (decision 0024, step 1), before the core builds the
# release's draft on it. Local only: one throwaway container, no account,
# no port published.
#
# The catalog's real tables (`datasets`, `mappings`, `rules`: one file is
# one row) on `main`, and a branch `config/upstream` that only releases
# write:
#
#   1. Release 1 is committed on `config/upstream` and reaches an empty
#      `main` by a fast-forward merge.
#   2. `main` is edited locally: one file changed that the next release
#      does not change, one that it changes too, one that it deletes, and
#      one changed to the same text the release brings.
#   3. Release 2 on `config/upstream`: one file changed nobody touched
#      locally, one changed both sides, one deleted nobody touched, one
#      deleted that was changed locally, one added.
#   4. A draft branch from `main` merges `config/upstream` in one SQL
#      session without autocommit, as the core would: what each file
#      became, and the conflicts `dolt_conflicts_rules` lists. With
#      autocommit the same merge is refused.
#   5. The conflicts are resolved per file (one row), the draft committed:
#      a merge commit with two parents; then `main` takes the draft, and
#      the next merge's base is release 2's commit.
#   6. A Dolt tag before the apply (`config/before-0.2.0`) and a restore by
#      a forward commit of the tag's rows.
#   7. A catalog edited before its first release: `config/upstream` made
#      at the database's first commit (before the tables), the same tables
#      made on both sides, a file only the installation has, one only the
#      release has, one both added with other texts.
#
# The container is removed on exit, also on failure. Run alone: no build,
# no other `qs-verify-…` container at the same time (AGENTS.md). It does not
# touch the dev platform's Dolt (`qd-dev-…`), so it may run beside it.
#
#   tools/verify/dolt-config-merge.sh
#
# Environment:
#   QD_DOLT_IMAGE   the image (default dolthub/dolt-sql-server:2.6.1, the
#                   dev platform's and the core's)
#
# Needs: docker.

set -euo pipefail

IMAGE="${QD_DOLT_IMAGE:-dolthub/dolt-sql-server:2.6.1}"
NAME="qs-verify-dolt-$(date -u +%Y%m%dT%H%M%SZ)-$RANDOM"
FAILED=0
RESULTS=()

record() { # record PASS|FAIL name [detail]
  local line="$1  $2${3:+ ($3)}"
  echo "$line"
  RESULTS+=("$line")
  if [[ "$1" == FAIL ]]; then FAILED=1; fi
}

die() {
  echo "ERROR: $*" >&2
  exit 1
}

# shellcheck disable=SC2329 # invoked by the EXIT trap below
cleanup() {
  local rc=$?
  set +e
  docker rm -f -v "$NAME" >/dev/null 2>&1
  if docker ps -a --format '{{.Names}}' | grep -qx "$NAME"; then
    echo "WARN: remove the container $NAME by hand"
    rc=1
  fi
  exit "$rc"
}
trap cleanup EXIT

if pgrep -x rustc >/dev/null || pgrep -x cc1plus >/dev/null; then
  die "a compiler runs: run this alone (AGENTS.md)"
fi
if docker ps --format '{{.Names}}' | grep -q '^qs-verify-'; then
  die "another qs-verify- container runs: run this alone"
fi

sql() { # SQL...: run in the catalog's database, CSV out
  docker exec -w /work/catalog "$NAME" dolt sql -r csv -q "$*"
}
value() { # SQL: the one value of the last result, without its header
  sql "$@" | tail -n 1
}
expect() { # NAME GOT WANT
  if [[ "$2" == "$3" ]]; then record PASS "$1" "$2"; else record FAIL "$1" "got '$2', want '$3'"; fi
}
body() { # REF FILE: the rules file's body as REF has it, or (none)
  local got
  got="$(sql "SELECT body FROM rules AS OF '$1' WHERE dataset = 'ds' AND file = '$2'" | sed -n 2p)"
  echo "${got:-(none)}"
}

echo "== Dolt: $IMAGE as $NAME"
docker run -d --name "$NAME" --network none --entrypoint sleep "$IMAGE" infinity >/dev/null
docker exec "$NAME" sh -c 'mkdir -p /work/catalog && cd /work/catalog &&
  dolt config --global --add user.name "qs-verify" >/dev/null &&
  dolt config --global --add user.email "qs-verify@example.test" >/dev/null &&
  dolt init >/dev/null'
VERSION="$(docker exec "$NAME" dolt version | awk "NR == 1")"
echo "   $VERSION"

# The core's tables (infrastructure::catalog_dolt::SCHEMA), committed once.
sql "CREATE TABLE datasets (name VARCHAR(128) PRIMARY KEY, description TEXT);
  CREATE TABLE mappings (dataset VARCHAR(128) PRIMARY KEY, body LONGTEXT NOT NULL);
  CREATE TABLE rules (dataset VARCHAR(128) NOT NULL, file VARCHAR(128) NOT NULL,
    body LONGTEXT NOT NULL, PRIMARY KEY (dataset, file));
  CALL DOLT_COMMIT('-Am', 'catalog tables')" >/dev/null

echo "== 1. release 1 on config/upstream, then an empty main takes it"
sql "CALL DOLT_BRANCH('config/upstream')" >/dev/null
sql "CALL DOLT_CHECKOUT('config/upstream');
  INSERT INTO datasets VALUES ('ds', 'a dataset');
  INSERT INTO mappings VALUES ('ds', 'mapping 1');
  INSERT INTO rules VALUES
    ('ds', 'untouched.yaml', 'untouched r1'),
    ('ds', 'local.yaml', 'local r1'),
    ('ds', 'both.yaml', 'both r1'),
    ('ds', 'deleted.yaml', 'deleted r1'),
    ('ds', 'deleted-local.yaml', 'deleted-local r1'),
    ('ds', 'same.yaml', 'same r1');
  CALL DOLT_COMMIT('-Am', 'configuration 0.1.0')" >/dev/null
R1="$(value "SELECT hash FROM dolt_branches WHERE name = 'config/upstream'")"
ff="$(sql "CALL DOLT_MERGE('config/upstream')" | tail -n 1)"
expect "an empty main takes release 1 by a fast-forward" \
  "$(value "SELECT hash FROM dolt_branches WHERE name = 'main'")" "$R1"
echo "   merge answered: $ff"

echo "== 2. local edits on main"
sql "UPDATE rules SET body = 'local edit' WHERE file = 'local.yaml';
  UPDATE rules SET body = 'both local' WHERE file = 'both.yaml';
  UPDATE rules SET body = 'deleted-local edit' WHERE file = 'deleted-local.yaml';
  UPDATE rules SET body = 'same r2' WHERE file = 'same.yaml';
  CALL DOLT_COMMIT('-Am', 'local edits')" >/dev/null

echo "== 3. release 2 on config/upstream"
sql "CALL DOLT_CHECKOUT('config/upstream');
  UPDATE rules SET body = 'untouched r2' WHERE file = 'untouched.yaml';
  UPDATE rules SET body = 'both r2' WHERE file = 'both.yaml';
  UPDATE rules SET body = 'same r2' WHERE file = 'same.yaml';
  DELETE FROM rules WHERE file IN ('deleted.yaml', 'deleted-local.yaml');
  INSERT INTO rules VALUES ('ds', 'added.yaml', 'added r2');
  CALL DOLT_COMMIT('-Am', 'configuration 0.2.0')" >/dev/null
R2="$(value "SELECT hash FROM dolt_branches WHERE name = 'config/upstream'")"
base="$(value "SELECT DOLT_MERGE_BASE('main', 'config/upstream')")"
expect "the merge base of main and config/upstream is release 1" "$base" "$R1"

echo "== 4. the draft merges config/upstream"
sql "CALL DOLT_BRANCH('config/release-0.2.0', 'main')" >/dev/null
refused="$(sql "CALL DOLT_CHECKOUT('config/release-0.2.0');
  CALL DOLT_MERGE('config/upstream')" 2>&1 || true)"
if grep -qi conflict <<<"$refused"; then
  record PASS "with autocommit, a merge with conflicts is refused" "$(tail -n 1 <<<"$refused" | cut -c1-120)"
else
  record FAIL "with autocommit, a merge with conflicts is refused" "$(tail -n 1 <<<"$refused")"
fi
expect "the refused merge left the draft as main" \
  "$(value "SELECT hash FROM dolt_branches WHERE name = 'config/release-0.2.0'")" \
  "$(value "SELECT hash FROM dolt_branches WHERE name = 'main'")"

# One session, as the core's connection: merge, list, resolve per file,
# commit. Each conflict row is one file.
session="$(sql "SET @@autocommit = 0;
  CALL DOLT_CHECKOUT('config/release-0.2.0');
  CALL DOLT_MERGE('config/upstream');
  SELECT CONCAT('conflict ', COALESCE(our_file, their_file, base_file), ' ours=',
    our_diff_type, ' theirs=', their_diff_type) AS c
    FROM dolt_conflicts_rules ORDER BY c;
  SELECT CONCAT('table-conflicts ', COUNT(*)) FROM dolt_conflicts;
  SELECT CONCAT('now ', file, '=', body) AS r FROM rules ORDER BY file;
  UPDATE rules SET body = 'both chosen' WHERE dataset = 'ds' AND file = 'both.yaml';
  DELETE FROM dolt_conflicts_rules WHERE COALESCE(our_file, their_file) IN ('both.yaml', 'deleted-local.yaml');
  CALL DOLT_COMMIT('-Am', 'configuration 0.2.0 merged');
  COMMIT")"
grep -E '^(conflict|table-conflicts|now) ' <<<"$session" | sed 's/^/   /'
conflicts="$(grep -E '^conflict ' <<<"$session" | sed -E 's/^conflict ([^ ]+).*/\1/' | paste -sd, -)"
expect "a file changed on both sides, and one deleted upstream and changed here, conflict" \
  "$conflicts" "both.yaml,deleted-local.yaml"
expect "only the rules table has conflicts" \
  "$(grep -E '^table-conflicts ' <<<"$session" | cut -d' ' -f2)" "1"

D=config/release-0.2.0
expect "untouched here, changed upstream: the release's" "$(body $D untouched.yaml)" "untouched r2"
expect "changed here, not upstream: the local one" "$(body $D local.yaml)" "local edit"
expect "changed both sides, chosen by the steward" "$(body $D both.yaml)" "both chosen"
expect "deleted upstream, untouched here: deleted" "$(body $D deleted.yaml)" "(none)"
expect "deleted upstream, changed here, kept by the steward" "$(body $D deleted-local.yaml)" "deleted-local edit"
expect "the same change on both sides: no conflict" "$(body $D same.yaml)" "same r2"
expect "added upstream: added" "$(body $D added.yaml)" "added r2"
expect "the mapping, unchanged on both sides" \
  "$(value "SELECT body FROM mappings AS OF '$D' WHERE dataset = 'ds'")" "mapping 1"
parents="$(value "SELECT COUNT(*) FROM dolt_commit_ancestors WHERE commit_hash = HASHOF('$D')")"
expect "the draft's commit is a merge (two parents)" "$parents" "2"
expect "main is untouched by the draft" "$(body main untouched.yaml)" "untouched r1"

echo "== 5. approval: main takes the draft"
sql "CALL DOLT_TAG('config/before-0.2.0', 'main')" >/dev/null
sql "CALL DOLT_MERGE('$D')" >/dev/null
expect "main is the draft after approval" \
  "$(value "SELECT hash FROM dolt_branches WHERE name = 'main'")" \
  "$(value "SELECT hash FROM dolt_branches WHERE name = '$D'")"
expect "the next release's merge base is release 2" \
  "$(value "SELECT DOLT_MERGE_BASE('main', 'config/upstream')")" "$R2"
expect "config/upstream holds the release as delivered" "$(body config/upstream both.yaml)" "both r2"

echo "== 6. restore before 0.2.0 by a forward commit"
sql "DELETE FROM rules WHERE dataset = 'ds';
  INSERT INTO rules SELECT * FROM rules AS OF 'config/before-0.2.0' WHERE dataset = 'ds';
  CALL DOLT_COMMIT('-Am', 'restore configuration before 0.2.0')" >/dev/null
expect "restored: a file the release changed" "$(body main untouched.yaml)" "untouched r1"
expect "restored: a file the release deleted" "$(body main deleted.yaml)" "deleted r1"
expect "restored: a file the release added is gone" "$(body main added.yaml)" "(none)"
expect "the restore is a forward commit (main's history keeps the release)" \
  "$(value "SELECT COUNT(*) FROM dolt_log WHERE message = 'configuration 0.2.0 merged'")" "1"

echo "== 7. a catalog edited before its first release"
# config/upstream starts at the database's first commit, before the
# tables: files only the installation has stay; the same file added on
# both sides with other texts conflicts.
docker exec "$NAME" sh -c 'mkdir -p /work/second && cd /work/second && dolt init >/dev/null'
sql2() { docker exec -w /work/second "$NAME" dolt sql -r csv -q "$*"; }
ROOT="$(sql2 "SELECT commit_hash FROM dolt_log ORDER BY date ASC LIMIT 1" | tail -n 1)"
sql2 "CREATE TABLE datasets (name VARCHAR(128) PRIMARY KEY, description TEXT);
  CREATE TABLE mappings (dataset VARCHAR(128) PRIMARY KEY, body LONGTEXT NOT NULL);
  CREATE TABLE rules (dataset VARCHAR(128) NOT NULL, file VARCHAR(128) NOT NULL,
    body LONGTEXT NOT NULL, PRIMARY KEY (dataset, file));
  INSERT INTO mappings VALUES ('local_ds', 'local mapping'), ('shared', 'shared mapping');
  INSERT INTO rules VALUES ('local_ds', 'a.yaml', 'local a'),
    ('shared', 'same.yaml', 'same'), ('shared', 'differs.yaml', 'here');
  CALL DOLT_COMMIT('-Am', 'imported by hand')" >/dev/null
sql2 "CALL DOLT_BRANCH('config/upstream', '$ROOT')" >/dev/null
sql2 "CALL DOLT_CHECKOUT('config/upstream');
  CREATE TABLE datasets (name VARCHAR(128) PRIMARY KEY, description TEXT);
  CREATE TABLE mappings (dataset VARCHAR(128) PRIMARY KEY, body LONGTEXT NOT NULL);
  CREATE TABLE rules (dataset VARCHAR(128) NOT NULL, file VARCHAR(128) NOT NULL,
    body LONGTEXT NOT NULL, PRIMARY KEY (dataset, file));
  INSERT INTO mappings VALUES ('shared', 'shared mapping'), ('released', 'released mapping');
  INSERT INTO rules VALUES ('shared', 'same.yaml', 'same'),
    ('shared', 'differs.yaml', 'release'), ('released', 'r.yaml', 'r');
  CALL DOLT_COMMIT('-Am', 'configuration 0.1.0')" >/dev/null
first="$(sql2 "SET @@autocommit = 0;
  CALL DOLT_CHECKOUT('-b', 'config/release-0.1.0');
  CALL DOLT_MERGE('config/upstream');
  SELECT CONCAT('conflict ', COALESCE(our_file, their_file)) FROM dolt_conflicts_rules;
  SELECT CONCAT('table-conflicts ', COUNT(*)) FROM dolt_conflicts;
  SELECT CONCAT('schema-conflicts ', COUNT(*)) FROM dolt_schema_conflicts;
  DELETE FROM dolt_conflicts_rules;
  CALL DOLT_COMMIT('-Am', 'configuration 0.1.0 merged');
  COMMIT" 2>&1 || true)"
grep -E '^(conflict|table-conflicts|schema-conflicts) ' <<<"$first" | sed 's/^/   /'
expect "the same tables made on both sides merge without a schema conflict" \
  "$(grep -E '^schema-conflicts ' <<<"$first" | cut -d' ' -f2)" "0"
expect "a file added on both sides with other texts conflicts, alone" \
  "$(grep -E '^conflict ' <<<"$first" | cut -d' ' -f2 | paste -sd, -)" "differs.yaml"
rel() { # FILE
  local got
  got="$(sql2 "SELECT body FROM rules AS OF 'config/release-0.1.0' WHERE file = '$1'" | sed -n 2p)"
  echo "${got:-(none)}"
}
expect "a file only the installation has stays" "$(rel a.yaml)" "local a"
expect "a file only the release has is added" "$(rel r.yaml)" "r"
expect "a conflict resolved as the local file keeps it" "$(rel differs.yaml)" "here"

echo
echo "== Dolt $VERSION"
printf '%s\n' "${RESULTS[@]}"
if [[ $FAILED -ne 0 ]]; then
  echo "FAILED"
  exit 1
fi
echo "ALL PASS"
