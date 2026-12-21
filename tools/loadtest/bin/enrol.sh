#!/usr/bin/env bash
# enrol.sh: signs the master's enrolment request with the throwaway CA (ca.sh) and puts the
# certificate beside the install bundle; then `install-master.sh --certificate`.
set -euo pipefail
. "$(dirname "$0")/env.sh"
mkdir -p $S/enrol
s qd-master 'sudo cat /etc/government-data/enrolment/request.csr' > $S/enrol/request.csr
"$G/sdk/target/debug/qsdk" sign-enrolment --outputs $S/release/outputs.json --ca-cert $S/ca/ca.pem --ca-key $S/ca/ca.key --days 30 \
  --out $S/enrol/certificate.pem $S/enrol/request.csr
scpq $S/enrol/certificate.pem qd-master:qd-install/
openssl x509 -in $S/enrol/certificate.pem -noout -subject -enddate
