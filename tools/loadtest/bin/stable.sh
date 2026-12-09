#!/usr/bin/env bash
# stable.sh: waits until every container on the master has been up 90 s and quality's datasets answer 200.
. "$(dirname "$0")/session.sh"
login >/dev/null
for i in $(seq 120); do
  young=$(s -n qd-master "docker ps --format '{{.Names}} {{.RunningFor}}'" | grep -cE 'second|Less than|About a minute' )
  code=$(qget /quality/api/quality/datasets -o /dev/null -w '%{http_code}')
  [ "$young" = 0 ] && [ "$code" = 200 ] && { echo "stable $(date -u +%T)"; exit 0; }
  sleep 10
done; echo "not stable"; exit 1
