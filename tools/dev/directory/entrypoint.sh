#!/bin/bash
# First start: provision the domain, make its TLS certificate (signed by a
# CA of its own, with the SANs in QD_DIRECTORY_SANS) and load the seed.
# Every start: run Samba in the foreground. Everything lives in the
# /var/lib/samba volume; the passwords are read from /run/qd-directory.
set -euo pipefail

REALM=${QD_DIRECTORY_REALM:-CONFIAR.TEST}
DOMAIN=${QD_DIRECTORY_DOMAIN:-CONFIAR}
SANS=${QD_DIRECTORY_SANS:-DNS:dc1.confiar.test,IP:127.0.0.1}
CONF=/var/lib/samba/etc/smb.conf
TLS=/var/lib/samba/private/tls-qd
SECRETS=/run/qd-directory

secret() { tr -d '\n' <"$SECRETS/$1"; }

if [[ ! -f $CONF ]]; then
  mkdir -p "$(dirname "$CONF")"
  echo "directory: provisioning $REALM"
  rm -rf /var/lib/samba/private/* /var/lib/samba/sysvol /etc/samba/smb.conf
  samba-tool domain provision \
    --realm="$REALM" --domain="$DOMAIN" \
    --server-role=dc --dns-backend=SAMBA_INTERNAL \
    --use-rfc2307 \
    --host-name="$(hostname -s)" \
    --adminpass="$(secret admin-password)" >/dev/null
  mv /etc/samba/smb.conf "$CONF.new"

  echo "directory: TLS certificate for $SANS"
  mkdir -p "$TLS"
  openssl req -x509 -newkey rsa:3072 -nodes -days 3650 \
    -subj "/CN=$REALM test directory CA" \
    -keyout "$TLS/ca.key" -out "$TLS/ca.crt" 2>/dev/null
  openssl req -newkey rsa:3072 -nodes \
    -subj "/CN=$(hostname -f)" \
    -keyout "$TLS/server.key" -out "$TLS/server.csr" 2>/dev/null
  openssl x509 -req -in "$TLS/server.csr" -days 3650 \
    -CA "$TLS/ca.crt" -CAkey "$TLS/ca.key" -CAcreateserial \
    -extfile <(printf 'subjectAltName=%s\nextendedKeyUsage=serverAuth\n' "$SANS") \
    -out "$TLS/server.crt" 2>/dev/null
  chmod 600 "$TLS"/*.key

  # The TLS settings go into [global], right under its header.
  sed -i "/^\[global\]/a\\
\ttls enabled = yes\\
\ttls keyfile = $TLS/server.key\\
\ttls certfile = $TLS/server.crt\\
\ttls cafile = $TLS/ca.crt" "$CONF.new"

  /usr/local/bin/seed.sh "$CONF.new"
  mv "$CONF.new" "$CONF"
  echo "directory: provisioned"
fi

cp "$CONF" /etc/samba/smb.conf
cp /var/lib/samba/private/krb5.conf /etc/krb5.conf
echo "directory: ready"
exec samba --configfile="$CONF" --foreground --no-process-group
