# shellcheck shell=bash
# A platform version made from the checkouts, for Floci (decision 0023,
# step 3): the packages as each module's release packs them (lib/modules.sh's
# package, PACKAGE_AS_RELEASED=1, from the working trees) and the
# core's (its tools/package.sh, from the core checkout's commit), with each
# image by what this machine holds: a module's pinned public image by its
# digest, the images built here by name (lib/floci.sh's floci_images pushes
# them and rewrites their digests). Written to $FD/made/<version>/: the
# TOML, the packages beside it, and images.txt (MODULE/NAME=LOCAL_IMAGE,
# QD_DEV_FLOCI_IMAGES). Sourced by platform.sh after modules.sh and floci.sh.

# A placeholder digest for an image built here: floci_images finds it by name.
FLOCI_LOCAL_DIGEST="sha256:$(printf '0%.0s' $(seq 64))"

# The capabilities a manifest lists under KEY (provides|requires), one per line.
floci_capabilities() { # MODULE_YAML KEY
  awk -v key="$2:" '
    /^[a-z_]+:/ { inside = ($1 == key) }
    inside && /^ +- name: / { sub(/^ +- name: */, ""); gsub(/["'\'']/, ""); print }' "$1"
}

# The newest local image of REPOSITORY (by its creation), as REPOSITORY:TAG.
floci_newest() {
  docker image ls --format '{{.CreatedAt}}|{{.Repository}}:{{.Tag}}' "$1" |
    grep -v ':<none>$' | sort -r | head -1 | cut -d'|' -f2
}

# A pinned image's reference by its registry digest, as floci_images reads it.
floci_pinned() { # IMAGE: the registry name and digest of a local image
  local ref
  ref="$(docker image inspect -f '{{index .RepoDigests 0}}' "$1" 2>/dev/null)" || return 1
  floci_upstream "${ref%@*}" | tr -d '\n'
  printf '@%s' "${ref##*@}"
}

# toml_list NAME... as a TOML array of strings.
toml_list() {
  local out="" x
  for x in "$@"; do out+="${out:+, }\"$x\""; done
  printf '[%s]' "$out"
}

# floci_module_section MODULE PACKAGE: its [modules.M] and [modules.M.images],
# and its built images' lines into images.txt.
floci_module_section() {
  local m=$1 pkg=$2 dir manifest version spec name src ref
  dir="$(mktemp -d)"
  tar -xzf "$pkg" -C "$dir" ./module.yaml || die "$m: no module.yaml in $pkg"
  manifest="$dir/module.yaml"
  version="$(sed -n 's/^version: *//p' "$manifest" | head -1)"
  mapfile -t provides < <(floci_capabilities "$manifest" provides)
  mapfile -t requires < <(floci_capabilities "$manifest" requires)
  {
    echo
    echo "[modules.$m]"
    echo "version = \"$version\""
    echo "package = \"$(basename "$pkg")\""
    [ ${#provides[@]} -gt 0 ] && echo "provides = $(toml_list "${provides[@]}")"
    [ ${#requires[@]} -gt 0 ] && echo "requires = $(toml_list "${requires[@]}")"
    echo
    echo "[modules.$m.images]"
  } >>"$TOML"
  for spec in "${M_IMAGES[@]}"; do
    name="${spec%%=*}" src="${spec#*=}"
    case "$src" in
      pin:*) ref="${src#pin:}" ;;
      lake-admin) ref="local/$m/$name@$FLOCI_LOCAL_DIGEST"
        echo "$m/$name=$(floci_newest lake-rustfs-admin)" >>"$IMAGES" ;;
      *) ref="local/$m/$name@$FLOCI_LOCAL_DIGEST"
        echo "$m/$name=$(floci_newest "qd-dev/$m-$name")" >>"$IMAGES" ;;
    esac
    echo "$name = \"$ref\"" >>"$TOML"
  done
  rm -rf "$dir"
}

# The core's section: its package from the core checkout's commit, its
# api and web as the dev platform built them for that commit, and the
# public images its compose runs (PostgreSQL, Traefik) by digest; Dolt is
# the quality module's (core decision 0107).
floci_core_section() {
  local core=$1 version tag pkg out name img
  version="$(tr -d '[:space:]' <"$core/version.txt")"
  out="$MADE/core-package"
  rm -rf "$out" && mkdir -p "$out"
  (cd "$core" && OUT_DIR="$out" tools/package.sh "$version") >>"$DEV/logs/floci" 2>&1 ||
    die "the core's tools/package.sh failed (see $DEV/logs/floci)"
  pkg="$(ls "$out"/core-*.tar.gz)" && mv "$pkg" "$MADE/" && pkg="$MADE/$(basename "$pkg")"
  floci_module_section_core "$pkg" "$version"
  tag="local-$(git -C "$core" rev-parse --short=12 HEAD)"
  for name in api web; do
    img="qd-dev/core-$name:$tag"
    # Built here from the checkout when this commit's images are not.
    docker image inspect "$img" >/dev/null 2>&1 || core_checkout_images "$core" >&2
    docker image inspect "$img" >/dev/null 2>&1 || die "no $img"
    echo "$name = \"local/core/$name@$FLOCI_LOCAL_DIGEST\"" >>"$TOML"
    echo "core/$name=$img" >>"$IMAGES"
  done
  # PostgreSQL and Traefik by the digests modules.sh pins, never a moving tag.
  for name in "postgres=$PIN_POSTGRES" "traefik=$PIN_TRAEFIK"; do
    img="${name#*=}" name="${name%%=*}"
    docker image inspect "$img" >/dev/null 2>&1 || docker pull -q "$img" >/dev/null || die "no $img"
    echo "$name = \"$img\"" >>"$TOML"
  done
}

floci_module_section_core() { # PACKAGE VERSION: the core's [modules.core] and its images' header
  local dir manifest
  dir="$(mktemp -d)"
  tar -xzf "$1" -C "$dir" ./module.yaml 2>/dev/null || tar -xzf "$1" -C "$dir" module.yaml || die "no module.yaml in $1"
  manifest="$dir/module.yaml"
  mapfile -t provides < <(floci_capabilities "$manifest" provides)
  mapfile -t requires < <(floci_capabilities "$manifest" requires)
  {
    echo
    echo "[modules.core]"
    echo "version = \"$2\""
    echo "package = \"$(basename "$1")\""
    [ ${#provides[@]} -gt 0 ] && echo "provides = $(toml_list "${provides[@]}")"
    [ ${#requires[@]} -gt 0 ] && echo "requires = $(toml_list "${requires[@]}")"
    echo
    echo "[modules.core.images]"
  } >>"$TOML"
  rm -rf "$dir"
}

# The version: VERSION, or the core checkout's (version.txt). A platform
# version is its core's: the agent's install and update check that the
# core answers it (the core's image says the version.txt it was built from).
floci_version() { # [VERSION] CORE
  if [ -n "${1:-}" ]; then echo "$1"; return; fi
  tr -d '[:space:]' <"$2/version.txt"
}

# cmd_floci_release [VERSION]: the version made from the checkouts; prints its TOML's path.
cmd_floci_release() {
  local version m pkg core="${QD_DEV_CORE_CHECKOUT:-$SRC/core-local-dev}"
  [ -d "$core" ] || core="$SRC/core"
  floci_start >/dev/null
  version="$(floci_version "${1:-}" "$core")"
  MADE="$FD/made/$version" TOML="$FD/made/$version/$version.toml" IMAGES="$FD/made/$version/images.txt"
  rm -rf "$MADE" && mkdir -p "$MADE"
  : >"$IMAGES"
  cat >"$TOML" <<EOF
# Made by platform.sh floci-release from the checkouts on $(date -u +%FT%TZ):
# core $(git -C "$core" rev-parse --short=12 HEAD), the modules' working trees.
version = "$version"
upgrade_from = ">=1.1.5, <$version"
notes = "A development version for Floci, made from the checkouts."

[rollout]
percent = 100
EOF
  floci_core_section "$core"
  for m in $(modules_of 1); do
    module_spec "$m"
    # As the module's release packs it: no stand-in names of this machine.
    # A module's version is published once (another package under the same
    # key is refused): the first one made for a version is kept and reused.
    pkg="$(PACKAGE_AS_RELEASED=1 package "$m")" || die "$m: no package"
    local kept="$FD/packages/$m/$(basename "$pkg")"
    if [ -s "$kept" ]; then
      cmp -s "$pkg" "$kept" || say "  $m $(basename "$pkg" .tar.gz): changed but its version not: the published one kept (bump the version)" >&2
      pkg="$kept"
    else
      mkdir -p "$(dirname "$kept")" && cp "$pkg" "$kept"
    fi
    cp "$pkg" "$MADE/$m-$(basename "$pkg")"
    floci_module_section "$m" "$MADE/$m-$(basename "$pkg")"
  done
  floci_agent_section
  say "floci: version $version made: $TOML" >&2
  echo "$TOML"
}

# The agent the version ships (gap 6: the installed agents replace
# themselves with it): QD_DEV_AGENT_BINARY, or the one `release.sh agent`
# built on the master ($FD/agent/x86_64/quality-data-agent, a Linux build
# for the guests). None: the version ships no agent.
floci_agent_section() {
  local bin="${QD_DEV_AGENT_BINARY:-$FD/agent/x86_64/quality-data-agent}" v
  if [ ! -s "$bin" ]; then
    say "floci: no agent at $bin: the version ships none (release.sh agent builds one)" >&2
    return
  fi
  v="$(sed -n 's/^version = "\(.*\)"/\1/p' "$SDK/crates/agent/Cargo.toml" | head -1)"
  cp "$bin" "$MADE/quality-data-agent-x86_64"
  printf '\n[agent]\nversion = "%s"\n\n[agent.binaries]\nx86_64 = "quality-data-agent-x86_64"\n' "$v" >>"$TOML"
}

# cmd_floci_publish [VERSION]: the version made from the checkouts (made now
# if VERSION is not), its images pushed to Floci's ECR and published with the
# real qsdk in Floci's signed index.
cmd_floci_publish() {
  local toml
  mkdir -p "$DEV/logs"
  floci_start
  if [ -n "${1:-}" ] && [ -f "$FD/made/$1/$1.toml" ]; then toml="$FD/made/$1/$1.toml"
  else toml="$(cmd_floci_release "${1:-}")" || die "no version made"; fi
  FLOCI_RELEASE="$toml" QD_DEV_FLOCI_IMAGES="$(dirname "$toml")/images.txt" floci_publish
  say "floci: $(basename "$toml" .toml) published (index s3://$FLOCI_BUCKET/index/stable.json)"
}

# The signed index's side of qsdk against Floci (decision 0029).
floci_index_args() {
  printf '%s\n' --channel stable --bucket "$FLOCI_BUCKET" --region "$FLOCI_REGION" \
    --kms-key "$FLOCI_KEY" --index-key "$FD/index-key.pem"
}

floci_running() {
  [ -n "$(docker ps -q --filter "name=^$FLOCI\$")" ] || die "Floci is not running: nothing published to withdraw"
  [ -x "$QSDK" ] || die "no qsdk at $QSDK: cargo build -j 2 -p sdk-cli"
}

# cmd_floci_withdraw VERSION [REASON] [--purge]: VERSION withdrawn from
# Floci's signed index with the real qsdk (never offered again, its number
# never published again); with --purge its packages no version still offered
# names are deleted. The version made locally ($FD/made/VERSION) is kept.
cmd_floci_withdraw() {
  local version="" reason="" purge=() a args
  for a in "$@"; do
    case "$a" in
      --purge) purge=(--purge) ;;
      *) if [ -z "$version" ]; then version="$a"; else reason="${reason:+$reason }$a"; fi ;;
    esac
  done
  [ -n "$version" ] || die "floci-withdraw VERSION [REASON] [--purge]"
  floci_running
  floci_env
  mapfile -t args < <(floci_index_args)
  "$QSDK" withdraw "${args[@]}" --reason "${reason:-withdrawn in development}" "${purge[@]}" "$version" 2>&1 |
    tee -a "$DEV/logs/floci" | grep -E '^(index|package|warning|error)' || true
  floci_aws s3 cp "s3://$FLOCI_BUCKET/index/stable.json" - 2>/dev/null |
    jq -e --arg v "$version" 'any(.versions[]?; .version == $v and .withdrawn != null)' >/dev/null 2>&1 ||
    die "$version is not withdrawn in Floci's index (see $DEV/logs/floci)"
  say "floci: $version withdrawn"
}

# cmd_floci_support VERSION DAY|none: VERSION's last supported day in
# Floci's signed index (YYYY-MM-DD), or none to clear it.
cmd_floci_support() {
  local version="${1:-}" until="${2:-}" args
  [ -n "$version" ] && [ -n "$until" ] || die "floci-support VERSION YYYY-MM-DD|none"
  floci_running
  floci_env
  mapfile -t args < <(floci_index_args)
  "$QSDK" support "${args[@]}" --until "$until" "$version" 2>&1 |
    tee -a "$DEV/logs/floci" | grep -E '^(index|warning|error)' || true
}
