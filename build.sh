#!/usr/bin/env bash
# Builds, tests and installs peti in a container: ./build.sh [check|install]
set -euo pipefail
cd "$(dirname "$0")"
run() {
  podman run --rm --security-opt label=disable -v "$PWD:/src" -w /src \
    -v peti-cargo:/usr/local/cargo/registry -v peti-target:/target \
    -e CARGO_TARGET_DIR=/target docker.io/library/rust:1-alpine sh -c "$1"
}
case "${1:-check}" in
  check) run 'rustup component add rustfmt clippy >/dev/null 2>&1; apk add -q musl-dev
              cargo fmt --check && cargo clippy -q --all-targets -- -D warnings && cargo test -q' ;;
  fmt) run 'rustup component add rustfmt >/dev/null 2>&1; cargo fmt' ;;
  install) run 'apk add -q musl-dev; cargo build -q --release >&2; cat /target/release/peti' > .peti.new
           chmod 755 .peti.new; mv .peti.new ~/.local/bin/peti ;;
esac
