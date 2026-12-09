#!/usr/bin/env bash
# runlog-grep.sh SINCE_EPOCH [UNTIL_EPOCH]: counts of lock waits, Trino errors (TRANSACTION_CONFLICT…) and
# queueing in the orchestrator's run logs of the runs queued in that window, by kind and dataset; the lines
# of lock waits with their times.
. "$(dirname "$0")/env.sh"
since=$1 until=${2:-$(date +%s)}
w="r.queued_at between to_timestamp($since) and to_timestamp($until)"
q1="select r.kind, coalesce(r.parameters->>'dataset',''), count(*) filter (where l.line like 'waiting for lock%'),
 count(*) filter (where l.line ~* 'TRANSACTION_CONFLICT'), count(*) filter (where l.line ~* 'QUERY_QUEUE_FULL|EXCEEDED|INSUFFICIENT_RESOURCES'),
 count(*) filter (where l.line ~* 'failed:')
 from runs r join run_logs l on l.run_id=r.id where $w group by 1,2 order by 1,2"
q2="select to_char(l.logged_at,'HH24:MI:SS'), r.kind, coalesce(r.parameters->>'dataset',''), left(l.line,140)
 from runs r join run_logs l on l.run_id=r.id where $w and (l.line like 'waiting for lock%' or l.line ~* 'TRANSACTION_CONFLICT|QUEUE_FULL|failed:') order by l.logged_at limit 60"
echo "kind|dataset|lock_waits|transaction_conflict|resource_errors|failed_statements"
s -n qd-master "docker exec core-postgres-1 psql -U postgres -d orchestrator -At -c \"$q1\""
echo "-- lines"
s -n qd-master "docker exec core-postgres-1 psql -U postgres -d orchestrator -At -c \"$q2\""
