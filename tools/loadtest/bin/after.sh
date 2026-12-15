#!/usr/bin/env bash
# after.sh STEP: on the pilot, once installed and joined.
#   mail    mail to the test Mailpit on the master ($MASTER_IP:1025), alert mailbox ops@pilot.test
#   config  Confiar local-dev packed as v0.1.0 (cfg-out/) applied with `qd config`
#   source  source `sqlserver` ($SQL_IP:1433, qd_reader) written over quality's API
#   cuts    the four cuts opened by hand
set -euo pipefail
. "$(dirname "$0")/session.sh"
echo "login: $(login)"
mail() {
  jq -n --arg from "qd@$DOMAIN" --arg host "$MASTER_IP" '{enabled:true, transport:"smtp", from_address:$from, from_name:"Government Data", smtp_host:$host,
    smtp_port:1025, smtp_security:"none", smtp_username:"", smtp_password:"", graph_tenant_id:"", graph_client_id:"",
    graph_client_secret:"", reset_link_minutes:0, notice_language:"es", alert_emails:["ops@pilot.test"]}' |
    qsend PUT /api/settings/mail @- -o /dev/null -w 'mail: %{http_code}\n'
}
config() {
  s qd-master 'rm -rf cfg && mkdir cfg'
  scpq $S/cfg-out/* qd-master:cfg/
  s qd-master "sudo qd config init government-data/government-data-config-confiar; cd cfg && sudo qd config apply configuration-*.tar.gz --sums SHA256SUMS --yes" 2>&1 | tail -15
}
source_() {
  set -a; . $S/secrets/sqlserver.env; set +a
  for i in $(seq 60); do
    qget /quality/api/quality/declared-sources | jq -e 'map(select(.name=="sqlserver"))|length>0' >/dev/null 2>&1 && break
    qget /quality/api/quality/sources | jq -e 'map(select(.name=="sqlserver"))|length>0' >/dev/null 2>&1 && break
    sleep 10
  done
  jq -n --arg host "$SQL_IP" '{driver:"sqlserver", fields:{host:$host, port:"1433", database:"DMTransaccional", trust_server_certificate:"true"},
    secrets:{user:"qd_reader", password: env.SQLSERVER_READER_PASSWORD}}' |
    qsend PUT /quality/api/quality/sources/sqlserver @- -o $S/logs/source-put.json -w 'source: %{http_code}\n'
  unset SQLSERVER_READER_PASSWORD SQLSERVER_SA_PASSWORD
}
cuts() {
  for d in ${DATASETS:-asesores clientes_juridicas clientes_naturales detallado_operaciones}; do
    echo "$d: $(qsend POST /quality/api/quality/datasets/$d/cuts "{\"rerun\":\"${RERUN:-block}\"}" | head -c 300)"
  done
}
case ${1:-} in
  mail) mail ;; config) config ;; source) source_ ;; cuts) cuts ;;
  *) echo "usage: after.sh mail|config|source|cuts"; exit 2 ;;
esac
