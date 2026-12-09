# session.sh: sourced. A person's session on $BASE (https://$QD_LOADTEST_DOMAIN) and calls with it.
#   login [JAR] [EMAIL] [PWFILE]; qget PATH; qsend METHOD PATH [JSON|@file]
# Never prints a password.
. "$(dirname "${BASH_SOURCE[0]}")/env.sh"
QJAR=${QJAR:-$S/secrets/admin.jar}
# Public TLS once Let's Encrypt has issued; before that the installation's CA (CACERT=file).
qcurl() { if [ -n "${CACERT:-}" ]; then curl -sS --cacert "$CACERT" "$@"; else curl -sS "$@"; fi; }
login() {
  local jar=${1:-$QJAR} email=${2:-$ADMIN_EMAIL} pw=${3:-$S/secrets/admin-password}
  QJAR=$jar; rm -f "$jar"; ( umask 077; : >"$jar" )
  QD_E="$email" jq -n --rawfile p "$pw" '{email: env.QD_E, password: ($p|rtrimstr("\n"))}' |
    qcurl -o /dev/null -w '%{http_code}\n' -c "$jar" -H 'content-type: application/json' -d @- "$BASE/api/auth/login"
}
qcsrf() { awk '$6 == "csrf" { print $7 }' "$QJAR"; }
qget() { qcurl -b "$QJAR" "$BASE$1" "${@:2}"; }
qsend() { # METHOD PATH [BODY]
  local m=$1 p=$2; shift 2
  if [ $# -gt 0 ] && [ "${1:0:1}" != - ]; then
    qcurl -b "$QJAR" -X "$m" -H "x-csrf-token: $(qcsrf)" -H 'content-type: application/json' --data-binary "$1" "$BASE$p" "${@:2}"
  else
    qcurl -b "$QJAR" -X "$m" -H "x-csrf-token: $(qcsrf)" "$BASE$p" "$@"
  fi
}
