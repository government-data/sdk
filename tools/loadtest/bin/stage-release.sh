#!/usr/bin/env bash
# stage-release.sh: takes the version the dev release path made from the local-dev checkouts
# ($QD_DEV_MADE, default ~/.local/state/qd-dev/floci/made/$VERSION: `infra/dev-vm/release.sh
# publish`, which builds the module images; Floci need not stay up), the release terraform's
# outputs and index key, and makes the installation's code with `qsdk new-installation`.
set -euo pipefail
. "$(dirname "$0")/env.sh"
MADE=${QD_DEV_MADE:-$HOME/.local/state/qd-dev/floci/made/$VERSION}
[ -f "$MADE/$VERSION.toml" ] || { echo "no made release at $MADE"; exit 1; }
rm -rf $S/release/$VERSION && mkdir -p $S/release && cp -r "$MADE" $S/release/$VERSION && rm -rf $S/release/$VERSION/core-package
cd $S/tf/release
terraform output -raw index_public_key_pem > $S/release/index-key.pem
terraform output -json | jq 'with_entries(.value={value:.value.value})' > $S/release/outputs.json
cd $S/release && (umask 077; "$G/sdk/target/debug/qsdk" new-installation --domain "$DOMAIN" --entity "${QD_LOADTEST_ENTITY:-loadtest}" --outputs outputs.json > code 2> code.err)
echo "code: $(wc -c < code) bytes"; ls $S/release/$VERSION
