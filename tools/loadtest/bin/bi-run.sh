#!/usr/bin/env bash
# bi-run.sh NAME [STAGES_JSON] [FORCE]: the BI replay (k6/bi.js) under steps of concurrency, from
# this host, with docker stats and Mimir metrics for the window; summary + per-step in raw/bi/NAME*.
set -uo pipefail
. "$(dirname "$0")/env.sh"
mkdir -p $R/bi
name=$1
stages=${2:-'[{"duration":"30s","target":5},{"duration":"2m","target":5},{"duration":"30s","target":10},{"duration":"2m","target":10},{"duration":"30s","target":25},{"duration":"2m","target":25},{"duration":"30s","target":50},{"duration":"2m","target":50},{"duration":"20s","target":0}]'}
force=${3:-1}
start=$(date +%s)
$T/bin/dstats.sh start $name
cd $T/k6 && ${K6:-k6} run -q -e BASE=$BASE -e USERS=$S/secrets/users.json -e QUERIES=$S/bi/capture-s1/queries.json \
  -e STAGES="$stages" -e FORCE=$force --summary-export $R/bi/$name-summary.json \
  --out csv=$R/bi/$name-points.csv.gz bi.js > $R/bi/$name-k6.txt 2>&1
end=$(date +%s)
$T/bin/dstats.sh stop $name
$T/bin/metrics.sh $name $start $end 15 > $R/bi/$name-metrics.txt
echo "$name $start $end" >> $R/bi/windows.txt
grep -E 'chart_data|ok_chart|signin_total|status_|chart_timeouts|http_reqs' $R/bi/$name-k6.txt
