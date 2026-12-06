# A Samba Active Directory domain controller for testing the core's
# LDAP / AD sign-in (dev only). Built here from Debian's packages, no
# third-party image. `directory.sh` builds and runs it; see README.md.
FROM debian:bookworm-slim

RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      samba samba-ad-dc samba-ad-provision winbind krb5-user \
      ldb-tools ldap-utils openssl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && rm -f /etc/samba/smb.conf

COPY entrypoint.sh seed.sh /usr/local/bin/

EXPOSE 389 636
VOLUME /var/lib/samba
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
