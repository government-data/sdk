#!/usr/bin/env bash
# Build the enrolment service's Lambda (decision 0035): `government-data-enrol`
# as a static x86_64 musl binary named `bootstrap` (runtime provided.al2023),
# zipped for Terraform (infra/aws/enrolment_service.tf, variable
# enrolment_lambda_zip). Built in Docker from the pinned Rust image, so the
# host's toolchain and glibc do not matter.
#
#   tools/build-enrol-service.sh [OUT]   (default target/enrol-service/enrol-service.zip)
#
# x86_64, not arm64: the same image builds it on any x86_64 host with no
# cross toolchain. Terraform's enrolment_lambda_architecture must match.
set -euo pipefail

RUST_IMAGE=rust:1.91-bookworm@sha256:c1e5f19e773b7878c3f7a805dd00a495e747acbdc76fb2337a4ebf0418896b33
TARGET=x86_64-unknown-linux-musl
here="$(cd "$(dirname "$0")/.." && pwd)"
out=${1:-$here/target/enrol-service/enrol-service.zip}
die() { echo "error: $*" >&2; exit 2; }
command -v docker >/dev/null || die "docker is needed"
command -v python3 >/dev/null || die "python3 is needed (the zip)"

mkdir -p "$(dirname "$out")" "$here/target/enrol-service/cargo-target"
# The pinned image with the musl target and musl-gcc (ring's C), made once.
docker build -q -t government-data-enrol-builder:1 - >/dev/null <<DOCKERFILE
FROM $RUST_IMAGE
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools && rm -rf /var/lib/apt/lists/* \
 && rustup target add $TARGET && chmod -R a+rX /usr/local/rustup /usr/local/cargo
DOCKERFILE
# The registry in a volume of its own between runs; the sources read only.
docker volume create government-data-enrol-cargo >/dev/null
docker run --rm -e CARGO_HOME=/cargo -e CC_x86_64_unknown_linux_musl=musl-gcc \
  -v government-data-enrol-cargo:/cargo -v "$here":/src:ro \
  -v "$here/target/enrol-service/cargo-target":/target -w /src government-data-enrol-builder:1 \
  bash -euc "cargo build --release --locked --target $TARGET --target-dir /target -p enrol-service --bin government-data-enrol
    chown -R $(id -u):$(id -g) /target"
bin="$here/target/enrol-service/cargo-target/$TARGET/release/government-data-enrol"
[[ -x $bin ]] || die "no $bin"
file "$bin" 2>/dev/null | grep -q 'statically linked\|static-pie' || die "$bin is not static"
# A zip with fixed times: the same binary gives the same zip (and hash).
python3 - "$bin" "$out" <<'PY'
import sys, zipfile
src, dst = sys.argv[1], sys.argv[2]
info = zipfile.ZipInfo("bootstrap", date_time=(1980, 1, 1, 0, 0, 0))
info.external_attr = 0o100755 << 16
info.compress_type = zipfile.ZIP_DEFLATED
with open(src, "rb") as f, zipfile.ZipFile(dst, "w") as z:
    z.writestr(info, f.read())
PY
echo "build-enrol-service: $out ($(du -h "$out" | cut -f1), sha256 $(sha256sum "$out" | cut -c1-16)…)"
