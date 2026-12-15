#!/usr/bin/env bash
# trino-tier.sh TIER RUNNERS | default: engine-trino's TRINO_TIER and RUNNER_CONCURRENCY set in its .env
# (backup /root/engine-trino.env.orig) and its services brought up again. Test only.
. "$(dirname "$0")/env.sh"
tier=$1 run=${2:-1}
D=/opt/government-data/engine-trino
add="printf 'TRINO_TIER=$tier\nRUNNER_CONCURRENCY=$run\n' >> $D/.env;"
[ "$tier" = default ] && add=""
s qd-master "sudo bash -c \"cp -n $D/.env /root/engine-trino.env.orig; sed -i '/^TRINO_TIER=/d; /^RUNNER_CONCURRENCY=/d' $D/.env; $add
  docker compose --project-name engine-trino --project-directory $D/current --file $D/current/compose.yml --file $D/hosts.yml --env-file $D/.env up -d --wait 2>&1 | tail -3\";
  docker inspect engine-trino-runner-1 --format "{{range .Config.Env}}{{println .}}{{end}}" | grep -E 'TRINO_TIER|RUNNER_CONC'"
