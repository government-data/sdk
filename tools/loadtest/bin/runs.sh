#!/usr/bin/env bash
# runs.sh [SINCE_EPOCH] [CSV_OUT]: the orchestrator's runs since then: kind, dataset, state, queued→started→finished, seconds.
. "$(dirname "$0")/env.sh"
since=${1:-$(( $(date +%s) - 3600 ))}
q="select r.kind, coalesce(r.parameters->>'dataset', r.parameters#>>'{job,dataset}', r.parameters::text) as ds, r.state, coalesce(r.error_class,''),
 to_char(r.queued_at at time zone 'UTC','HH24:MI:SS'), to_char(r.started_at at time zone 'UTC','HH24:MI:SS'), to_char(r.finished_at at time zone 'UTC','HH24:MI:SS'),
 round(extract(epoch from (r.started_at-r.queued_at))::numeric,1) as wait_s, round(extract(epoch from (coalesce(r.finished_at,now())-r.started_at))::numeric,1) as run_s,
 coalesce(r.counts::text,''), r.runner, r.id
 from runs r where r.queued_at >= to_timestamp($since) order by r.queued_at"
s -n qd-master "docker exec core-postgres-1 psql -U postgres -d orchestrator -AF'|' -c \"$q\"" | { if [ -n "${2:-}" ]; then tee "$2"; else cat; fi; }
