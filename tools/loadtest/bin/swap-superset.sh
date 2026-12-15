#!/usr/bin/env bash
# swap-superset.sh IMAGE | orig: bi-superset's IMAGE_SUPERSET set (backup /root/bi-superset.env.orig), superset up again.
. "$(dirname "$0")/env.sh"
D=/opt/government-data/bi-superset
if [ "$1" = orig ]; then set_="cp /root/bi-superset.env.orig $D/.env;"; else set_="sed -i 's|^IMAGE_SUPERSET=.*|IMAGE_SUPERSET=$1|' $D/.env;"; fi
s qd-master "sudo bash -c \"cp -n $D/.env /root/bi-superset.env.orig; $set_
  docker compose --project-name bi-superset --project-directory $D/current --file $D/current/compose.yml --file $D/hosts.yml --env-file $D/.env up -d --wait superset 2>&1 | tail -2\";
  docker exec bi-superset-superset-1 grep -c READS_RETRY_PAUSES /app/pythonpath/superset_config.py"
