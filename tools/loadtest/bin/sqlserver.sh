#!/usr/bin/env bash
# sqlserver.sh [gen|load|all]: the source database on the `sqlserver` machine.
#   start: SQL Server 2022 Developer in Docker (sa password from secrets/sqlserver.env, never printed);
#   gen:   Confiar's synthetic seed (seed/generate.py of the config repo's local-dev) at the test's
#          size: 400 000 natural persons, 6 000 companies, 1 000 advisors, ~5.2 M transactions
#          (SEED_ARGS to change), Parquet in ~/seed (~20 min on an m6i.xlarge);
#   load:  load_sql.py: each table into the database its mapping names, login qd_reader (~15 min).
set -euo pipefail
. "$(dirname "$0")/env.sh"
SEED_ARGS=${SEED_ARGS:---naturales 400000 --juridicas 6000 --asesores 1000 --operaciones 5200000}
CFG=${QD_LOADTEST_CONFIG_REPO:-$G/government-data-config-confiar}
start() {
  scpq $S/secrets/sqlserver.env sqlserver:sqlserver.env
  s sqlserver 'chmod 600 sqlserver.env; set -a; . ./sqlserver.env; set +a
    docker ps -a --format "{{.Names}}" | grep -qx data-quality-sqlserver-sqlserver-1 && exit 0
    docker run -d --name data-quality-sqlserver-sqlserver-1 --restart unless-stopped -e ACCEPT_EULA=Y -e MSSQL_PID=Developer \
      -e MSSQL_SA_PASSWORD="$SQLSERVER_SA_PASSWORD" -e MSSQL_MEMORY_LIMIT_MB=10240 -p 1433:1433 -v mssql:/var/opt/mssql \
      mcr.microsoft.com/mssql/server:2022-latest >/dev/null && echo "sqlserver started"'
}
gen() {
  s sqlserver 'command -v uv >/dev/null || [ -x ~/.local/bin/uv ] || (curl -LsSf https://astral.sh/uv/install.sh | sh >/dev/null 2>&1)'
  git -C "$CFG" archive local-dev seed catalog scripts | s sqlserver 'rm -rf confiar && mkdir confiar && tar -x -C confiar'
  s sqlserver "export PATH=\$HOME/.local/bin:\$PATH; cd confiar && time uv run -q seed/generate.py $SEED_ARGS -o \$HOME/seed" 2>&1 | tail -5
}
load() {
  (cd "$G/quality" && git archive local-dev tools/dev/sqlserver_source.py) | s sqlserver 'mkdir -p quality && tar -x -C quality'
  scpq $T/bin/load_sql.py sqlserver:load_sql.py
  s sqlserver 'export PATH=$HOME/.local/bin:$PATH; time uv run -q load_sql.py' 2>&1 | tail -12
}
case ${1:-all} in
  start) start ;; gen) gen ;; load) load ;; all) start; gen; load ;;
  *) echo "usage: sqlserver.sh [start|gen|load|all]"; exit 2 ;;
esac
