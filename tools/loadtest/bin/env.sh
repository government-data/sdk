# env.sh: sourced by every script (bash). Paths, names and AWS helpers; never prints a credential.
#   QD_LOADTEST_STATE   state dir: secrets, CA, SSH key, terraform state, logs (default ~/.local/state/qd-loadtest)
#   QD_LOADTEST_RAW     where results go (default $QD_LOADTEST_STATE/raw)
#   QD_LOADTEST_DOMAIN  the installation's public name, e.g. pilot.example.org (required)
#   QD_LOADTEST_PREFIX  name prefix of every AWS resource (default qd-loadtest; terraform's `project`)
#   QD_LOADTEST_VERSION release version made from the local-dev checkouts (default: the core's version.txt)
#   QD_LOADTEST_SOURCES folder holding the repo checkouts: sdk/, quality/, government-data-config-confiar/
#   QD_LOADTEST_AWS_PROFILE  AWS profile whose credentials awsenv exports (default `default`)
T=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
S=${QD_LOADTEST_STATE:-$HOME/.local/state/qd-loadtest}
R=${QD_LOADTEST_RAW:-$S/raw}
G=${QD_LOADTEST_SOURCES:-$(cd "$T/../../.." && pwd)}
DOMAIN=${QD_LOADTEST_DOMAIN:-}
BASE=${BASE:-https://$DOMAIN}
ADMIN_EMAIL=${QD_LOADTEST_ADMIN:-admin@$DOMAIN}
PREFIX=${QD_LOADTEST_PREFIX:-qd-loadtest}
VERSION=${QD_LOADTEST_VERSION:-$(cat "$G/core-local-dev/version.txt" 2>/dev/null || cat "$G/core/version.txt" 2>/dev/null)}
REGION=${QD_LOADTEST_REGION:-us-east-1}
# Fixed by terraform/install (network.tf): the master's and the SQL Server's private addresses.
MASTER_IP=10.80.0.10 SQL_IP=10.80.0.20
export PATH=$T/bin:$PATH AWS_DEFAULT_REGION=$REGION AWS_REGION=$REGION AWS_PAGER=""
export QD_LOADTEST_STATE=$S
[ -n "$DOMAIN" ] || echo "env.sh: QD_LOADTEST_DOMAIN is not set" >&2
awsenv() { unset AWS_PROFILE; eval "$(AWS_PROFILE=${QD_LOADTEST_AWS_PROFILE:-default} aws configure export-credentials --format env)"; }
