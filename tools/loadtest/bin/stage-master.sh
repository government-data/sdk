#!/usr/bin/env bash
# stage-master.sh: the install bundle in ~/qd-install on qd-master: AWS's signing helper (Roles
# Anywhere), sdk local-dev's packaging/, the agent (build-agent.sh), the index key and the code.
set -euo pipefail
. "$(dirname "$0")/env.sh"
HELPER=${QD_SIGNING_HELPER_URL:-https://rolesanywhere.amazonaws.com/releases/1.8.6/X86_64/Linux/Amzn2023/aws_signing_helper}
s qd-master "mkdir -p qd-install && cd qd-install && curl -fsSL -o aws_signing_helper $HELPER && chmod 755 aws_signing_helper && ./aws_signing_helper version"
git -C "$G/sdk" archive local-dev packaging | s qd-master 'tar -x -C qd-install'
scpq $S/build/sdk/target/release/government-data-agent $S/release/index-key.pem $S/release/code qd-master:qd-install/
s qd-master 'chmod 600 qd-install/code; ./qd-install/government-data-agent --version 2>&1 | head -1'
