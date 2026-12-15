#!/usr/bin/env bash
# dstats.sh start NAME | stop NAME: `docker stats` every 10 s on each machine, per container
# (CPU %, memory), saved into the report's raw/dstats/NAME-<machine>.csv on stop.
set -euo pipefail
. "$(dirname "$0")/env.sh"
OUT=$R/dstats; mkdir -p $OUT
cmd=$1 name=$2; shift 2
hosts=${HOSTS:-$(jq -r 'keys[]' $S/public_ips.json | grep -v sqlserver | tr '\n' ' ') sqlserver}
for h in $hosts; do
  if [ "$cmd" = start ]; then
    s -n $h "nohup bash -c 'while true; do docker stats --no-stream --format \"\$(date +%s),{{.Name}},{{.CPUPerc}},{{.MemUsage}}\" >> /tmp/dstats-$name.csv; sleep 10; done' >/dev/null 2>&1 & echo \$! > /tmp/dstats-$name.pid"
  else
    s -n $h "kill \$(cat /tmp/dstats-$name.pid) 2>/dev/null; cat /tmp/dstats-$name.csv" > $OUT/$name-$h.csv || true
  fi
done
