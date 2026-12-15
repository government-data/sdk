# A test Active Directory

`directory.sh` runs a Samba AD domain controller (`CONFIAR.TEST`, base
`DC=confiar,DC=test`), built here from Debian's packages, to test the
core's LDAP / AD sign-in against a directory that answers as AD does: UPN
and `mail`, `memberOf`, paged searches, LDAPS and StartTLS, simple binds
refused without TLS, AD's bind error codes.

```sh
tools/dev/directory/directory.sh up       # 10.80.0.1 (the VMs' host) and 127.0.0.1, ports 389 / 636
tools/dev/directory/directory.sh status   # what to write in the core's LDAP settings
tools/dev/directory/directory.sh tool group removemembers QD-Admins karen
tools/dev/directory/directory.sh purge    # a new domain on the next up
```

`QD_DEV_DIRECTORY_IP=127.0.0.1` runs it without the VMs' network. The
certificate names `dc1.confiar.test`, `10.80.0.1` and `127.0.0.1`; its CA
is copied to `~/.local/state/qd-dev/directory/ca.crt` (the core's
`LDAP_CA_CERT`). The passwords (`admin-password`, `service-password`,
`user-password`, shared by every person) are made once in
`~/.local/state/qd-dev/directory/secrets` (0600) and survive a purge.

## The core's settings

| Setting | Value |
| --- | --- |
| URL | `ldaps://10.80.0.1:636`, or `ldap://10.80.0.1:389` with StartTLS |
| Bind DN | `CN=svc-qd,OU=Servicios,OU=GovernmentData,DC=confiar,DC=test` |
| Base DN | `OU=GovernmentData,DC=confiar,DC=test` |
| Admin groups | `CN=QD-Admins,OU=Grupos,OU=GovernmentData,DC=confiar,DC=test` |
| Filter | the default (`objectClass=user`, UPN or `mail`) |

## The seed

| Login | What it tests |
| --- | --- |
| `ana@confiar.test` | sign-in by UPN = mail; admin by `QD-Admins` |
| `bruno@confiar.test` / `bruno.rojas@correo.test` | UPN and mail differ |
| `carla@confiar.test` | member of `QD-Stewards` (bind a platform group to it) |
| `dario@confiar.test` | disabled (bind error `data 533`) |
| `elena@confiar.test` | must change the password (`data 773`) |
| `fabio@confiar.test` | only in `QD-Anidado`, nested in `QD-Stewards` (`memberOf` is direct only) |
| `gina@confiar.test` | create a local account with this mail first |
| `hugo@confiar.test` | no `mail`, the UPN only |
| `compartido@confiar.test` | two entries (`ivan`, `ivan2`): must be refused |
| `julia@confiar.test` | account expired (`data 701`) |
| `karen@confiar.test` | in `QD-Admins`; remove her to see the role go |
| `masivo0001…0600` | `QD-Masivo`, more than one 500-entry page, no passwords |
