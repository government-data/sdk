#!/usr/bin/env bash
# ca.sh: the state dir, a throwaway installations CA (60 days; terraform/release trusts it as the
# Roles Anywhere anchor) and the SSH key the machines take. Keeps what already exists.
set -euo pipefail
. "$(dirname "$0")/env.sh"
mkdir -p $S/{tf/release,tf/install,ca,ssh,secrets,logs,release} $R; chmod 700 $S $S/ca $S/ssh $S/secrets
cd $S/ca
[ -s ca.key ] || (umask 077; openssl req -x509 -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 60 \
  -subj "/CN=$PREFIX throwaway installations CA" -addext "basicConstraints=critical,CA:TRUE" \
  -addext "keyUsage=critical,keyCertSign,cRLSign" -keyout ca.key -out ca.pem 2>/dev/null)
[ -s $S/ssh/id_ed25519 ] || ssh-keygen -q -t ed25519 -N '' -C $PREFIX -f $S/ssh/id_ed25519
[ -s $S/secrets/admin-password ] || (umask 077; printf 'Qd-%s-Lt9!' "$(openssl rand -hex 12)" > $S/secrets/admin-password)
[ -s $S/secrets/sqlserver.env ] || (umask 077; printf 'SQLSERVER_SA_PASSWORD=Qd-%s!a1\nSQLSERVER_READER_PASSWORD=Qd-%s!a1\n' \
  "$(openssl rand -hex 16)" "$(openssl rand -hex 16)" > $S/secrets/sqlserver.env)
ls -la $S/ca $S/ssh $S/secrets | awk 'NF>2{print $1,$NF}'
