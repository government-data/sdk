#!/usr/bin/env bash
# install-master.sh [--certificate]: the real install.sh on qd-master, from the disposable index
# (stage-master.sh first). The first pass stops at the enrolment request; enrol.sh signs it and
# this runs again with --certificate.
set -uo pipefail
. "$(dirname "$0")/env.sh"
REG=$(jq -r .registry.value $S/release/outputs.json)
BUSYBOX=$(cat $S/release/busybox.digest)
ACME_EMAIL=${QD_LOADTEST_ACME_EMAIL:-$PREFIX@${DOMAIN#*.}}
extra=""; [ "${1:-}" = --certificate ] && extra="--certificate qd-install/certificate.pem"
s qd-master "cd ~ && sudo qd-install/packaging/install.sh --code \"\$(cat qd-install/code)\" --index-key qd-install/index-key.pem \
  --machine-name qd-master --agent qd-install/government-data-agent --signing-helper qd-install/aws_signing_helper \
  --version $VERSION --address $MASTER_IP --tls-mode acme --acme-email $ACME_EMAIL \
  --admin-email $ADMIN_EMAIL --helper-image $REG/$PREFIX/tools/busybox@$BUSYBOX $extra"
