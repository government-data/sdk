#!/usr/bin/env bash
# cuts-run.sh NAME: the four cuts opened again (rerun=replace) with docker stats and metrics for the
# window; runs in raw/NAME-runs.txt, watcher log logs/NAME.watch, metrics raw/NAME-metrics.txt.
set -uo pipefail
. "$(dirname "$0")/env.sh"
mkdir -p $R
name=$1
start=$(date +%s); echo $start > $S/logs/$name.start
$T/bin/dstats.sh start $name
RERUN=${RERUN:-replace} $T/bin/after.sh cuts > $S/logs/$name.open 2>&1
$T/bin/watch-cuts.sh $S/logs/$name.watch
end=$(date +%s)
$T/bin/dstats.sh stop $name
$T/bin/runs.sh $start > $R/$name-runs.txt
$T/bin/metrics.sh $name $start $end 15 > $R/$name-metrics.txt
echo "$name $start $end $((end-start))s" >> $R/cuts-windows.txt
tail -2 $S/logs/$name.watch; echo "wall $((end-start)) s"
