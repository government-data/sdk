#!/usr/bin/env bash
# Make the installer's GitHub release assets for one platform version and
# sign their SHA256SUMS with the release signing key, an OpenPGP key of its
# own ("Government Data release signing", ed25519, sign only; its public
# half is packaging/release-signing-key.asc and is served by the docs site
# as /release-signing-key.asc). Run by the person who holds that key, on
# their machine; nothing is uploaded.
#
#   QD_RELEASE_GNUPGHOME=DIR tools/release-installer.sh VERSION AGENT INDEX_KEY [OUT]
#
#   VERSION     the platform version, e.g. 1.4.0
#   AGENT       the x86_64 agent binary (CI's `binaries` artifact of the commit)
#   INDEX_KEY   the public key of the KMS key that signs the release index
#   OUT         the folder to write (default target/installer-VERSION; must not exist)
#
#   QD_RELEASE_GNUPGHOME  the GnuPG home holding the release signing key's
#                         secret half (required; never in a repository)
#   QD_RELEASE_KEY        the key's fingerprint (default the one below)
#   QD_RELEASE_PUBKEY     its public key (default packaging/release-signing-key.asc)
#   QD_RELEASE_ENROL_URL  the enrolment service (sdk docs/enrolment-api.md),
#                         https://…, stamped into install.sh's ENROL_URL so
#                         the installer registers there (Terraform output
#                         enrolment_url); unset: the installer has none and
#                         installs by installation code (the offline path)
#
# It writes government-data-installer-VERSION.tar.gz (packaging/install.sh,
# docker-apt.sh and the systemd units, the agent as government-data-agent and
# index-key.pem), the only way to install: install.sh needs docker-apt.sh
# and systemd/ beside it. Beside the tarball, for checking only (not a way
# to install): government-data-agent-x86_64 and index-key.pem, the tarball's
# own agent and index key, so their sums can be compared without
# extracting it. And install-government-data.sh, the short bootstrap a
# person downloads from releases/latest/download/ (packaging/
# install-government-data.sh with INSTALLER_RELEASE set to VERSION): it
# downloads this release, checks it and runs its install.sh. Then
# release-signing-key.asc, SHA256SUMS of the tarball and those three
# files, and SHA256SUMS.asc, its detached armored signature.
# Releases up to 1.4.0 also carried a loose install.sh, which cannot run
# alone; it is no longer written. The signature is then verified in an empty GnuPG home holding
# only the public key, so a release is never signed by another key. Then:
#
#   git tag -s vVERSION -m "Government Data VERSION installer" && git push origin vVERSION
#   gh release create vVERSION OUT/* --title "Government Data VERSION installer" --notes-file NOTES
set -euo pipefail

DEFAULT_KEY=1F0A443D76164E2930C726423B90295CCA40E3FF
here="$(cd "$(dirname "$0")/.." && pwd)"
usage="usage: QD_RELEASE_GNUPGHOME=DIR $0 VERSION AGENT INDEX_KEY [OUT]"
die() { echo "error: $*" >&2; exit 2; }

