# shellcheck shell=bash
# The modules of the dev platform (tools/dev/platform.sh): where each one's
# checkout is, which files its package holds, and where each of its images
# comes from. Sourced by platform.sh, which sets SRC, DEV and HERE.
#
# A package is made as the module's release makes it (tools/package.sh of
# its repository: the same files, mode u=rwX,go=rX, owner 0, GNU tar so no
# pax global header), but from the checkout's working tree (tracked and
# untracked files, not ignored ones), so a change shows before it is
# committed. Then the stand-ins of a development machine, written into the
# package's copy only (decision 0019's V3 did the same):
#
#   data-quality-edge, data-quality-db   qd-dev-edge, qd-dev-db (a development
#                                        stack may hold the real names)
#
# Images: public ones by the digest the module pins (pulled once), the
# module's own built from the checkout (a Rust binary built in a container
# capped at QD_DEV_BUILD_CPUS (2) and QD_DEV_BUILD_MEMORY, then copied into the release's
# distroless base), or the CI artifact of the checkout's commit.

# Each pin by digest, its human tag in the comment beside it (what Renovate's
# regex manager reads and updates, sdk renovate.json): a PIN_ is copied by
# skopeo, which takes no reference holding both a tag and a digest.
PIN_TRAEFIK=docker.io/library/traefik@sha256:24841fe2de7304c149343d877d2923b4c8800a38ba015dea9174c23b20e344a0 # v3.7.13
PIN_RUSTFS=docker.io/rustfs/rustfs@sha256:2b7ab5b97481d4670de29826b09999ec809ad94e1825cec39642023477742620 # 1.1.0
PIN_GRAFANA=docker.io/grafana/grafana@sha256:9f7aa1e1e3246aade5792d35a738049f7f32f89cd51d1956cf426a4e86268a84 # 13.2.5
PIN_LOKI=docker.io/grafana/loki@sha256:0db216b630ae1f348a1584c67f3cead8b4c1fc839169a39501db664744158e28 # 3.7.9
PIN_MIMIR=docker.io/grafana/mimir@sha256:e4ff85d922c7c0a5131576d2659a1b98b3abfd73c92448dccf8ad3a6049a7ed8 # 3.2.4
PIN_ALLOY=docker.io/grafana/alloy@sha256:8ab871206bd2d8f89277f53abffee5f452a293980788d52f85fa183a87a505a4 # v1.21.3
PIN_VALKEY=docker.io/valkey/valkey@sha256:ae04a5023e8dcdcf6aee74542ca38e1e55769bad888e7b2fb99c232b6a63b21a # 9.2.2-alpine
PIN_DOLT=docker.io/dolthub/dolt-sql-server@sha256:24bdcff7a90bef6d15e8825be502f1c057842d079411390448dc13398c8bf619 # 2.6.1
PIN_BUSYBOX=docker.io/library/busybox@sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec # 1.37
# The core's own third-party images (floci_release.sh's [modules.core]).
PIN_POSTGRES=docker.io/library/postgres@sha256:a0aa83bb6b608d6d3471e79745b6be0fd25f09d1ae6a2ad87bb4b0074816ffbf # 16-alpine
# Builders and bases: by tag and digest (Docker takes both).
RUST_BUILDER=docker.io/library/rust:1.90-bookworm@sha256:3914072ca0c3b8aad871db9169a651ccfce30cf58303e5d6f2db16d1d8a7e58f
DISTROLESS=gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f

# The modules in the order they are added: what each requires comes first.
modules_of() { # WITH_TRINO
  if [ "$1" = 1 ]; then
    echo lake-rustfs observability docs orchestrator engine-trino query-trino quality bi-superset
  else
    echo lake-rustfs observability docs orchestrator qd-dev-sql quality bi-superset
  fi
}

