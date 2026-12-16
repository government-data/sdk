#!/usr/bin/env bash
# The config kit's image (`qd config seed` runs it on an installation's
# master), built reproducibly: a fixed SOURCE_DATE_EPOCH, rewritten
# timestamps, OCI media types, no provenance or SBOM attached, by a
# BuildKit pinned by digest (its own builder, docker-container driver), so
# any host gives the same bytes. The same commit gives the same digest, the
# one the agent pins (crates/agent/src/config_kit.rs, CONFIG_KIT_DIGEST).
#
#   tools/config-kit/image.sh digest            print the digest this checkout builds
#   tools/config-kit/image.sh check             it equals the agent's pin (CI)
#   tools/config-kit/image.sh load [NAME]       into the local Docker (default
#                                               gd/config-kit), pinned name printed
#   tools/config-kit/image.sh push REGISTRY [PROJECT] [TAG]
#       push it to REGISTRY/PROJECT/tools/config-kit:TAG (PROJECT default
#       government-data, TAG the sdk's version tag or "dev"), then check the
#       registry holds the pinned digest. An ECR registry
#       (<account>.dkr.ecr.<region>.amazonaws.com) is logged in to with the
#       AWS CLI (AWS_PROFILE honoured); any other is used as it is.
#
# Needs docker with buildx; pulls moby/buildkit (BUILDKIT below) once.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
pin=$(grep -o 'sha256:[0-9a-f]\{64\}' "$here/../../crates/agent/src/config_kit.rs" | head -1)
export SOURCE_DATE_EPOCH=946684800
BUILDKIT=moby/buildkit:v0.34.2@sha256:c5f8862f52499773af85bc07695b2379ef08e8002352b0df2c4864c91d78dabe
builder=gd-config-kit

# The pinned builder, made once (host network: a local registry is reached).
ensure_builder() {
  if ! docker buildx inspect "$builder" >/dev/null 2>&1; then
    docker buildx create --name "$builder" --driver docker-container \
      --driver-opt "image=$BUILDKIT" --driver-opt network=host >/dev/null
  fi
}

build() {
  ensure_builder
  docker buildx build --builder "$builder" --platform linux/amd64 --provenance=false --sbom=false "$@" "$here"
}

built_digest() {
  local tmp
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' RETURN
  build --quiet --output "type=oci,dest=$tmp/kit.tar,rewrite-timestamp=true" >&2
  tar -xOf "$tmp/kit.tar" index.json | grep -o '"digest":"sha256:[0-9a-f]\{64\}"' | head -1 | cut -d'"' -f4
}

case ${1:-} in
digest)
  built_digest
  ;;
check)
  got=$(built_digest)
  if [[ $got != "$pin" ]]; then
    echo "FAIL: tools/config-kit builds $got, the agent pins $pin:" >&2
    echo "      set CONFIG_KIT_DIGEST in crates/agent/src/config_kit.rs to $got" >&2
    exit 1
  fi
  echo "PASS: tools/config-kit builds $pin, the agent's pin"
  ;;
load)
  name=${2:-gd/config-kit}
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  build --quiet --output "type=oci,dest=$tmp/kit.tar,rewrite-timestamp=true" >&2
  digest=$(tar -xOf "$tmp/kit.tar" index.json | grep -o '"digest":"sha256:[0-9a-f]\{64\}"' | head -1 | cut -d'"' -f4)
  docker load -i "$tmp/kit.tar" >/dev/null
  docker tag "$digest" "$name:local"
  echo "$name@$digest"
  ;;
push)
  registry=${2:?usage: image.sh push REGISTRY [PROJECT] [TAG]}
  project=${3:-government-data}
  tag=${4:-$(git -C "$here" describe --tags --exact-match 2>/dev/null || echo dev)}
  target="$registry/$project/tools/config-kit:$tag"
  config=$(mktemp -d)
  # A configuration of its own (the registry's login is never kept), and
  # so a builder of its own, removed afterwards.
  builder=gd-config-kit-push-$$
  trap 'docker buildx rm "$builder" >/dev/null 2>&1 || true; rm -rf "$config"' EXIT
  export DOCKER_CONFIG=$config
  for dir in "$HOME/.docker/cli-plugins" /usr/local/lib/docker/cli-plugins /usr/libexec/docker/cli-plugins; do
    if [[ -d $dir ]]; then
      mkdir -p "$config/cli-plugins"
      cp -a "$dir"/. "$config/cli-plugins/"
    fi
  done
  if [[ $registry =~ ^[0-9]{12}\.dkr\.ecr\.([a-z0-9-]+)\.amazonaws\.com$ ]]; then
    aws ecr get-login-password --region "${BASH_REMATCH[1]}" |
      docker login --username AWS --password-stdin "$registry" >/dev/null
  fi
  echo "pushing $target"
  build --quiet --output "type=image,name=$target,push=true,oci-mediatypes=true,rewrite-timestamp=true" >&2
  pushed=$(docker buildx imagetools inspect "$target" --format '{{json .Manifest}}' |
    grep -m 1 -o 'sha256:[0-9a-f]\{64\}' || true)
  if [[ $pushed != "$pin" ]]; then
    echo "FAIL: $target is $pushed, the agent pins $pin" >&2
    exit 1
  fi
  echo "PASS: $registry/$project/tools/config-kit@$pin"
  ;;
*)
  sed -n '2,20p' "$0" >&2
  exit 2
  ;;
esac
