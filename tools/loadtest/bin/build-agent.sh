#!/usr/bin/env bash
# build-agent.sh: government-data-agent for Ubuntu (glibc of bookworm) from sdk local-dev, in a Rust
# container; the binary lands in $S/build/sdk/target/release/. Takes a few minutes.
set -euo pipefail
. "$(dirname "$0")/env.sh"
rm -rf $S/build/sdk && mkdir -p $S/build/sdk
git -C "$G/sdk" archive local-dev | tar -x -C $S/build/sdk
git -C "$G/sdk" rev-parse --short local-dev > $S/build/sdk.rev
docker run --rm -v $S/build/sdk:/src -v qd-loadtest-cargo:/usr/local/cargo/registry -w /src -e CARGO_TARGET_DIR=/src/target \
  rust:1.91-bookworm cargo build --release -p agent --bin government-data-agent > $S/logs/agent-build.log 2>&1
ls -la $S/build/sdk/target/release/government-data-agent
