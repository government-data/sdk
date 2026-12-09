#!/usr/bin/env bash
# watch-cuts.sh LOG [DATASETS...]: every 30 s each dataset's newest cut (state, records, error) until none is open.
. "$(dirname "$0")/session.sh"
log=$1; shift; ds=${*:-asesores clientes_juridicas clientes_naturales detallado_operaciones}
login >/dev/null
for i in $(seq 480); do
  line=""; open=0
  for d in $ds; do
    st=$(qget /quality/api/quality/datasets/$d/cuts | jq -c '.[0] | {state, records, error}' 2>/dev/null || true)
    [ -n "$st" ] || { login >/dev/null; open=1; continue; }
    line+="$d=$st "; echo "$st" | grep -qE '"(queued|extracting|evaluating|preparing|deriving|waiting)"' && open=1
    echo "$st" | grep -qE '"state":"(done|failed|cancelled)"' || open=1
  done
  echo "$(date -u +%T) $line" >> $log; [ $open = 0 ] && break; sleep 30
done
echo "END $(date -u +%T)" >> $log