(($# >= 3 && $# <= 4)) || die "$usage"
version=$1 agent=$2 index_key=$3
out=${4:-$here/target/installer-$version}
key=${QD_RELEASE_KEY:-$DEFAULT_KEY}
pubkey=${QD_RELEASE_PUBKEY:-$here/packaging/release-signing-key.asc}
enrol_url=${QD_RELEASE_ENROL_URL:-}
[[ -z $enrol_url || $enrol_url =~ ^https://[A-Za-z0-9.-]+(:[0-9]+)?(/[A-Za-z0-9._~/-]*)?$ ]] ||
  die "QD_RELEASE_ENROL_URL must be https://host[/path], not $enrol_url"
enrol_url=${enrol_url%/}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "VERSION must be X.Y.Z, not $version"
[[ -n ${QD_RELEASE_GNUPGHOME:-} ]] || die "QD_RELEASE_GNUPGHOME must name the GnuPG home of the release signing key ($usage)"
[[ -d $QD_RELEASE_GNUPGHOME ]] || die "QD_RELEASE_GNUPGHOME $QD_RELEASE_GNUPGHOME is not a folder"
[[ -x $agent ]] || die "$agent is not an executable agent"
[[ -f $index_key ]] || die "$index_key does not exist"
[[ -f $pubkey ]] || die "$pubkey does not exist"
[[ ! -e $out ]] || die "$out already exists: a release folder is written once"
grep -q -- '-----BEGIN PUBLIC KEY-----' "$index_key" || die "$index_key is not a PEM public key"
command -v gpg >/dev/null || die "gpg is needed"

# The public key given must be the key that signs.
check_home=$(mktemp -d)
trap 'rm -rf "$check_home"' EXIT
chmod 700 "$check_home"
GNUPGHOME=$check_home gpg --batch --quiet --import "$pubkey"
GNUPGHOME=$check_home gpg --batch --with-colons --list-keys "$key" >/dev/null 2>&1 ||
  die "$pubkey is not the key $key"
if GNUPGHOME=$check_home gpg --batch --list-secret-keys 2>/dev/null | grep -q .; then
  die "$pubkey holds a secret key: only the public half goes in a release"
fi

name=government-data-installer-$version
stage=$(mktemp -d)
trap 'rm -rf "$check_home" "$stage"' EXIT
tree=$stage/$name
install -d -m 0750 "$tree" "$tree/packaging" "$tree/packaging/systemd"
install -m 0750 "$here/packaging/install.sh" "$tree/packaging/install.sh"
if [[ -n $enrol_url ]]; then
  sed -i "s|^ENROL_URL=\"\${GD_ENROL_URL:-}\"|ENROL_URL=\"\${GD_ENROL_URL:-$enrol_url}\"|" "$tree/packaging/install.sh"
  grep -qF "ENROL_URL=\"\${GD_ENROL_URL:-$enrol_url}\"" "$tree/packaging/install.sh" ||
    die "install.sh does not name the enrolment service $enrol_url"
fi
install -m 0640 "$here/packaging/docker-apt.sh" "$tree/packaging/docker-apt.sh"
for unit in "$here"/packaging/systemd/*; do
  if [[ -x $unit ]]; then mode=0750; else mode=0640; fi
  install -m "$mode" "$unit" "$tree/packaging/systemd/"
done
install -m 0750 "$agent" "$tree/government-data-agent"
install -m 0644 "$index_key" "$tree/index-key.pem"
"$tree/government-data-agent" version >/dev/null || die "$agent does not run here"

mkdir -p "$out"
tar --sort=name --owner=0 --group=0 --numeric-owner -C "$stage" -czf "$out/$name.tar.gz" "$name"
install -m 0755 "$agent" "$out/government-data-agent-x86_64"
install -m 0644 "$index_key" "$out/index-key.pem"
install -m 0644 "$pubkey" "$out/release-signing-key.asc"
sed "s/^INSTALLER_RELEASE=\"\"/INSTALLER_RELEASE=\"$version\"/" \
  "$here/packaging/install-government-data.sh" >"$out/install-government-data.sh"
chmod 0755 "$out/install-government-data.sh"
grep -q "^INSTALLER_RELEASE=\"$version\"" "$out/install-government-data.sh" ||
  die "install-government-data.sh does not name the release $version"
(cd "$out" && sha256sum "$name.tar.gz" government-data-agent-x86_64 index-key.pem install-government-data.sh >SHA256SUMS)

GNUPGHOME=$QD_RELEASE_GNUPGHOME gpg --batch --yes --local-user "$key" \
  --detach-sign --armor --output "$out/SHA256SUMS.asc" "$out/SHA256SUMS"

# Verified with the public key alone, as an installer checks it.
status=$(GNUPGHOME=$check_home gpg --batch --status-fd 1 --verify "$out/SHA256SUMS.asc" "$out/SHA256SUMS" 2>/dev/null) ||
  die "SHA256SUMS.asc does not verify with $pubkey"
grep -q "^\[GNUPG:\] VALIDSIG $key " <<<"$status" || die "SHA256SUMS.asc is not signed by $key"
(cd "$out" && sha256sum --check --quiet SHA256SUMS)

echo "release-installer: $out"
(cd "$out" && ls -l)
echo "release-installer: SHA256SUMS signed by $key and verified with $(basename "$pubkey")"
