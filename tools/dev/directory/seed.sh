#!/bin/bash
# The test directory's people and groups, one per sign-in case (README.md
# lists them). Runs once, offline, right after the domain is provisioned.
# Every person's password is /run/qd-directory/user-password; the service
# account's is service-password.
set -euo pipefail

CONF=$1
SECRETS=/run/qd-directory
REALM=${QD_DIRECTORY_REALM:-CONFIAR.TEST}
DNS=${REALM,,}
BASE=$(sed 's/^/DC=/; s/\./,DC=/g' <<<"$DNS")
MASS=${QD_DIRECTORY_MASS:-600}

PW=$(tr -d '\n' <"$SECRETS/user-password")
SVC_PW=$(tr -d '\n' <"$SECRETS/service-password")

st() { samba-tool "$@" --configfile="$CONF" >/dev/null; }

echo "directory: seeding $BASE"
st domain passwordsettings set --max-pwd-age=0 --history-length=0 --min-pwd-age=0

st ou add "OU=GovernmentData,$BASE"
for ou in Personas Grupos Servicios Masivo; do
  st ou add "OU=$ou,OU=GovernmentData,$BASE"
done

person() { # sam given surname mail [more samba-tool options]
  local sam=$1 given=$2 surname=$3 mail=$4
  shift 4
  local opts=(--userou="OU=Personas,OU=GovernmentData" --given-name="$given" --surname="$surname")
  [[ -n $mail ]] && opts+=(--mail-address="$mail")
  st user create "$sam" "$PW" "${opts[@]}" "$@"
}

# Sign-in by UPN (= mail) and admin by group.
person ana Ana Admin ana@confiar.test
# mail differs from the UPN (bruno@confiar.test).
person bruno Bruno Rojas bruno.rojas@correo.test
# A platform group bound to QD-Stewards.
person carla Carla Steward carla@confiar.test
# Disabled account.
person dario Dario Deshabilitado dario@confiar.test
# Must change the password at next logon (AD answers 773).
person elena Elena Cambio elena@confiar.test --must-change-at-next-login
# Only in QD-Anidado, which is inside QD-Stewards (memberOf is direct only).
person fabio Fabio Anidado fabio@confiar.test
# Same mail as a local account created first in the platform.
person gina Gina Local gina@confiar.test
# No mail attribute: the UPN is the only address.
person hugo Hugo SinCorreo ""
# Two entries with the same mail: the sign-in by mail must be refused.
person ivan Ivan Uno compartido@confiar.test
person ivan2 Ivan Dos compartido@confiar.test
# Account expired in 2012 (accountExpires in the past).
person julia Julia Vencida julia@confiar.test
# Leaves QD-Admins during the tests (the role must go at next sign-in).
person karen Karen Exadmin karen@confiar.test

st user create svc-qd "$SVC_PW" --userou="OU=Servicios,OU=GovernmentData" \
  --description="Government Data bind account"

st user disable dario
ldbmodify -H /var/lib/samba/private/sam.ldb >/dev/null <<EOF
dn: CN=Julia Vencida,OU=Personas,OU=GovernmentData,$BASE
changetype: modify
replace: accountExpires
accountExpires: 129000000000000000
EOF

for g in QD-Admins QD-Stewards QD-Anidado QD-Masivo; do
  st group add "$g" --groupou="OU=Grupos,OU=GovernmentData"
done
st group addmembers QD-Admins ana,karen
st group addmembers QD-Stewards carla,QD-Anidado
st group addmembers QD-Anidado fabio

# QD-Masivo: more members than one LDAP page (500), no passwords.
python3 - "$CONF" "$BASE" "$DNS" "$MASS" <<'PY'
import sys
from samba.auth import system_session
from samba.param import LoadParm
from samba.samdb import SamDB

conf, base, dns, count = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
lp = LoadParm()
lp.load(conf)
db = SamDB(url=lp.samdb_url(), session_info=system_session(), lp=lp)
ou = f"OU=Masivo,OU=GovernmentData,{base}"
names = []
db.transaction_start()
try:
    for i in range(1, count + 1):
        sam = f"masivo{i:04d}"
        db.add({
            "dn": f"CN={sam},{ou}",
            "objectClass": "user",
            "sAMAccountName": sam,
            "userPrincipalName": f"{sam}@{dns}",
            "mail": f"{sam}@{dns}",
            "displayName": f"Masivo {i:04d}",
        })
        names.append(sam)
    db.transaction_commit()
except Exception:
    db.transaction_cancel()
    raise
db.add_remove_group_members("QD-Masivo", names, add_members_operation=True)
PY
echo "directory: seeded"