# module_spec NAME: M_REPO (the checkout), M_DIR (the module's folder in
# it), M_FILES (the package's paths in that folder; `.` is all of it but
# Dockerfile and crates/, as orchestrator's tools/package.sh) and M_IMAGES
# (NAME=SOURCE: pin:REF, docker:DOCKERFILE, rust:PACKAGE:BIN[+BIN], lake-admin,
# same:MODULE:NAME: the image recorded for another module's NAME).
module_spec() {
  M_DIR=. M_FILES=(module.yaml compose.yml) M_IMAGES=()
  case "$1" in
    lake-rustfs)
      M_REPO="$SRC/rustfs" M_FILES=(module.yaml compose.yml compose lake)
      M_IMAGES=("rustfs=pin:$PIN_RUSTFS" "gate=pin:$PIN_TRAEFIK" admin=lake-admin) ;;
    observability)
      M_REPO="$SRC/grafana" M_FILES=(module.yaml compose.yml config locales)
      M_IMAGES=("grafana=pin:$PIN_GRAFANA" "loki=pin:$PIN_LOKI" "mimir=pin:$PIN_MIMIR"
        "alloy=pin:$PIN_ALLOY" "gate=pin:$PIN_TRAEFIK") ;;
    docs) M_REPO="$SRC/docs" M_IMAGES=(web=docker:Dockerfile) ;;
    quality) # data quality, out of the core (core decision 0107): its server
      # and web in one image, and Dolt, its catalog, by digest.
      M_REPO="$SRC/quality" M_FILES=(module.yaml compose.yml dolt icon.svg icon-LICENSE.txt)
      M_IMAGES=(quality=docker:Dockerfile "dolt=pin:$PIN_DOLT") ;;
    orchestrator)
      M_REPO="$SRC/orchestrator" M_DIR=modules/orchestrator M_FILES=(.)
      # With its people's web (modules/orchestrator/Dockerfile's web stage).
      M_IMAGES=(orchestrator=rust:orchestrator-server:orchestrator:modules/orchestrator/web=/usr/share/orchestrator/web) ;;
    engine-trino)
      M_REPO="$SRC/orchestrator" M_DIR=modules/engine-trino M_FILES=(.)
      # Trino 484 with the platform's plugins only (images/trino at the
      # repository's root), the very image query-trino's workers run.
      M_IMAGES=(trino=docker:images/trino/Dockerfile "proxy=pin:$PIN_TRAEFIK"
        "engine-trino=rust:engine-trino-service:trino-job-runner+trino-rules") ;;
    query-trino)
      M_REPO="$SRC/trino" M_FILES=(module.yaml compose.yml proxy trino)
      M_IMAGES=(trino=same:engine-trino:trino "proxy=pin:$PIN_TRAEFIK") ;;
    bi-superset)
      M_REPO="$SRC/superset" M_IMAGES=(superset=docker:image/Dockerfile "valkey=pin:$PIN_VALKEY") ;;
    qd-dev-sql) # a stand-in provider of sql-query without Trino
      M_REPO="$HERE" M_DIR=sql-query M_IMAGES=("coordinator=pin:$PIN_BUSYBOX") ;;
    *) echo "unknown module $1 (modules: $(modules_of 1) qd-dev-sql)" >&2; return 1 ;;
  esac
}

