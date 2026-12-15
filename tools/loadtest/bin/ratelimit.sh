#!/usr/bin/env bash
# ratelimit.sh MAX [WINDOW]: the core's login rate limit (per address and per e-mail) set in core's .env
# (LOGIN_RATE_LIMIT_MAX_REQUESTS / _WINDOW_SECS; default 10 per 60 s), the API recreated. Test only.
# ratelimit.sh default: the lines removed (the defaults again).
. "$(dirname "$0")/env.sh"
max=$1 win=${2:-60}
add="echo -e 'LOGIN_RATE_LIMIT_MAX_REQUESTS=$max\nLOGIN_RATE_LIMIT_WINDOW_SECS=$win' | sudo tee -a .env >/dev/null &&"
[ "$max" = default ] && add=""
s qd-master "cd /opt/government-data/core && sudo cp -n .env /root/core.env.orig && sudo sed -i '/^LOGIN_RATE_LIMIT_/d' .env && $add
  sudo docker compose --project-name core --project-directory current --file current/compose.yml --env-file .env up -d --no-deps api 2>&1 | tail -2;
  sleep 5; docker exec core-api-1 env | grep LOGIN_RATE"
