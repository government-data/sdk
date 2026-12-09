#!/usr/bin/env bash
# login-run.sh NAME PROFILE [VUS] [ITER]: k6/login.js from this host with docker stats and metrics;
# summary, points and metrics in raw/login/NAME*.
set -uo pipefail
. "$(dirname "$0")/env.sh"
mkdir -p $R; mkdir -p $R/login
name=$1 profile=$2
start=$(date +%s)
HOSTS="qd-master" $T/bin/dstats.sh start $name
cd $T/k6 && ${K6:-k6} run -q -e BASE=$BASE -e USERS=$S/secrets/users.json -e PROFILE=$profile -e VUS=${3:-100} -e ITER=${4:-100} \
  --summary-export $R/login/$name-summary.json --out csv=$R/login/$name-points.csv.gz login.js > $R/login/$name-k6.txt 2>&1
end=$(date +%s)
HOSTS="qd-master" $T/bin/dstats.sh stop $name
$T/bin/metrics.sh $name $start $end 15 > $R/login/$name-metrics.txt
echo "$name $profile $start $end" >> $R/login/windows.txt
grep -E 'step_|visit_total|ok_|status_|http_req_failed|iterations' $R/login/$name-k6.txt
