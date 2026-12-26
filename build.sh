#!/usr/bin/env bash
# Builds, tests and installs koppi in a container: ./build.sh [check|install]
set -euo pipefail
cd "$(dirname "$0")"
run() {
  podman run --rm --security-opt label=disable -v "$PWD:/src" -w /src \
    -v koppi-cargo:/usr/local/cargo/registry -v koppi-target:/target \
    -e CARGO_TARGET_DIR=/target docker.io/library/rust:1-alpine sh -c "$1"
}
case "${1:-check}" in
  check) podman run --rm --security-opt label=disable -v "$PWD:/src:ro" docker.io/library/python:3-alpine python3 -B /src/sync/test.py
         run 'rustup component add rustfmt clippy >/dev/null 2>&1; apk add -q musl-dev
              cargo fmt --check && cargo clippy -q --all-targets -- -D warnings && cargo test -q' ;;
  fmt) run 'rustup component add rustfmt >/dev/null 2>&1; cargo fmt' ;;
  install) run 'apk add -q musl-dev; cargo build -q --release >&2; cat /target/release/koppi' > .koppi.new
           chmod 755 .koppi.new; mv .koppi.new ~/.local/bin/koppi ;;
esac
