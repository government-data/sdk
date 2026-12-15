#!/usr/bin/env bash
# metrics.sh NAME START END [STEP]: node metrics of every machine from the installation's Mimir
# (query_range, START/END unix seconds) into the report's raw/metrics/NAME.json.
set -euo pipefail
. "$(dirname "$0")/env.sh"
OUT=$R/metrics; mkdir -p $OUT
name=$1 start=$2 end=$3 step=${4:-15}
declare -A Q=(
  [cpu_pct]='100*(1-avg by(vm)(rate(node_cpu_seconds_total{mode="idle"}[1m])))'
  [iowait_pct]='100*avg by(vm)(rate(node_cpu_seconds_total{mode="iowait"}[1m]))'
  [mem_used_pct]='100*(1-sum by(vm)(node_memory_MemAvailable_bytes)/sum by(vm)(node_memory_MemTotal_bytes))'
  [mem_used_gb]='(sum by(vm)(node_memory_MemTotal_bytes)-sum by(vm)(node_memory_MemAvailable_bytes))/1e9'
  [disk_read_mbs]='sum by(vm)(rate(node_disk_read_bytes_total{device!~"loop.*|md.*"}[1m]))/1e6'
  [disk_write_mbs]='sum by(vm)(rate(node_disk_written_bytes_total{device!~"loop.*|md.*"}[1m]))/1e6'
  [disk_busy_pct]='100*max by(vm)(rate(node_disk_io_time_seconds_total{device!~"loop.*"}[1m]))'
  [net_rx_mbs]='sum by(vm)(rate(node_network_receive_bytes_total{device!~"lo|docker.*|br-.*|veth.*"}[1m]))/1e6'
  [net_tx_mbs]='sum by(vm)(rate(node_network_transmit_bytes_total{device!~"lo|docker.*|br-.*|veth.*"}[1m]))/1e6'
  [fs_used_gb]='max by(vm)((node_filesystem_size_bytes{mountpoint=~"/|/var/lib/docker"}-node_filesystem_avail_bytes{mountpoint=~"/|/var/lib/docker"}))/1e9'
)
MIMIR=$(s -n qd-master "docker inspect observability-mimir-1 --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}'")
tmp=$(mktemp -d); trap 'rm -rf $tmp' EXIT
for k in "${!Q[@]}"; do
  s -n qd-master "curl -s -m 30 -G http://$MIMIR:9009/prometheus/api/v1/query_range --data-urlencode 'query=${Q[$k]}' --data-urlencode start=$start --data-urlencode end=$end --data-urlencode step=$step" >$tmp/$k.json
done
jq -n --arg name "$name" --argjson start "$start" --argjson end "$end" '{name:$name,start:$start,end:$end,series:{}}' >$tmp/all.json
for k in "${!Q[@]}"; do
  jq --arg k "$k" --slurpfile d $tmp/$k.json '.series[$k] = ($d[0].data.result | map({vm: .metric.vm, values: (.values|map([.[0], (.[1]|tonumber)]))}))' $tmp/all.json >$tmp/n.json && mv $tmp/n.json $tmp/all.json
done
cp $tmp/all.json $OUT/$name.json
jq -r '.series | to_entries[] | .key as $k | .value[] | "\($k)\t\(.vm)\tavg=\(([.values[][1]]|add/length*10|round/10))\tmax=\(([.values[][1]]|max*10|round/10))"' $OUT/$name.json | sort