# package NAME: the package from the working tree, into
# $DEV/packages/out/NAME/<version>.tar.gz (the agent names a version's
# folder after the package's file); prints its path. With
# PACKAGE_AS_RELEASED=1, as the module's release makes it (no stand-in
# names) into $DEV/packages/released/NAME/: what a published version holds.
package() {
  module_spec "$1" || return 1
  local stage="$DEV/packages/$1" src="$M_REPO/$M_DIR" out version
  local outs="$DEV/packages/out"
  [ "${PACKAGE_AS_RELEASED:-}" = 1 ] && outs="$DEV/packages/released" stage="$DEV/packages/released-stage/$1"
  [ -f "$src/module.yaml" ] || { echo "no $src/module.yaml" >&2; return 1; }
  rm -rf -- "${stage:?}" && mkdir -p "$stage"
  (cd "$src" && git ls-files -co --exclude-standard -z -- "${M_FILES[@]}") |
    (cd "$src" && tar --null -T - -cf -) | tar -x -C "$stage"
  if [ "${M_FILES[*]}" = . ]; then rm -rf -- "${stage:?}/Dockerfile" "${stage:?}/crates"; fi
  # The menu icon the manifest names (menu.icon, a file of the package),
  # whatever the module's file list says.
  local icon
  icon="$(sed -n 's/^[[:space:]]*icon:[[:space:]]*["'"'"']\{0,1\}\([^"'"'"' #]*\).*$/\1/p' "$src/module.yaml" | head -1)"
  case "$icon" in
    "" | /* | *..*) ;;
    *) [ -f "$src/$icon" ] && mkdir -p "$stage/$(dirname "$icon")" && cp "$src/$icon" "$stage/$icon" ;;
  esac
  local f
  for f in "$stage"/compose.yml "$stage"/*.yml; do
    [ -f "$f" ] && [ "${PACKAGE_AS_RELEASED:-}" != 1 ] || continue
    sed -i -e 's/\bdata-quality-edge\b/qd-dev-edge/g' -e 's/\bdata-quality-db\b/qd-dev-db/g' "$f"
  done
  # A manifest whose version is its checkout's version.txt (0.0.0, as the
  # core's and quality's tools/package.sh fill it).
  if grep -qx 'version: 0\.0\.0' "$stage/module.yaml" && [ -f "$M_REPO/version.txt" ]; then
    sed -i "s/^version: 0\.0\.0\$/version: $(tr -d '[:space:]' <"$M_REPO/version.txt")/" "$stage/module.yaml"
  fi
  chmod -R u=rwX,go=rX "$stage"
  version="$(sed -n 's/^version: *\([^ #]*\).*$/\1/p' "$stage/module.yaml")"
  out="$outs/$1/$version.tar.gz"
  rm -rf -- "${outs:?}/$1" && mkdir -p "$outs/$1"
  tar -C "$stage" --sort=name --owner=0 --group=0 --numeric-owner --format=gnu -cf - . | gzip -n >"$out"
  echo "$out"
}

wait_for_builds() { # no build of another session at the same time (AGENTS.md)
  while pgrep -x rustc >/dev/null || pgrep -x cc1plus >/dev/null; do
    echo "waiting: a compiler runs on this machine"
    sleep 60
  done
}

# QD_DEV_CORE_SOURCE=DIR (absolute, or relative to the module's checkout,
# e.g. ../core-local-dev): a module that names the core's crates by their
# git pin (the orchestrator's `logging`) is built against that core checkout
# instead, before the core's change is published (core decision 0102,
# ruling 2). Never committed in the module: a cargo [patch] passed with
# --config, the checkout mounted read-only at /core, and the module's
# Cargo.lock a writable copy laid over its own (the patch changes it), so
# the build is not --locked. Sets core_args (docker) and core_build (cargo).
CORE_GIT_URL=https://github.com/government-data/core
core_source() { # REPO PACKAGE
  local repo=$1 pkg=$2 dir crates c lock
  [ -n "${QD_DEV_CORE_SOURCE:-}" ] || return 0
  crates="$(grep -E "^[a-z0-9_-]+ = \{ *git = \"$CORE_GIT_URL\"" "$repo/Cargo.toml" | cut -d' ' -f1)"
  [ -n "$crates" ] || return 0
  case "$QD_DEV_CORE_SOURCE" in
    /*) dir="$QD_DEV_CORE_SOURCE" ;;
    *) dir="$repo/$QD_DEV_CORE_SOURCE" ;;
  esac
  dir="$(cd "$dir" 2>/dev/null && pwd)" || { echo "QD_DEV_CORE_SOURCE: no folder $QD_DEV_CORE_SOURCE" >&2; return 1; }
  echo "building $pkg against the core at $dir (${crates//$'\n'/ })" >&2
  dir="$(staged "$dir" "core-for-$pkg")" || return 1
  lock="$DEV/build/$pkg.Cargo.lock"
  mkdir -p "$DEV/build" && cp "$repo/Cargo.lock" "$lock" || return 1
  core_args=(-v "$dir:/core:ro" -v "$lock:/src/Cargo.lock")
  core_build=()
  for c in $crates; do
    [ -f "$dir/crates/$c/Cargo.toml" ] || { echo "QD_DEV_CORE_SOURCE: no crate $c in $dir" >&2; return 1; }
    core_build+=(--config "patch.\"$CORE_GIT_URL\".$c.path=\"/core/crates/$c\"")
  done
}

# staged SRC NAME: a copy of SRC to build from, under $DEV/build/src/NAME,
# without the folders an editor session leaves (`.claude/`, which a
# workspace's `crates/*` would take for a crate), targets or node_modules.
# Compared by content, times not kept: a file whose content changed gets
# the copy's time, so cargo's cached target (shared by every checkout or
# worktree built under NAME, and judged by times) rebuilds it, even when
# the checkout's file is older than the last build from another checkout.
staged() {
  local out="$DEV/build/src/$2"
  mkdir -p "$out" && rsync -rlpc --delete --exclude .claude/ --exclude /target/ --exclude node_modules/ \
    "$1/" "$out/" && echo "$out"
}

rust_image() { # TAG REPO PACKAGE BINS(+-separated) [WEB_DIR=DEST]: built capped, in a container
  # WEB_DIR=DEST: a pnpm web in the repository, built and copied to DEST.
  local tag=$1 repo=$2 pkg=$3 bins=$4 web=${5:-} b
  local ctx="$DEV/build/$pkg"
  wait_for_builds
  docker image inspect "$RUST_BUILDER" >/dev/null 2>&1 || docker pull -q "$RUST_BUILDER" >/dev/null
  local cpus="${QD_DEV_BUILD_CPUS:-2}"
  echo "building $pkg in a container ($cpus CPUs, ${QD_DEV_BUILD_MEMORY:-4g}): the first build takes minutes" >&2
  local core_args=() core_build=(--locked) src
  core_source "$repo" "$pkg" || return 1
  src="$(staged "$repo" "$pkg")" || return 1
  nice -n 19 ionice -c3 docker run --rm --name "qd-dev-build-$pkg" --cpus "$cpus" --memory "${QD_DEV_BUILD_MEMORY:-4g}" \
    -e "CARGO_BUILD_JOBS=$cpus" -e CARGO_HOME=/cargo -v "$src:/src:ro" -v qd-dev-cargo:/cargo \
    -v "qd-dev-target-$pkg:/target" "${core_args[@]}" -w /src "$RUST_BUILDER" \
    cargo build --release "${core_build[@]}" -p "$pkg" --target-dir /target >&2 || return 1
  rm -rf -- "${ctx:?}" && mkdir -p "$ctx"
  local copy=() first=""
  for b in ${bins//+/ }; do
    docker run --rm -v "qd-dev-target-$pkg:/target:ro" "$PIN_BUSYBOX" cat "/target/release/$b" >"$ctx/$b"
    chmod 0755 "$ctx/$b"
    copy+=("COPY $b /usr/local/bin/$b")
    [ -n "$first" ] || first=$b
  done
  local stage=""
  if [ -n "$web" ]; then # built on this host (Docker Hub limits pulls of a node image)
    mkdir -p "$ctx/web"
    tar -C "$repo/${web%%=*}" --exclude=node_modules --exclude=dist -cf - . | tar -C "$ctx/web" -xf -
    wait_for_builds
    # pnpm by its real path: NixOS's /usr/bin (envfs) resolves a name for the caller only,
    # and pnpm's script, read again by node, is not found there.
    local pnpm
    pnpm="${QD_DEV_PNPM:-$(type -ap pnpm | grep -v -E '^/(usr/)?bin/' | head -1)}"
    pnpm="$(readlink -f "${pnpm:-$(command -v pnpm)}")"
    (cd "$ctx/web" && nice -n 19 ionice -c3 "$pnpm" install --frozen-lockfile --silent &&
      nice -n 19 ionice -c3 "$pnpm" run build) >&2 || return 1
    chmod -R a+rX "$ctx/web/dist" # read by the image's nonroot user (this shell's umask is tighter)
    copy+=("COPY web/dist ${web#*=}")
  fi
  printf '%sFROM %s\n%s\nUSER nonroot\nENTRYPOINT ["/usr/local/bin/%s"]\n' "$stage" "$DISTROLESS" \
    "$(printf '%s\n' "${copy[@]}")" "$first" >"$ctx/Dockerfile"
  docker build -q -t "$tag" "$ctx" >/dev/null || return 1
}

lake_admin_image() { # the adapter of the checkout's commit: local, CI's, or built
  local sha
  sha="$(git -C "$SRC/rustfs" rev-parse HEAD)"
  local tag="lake-rustfs-admin:$sha"
  if ! docker image inspect "$tag" >/dev/null 2>&1; then
    local run
    run="$(gh run list -R government-data/rustfs --commit "$sha" --json databaseId -q '.[].databaseId' 2>/dev/null | head -5)"
    for r in $run; do
      mkdir -p "$DEV/build/ci" && rm -rf "$DEV/build/ci/"*
      gh run download "$r" -R government-data/rustfs -n image-lake-rustfs-admin -D "$DEV/build/ci" >/dev/null 2>&1 || continue
      docker load -i "$DEV"/build/ci/*.tar >/dev/null && break
    done
  fi
  docker image inspect "$tag" >/dev/null 2>&1 || rust_image "$tag" "$SRC/rustfs" lake-rustfs-admin lake-rustfs-admin ||
    return 1
  # Loaded or built here, it has no registry digest: named by its id, as
  # module.sh does (the master runs none of lake-rustfs's services).
  echo "qd-dev.invalid/lake-rustfs-admin@$(docker image inspect "$tag" --format '{{.Id}}')"
}

# images NAME [--build]: NAME=REF for each image of the module, into
# $DEV/images/NAME; with --build (or none recorded yet) its own are built.
images() {
  local m=$1 file="$DEV/images/$1" spec name src ref stamp
  module_spec "$m" || return 1
  if [ "${2:-}" != --build ] && [ -s "$file" ]; then cat "$file"; return; fi
  mkdir -p "$DEV/images"
  stamp="$(date +%Y%m%d%H%M%S)"
  : >"$file.new"
  for spec in "${M_IMAGES[@]}"; do
    name="${spec%%=*}" src="${spec#*=}"
    case "$src" in
      pin:*)
        ref="${src#pin:}"
        docker image inspect "$ref" >/dev/null 2>&1 || docker pull -q "$ref" >/dev/null || return 1 ;;
      docker:*)
        wait_for_builds
        ref="qd-dev/$m-$name:$stamp"
        echo "building $ref from $M_REPO" >&2
        nice -n 19 docker build -q -f "$M_REPO/${src#docker:}" -t "$ref" "$M_REPO" >/dev/null || return 1 ;;
      rust:*)
        local rest="${src#rust:}" bins web=""
        bins="${rest#*:}"
        [ "${bins#*:}" = "$bins" ] || { web="${bins#*:}"; bins="${bins%%:*}"; }
        ref="qd-dev/$m-$name:$stamp"
        rust_image "$ref" "$M_REPO" "${rest%%:*}" "$bins" "$web" || return 1 ;;
      lake-admin) ref="$(lake_admin_image)" || return 1 ;;
      same:*) # another module's image as recorded (built when none is),
        # tagged under this module's name: the other's next build removes
        # only its own tag
        local other="${src#same:}" from
        from="$(images "${other%%:*}" | sed -n "s/^${other#*:}=//p")"
        [ -n "$from" ] || { echo "$m: no image ${other#*:} of ${other%%:*}" >&2; return 1; }
        ref="qd-dev/$m-$name:$stamp"
        docker tag "$from" "$ref" || return 1 ;;
    esac
    echo "$name=$ref" >>"$file.new"
  done
  if [ -s "$file" ]; then # the images built before, once nothing runs them
    grep -o 'qd-dev/[^ ]*' "$file" | grep -v -x -F -f <(grep -o 'qd-dev/[^ ]*' "$file.new") |
      xargs -r docker rmi >/dev/null 2>&1 || true
  fi
  mv "$file.new" "$file"
  cat "$file"
}
