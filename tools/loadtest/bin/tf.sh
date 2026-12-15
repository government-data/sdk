#!/usr/bin/env bash
# tf.sh release|install ARGS...: terraform in $S/tf/<root> (the state and tfvars live there, never in
# the repo) after copying this package's .tf files over; AWS credentials from awsenv.
#   tf.sh release apply          tf.sh install plan -out p      tf.sh install destroy
set -euo pipefail
. "$(dirname "$0")/env.sh"
root=$1; shift
mkdir -p $S/tf/$root
cp $T/terraform/$root/*.tf $T/terraform/$root/.terraform.lock.hcl $S/tf/$root/
awsenv
cd $S/tf/$root
[ -d .terraform ] || terraform init -input=false >/dev/null
terraform "$@"
